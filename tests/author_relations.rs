use serde_json::{json, Value};
use tblgen::author::{compile, Snapshot, Source};
fn fixture() -> (Value, Snapshot) {
    let mut doc: Value =
        serde_json::from_str(include_str!("../examples/trading.author.json")).unwrap();
    doc["catalog"] =
        serde_json::from_str(include_str!("../examples/trading.relations.json")).unwrap();
    let mut sources = std::collections::BTreeMap::new();
    for (role, names) in [
        ("trades", &["id", "buyer_id", "seller_id", "revision"][..]),
        ("accounts", &["id", "revision", "name", "region_id"][..]),
        ("regions", &["id", "name"][..]),
    ] {
        let fields=names.iter().map(|&name|{
            let mut f=json!({"name":name,"dbfield":name.to_uppercase(),"dataType":"I","isDimension":true});
            if name=="name"{f["dataType"]=json!("C");f["length"]=json!(40)}
            f
        }).collect();
        sources.insert(
            role.into(),
            Source {
                reference: format!("{role}.tbl"),
                identity: format!("/test/{role}.tbl"),
                fields,
            },
        );
    }
    (doc, Snapshot { sources })
}
fn fail(doc: &Value, s: &Snapshot, rule: &str, path: &str) {
    let d = compile(doc, s).err().expect("invalid relation compiled");
    assert_eq!(d.rule, rule, "{d:?}");
    assert_eq!(d.path, path, "{d:?}");
}

