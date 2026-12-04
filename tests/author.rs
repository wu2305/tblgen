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
        if key == "dataType" {
            d["output"][0].as_object_mut().unwrap().remove("decimal");
        }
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

#[test]
fn same_model_roles_and_structured_references_bind_distinct_ids() {
    let src = &snapshot().sources["orders"];
    let mut scope = src.scope("buyer");
    scope.0.extend(src.scope("seller").0);
    assert_eq!(
        scope.bind(&json!("行"), "/col").unwrap_err().rule,
        "author.field.ambiguous"
    );
    let a = scope
        .bind(&json!({"role":"buyer","name":"行"}), "/col")
        .unwrap();
    let b = scope
        .bind(&json!({"role":"seller","name":"行"}), "/col")
        .unwrap();
    assert_ne!(a.id, b.id);
    let mut scope = src.scope("r");
    scope.0[1].binding = "中]. = ' \\".into();
    scope.0[1].field["name"] = json!("中]. = ' \\");
    let expr =
        tblgen::author::bind_expr(&scope, &json!({"col":scope.0[1].binding}), "/expr").unwrap();
    assert_eq!(expr.render(), "[中]]. = ' \\]");
    assert_eq!(expr.dependencies(), [scope.0[1].id.clone()]);
}

#[test]
fn renamed_identity_and_computed_birth_are_explained_and_reproducible() {
    let mut d = doc();
    d["steps"] = json!([
      {"op":"rename","column":"行","to":"中.=键"},
      {"op":"rename","column":"中.=键","to":"编号"},
      {"op":"derive","name":"行","isDimension":true,"expr":{"cast":{"col":"金额.a=1"},"dataType":"I","policy":"exact-i32-or-null"}},
      {"op":"derive","name":"行","replace":true,"isDimension":true,"expr":{"col":"行"}}
    ]);
    let first = compile(&d, &snapshot()).unwrap();
    let stages = first.explain["stages"].as_array().unwrap();
    let id = &stages[0]["columns"][0]["id"];
    assert_eq!(id, &stages[2]["columns"][0]["id"]);
    assert_eq!(stages[2]["columns"][0]["binding"], "编号");
    assert_eq!(
        stages[3]["columns"][2]["dependencies"][0],
        stages[0]["columns"][1]["id"]
    );
    assert_ne!(stages[3]["columns"][2]["id"], stages[4]["columns"][2]["id"]);
    assert_eq!(
        stages[4]["columns"][2]["dependencies"][0],
        stages[3]["columns"][2]["id"]
    );
    let again = compile(&d, &snapshot()).unwrap();
    assert_eq!(first.explain, again.explain);
    assert_eq!(first.wire, again.wire);
    d["steps"][1]["column"] = json!("行");
    assert_eq!(
        compile(&d, &snapshot()).err().unwrap().path,
        "/steps/1/column"
    );
    d["steps"][1]["column"] = json!("中.=键");
    d["steps"][1]["to"] = json!("金额.a=1");
    assert_eq!(
        compile(&d, &snapshot()).err().unwrap().rule,
        "author.duplicate"
    );
}

#[test]
fn restricted_ast_and_opaque_diagnostics() {
    let mut d = doc();
    d["steps"] = json!([{"op":"derive","name":"v","isDimension":false,"expr":{"opaque":"FOO([行])","dataType":"N","length":10,"decimal":2}}]);
    let c = compile(&d, &snapshot()).unwrap();
    assert!(
        c.explain["stages"][1]["operation"]["expression"]["analysis"]
            .as_str()
            .unwrap()
            .contains("opaque")
    );
    d["steps"][0]["expr"] = json!({"opaque":"[missing]","dataType":"I"});
    let e = compile(&d, &snapshot()).err().unwrap();
    assert_eq!(e.rule, "err.exp.ref.notfound");
    assert_eq!(e.path, "/steps/0/expr");
    assert!(e.message.contains("spec /nodes/1"));
    for (expr, rule) in [
        (json!({"op":"arbitrary","args":[]}), "author.function"),
        (
            json!({"op":"add","args":[{"literal":"x","dataType":"C"},{"col":"行"}]}),
            "author.type",
        ),
        (json!({"op":"eq","args":[]}), "author.arity"),
        (
            json!({"cast":{"col":"金额.a=1"},"dataType":"I"}),
            "author.cast",
        ),
        (
            json!({"cast":{"literal":"illegal","dataType":"C"},"dataType":"I","policy":"exact-i32-or-null"}),
            "author.cast",
        ),
        (json!({"opaque":"foo()","dataType":"N"}), "author.precision"),
        (json!({"col":"行","op":"mul"}), "author.unknown"),
    ] {
        d["steps"][0]["expr"] = expr;
        assert_eq!(compile(&d, &snapshot()).err().unwrap().rule, rule);
    }
    d["steps"][0]["expr"] =
        json!({"op":"add","args":[{"col":"金额.a=1"},{"literal":1.25,"dataType":"N"}]});
    let c = compile(&d, &snapshot()).unwrap();
    assert_eq!(
        c.explain["stages"][1]["operation"]["expression"]["shape"],
        json!({"dataType":"N","length":15,"decimal":2})
    );
}

