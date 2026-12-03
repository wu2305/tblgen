use serde_json::{json, Value};
use tblgen::author::{compile, Compiled, Snapshot, Source};

fn snapshot() -> Snapshot {
    Snapshot {
        sources: [(
            "orders".into(),
            Source {
                reference: "orders.tbl".into(),
                identity: "/P/data/tables/orders.tbl".into(),
                fields: ["total", "other"]
                    .into_iter()
                    .map(|name| {
                        json!({"name":name,"dbfield":name,"dataType":"N","length":18,"decimal":2,"isDimension":false})
                    })
                    .collect(),
            },
        )]
        .into(),
    }
}

fn doc(kind: &str, steps: Vec<Value>, input: &str) -> Value {
    let mut steps = steps;
    steps.push(
        json!({"op":"aggregate","groupBy":[],"metrics":[{"fn":"SUM","column":input,"name":"sum"}]}),
    );
    json!({
        "authorVersion":1,"sources":{"orders":"orders.tbl"},"from":"orders",
        "contracts":{"metrics":[{"column":"total","kind":kind}]},
        "steps":steps,
        "output":[{"name":"sum","dbfield":"sum_out","dataType":"N","length":38,"decimal":2,"isDimension":false}]
    })
}

fn copy(name: &str, source: &str) -> Value {
    json!({"op":"derive","name":name,"expr":{"col":source},"isDimension":false})
}

fn unpivot(expressions: Vec<Value>) -> Value {
    let rows: Vec<_> = expressions.into_iter().map(|e| json!([e])).collect();
    json!({
        "op":"unpivot","keep":[],
        "columns":[{"name":"value","dbfield":"pivot_value","dataType":"N","length":38,"decimal":2,"isDimension":false}],
        "rows":rows,"emptyGroups":"keep"
    })
}

fn metric_warning(compiled: &Compiled) -> bool {
    compiled
        .diagnostics
        .iter()
        .any(|d| d.rule == "warn.author.metric")
}

fn assert_metric_error(doc: &Value, path: &str, kind: &str) {
    let error = compile(doc, &snapshot())
        .err()
        .expect("SUM must be rejected");
    assert_eq!(error.rule, "author.metric");
    assert_eq!(error.path, path);
    assert!(error.message.contains(kind), "{}", error.message);
}

#[test]
fn copied_nonadditive_values_keep_the_original_sum_restriction() {
    for kind in ["weighted", "ratio", "snapshot", "cumulative"] {
        assert_metric_error(
            &doc(kind, vec![copy("alias", "total")], "alias"),
            "/steps/1/metrics/0",
            kind,
        );
        assert_metric_error(
            &doc(
                kind,
                vec![copy("first", "total"), copy("second", "first")],
                "second",
            ),
            "/steps/2/metrics/0",
            kind,
        );
    }
}

#[test]
fn replacement_then_rename_cannot_erase_the_copied_metric_contract() {
    let mut replace = copy("total", "total");
    replace["replace"] = json!(true);
    let doc = doc(
        "cumulative",
        vec![
            replace,
            json!({"op":"rename","column":"total","to":"renamed"}),
        ],
        "renamed",
    );
    assert_metric_error(&doc, "/steps/2/metrics/0", "cumulative");
}

#[test]
fn additive_copy_chains_remain_justified_and_explain_the_source_declaration() {
    let doc = doc(
        "additive",
        vec![copy("first", "total"), copy("second", "first")],
        "second",
    );
    let compiled = compile(&doc, &snapshot()).unwrap();
    assert!(!metric_warning(&compiled));
    let properties = &compiled.explain["properties"];
    assert_eq!(properties["metrics"].as_object().unwrap().len(), 1);
    assert_eq!(
        properties["metrics"]["source/orders/total"]["kind"],
        "additive"
    );
    for stage in compiled.explain["stages"].as_array().unwrap() {
        if stage["operation"]["op"] == "derive" {
            let id = stage["operation"]["id"].as_str().unwrap();
            assert_eq!(
                properties["metricOrigins"][id]["sourceIds"],
                json!(["source/orders/total"])
            );
            assert_eq!(properties["metricOrigins"][id]["allValuesClassified"], true);
        }
    }
}