#[test]
fn left_join_preserves_conditional_grain_and_only_nullable_aggregates_warn() {
    let (mut doc, snapshot) = fixture();
    let trade_id = json!({"role":"trades","name":"id"});
    let buyer_id = json!({"role":"buyer","name":"id"});
    doc["steps"] = json!([{"op":"relate","path":["buyer"]}]);
    doc["output"] = json!([doc["output"][0]]);
    doc["contracts"] = json!({
        "sourceGrain":{"columns":["id"],"evidence":{"kind":"declared"}},
        "targetGrain":["trade"]
    });
    let joined = compile(&doc, &snapshot).unwrap();
    let key = &joined.explain["properties"]["outputGrain"];
    assert_eq!(key["keyIds"], json!(["source/trades/id"]));
    assert_eq!(key["evidence"][1]["verified"], false);

    doc["steps"].as_array_mut().unwrap().push(json!({
        "op":"aggregate","groupBy":[trade_id],"metrics":[
            {"fn":"SUM","column":buyer_id,"name":"sum_ids"},
            {"fn":"COUNT","column":buyer_id,"name":"matched"}
        ]
    }));
    doc["output"] = json!([
        doc["output"][0],
        {"name":"sum_ids","dbfield":"s","dataType":"N","length":19,"decimal":0,"isDimension":false},
        {"name":"matched","dbfield":"c","dataType":"I","isDimension":false}
    ]);
    doc["contracts"]["targetGrain"] = json!(["trade", "sum_ids", "matched"]);
    let aggregated = compile(&doc, &snapshot).unwrap();
    let nullable: Vec<_> = aggregated
        .diagnostics
        .iter()
        .filter(|d| d.rule == "warn.author.nullableKey")
        .map(|d| d.path.as_str())
        .collect();
    assert_eq!(nullable, ["/contracts/targetGrain/1"]);
}
#[test]
fn repeated_prefix_roles_composite_keys_and_lineage() {
    let (d, s) = fixture();
    let c = compile(&d, &s).unwrap();
    let stages = c.explain["stages"].as_array().unwrap();
    let joins: Vec<_> = stages
        .iter()
        .map(|e| &e["operation"])
        .filter(|e| e["op"] == "relate")
        .collect();
    assert_eq!(joins.len(), 3);
    assert_eq!(joins[0]["role"], "buyer");
    assert_eq!(joins[1]["role"], "seller");
    assert_eq!(joins[2]["role"], "buyer.region");
    assert_eq!(joins[2]["keys"][0]["leftId"], "source/buyer/region_id");
    assert_eq!(joins[1]["keys"][1]["rightId"], "source/seller/revision");
    assert_eq!(joins[0]["expectedCardinality"], "many-to-one");
    assert_eq!(joins[0]["cardinalityStatus"], "unverified");
    assert_eq!(c.explain["output"][2]["columnId"], "source/seller/name");
    assert_eq!(
        c.wire["dataFlow"]["nodes"]["s2"]["joinConditions"][0]["clauses"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        c.wire["dataFlow"]["nodes"]["s4"]["joinConditions"][0]["leftTable"],
        "s2"
    );
    assert_eq!(
        stages
            .iter()
            .filter(|e| e["operation"]["op"] == "reuseRelation")
            .count(),
        1
    );
}
#[test]
fn relationship_errors_locate_declaration_and_invocation() {
    let (mut d, s) = fixture();
    d["steps"][0]["path"] = json!(["unknown"]);
    fail(&d, &s, "author.relation.missing", "/steps/0/path/0");
    let (mut d, s) = fixture();
    let rel = d["catalog"]["relations"][0].clone();
    d["catalog"]["relations"].as_array_mut().unwrap().push(rel);
    fail(&d, &s, "author.relation.ambiguous", "/catalog/relations/3");
    let (mut d, s) = fixture();
    d["catalog"]["relations"][0]["keys"][1]["right"] = json!("missing");
    fail(
        &d,
        &s,
        "author.field.missing",
        "/catalog/relations/0/keys/1/right",
    );
    let err = compile(&d, &s).err().unwrap();
    assert!(err.message.contains("trades/buyer at /steps/0/path/0"));
    d["catalog"]["relations"][0]["keys"][1]["right"] = json!("name");
    fail(
        &d,
        &s,
        "author.relation.type",
        "/catalog/relations/0/keys/1",
    );
    let (mut d, s) = fixture();
    d["catalog"]["relations"][0]["to"] = json!("unknown");
    fail(&d, &s, "author.relation.target", "/steps/0/path/0");
    let (mut d, s) = fixture();
    d["output"][3]["source"] = json!("name");
    fail(&d, &s, "author.field.ambiguous", "/output/3/source");
    d["output"][3]["name"] = d["output"][2]["name"].clone();
    fail(&d, &s, "author.duplicate", "/output/3/name");
    let (mut d, s) = fixture();
    d["catalog"]["relations"][0]["to"] = json!("trades");
    d["steps"][0]["path"] = json!(["buyer", "buyer"]);
    fail(&d, &s, "author.relation.cycle", "/steps/0/path/1");
    let (mut d, s) = fixture();
    d["steps"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({"op":"exclude","columns":["buyer_id"]}));
    fail(
        &d,
        &s,
        "author.field.missing",
        "/catalog/relations/0/keys/0/left",
    );
    d["steps"][0] = json!({"op":"rename","column":"buyer_id","to":"renamed"});
    assert_eq!(
        compile(&d, &s).unwrap().wire["dataFlow"]["nodes"]["s3"]["joinConditions"][0]["clauses"][0]
            ["leftExp"],
        "[s1].[renamed]"
    );
}
#[test]
fn separate_on_conditions_require_distinct_instances() {
    let (mut d, s) = fixture();
    let cond = json!({"op":"eq","args":[{"col":{"role":"right","name":"revision"}},{"literal":1,"dataType":"I"}]});
    d["steps"]
        .as_array_mut()
        .unwrap()
        .push(json!({"op":"relate","path":["buyer"],"on":cond}));
    fail(&d, &s, "author.relation.conflict", "/steps/3/path/0");
    d["steps"][3]["as"] = json!("chosen");
    d["output"][1]["source"]["role"] = json!("chosen");
    let c = compile(&d, &s).unwrap();
    assert_eq!(
        c.wire["dataFlow"]["nodes"]["s8"]["joinConditions"][0]["clauses"][2]["exp"],
        "([s7].[revision] = 1)"
    );
    assert_eq!(c.explain["output"][1]["columnId"], "source/chosen/name");
    d["catalog"]["relations"][0]["on"] = json!({"literal":2,"dataType":"I"});
    fail(&d, &s, "author.relation.on", "/catalog/relations/0/on");
}

#[test]
fn catalog_is_frozen_before_compile_and_reusable() {
    use tblgen::author::{compile_with_catalog, resolve_catalog};
    let (mut d, s) = fixture();
    let p = std::env::temp_dir().join(format!("tblgen-catalog-{}", std::process::id()));
    std::fs::create_dir_all(&p).unwrap();
    let file = p.join("catalog.json");
    std::fs::write(&file, d["catalog"].to_string()).unwrap();
    d["catalog"] = json!("catalog.json");
    let catalog = resolve_catalog(&d, &p.join("first.json")).unwrap();
    std::fs::remove_dir_all(p).unwrap();
    assert_eq!(
        compile(&d, &s).err().unwrap().rule,
        "author.catalog.resolve"
    );
    let a = compile_with_catalog(&d, &s, &catalog).unwrap();
    assert_eq!(a.explain["catalog"]["reference"], "catalog.json");
    let again = compile_with_catalog(&d, &s, &catalog).unwrap();
    assert_eq!(
        (a.spec, a.wire, a.explain),
        (again.spec, again.wire, again.explain)
    );
    d["output"].as_array_mut().unwrap().truncate(1);
    assert_eq!(
        compile_with_catalog(&d, &s, &catalog).unwrap().wire["dimensions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    d["catalog"] = json!("other.json");
    assert_eq!(
        compile_with_catalog(&d, &s, &catalog).err().unwrap().path,
        "/catalog"
    );
}
#[test]
fn qualified_collision_and_nested_alias_do_not_rebind() {
    let (mut d, s) = fixture();
    d["steps"][0]["as"] = json!("selected");
    d["steps"][2]["path"][0] = json!("selected");
    d["output"][1]["source"]["role"] = json!("selected");
    d["output"][3]["source"]["role"] = json!("selected.region");
    let c = compile(&d, &s).unwrap();
    assert_eq!(
        c.explain["output"][3]["columnId"],
        "source/selected.region/name"
    );
    d["steps"].as_array_mut().unwrap().push(json!({"op":"derive","replace":true,"name":"name","isDimension":true,"expr":{"literal":"one","dataType":"C"}}));
    fail(&d, &s, "author.field.ambiguous", "/steps/3/name");
}

#[test]
fn qualified_looking_literals_retain_distinct_source_identity() {
    let (mut d, mut s) = fixture();
    for role in ["trades", "accounts"] {
        for (i, name) in ["[q].[m]", "[s0].[id]", "[s1].[id]"].iter().enumerate() {
            let db = format!("literal_{i}");
            s.sources
                .get_mut(role)
                .unwrap()
                .fields
                .push(json!({"name":name,"dbfield":db,"dataType":"I","isDimension":true}));
            if role == "trades" {
                d["output"].as_array_mut().unwrap().push(json!({"name":name,"source":{"role":"trades","name":name},"dbfield":db,"dataType":"I","isDimension":true}));
            }
        }
    }
    let c = compile(&d, &s).unwrap();
    let nodes = &c.wire["dataFlow"]["nodes"];
    for (i, name) in ["[q].[m]", "[s0].[id]", "[s1].[id]"].iter().enumerate() {
        let out = &nodes["default"]["fields"][i + 4];
        // The original Join projection still carries the root; an ordered
        // AddField copy has a direct expression and no fabricated root.
        assert!(out.get("originalField").is_none());
        let copies = c.explain["stages"].as_array().unwrap().last().unwrap()["operation"]["copies"]
            .as_array()
            .unwrap();
        let copy = copies
            .iter()
            .find(|cp| cp["wireField"] == out["inputField"])
            .unwrap();
        assert_eq!(copy["columnId"], c.explain["output"][i + 4]["columnId"]);
        assert_eq!(copy["columnId"], format!("source/trades/{name}"));
        assert_ne!(out["inputField"], "id");
        assert_ne!(out["inputField"], *name);
        assert_eq!(nodes["s1"]["steps"][i]["fields"], json!([name]));
        let projected = nodes["s4"]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["dbfield"] == format!("literal_{i}"))
            .unwrap();
        assert_eq!(projected["inputNode"], "s1");
        assert_eq!(projected["originalField"], *name);
        assert_eq!(projected["originalNode"], "s0");
        assert_eq!(projected["name"], copy["sourceField"]);
    }
}

#[test]
fn reuse_checks_original_key_and_predicate_identities() {
    let (mut d, s) = fixture();
    d["steps"] = json!([{"op":"relate","path":["buyer"]},{"op":"derive","name":"buyer_id","replace":true,"isDimension":true,"expr":{"literal":8,"dataType":"I"}},{"op":"relate","path":["buyer"]}]);
    d["output"].as_array_mut().unwrap().truncate(2);
    fail(
        &d,
        &s,
        "author.field.missing",
        "/catalog/relations/0/keys/0/left",
    );
    d["steps"][1] = json!({"op":"exclude","columns":["buyer_id"]});
    fail(
        &d,
        &s,
        "author.field.missing",
        "/catalog/relations/0/keys/0/left",
    );
    d["steps"][1] = json!({"op":"aggregate","groupBy":[{"role":"buyer","name":"name"}],"metrics":[{"fn":"COUNT","column":"buyer_id","name":"count"}]});
    fail(
        &d,
        &s,
        "author.field.missing",
        "/catalog/relations/0/keys/0/left",
    );
    d["steps"][1] = json!({"op":"rename","column":"buyer_id","to":"buyer_key"});
    compile(&d, &s).unwrap();
    d["catalog"]["relations"][0]["on"] =
        json!({"op":"isNotNull","args":[{"col":{"role":"right","name":"region_id"}}]});
    d["steps"][1] = json!({"op":"exclude","columns":[{"role":"buyer","name":"region_id"}]});
    fail(&d, &s, "author.field.missing", "/catalog/relations/0/on");
}