#[test]
fn typed_null_reaches_addfield() {
    let mut d = doc();
    d["steps"] = json!([{"op":"derive","name":"待补","expr":{"literal":null,"dataType":"N"},"isDimension":false}]);
    d["output"][0]["source"] = json!("待补");
    let c = compile(&d, &snapshot()).unwrap();
    assert_eq!(
        c.wire["dataFlow"]["nodes"]["s1"]["steps"][0]["addField"]["exp"],
        "NULL"
    );
}

#[test]
fn upstream_dbfield_is_optional_and_targets_are_complete() {
    let mut snap = snapshot();
    for f in &mut snap.sources.get_mut("orders").unwrap().fields {
        f.as_object_mut().unwrap().remove("dbfield");
    }
    let mut d = doc();
    d["output"].as_array_mut().unwrap().pop();
    let c = compile(&d, &snap).unwrap();
    assert_eq!(c.wire["measures"][0]["dbfield"], "total");
    for (k, v) in [("length", json!(-999)), ("decimal", json!(87))] {
        let mut d = doc();
        d["output"][1][k] = v;
        assert!(compile(&d, &snap).is_err(), "{k}");
    }
}

#[test]
fn independent_contract_checker_validates_both_operands() {
    let empty = json!({ "dataFlow":{"nodes":{"default":{"type":"Output","fields":[{}]}}}, "dimensions":[{}] });
    assert!(check_contract(&json!([{}]), &empty).is_err());
    let mut d = doc();
    d["output"].as_array_mut().unwrap().remove(0);
    let mut wire = compile(&d, &snapshot()).unwrap().wire;
    wire["measures"] = json!({});
    assert!(check_contract(&d["output"], &wire).is_err());
    wire["measures"] = json!([]);
    for k in ["/dimensions", "/dataFlow/nodes/default/fields"] {
        let arr = wire.pointer_mut(k).unwrap().as_array_mut().unwrap();
        arr.push(arr[0].clone());
    }
    let arr = d["output"].as_array_mut().unwrap();
    arr.push(arr[0].clone());
    assert!(check_contract(&d["output"], &wire).is_err());
}

#[test]
fn author_cli_detects_reference_relocation_before_writing() {
    let tmp = std::env::temp_dir().join(format!("tblgen-author-anchor-{}", std::process::id()));
    let input = json!({"dimensions":[id()],"measures":[amount()]});
    for dir in ["a", "b"] {
        std::fs::create_dir_all(tmp.join(dir)).unwrap();
        std::fs::write(tmp.join(dir).join("orders.tbl"), input.to_string()).unwrap();
    }
    std::fs::write(tmp.join("author.json"), doc().to_string()).unwrap();
    let run = |target: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_tblgen"))
            .current_dir(&tmp)
            .args([
                "author",
                "gen",
                "author.json",
                "--model-path",
                "a/here.tbl",
                "-o",
                target,
            ])
            .output()
            .unwrap()
    };
    let bad = run("b/actual.tbl");
    assert!(!bad.status.success());
    assert!(!tmp.join("b/actual.tbl").exists());
    assert!(run("a/./actual.tbl").status.success());
    std::fs::remove_dir_all(tmp).unwrap();
}