#[test]
fn arithmetic_casts_and_opaque_text_do_not_inherit_a_column_contract() {
    let expressions = [
        json!({"op":"add","args":[{"col":"total"},{"literal":0,"dataType":"I"}]}),
        json!({"opaque":"[total]","dataType":"N","length":18,"decimal":2}),
        json!({"cast":{"col":"total"},"dataType":"I","policy":"exact-i32-or-null"}),
    ];
    for kind in ["additive", "cumulative"] {
        for expression in &expressions {
            let mut step = copy("calculation", "total");
            step["expr"] = expression.clone();
            let compiled = compile(&doc(kind, vec![step], "calculation"), &snapshot()).unwrap();
            assert!(metric_warning(&compiled));
            let derived = compiled.explain["stages"][1]["operation"]["id"]
                .as_str()
                .unwrap();
            assert!(compiled.explain["properties"]["metricOrigins"]
                .get(derived)
                .is_none());
        }
    }
}

#[test]
fn counting_a_copied_nonadditive_value_is_still_valid() {
    let mut doc = doc("cumulative", vec![copy("alias", "total")], "alias");
    doc["steps"][1]["metrics"][0]["fn"] = json!("COUNT");
    doc["output"][0] =
        json!({"name":"sum","dbfield":"count_out","dataType":"I","isDimension":false});
    let compiled = compile(&doc, &snapshot()).unwrap();
    assert!(!metric_warning(&compiled));
}

#[test]
fn transparent_unpivot_mappings_preserve_known_sum_restrictions() {
    let direct = doc(
        "cumulative",
        vec![unpivot(vec![json!({"col":"total"})])],
        "value",
    );
    assert_metric_error(&direct, "/steps/1/metrics/0", "cumulative");

    let aliases = doc(
        "cumulative",
        vec![
            copy("alias", "total"),
            unpivot(vec![json!({"col":"total"}), json!({"col":"alias"})]),
        ],
        "value",
    );
    assert_metric_error(&aliases, "/steps/2/metrics/0", "cumulative");

    for first_kind in ["cumulative", "additive"] {
        let mut mixed = doc(
            first_kind,
            vec![unpivot(vec![
                json!({"col":"total"}),
                json!({"col":"other"}),
            ])],
            "value",
        );
        mixed["contracts"]["metrics"]
            .as_array_mut()
            .unwrap()
            .push(json!({"column":"other","kind":"cumulative"}));
        assert_metric_error(&mixed, "/steps/1/metrics/0", "cumulative");
    }
}

#[test]
fn mixed_unpivot_rows_keep_known_restrictions_without_inventing_additivity() {
    let unknowns = [
        json!({"col":"other"}),
        json!({"literal":null,"dataType":"N"}),
        json!({"opaque":"[other]","dataType":"N","length":18,"decimal":2}),
        json!({"op":"add","args":[{"col":"other"},{"literal":0,"dataType":"I"}]}),
    ];
    for unknown in unknowns {
        let steps = vec![unpivot(vec![json!({"col":"total"}), unknown])];
        assert_metric_error(
            &doc("cumulative", steps.clone(), "value"),
            "/steps/1/metrics/0",
            "cumulative",
        );
        let compiled = compile(&doc("additive", steps, "value"), &snapshot()).unwrap();
        assert!(metric_warning(&compiled));
        let stage = compiled.explain["stages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|stage| stage["operation"]["op"] == "unpivot")
            .unwrap();
        let id = stage["columns"][0]["id"].as_str().unwrap();
        assert_eq!(
            compiled.explain["properties"]["metricOrigins"][id]["allValuesClassified"],
            false
        );
    }
}

#[test]
fn fully_classified_additive_unpivot_can_be_copied_and_summed() {
    let mut doc = doc(
        "additive",
        vec![
            unpivot(vec![json!({"col":"total"}), json!({"col":"other"})]),
            copy("alias", "value"),
        ],
        "alias",
    );
    doc["contracts"]["metrics"]
        .as_array_mut()
        .unwrap()
        .push(json!({"column":"other","kind":"additive"}));
    let compiled = compile(&doc, &snapshot()).unwrap();
    assert!(!metric_warning(&compiled));
    let alias = compiled.explain["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["operation"]["op"] == "derive")
        .unwrap();
    let id = alias["operation"]["id"].as_str().unwrap();
    assert_eq!(
        compiled.explain["properties"]["metricOrigins"][id]["sourceIds"],
        json!(["source/orders/other", "source/orders/total"])
    );
}
