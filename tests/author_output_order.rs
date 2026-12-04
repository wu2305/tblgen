//! A conservative projection oracle, deliberately independent of Plan::appended.
//! Select/Output field arrays select and rename, but never reorder a query.
//! AddField appends; RemoveField removes; Refactor renames in place. Source and
//! reshape order are varied independently of their declarations. This proves
//! ordering under these rules, not the behavior of a live SuccBI deployment.
use serde_json::{json, Value};
use tblgen::author::{check_contract, compile, Snapshot, Source};

type Row = Vec<(String, Value)>;

fn field(name: &str, db: &str) -> Value {
    json!({"name":name,"dbfield":db,"dataType":"I","isDimension":true})
}

fn snapshot(names: &[&str]) -> Snapshot {
    Snapshot {
        sources: [(
            "rows".into(),
            Source {
                reference: "rows.tbl".into(),
                identity: "/project/rows.tbl".into(),
                fields: names
                    .iter()
                    .enumerate()
                    .map(|(i, name)| field(name, &format!("p{i}")))
                    .collect(),
            },
        )]
        .into(),
    }
}

fn output(name: &str, source: &str, db: &str) -> Value {
    let mut out = field(name, db);
    out["source"] = json!(source);
    out
}

fn doc(steps: Value, output: Value) -> Value {
    json!({"authorVersion":1,"sources":{"rows":"rows.tbl"},"from":"rows",
        "steps":steps,"output":output})
}

#[test]
fn ordered_subset_is_fenced_before_designer_refreshes_output() {
    let model = doc(json!([]), json!([output("public", "amount", "v")]));
    let compiled = compile(&model, &snapshot(&["amount", "helper"])).unwrap();
    let nodes = &compiled.wire["dataFlow"]["nodes"];
    let head = nodes["default"]["inputNodes"][0].as_str().unwrap();
    assert_eq!(
        nodes[head]["steps"],
        json!([{"type":"RemoveField","fields":["helper"]}])
    );
    assert_eq!(nodes[head]["fields"].as_array().unwrap().len(), 1);
    assert_eq!(nodes[head]["fields"][0]["name"], "amount");
    check_contract(&model["output"], &compiled.wire).unwrap();
}

fn permutations<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
    if items.is_empty() {
        return vec![vec![]];
    }
    let mut result = vec![];
    for i in 0..items.len() {
        let mut tail = items.to_vec();
        let first = tail.remove(i);
        for mut rest in permutations(&tail) {
            rest.insert(0, first.clone());
            result.push(rest);
        }
    }
    result
}

fn same(a: &str, b: &str) -> bool {
    a.to_uppercase() == b.to_uppercase()
}

fn value(row: &Row, name: &str) -> Value {
    row.iter()
        .find(|(n, _)| same(n, name))
        .unwrap_or_else(|| panic!("missing query column {name:?} in {row:?}"))
        .1
        .clone()
}

fn expression(row: &Row, text: &str) -> Value {
    if let Some(name) = text.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        value(row, &name.replace("]]", "]"))
    } else if text == "NULL" {
        Value::Null
    } else {
        // These ordering fixtures use only references and numeric constants.
        serde_json::from_str(text).unwrap()
    }
}