#[test]
fn opaque_operands_keep_their_own_precedence() {
    let scope = snapshot().sources["orders"].scope("r");
    let expr = json!({"op":"mul","args":[{"opaque":"[行] + 2","dataType":"I"},{"literal":3,"dataType":"N"}]});
    assert_eq!(
        tblgen::author::bind_expr(&scope, &expr, "/e")
            .unwrap()
            .render(),
        "(([行] + 2) * 3)"
    );
    let expr =
        json!({"op":"not","args":[{"opaque":"[行] = 1 OR [行] = 2","dataType":"predicate"}]});
    assert_eq!(
        tblgen::author::bind_expr(&scope, &expr, "/e")
            .unwrap()
            .render(),
        "(NOT ([行] = 1 OR [行] = 2))"
    );
}

#[test]
fn new_ods_integer_zero_length_sentinel_roundtrips() {
    use tblgen::new::{ods_spec, parse_fields, Common};
    let common = Common {
        table: "ss".into(),
        schema: None,
        datasource: None,
        extract: false,
        version: None,
    };
    let fields = parse_fields("id:I", false).unwrap();
    let spec = ods_spec(&common, &fields, "db", None, "src").unwrap();
    let ods = tblgen::generate(&spec).unwrap();
    let f = &ods["dimensions"][0];
    assert_eq!(f["length"], 0);
    let mut s = snapshot();
    s.sources.get_mut("orders").unwrap().fields = vec![f.clone()];
    let mut d = doc();
    d["output"] =
        json!([{"name":"id","dataType":"I","isDimension":true,"dbfield":"ID","length":0}]);
    let result = compile(&d, &s).unwrap();
    assert_eq!(result.wire["dimensions"][0]["length"], 0);
}

#[test]
fn select_exclude_filter_and_aggregate_respect_stage_scopes() {
    let mut d = doc();
    d["steps"] = json!([
        {"op":"select","columns":["金额.a=1","行"]},
        {"op":"filter","expr":{"op":"isNotNull","args":[{"col":"行"}]}},
        {"op":"aggregate","groupBy":["行"],"metrics":[{"fn":"SUM","column":"金额.a=1","name":"和"},{"fn":"COUNT","column":"金额.a=1","name":"非空数"}]}
    ]);
    d["output"][0]["source"] = json!("和");
    let c = compile(&d, &snapshot()).unwrap();
    let nodes = &c.wire["dataFlow"]["nodes"];
    assert_eq!(nodes["s1"]["fields"][0]["name"], "金额.a=1");
    assert_eq!(nodes["s2"]["steps"][0]["filter"], "([行] IS NOT NULL)");
    assert_eq!(nodes["s4"]["groupFields"], json!(["行"]));
    assert_eq!(nodes["s4"]["fields"][2]["aggType"], "COUNT");
    assert_eq!(nodes["s4"]["fields"][2]["inputField"], "author_s3_operand1");
    assert_eq!(nodes["s3"]["steps"][1]["addField"]["exp"], "[金额.a=1]");
    assert_ne!(
        nodes["s4"]["fields"][1]["inputField"],
        nodes["s4"]["fields"][2]["inputField"]
    );
    for (changed, rule) in [
        (
            json!({"op":"exclude","columns":["行"]}),
            "author.field.missing",
        ),
        (
            json!({"op":"select","columns":["行","行"]}),
            "author.duplicate",
        ),
        (json!({"op":"filter","expr":{"col":"行"}}), "author.type"),
        (
            json!({"op":"exclude","columns":["行","金额.a=1"]}),
            "author.empty",
        ),
    ] {
        let mut bad = d.clone();
        bad["steps"][0] = changed;
        assert_eq!(compile(&bad, &snapshot()).err().unwrap().rule, rule);
    }
    d["steps"][2]["metrics"][0]["fn"] = json!("AVG");
    assert_eq!(
        compile(&d, &snapshot()).err().unwrap().rule,
        "author.aggregate"
    );
    d["steps"][2]["metrics"][0]["fn"] = json!("SUM");
    d["output"][0]["source"] = json!("金额.a=1");
    assert_eq!(
        compile(&d, &snapshot()).err().unwrap().rule,
        "author.field.missing"
    );
    d["output"][0]["source"] = json!("和");
    d["steps"][2]["groupBy"] = json!([]);
    assert_eq!(
        compile(&d, &snapshot()).err().unwrap().path,
        "/output/1/name"
    );
    d["output"].as_array_mut().unwrap().pop();
    assert_eq!(
        compile(&d, &snapshot()).unwrap().wire["dataFlow"]["nodes"]["s4"]["groupFields"],
        json!(["AUTHOR_S3_GLOBAL"])
    );
}

