use serde_json::{json, Value};
use tblgen::author::{compile, Snapshot, Source};

fn example() -> (Value, Snapshot) {
    let input = json!({"name":"reading","dbfield":"v","dataType":"N","isDimension":false,"length":12,"decimal":2});
    let key = json!({"name":"station","dbfield":"station","dataType":"I","isDimension":true});
    let category =
        json!({"name":"sensor","dbfield":"sensor","dataType":"C","length":8,"isDimension":true});
    let value = json!({"name":"count","dbfield":"cnt","dataType":"I","isDimension":false});
    let pivot = json!({"op":"unpivot","keep":["station"],"columns":[category,value],"emptyGroups":"keep",
        "rows":[[{"literal":"A","dataType":"C"},{"cast":{"col":"reading"},"dataType":"I","policy":"exact-i32-or-null"}],
                [{"literal":"B","dataType":"C"},{"literal":0,"dataType":"I"}],
                [{"literal":"C","dataType":"C"},{"literal":null,"dataType":"I"}]]});
    let doc = json!({"authorVersion":1,"from":"site","sources":{"site":"site.tbl"},
        "steps":[pivot],"output":[key,category,value]});
    let snap = Snapshot {
        sources: [(
            "site".into(),
            Source {
                reference: "site.tbl".into(),
                identity: "/site.tbl".into(),
                fields: vec![key, input],
            },
        )]
        .into(),
    };
    (doc, snap)
}

#[test]
fn explicit_cells_and_empty_groups() {
    let (mut doc, snap) = example();
    let c = compile(&doc, &snap).unwrap();
    let nodes = c.spec["nodes"].as_array().unwrap();
    let pivot = nodes.iter().find(|n| n["type"] == "ColToRow").unwrap();
    let rows = &pivot["config"]["colToRowInfo"]["valuesArray"];
    assert_eq!(rows[0][0], "A");
    assert_eq!(rows[2][1], Value::Null);
    let prepare = &nodes[1]["steps"];
    assert!(prepare[0]["addField"]["exp"]
        .as_str()
        .unwrap()
        .contains("TOINT([reading])"));
    assert_eq!(prepare[1]["addField"]["exp"], "0");
    doc["steps"][0]["emptyGroups"] = json!({"dropWhenAllNull":["count"]});
    let filtered = compile(&doc, &snap).unwrap();
    assert_eq!(
        filtered.spec["nodes"][3]["steps"][0]["filter"],
        "[count] IS NOT NULL"
    );
}

#[test]
fn invalid_mappings_have_author_paths() {
    for (pointer, value, expected) in [
        ("/rows/0/1", json!({"col":"missing"}), "/rows/0/1/col"),
        ("/rows/0/1", json!({"col":"reading"}), "/rows/0/1"),
        ("/rows/0", json!([]), "/rows/0"),
        ("/columns/1/name", json!("Station"), "/columns/1"),
        (
            "/emptyGroups",
            json!({"dropWhenAllNull":["station"]}),
            "/emptyGroups",
        ),
    ] {
        let (mut doc, snap) = example();
        *doc["steps"][0].pointer_mut(pointer).unwrap() = value;
        let err = compile(&doc, &snap).err().unwrap();
        assert_eq!(err.path, format!("/steps/0{expected}"));
    }
}

#[test]
fn pivot_collision_and_fraction_only_decimal_preserve_contract_and_origin() {
    let (mut doc, snap) = example();
    let output = json!({"name":"reading","dbfield":"result","dataType":"N","length":2,"decimal":2,"isDimension":false});
    doc["output"][2] = output.clone();
    let pivot = &mut doc["steps"][0];
    pivot["columns"][1] = output;
    for (row, v) in [json!(0), Value::Null, json!(0.25)].into_iter().enumerate() {
        pivot["rows"][row][1] = json!({"literal":v,"dataType":"N"});
    }
    let c = compile(&doc, &snap).unwrap();
    let field = &c.wire["dataFlow"]["nodes"]["default"]["fields"][2];
    assert_eq!(field["length"], 2);
    assert_ne!(field["originalField"], "reading");
    doc["steps"][0]["rows"][0][1]["literal"] = json!(1);
    assert_eq!(
        compile(&doc, &snap).err().unwrap().path,
        "/steps/0/rows/0/1"
    );
}

#[test]
fn pivot_grain_requires_distinct_literal_labels_and_a_visible_key() {
    let (mut doc, snap) = example();
    doc["contracts"] = json!({"sourceGrain":{"columns":["station"],"evidence":{"kind":"dataCheck","scope":"batch 2","reference":"unique station check","result":"unique"}},"targetGrain":["station","sensor"]});
    let compiled = compile(&doc, &snap).unwrap();
    let grain = &compiled.explain["properties"]["outputGrain"];
    assert_eq!(grain["keyIds"].as_array().unwrap().len(), 2);
    assert_eq!(grain["evidence"][0]["scope"], "batch 2");
    doc["steps"][0]["rows"][1][0]["literal"] = json!("A");
    let compiled = compile(&doc, &snap).unwrap();
    assert!(compiled.explain["properties"]["outputGrain"]["keyIds"].is_null());
    assert!(compiled
        .diagnostics
        .iter()
        .any(|d| d.rule == "warn.author.grain"));
}

fn decimal_mapping(token: &str, precision: i64, scale: i64) -> (Value, Snapshot) {
    let (mut doc, snapshot) = example();
    let value: Value = serde_json::from_str(token).unwrap();
    let output = json!({"name":"n","dbfield":"n","dataType":"N",
        "length":precision,"decimal":scale,"isDimension":false});
    doc["output"] = json!([output]);
    doc["steps"] = json!([{"op":"unpivot","keep":[],"columns":[output],
        "rows":[[{"literal":value,"dataType":"N"}]],"emptyGroups":"keep"}]);
    (doc, snapshot)
}

#[test]
fn exact_nonzero_decimals_cannot_bypass_unpivot_precision_checks() {
    // 10^-324 underflows in f64; 5 * 10^-324 does not. Both exceed N(1,0).
    let underflow = format!("0.{}1", "0".repeat(323));
    let neighbor = format!("0.{}5", "0".repeat(323));
    for token in [&underflow, &neighbor] {
        let (doc, snapshot) = decimal_mapping(token, 324, 324);
        if let Err(err) = compile(&doc, &snapshot) {
            panic!("rejected lossless decimal {token}: {err:?}");
        }
    }
    for token in [
        underflow.clone(),
        format!("-{underflow}"),
        neighbor.clone(),
        format!("-{neighbor}"),
        "0.001".into(),
        "1.0".into(),
    ] {
        let (doc, snapshot) = decimal_mapping(&token, 1, 0);
        let err = compile(&doc, &snapshot)
            .err()
            .unwrap_or_else(|| panic!("accepted nonzero decimal {token} as N(1,0)"));
        assert_eq!(err.rule, "author.precision", "{token}: {err:?}");
        assert_eq!(err.path, "/steps/0/rows/0/0", "{token}: {err:?}");
    }
}

#[test]
fn exact_zero_and_null_keep_the_unpivot_numeric_exception() {
    let long_zero = format!("0.{}", "0".repeat(324));
    for (precision, scale) in [(1, 0), (2, 2)] {
        for token in ["0", "-0", "0.0", "-0.0", "null", &long_zero] {
            let (doc, snapshot) = decimal_mapping(token, precision, scale);
            if let Err(err) = compile(&doc, &snapshot) {
                panic!("rejected {token} as N({precision},{scale}): {err:?}");
            }
        }
    }
}
