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