#[test]
fn aggregate_preserves_designer_intent_for_character_count_and_integer_sum() {
    let mut sources = snapshot();
    sources.sources.get_mut("orders").unwrap().fields = vec![
        json!({"name":"groupKey","dbfield":"g","dataType":"C","length":16,"isDimension":true}),
        json!({"name":"textKey","dbfield":"k","dataType":"C","length":32,"isDimension":true}),
        json!({"name":"units","dbfield":"u","dataType":"I","length":10,"decimal":0,"isDimension":false}),
    ];
    let document = json!({"authorVersion":1,"sources":{"orders":"orders.tbl"},"from":"orders",
    "steps":[{"op":"aggregate","groupBy":["groupKey"],"metrics":[
        {"fn":"COUNT","column":"textKey","name":"CountKeys","dbfield":"count_keys"},
        {"fn":"SUM","column":"units","name":"SumUnits","dbfield":"sum_units"}
    ]}],
    "output":[
        {"name":"groupKey","dbfield":"g","dataType":"C","length":16,"isDimension":true},
        {"name":"CountKeys","dbfield":"count_keys","dataType":"I","length":19,"decimal":0,"isDimension":false},
        {"name":"SumUnits","dbfield":"sum_units","dataType":"N","length":19,"decimal":0,"isDimension":false}
    ]});
    let compiled = compile(&document, &sources).unwrap();
    let predecessor = &compiled.wire["dataFlow"]["nodes"]["s1"];
    assert_eq!(predecessor["steps"][2]["type"], "RemoveField");
    assert_eq!(
        predecessor["steps"][2]["fields"],
        json!(["textKey", "units"])
    );
    assert_eq!(
        predecessor["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["groupKey", "author_s1_operand0", "author_s1_operand1"]
    );
    let aggregate = &compiled.wire["dataFlow"]["nodes"]["s2"];
    assert_eq!(aggregate["groupFields"], json!(["GROUPKEY"]));
    assert_eq!(aggregate["fields"][0]["name"], "groupKey");
    for (index, name, function, data_type) in
        [(1, "CountKeys", "COUNT", "I"), (2, "SumUnits", "SUM", "N")]
    {
        let intent = json!({"name":name,"aggType":function,"hidden":false,
            "dataType":data_type,"length":19,"decimal":0,"isDimension":false});
        assert_eq!(aggregate["fields"][index]["modifiedInfo"], intent);
        assert_eq!(aggregate["measures"][index - 1]["modifiedInfo"], intent);
        assert_eq!(aggregate["fields"][index]["hidden"], false);
        // Output owns its public contract, without reusing Agg's local
        // function edit or the private output-copy name.
        let output_intent = json!({"name":name,"hidden":false,
            "dataType":data_type,"length":19,"decimal":0,"isDimension":false});
        assert_eq!(
            compiled.wire["measures"][index - 1]["modifiedInfo"],
            output_intent
        );
        assert_eq!(
            compiled.wire["dataFlow"]["nodes"]["default"]["fields"][index]["modifiedInfo"],
            output_intent
        );
    }
}

#[test]
fn opaque_line_comments_end_before_generated_delimiters() {
    let mut d = doc();
    let raw = json!({"opaque":"[行] + 2 // add two", "dataType":"I"});
    d["steps"] = json!([
        {"op":"derive","name":"single","isDimension":false,"expr":raw},
        {"op":"derive","name":"nested","isDimension":false,"expr":{"op":"mul","args":[raw,{"literal":3,"dataType":"N"}]}},
        {"op":"filter","expr":{"op":"not","args":[{"opaque":"[行] = 1 OR [行] = 2 // allowed","dataType":"predicate"}]}}
    ]);
    let c = compile(&d, &snapshot()).unwrap();
    let nodes = &c.wire["dataFlow"]["nodes"];
    assert_eq!(
        nodes["s1"]["steps"][0]["addField"]["exp"],
        "([行] + 2 // add two\n)"
    );
    assert_eq!(
        nodes["s2"]["steps"][0]["addField"]["exp"],
        "(([行] + 2 // add two\n) * 3)"
    );
    assert_eq!(
        nodes["s3"]["steps"][0]["filter"],
        "(NOT ([行] = 1 OR [行] = 2 // allowed\n))"
    );
}

#[test]
fn row_predicate_has_one_execution_operand_even_when_dependencies_are_unknown() {
    let mut d = doc();
    d["steps"] = json!([
        {"op":"filter","expr":{"opaque":"RAND() > 0.5","dataType":"predicate"}},
        {"op":"filter","expr":{"op":"lt","args":[{"col":"行"},{"col":"金额.a=1"}]}}
    ]);
    let c = compile(&d, &snapshot()).unwrap();
    for node in ["s1", "s2"] {
        assert_eq!(
            c.wire["dataFlow"]["nodes"][node]["steps"][0]["fields"],
            json!(["行"])
        );
    }
    assert_eq!(
        c.explain["stages"][2]["operation"]["expr"]["dependencies"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn output_order_copies_preserve_source_shapes_aliases_and_physical_contract() {
    let mut s = snapshot();
    let date = json!({"name":"when","dbfield":"dt","dataType":"D","isDimension":true,"length":-1});
    let frac = json!({"name":"fraction","dbfield":"f","dataType":"N","length":2,"decimal":2,"isDimension":false});
    s.sources.get_mut("orders").unwrap().fields = vec![
        date.clone(),
        frac.clone(),
        json!({"name":"spare","dataType":"I","dbfield":"AUTHOR_S1_OUT_1","isDimension":true}),
    ];
    let mut d = doc();
    d["output"] = json!([
        {"name":"when","source":"fraction","dataType":"N","dbfield":"amount","length":2,"decimal":2,"isDimension":false},
        {"name":"day","source":"when","dataType":"D","dbfield":"day_out","length":10,"isDimension":true},
        {"name":"other","source":"fraction","dataType":"N","dbfield":"frac_again","length":4,"decimal":3,"isDimension":false}
    ]);
    let c = compile(&d, &s).unwrap();
    let fields = &c.wire["dataFlow"]["nodes"]["default"]["fields"];
    let prep = &c.wire["dataFlow"]["nodes"]["s1"]["steps"];
    assert_eq!(prep[0]["addField"]["exp"], "[when]");
    assert_eq!(prep[0]["addField"]["length"], -1);
    assert_eq!(prep[0]["addField"]["name"], "author_s1_out_1_");
    assert_eq!(prep[1]["addField"]["exp"], "[fraction]");
    assert_eq!(prep[1]["addField"]["length"], 2);
    assert_eq!(prep[1]["addField"]["decimal"], 2);
    for (i, id) in [
        "source/orders/fraction",
        "source/orders/when",
        "source/orders/fraction",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(c.explain["output"][i]["columnId"], *id);
        assert_eq!(fields[i]["dbfield"], d["output"][i]["dbfield"]);
    }
    assert_eq!(fields[0]["originalField"], "fraction");
    assert!(fields[1].get("originalField").is_none());
    check_contract(&d["output"], &c.wire).unwrap();
}

#[test]
fn known_appended_output_order_avoids_a_projection_even_after_logical_select() {
    let mut d = doc();
    d["steps"] = json!([
        {"op":"derive","name":"extra","expr":{"literal":1,"dataType":"I"},"isDimension":true},
        {"op":"select","columns":["extra","行"]}
    ]);
    d["output"] = json!([
        {"name":"行","dbfield":"id","dataType":"I","isDimension":true},
        {"name":"extra","dbfield":"v","dataType":"I","isDimension":true}
    ]);
    let c = compile(&d, &snapshot()).unwrap();
    assert_eq!(c.spec["nodes"].as_array().unwrap().len(), 4);
    d["output"].as_array_mut().unwrap().swap(0, 1);
    let reversed = compile(&d, &snapshot()).unwrap();
    let extra = &reversed.spec["nodes"][3];
    assert_eq!(extra["steps"][0]["addField"]["exp"], "[行]");
    assert_eq!(extra["steps"][1]["fields"], json!(["行"]));
    // Two output aliases may read the same identity; the engine must receive
    // distinct operands even if a later alias happens to be the input name.
    d["steps"] = json!([]);
    d["output"][0] =
        json!({"name":"first","source":"行","dbfield":"v","dataType":"I","isDimension":true});
    let aliases = compile(&d, &snapshot()).unwrap();
    let fields = &aliases.wire["dataFlow"]["nodes"]["default"]["fields"];
    assert_ne!(fields[0]["inputField"], fields[1]["inputField"]);
    assert_eq!(
        aliases.explain["output"][0]["columnId"],
        aliases.explain["output"][1]["columnId"]
    );
}