fn execute(nodes: &Value, key: &str, source: &Row, reshape: &[usize]) -> Row {
    let node = &nodes[key];
    let kind = node["type"].as_str().unwrap();
    if kind == "ModelTable" {
        return source.clone();
    }
    let parent = node["inputNodes"][0].as_str().unwrap();
    let mut row = execute(nodes, parent, source, reshape);
    let fields = node["fields"].as_array().unwrap();
    match kind {
        "Select" => {
            for step in node["steps"].as_array().into_iter().flatten() {
                match step["type"].as_str().unwrap() {
                    "AddField" => {
                        let f = &step["addField"];
                        let name = f["name"].as_str().unwrap();
                        assert!(!row.iter().any(|(n, _)| same(n, name)));
                        let result = expression(&row, f["exp"].as_str().unwrap());
                        row.push((name.into(), result));
                    }
                    "RemoveField" => row.retain(|(name, _)| {
                        !step["fields"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|n| same(name, n.as_str().unwrap()))
                    }),
                    "Refactor" => {
                        let old = step["fields"][0].as_str().unwrap();
                        let new = step["refactor"]["rename"].as_str().unwrap();
                        row.iter_mut().find(|(n, _)| same(n, old)).unwrap().0 = new.into();
                    }
                    other => panic!("unsupported ordering fixture step {other}"),
                }
            }
            row.retain(|(name, _)| {
                fields
                    .iter()
                    .any(|f| same(name, f["name"].as_str().unwrap()))
            });
            row
        }
        "Output" => row
            .into_iter()
            .filter_map(|(name, v)| {
                let matches: Vec<_> = fields
                    .iter()
                    .filter(|f| same(&name, f["inputField"].as_str().unwrap()))
                    .collect();
                assert!(
                    matches.len() <= 1,
                    "aliases need distinct executable operands"
                );
                matches
                    .first()
                    .map(|f| (f["name"].as_str().unwrap().into(), v))
            })
            .collect(),
        "Agg" | "ColToRow" => {
            let result: Row = fields
                .iter()
                .map(|f| {
                    let v = if kind == "ColToRow" {
                        let pivot = &node["colToRowInfo"];
                        if let Some(i) = pivot["headers"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .position(|name| name == &f["name"])
                        {
                            // A single mapping row suffices to test reshape order.
                            let cell = &pivot["valuesArray"][0][i];
                            cell["name"]
                                .as_str()
                                .map_or_else(|| cell.clone(), |name| value(&row, name))
                        } else {
                            value(&row, f["inputField"].as_str().unwrap())
                        }
                    } else if f.get("exp").is_some() {
                        // This oracle has one input row. A local MAX(1)
                        // control participates in reshape order, then must be
                        // removed by an executable step like any other column.
                        assert_eq!(f["exp"], "MAX(1)");
                        assert_eq!(f["isAggFun"], true);
                        assert!(f.get("inputField").is_none());
                        json!(1)
                    } else {
                        let operand = value(&row, f["inputField"].as_str().unwrap());
                        match f["aggType"].as_str() {
                            Some("COUNT") => json!(if operand.is_null() { 0 } else { 1 }),
                            Some("SUM") | None => operand,
                            other => panic!("unsupported aggregate {other:?}"),
                        }
                    };
                    (f["name"].as_str().unwrap().into(), v)
                })
                .collect();
            assert_eq!(result.len(), reshape.len());
            reshape.iter().map(|&i| result[i].clone()).collect()
        }
        other => panic!("unsupported ordering fixture node {other}"),
    }
}

fn assert_order(document: &Value, names: &[&str], expected: &Row, reshape_orders: &[Vec<usize>]) {
    let compiled = compile(document, &snapshot(names)).unwrap();
    check_contract(&document["output"], &compiled.wire).unwrap();
    let source: Row = names
        .iter()
        .enumerate()
        .map(|(i, name)| ((*name).into(), json!((i + 1) * 11)))
        .collect();
    for source in permutations(&source) {
        for order in reshape_orders {
            assert_eq!(
                execute(
                    &compiled.wire["dataFlow"]["nodes"],
                    "default",
                    &source,
                    order
                ),
                *expected,
                "source={source:?}, reshape={order:?}, document={document}"
            );
        }
    }
}

#[test]
fn every_source_permutation_obeys_the_fixed_projection() {
    for order in permutations(&["a", "b", "c"]) {
        let output: Vec<_> = order.iter().map(|s| output(s, s, s)).collect();
        let expected: Row = order
            .iter()
            .map(|s| {
                (
                    (*s).into(),
                    json!(match *s {
                        "a" => 11,
                        "b" => 22,
                        _ => 33,
                    }),
                )
            })
            .collect();
        for steps in [json!([]), json!([{"op":"select","columns":["c","a","b"]}])] {
            assert_order(
                &doc(steps, json!(output)),
                &["a", "b", "c"],
                &expected,
                &[vec![]],
            );
        }
    }
}

#[test]
fn alias_swaps_and_repeated_sources_keep_their_values_and_positions() {
    let d = doc(
        json!([]),
        json!([
            output("b", "a", "p1"),
            output("a", "b", "p0"),
            output("again", "a", "p2")
        ]),
    );
    assert_order(
        &d,
        &["a", "b", "unused"],
        &vec![
            ("b".into(), json!(11)),
            ("a".into(), json!(22)),
            ("again".into(), json!(11)),
        ],
        &[vec![]],
    );
    let d = doc(
        json!([]),
        json!([
            output("qualified", "[s].[a]", "q"),
            output("bracket", "b]x", "b")
        ]),
    );
    assert_order(
        &d,
        &["b]x", "[s].[a]", "unused"],
        &vec![
            ("qualified".into(), json!(22)),
            ("bracket".into(), json!(11)),
        ],
        &[vec![]],
    );
}

#[test]
fn derive_replace_rename_and_logical_select_preserve_executable_order() {
    let steps = json!([
        {"op":"derive","name":"extra","expr":{"literal":99,"dataType":"I"},"isDimension":true},
        {"op":"rename","column":"extra","to":"later"},
        {"op":"derive","name":"a","replace":true,"expr":{"col":"b"},"isDimension":true},
        {"op":"select","columns":["a","later","b"]}
    ]);
    for order in permutations(&["a", "later", "b"]) {
        let output: Vec<_> = order.iter().map(|s| output(s, s, s)).collect();
        let expected = order
            .iter()
            .map(|s| ((*s).into(), json!(if *s == "later" { 99 } else { 22 })))
            .collect();
        assert_order(
            &doc(steps.clone(), json!(output)),
            &["a", "b", "c"],
            &expected,
            &[vec![]],
        );
    }
}

#[test]
fn aggregate_resets_prior_order_evidence() {
    let steps = json!([
        {"op":"derive","name":"extra","expr":{"literal":99,"dataType":"I"},"isDimension":true},
        {"op":"aggregate","groupBy":[],"metrics":[
            {"fn":"SUM","column":"extra","name":"total"},
            {"fn":"COUNT","column":"a","name":"count"}
        ]}
    ]);
    let total = json!({"name":"total","dbfield":"total","dataType":"N","length":19,"decimal":0,"isDimension":false});
    let count = field("count", "count");
    for outputs in [json!([total, count]), json!([count, total])] {
        let expected = outputs
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                let name = f["name"].as_str().unwrap();
                (name.into(), json!(if name == "total" { 99 } else { 1 }))
            })
            .collect();
        assert_order(
            &doc(steps.clone(), outputs),
            &["a", "b", "c"],
            &expected,
            &permutations(&[0, 1, 2]),
        );
    }
}

