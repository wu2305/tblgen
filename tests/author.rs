use serde_json::{json, Value};
use tblgen::author::{check_contract, compile, resolve, Snapshot, Source};

fn amount() -> Value {
    json!({"name":"金额.a=1","dbfield":"am","dataType":"N","length":14,"decimal":2,"isDimension":false})
}
fn id() -> Value {
    json!({"name":"行","dbfield":"id","dataType":"I","length":10,"decimal":0,"isDimension":true})
}
fn snapshot() -> Snapshot {
    Snapshot {
        sources: [(
            "orders".into(),
            Source {
                reference: "orders.tbl".into(),
                identity: "/P/data/tables/orders.tbl".into(),
                fields: vec![id(), amount()],
            },
        )]
        .into(),
    }
}
fn doc() -> Value {
    json!({"authorVersion":1,"sources":{"orders":"orders.tbl"},"from":"orders",
 "output":[{"name":"总额","source":{"role":"orders","name":"金额.a=1"},"dbfield":"total","dataType":"N","length":18,"decimal":4,"isDimension":false},
 {"name":"行","dbfield":"row_id","dataType":"I","isDimension":true}]})
}

#[test]
fn closed_contract_checks_precision_order_absence_and_extension() {
    let d = doc();
    let mut s = snapshot();
    let first = compile(&d, &s).unwrap();
    assert_eq!(first.wire, compile(&d, &s).unwrap().wire);
    let fields = &first.wire["dataFlow"]["nodes"]["default"]["fields"];
    assert_eq!(fields[0]["inputField"], "金额.a=1");
    assert_eq!(fields[0]["decimal"], 4);
    assert!(fields[1].get("length").is_none());
    assert!(first.wire["dimensions"][0].get("decimal").is_none());
    let old = s.manifest();
    s.sources
        .get_mut("orders")
        .unwrap()
        .fields
        .push(json!({"name":"new","dataType":"I","dbfield":"new","isDimension":true}));
    assert_ne!(
        old["orders"]["schemaMd5"],
        s.manifest()["orders"]["schemaMd5"]
    );
    assert_eq!(
        fields,
        &compile(&d, &s).unwrap().wire["dataFlow"]["nodes"]["default"]["fields"]
    );
    let mut bad = first.wire.clone();
    bad["dataFlow"]["nodes"]["default"]["fields"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    assert_eq!(
        check_contract(&d["output"], &bad).unwrap_err().path,
        "/output/0/name"
    );
    bad = first.wire;
    bad["measures"][0]["decimal"] = json!(2);
    assert_eq!(
        check_contract(&d["output"], &bad).unwrap_err().path,
        "/output/0/decimal"
    );
}

#[test]
fn strict_author_contract_diagnostics() {
    for (key, val, err) in [
        ("source", json!("金额"), "author.field.missing"),
        ("dataType", json!("I"), "author.conversion"),
        ("dbfield", json!("ROW_ID"), "author.duplicate"),
        ("decimal", json!(1), "author.precision"),
        ("length", json!(12), "author.precision"),
        ("isDimension", Value::Null, "author.metadata"),
    ] {
        let mut d = doc();
        d["output"][0][key] = val;
        assert_eq!(compile(&d, &snapshot()).err().unwrap().rule, err, "{key}");
    }
    let mut s = snapshot();
    s.sources.get_mut("orders").unwrap().fields[1]["dataType"] = json!("C");
    assert_eq!(compile(&doc(), &s).err().unwrap().rule, "author.conversion");
    s.sources.get_mut("orders").unwrap().fields[1]["dataType"] = json!("?");
    assert_eq!(compile(&doc(), &s).err().unwrap().rule, "author.type");
    let mut s = snapshot();
    s.sources.get_mut("orders").unwrap().fields.push(id());
    assert_eq!(
        compile(&doc(), &s).err().unwrap().rule,
        "author.field.ambiguous"
    );
}

#[test]
fn resolve_project_snapshot_uses_partitions_folders_and_saved_order() {
    let tmp = std::env::temp_dir().join(format!("tblgen-author-resolve-{}", std::process::id()));
    let tables = tmp.join("P/data/tables");
    std::fs::create_dir_all(&tables).unwrap();
    let file = tables.join("source.tbl");
    std::fs::write(&file,json!({"dimensions":[{"isHierarchy":true,"children":[id(),{"name":"ref"}]}],"measures":[{"name":"金额.a=1","dataType":"N","length":"14","decimal":"2","dbfield":"am"}],
        "fields":[{"name":"金额.a=1"},{"name":"行"}]}).to_string()).unwrap();
    let mut d = doc();
    d["sources"]["orders"] = json!("$DATA:/source.tbl");
    let anchor = tables.join("nested/model.tbl");
    let s = resolve(&d, &anchor).unwrap();
    let fields = &s.sources["orders"].fields;
    assert_eq!(fields[0], amount());
    assert_eq!(fields[1], id());
    std::fs::remove_file(file).unwrap();
    assert!(compile(&d, &s).is_ok());
    assert_eq!(resolve(&d, &anchor).unwrap_err().path, "/sources/orders");
    std::fs::remove_dir_all(tmp).unwrap();
}