#[test]
fn unpivot_does_not_reuse_the_order_of_previously_derived_columns() {
    let label =
        json!({"name":"label","dbfield":"lbl","dataType":"C","length":8,"isDimension":true});
    let steps = json!([
        {"op":"derive","name":"extra","expr":{"literal":99,"dataType":"I"},"isDimension":true},
        {"op":"unpivot","keep":["extra","a"],"columns":[label,field("value","val")],
         "rows":[[{"literal":"only","dataType":"C"},{"col":"b"}]],"emptyGroups":"keep"}
    ]);
    let document = doc(
        steps,
        json!([
            label,
            field("extra", "extra"),
            field("value", "val"),
            field("a", "a")
        ]),
    );
    assert_order(
        &document,
        &["a", "b", "c"],
        &vec![
            ("label".into(), json!("only")),
            ("extra".into(), json!(99)),
            ("value".into(), json!(22)),
            ("a".into(), json!(11)),
        ],
        &permutations(&[0, 1, 2, 3]),
    );
}

#[test]
fn the_oracle_detects_metadata_only_reordering() {
    let nodes = json!({
        "s":{"type":"ModelTable"},
        "select":{"type":"Select","inputNodes":["s"],"steps":[],"fields":[{"name":"b"},{"name":"a"}]},
        "default":{"type":"Output","inputNodes":["select"],"fields":[
            {"name":"b","inputField":"b"},{"name":"a","inputField":"a"}
        ]}
    });
    let row = vec![("a".into(), json!(11)), ("b".into(), json!(22))];
    assert_eq!(execute(&nodes, "default", &row, &[]), row);
    assert_ne!(
        execute(&nodes, "default", &row, &[]),
        vec![("b".into(), json!(22)), ("a".into(), json!(11))]
    );
}
