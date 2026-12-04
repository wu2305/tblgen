//! Designer-save compatibility without snapshot overlays or trusted stale lineage.

use serde_json::{json, Value};
use tblgen::{decompile_with_diagnostics, generate, validate_spec};

fn generated(spec: &Value) {
    assert!(spec.get("nodes").is_some(), "expected typed graph: {spec}");
    assert!(spec["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .all(|n| n.get("rawNode").is_none()));
}

fn node_mut<'a>(spec: &'a mut Value, key: &str) -> &'a mut Value {
    spec["nodes"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|n| n["key"] == key)
        .unwrap()
}

fn field<'a>(wire: &'a Value, node: &str, name: &str) -> &'a Value {
    wire["dataFlow"]["nodes"][node]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .unwrap()
}

fn normalize(mut wire: Value) -> Value {
    for node in wire["dataFlow"]["nodes"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        node.as_object_mut().unwrap().remove("lastModifyTime");
    }
    wire
}

fn omit_metadata(value: &mut Value, arrays: &[&str], keys: &[&str]) {
    for array in arrays {
        if let Some(fields) = value.get_mut(*array).and_then(Value::as_array_mut) {
            for field in fields {
                for key in keys {
                    field.as_object_mut().unwrap().remove(*key);
                }
            }
        }
    }
}

fn script_spec() -> Value {
    json!({"format":1,"properties":{"extractDataEnabled":false},"nodes":[
        {"key":"src","type":"Script","alias":"script","config":{"scriptName":"demo.action.ts"},"fields":[
            {"name":"group","inputField":"group","dbfield":"GROUP_CODE","dataType":"C","isDimension":true,"length":12},
            {"name":"amount","inputField":"amount","dbfield":"AMOUNT","dataType":"N","isDimension":false,"length":18,"decimal":2}
        ]},
        {"key":"out","type":"Output","inputs":["src"]}
    ]})
}

#[test]
fn omitted_passthrough_aggregate_metadata_roundtrips_and_tracks_new_derivations() {
    let mut input = script_spec();
    node_mut(&mut input, "src")["fields"][1]["aggType"] = json!("SUM");
    input["nodes"]
        .as_array_mut()
        .unwrap()
        .insert(1, json!({"key":"pass","type":"Select","inputs":["src"]}));
    node_mut(&mut input, "out")["inputs"] = json!(["pass"]);
    let mut old_wire = generate(&input).unwrap();
    for key in ["pass", "default"] {
        omit_metadata(
            &mut old_wire["dataFlow"]["nodes"][key],
            &["fields", "measures"],
            &["aggType"],
        );
    }
    omit_metadata(&mut old_wire, &["measures"], &["aggType"]);
    let (mut recovered, diagnostics) = decompile_with_diagnostics(&old_wire).unwrap();
    generated(&recovered);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(generate(&recovered).unwrap(), old_wire);

    // The hint retains only the old omission. A changed source aggregation
    // must invalidate it at both direct projections and top-level mirrors.
    node_mut(&mut recovered, "src")["fields"][1]["aggType"] = json!("MAX");
    let changed = generate(&recovered).unwrap();
    for key in ["pass", "default"] {
        assert_eq!(field(&changed, key, "amount")["aggType"], "MAX");
        assert_eq!(
            changed["dataFlow"]["nodes"][key]["measures"][0]["aggType"],
            "MAX"
        );
    }
    assert_eq!(changed["measures"][0]["aggType"], "MAX");
}

#[test]
fn aggregate_omission_guards_are_string_typed_and_limited_to_direct_projections() {
    let schema = tblgen::schema::schema_document();
    let nodes = schema["schema"]["oneOf"][0]["properties"]["nodes"]["items"]["oneOf"]
        .as_array()
        .unwrap();
    for kind in ["Select", "Output", "Agg", "Script"] {
        let node_schema = nodes
            .iter()
            .find(|n| n["properties"]["type"]["const"] == kind)
            .unwrap();
        let guard = &node_schema["properties"]["wire"]["properties"]["fieldOmissions"]
            ["properties"]["fields"]["additionalProperties"]["properties"]["aggType"];
        if matches!(kind, "Select" | "Output") {
            assert_eq!(guard["type"], "string");
        } else {
            assert!(guard.is_null());
        }
    }
    for (kind, value, valid) in [
        ("Select", json!("SUM"), true),
        ("Output", json!("SUM"), true),
        ("Output", json!(false), false),
        ("Output", json!(null), false),
        ("Select", json!(19), false),
        ("Agg", json!("SUM"), false),
    ] {
        let mut input = script_spec();
        node_mut(&mut input, "out")["type"] = json!(kind);
        node_mut(&mut input, "out")["wire"] =
            json!({"fieldOmissions":{"fields":{"amount":{"aggType":value}}}});
        let invalid_guard = validate_spec(&input)
            .iter()
            .any(|d| d.rule == "structure.wire");
        assert_eq!(invalid_guard, !valid, "{kind}: {input}");
    }
}

#[test]
fn script_missing_mirrors_and_independent_origin_presence_remain_editable() {
    let mut wire = generate(&script_spec()).unwrap();
    for key in ["src", "default"] {
        let node = &mut wire["dataFlow"]["nodes"][key];
        node.as_object_mut().unwrap().remove("measures");
        // Mirrors contain proven origins while the primary fields do not.
        omit_metadata(node, &["fields"], &["originalNode", "originalField"]);
        node["lastModifyTime"] = json!(12345);
        node["designerLayout"] = json!({"x":17,"color":"blue"});
    }
    let (mut spec, diags) = decompile_with_diagnostics(&wire).unwrap();
    generated(&spec);
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(generate(&spec).unwrap(), normalize(wire.clone()));
    let output = node_mut(&mut spec, "default");
    let amount = output["fields"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|f| f["name"] == "amount")
        .unwrap();
    amount["dbfield"] = json!("REVISED_AMOUNT");
    let edited = generate(&spec).unwrap();
    assert_eq!(edited["measures"][0]["dbfield"], "REVISED_AMOUNT");
    assert!(edited["dataFlow"]["nodes"]["default"]
        .get("measures")
        .is_none());
    assert!(field(&edited, "default", "group")
        .get("originalNode")
        .is_none());
    assert_eq!(
        edited["dataFlow"]["nodes"]["default"]["dimensions"][0]["originalNode"],
        "script"
    );
    assert_eq!(
        edited["dataFlow"]["nodes"]["src"]["designerLayout"],
        wire["dataFlow"]["nodes"]["src"]["designerLayout"]
    );
}

#[test]
fn conflicting_nonempty_mirror_archives_with_a_precise_reason() {
    let mut wire = generate(&script_spec()).unwrap();
    wire["dataFlow"]["nodes"]["src"]["dimensions"][0]["dbfield"] = json!("CONFLICT");
    wire["dataFlow"]["nodes"]["src"]["lastModifyTime"] = json!(123);
    let (spec, diags) = decompile_with_diagnostics(&wire).unwrap();
    assert!(spec.get("archive").is_some());
    assert_eq!(generate(&spec).unwrap(), wire);
    assert!(
        diags.iter().any(
            |d| d.rule == "warn.decompile.archive" && d.path.ends_with("/dimensions/0/dbfield")
        ),
        "{diags:?}"
    );
}

#[test]
fn unknown_field_metadata_and_raw_timestamps_stay_verbatim() {
    let mut wire = generate(&script_spec()).unwrap();
    wire["dataFlow"]["nodes"]["src"]["fields"][0]["futureMetadata"] = json!({"kind":"opaque"});
    wire["dataFlow"]["nodes"]["src"]["lastModifyTime"] = json!(456);
    let (spec, diags) = decompile_with_diagnostics(&wire).unwrap();
    assert!(spec.get("archive").is_some());
    assert_eq!(generate(&spec).unwrap(), wire);
    assert!(diags.iter().any(|d| d.rule == "warn.decompile.rawNode"));
    assert!(diags
        .iter()
        .any(|d| d.rule == "warn.decompile.rawTimestamp"));
}

#[test]
fn ods_preserves_two_connections_top_schema_and_absent_output_fields() {
    let source_fields = json!([
        {"name":"id","inputField":"ID","dbfield":"ID","dataType":"I","isDimension":false,"length":20,"decimal":0,"isPrimaryKey":true},
        {"name":"day","inputField":"DAY","dbfield":"DAY","dataType":"D","isDimension":true,"length":-1,"decimal":0,"isPrimaryKey":false}
    ]);
    let mut declared = source_fields.clone();
    declared[1]["dateKeyValueFormat"] = json!("yyyyMMdd");
    declared[1]["periodType"] = json!("timestampdate");
    for f in declared.as_array_mut().unwrap() {
        f.as_object_mut().unwrap().remove("inputField");
    }
    let source = json!({"format":1,"version":"4.0.0","properties":{
        "modelDataType":"Ods","datasource":"warehouse","dbSchema":"ods","dbTableName":"feed_copy","extractTableName":"feed_copy",
        "extractDataEnabled":true,"modifyDbTableEnabled":true,"primaryKeys":["id"],"raw":{"periodType":"none"}
    },"nodes":[
        {"key":"db","type":"DbTable","alias":"source","config":{"datasource":"source_catalog","dbSchema":"public","dbTableName":"remote_feed"},"fields":source_fields},
        {"key":"out","type":"Output","inputs":["db"],"fields":declared,"wire":{"fields":"omit","dimensions":"omit","measures":"omit"}}
    ]});
    let mut wire = generate(&source).unwrap();
    let node = &mut wire["dataFlow"]["nodes"]["db"];
    omit_metadata(node, &["fields"], &["originalNode", "originalField"]);
    for k in ["dimensions", "measures"] {
        node.as_object_mut().unwrap().remove(k);
    }
    omit_metadata(
        &mut wire,
        &["dimensions", "measures"],
        &["originalNode", "originalField", "inputField"],
    );
    let (mut spec, diags) = decompile_with_diagnostics(&wire).unwrap();
    generated(&spec);
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(generate(&spec).unwrap(), wire);
    assert_eq!(spec["properties"]["modelDataType"], "Ods");
    let output = node_mut(&mut spec, "default");
    output["fields"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|f| f["name"] == "id")
        .unwrap()["length"] = json!(24);
    let edited = generate(&spec).unwrap();
    assert_eq!(edited["measures"][0]["length"], 24);
    assert_eq!(edited["dimensions"][0]["dateKeyValueFormat"], "yyyyMMdd");
    assert_eq!(
        edited["dataFlow"]["nodes"]["db"]["datasource"],
        "source_catalog"
    );
    assert_eq!(edited["properties"]["datasource"], "warehouse");
    assert_eq!(edited["properties"]["extractTableName"], "feed_copy");
    assert_eq!(edited["properties"]["modifyDbTableEnabled"], true);
    assert!(edited["dataFlow"]["nodes"]["default"]
        .get("fields")
        .is_none());
}

#[test]
fn guarded_omissions_and_redundant_counts_follow_new_derivations() {
    let source = json!({"format":1,"properties":{"extractDataEnabled":false},"nodes":[
        {"key":"src","type":"ModelTable","config":{"moduleTablePath":"source.tbl"},"fields":[
            {"name":"amount","dbfield":"AMOUNT","dataType":"N","isDimension":false,"length":18,"decimal":2}]},
        {"key":"sel","type":"Select","inputs":["src"],"steps":[{"type":"Refactor","fields":["amount"],"refactor":{"rename":"balance"}}]},
        {"key":"out","type":"Output","inputs":["sel"]}
    ]});
    let mut wire = generate(&source).unwrap();
    for key in ["sel", "default"] {
        let n = &mut wire["dataFlow"]["nodes"][key];
        omit_metadata(n, &["fields", "measures"], &["length", "decimal"]);
        n["dimensions"] = json!([]);
    }
    omit_metadata(&mut wire, &["measures"], &["length", "decimal"]);
    wire["dimensions"] = json!([]);
    wire["dataFlow"]["nodes"]["sel"]["stepCount"] = json!(1);
    wire["dataFlow"]["nodes"]["sel"]["steps"][0]
        .as_object_mut()
        .unwrap()
        .remove("originFieldInfo");
    let (mut spec, _) = decompile_with_diagnostics(&wire).unwrap();
    generated(&spec);
    assert_eq!(generate(&spec).unwrap(), wire);
    node_mut(&mut spec, "src")["fields"][0]["length"] = json!(24);
    node_mut(&mut spec, "sel")["steps"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"Filter","fields":["balance"],"filter":"[balance] > 0"}));
    let edited = generate(&spec).unwrap();
    assert_eq!(field(&edited, "sel", "balance")["length"], 24);
    assert_eq!(field(&edited, "default", "balance")["length"], 24);
    assert_eq!(edited["measures"][0]["length"], 24);
    assert_eq!(edited["dataFlow"]["nodes"]["sel"]["stepCount"], 2);
    assert!(edited["dataFlow"]["nodes"]["sel"]["steps"][0]
        .get("originFieldInfo")
        .is_none());
    assert_eq!(edited["dimensions"], json!([]));
}

fn creation_spec() -> Value {
    json!({"format":1,"properties":{"extractDataEnabled":false},"nodes":[
        {"key":"src","type":"ModelTable","alias":"source","config":{"moduleTablePath":"source.tbl"},"fields":[
            {"name":"amount","dataType":"N","isDimension":false,"length":18,"decimal":2}]},
        {"key":"calc","type":"Select","alias":"calculation","inputs":["src"],"steps":[
            {"type":"AddField","fields":["double_amount"],"addField":{"name":"double_amount","dataType":"N","isDimension":false,"exp":"[amount] * 2"}}]},
        {"key":"out","type":"Output","inputs":["calc"],"originPolicy":"creation"}
    ]})
}

#[test]
fn creation_policy_is_opt_in_and_follows_addfield_alias_and_name_edits() {
    let source = creation_spec();
    let wire = generate(&source).unwrap();
    assert_eq!(
        field(&wire, "default", "double_amount")["originalNode"],
        "calculation"
    );
    assert!(field(&wire, "calc", "double_amount")
        .get("originalNode")
        .is_none());
    let mut ordinary = source.clone();
    node_mut(&mut ordinary, "out")
        .as_object_mut()
        .unwrap()
        .remove("originPolicy");
    assert!(
        field(&generate(&ordinary).unwrap(), "default", "double_amount")
            .get("originalNode")
            .is_none()
    );
    let (mut spec, _) = decompile_with_diagnostics(&wire).unwrap();
    generated(&spec);
    assert_eq!(node_mut(&mut spec, "default")["originPolicy"], "creation");
    node_mut(&mut spec, "calc")["alias"] = json!("revised_calculation");
    let renamed = generate(&spec).unwrap();
    assert_eq!(
        field(&renamed, "default", "double_amount")["originalNode"],
        "revised_calculation"
    );
    // Request re-derivation after changing the producing operation's name.
    let calc = node_mut(&mut spec, "calc");
    calc.as_object_mut().unwrap().remove("fields");
    calc["steps"][0]["fields"] = json!(["twice"]);
    calc["steps"][0]["addField"]["name"] = json!("twice");
    node_mut(&mut spec, "default")
        .as_object_mut()
        .unwrap()
        .remove("fields");
    let edited = generate(&spec).unwrap();
    assert_eq!(
        field(&edited, "default", "twice")["originalNode"],
        "revised_calculation"
    );
    assert_eq!(field(&edited, "default", "twice")["originalField"], "twice");
    assert_eq!(
        field(&edited, "default", "amount")["originalNode"],
        "source"
    );
}

#[test]
fn creation_claims_are_not_copied_from_wire_and_opaque_steps_are_not_proven() {
    let source = creation_spec();
    let mut wire = generate(&source).unwrap();
    for array in ["fields", "measures"] {
        for f in wire["dataFlow"]["nodes"]["default"][array]
            .as_array_mut()
            .unwrap()
        {
            if f["name"] == "amount" {
                f["originalNode"] = json!("calculation");
            }
        }
    }
    let (spec, diags) = decompile_with_diagnostics(&wire).unwrap();
    assert!(spec.get("archive").is_some());
    assert_eq!(generate(&spec).unwrap(), wire);
    assert!(
        diags.iter().any(|d| d.message.contains("cannot be proven")),
        "{diags:?}"
    );

    let baseline = generate(&source).unwrap();
    let mut opaque = source;
    let calc = node_mut(&mut opaque, "calc");
    calc["fields"] = baseline["dataFlow"]["nodes"]["calc"]["fields"].clone();
    calc["steps"].as_array_mut().unwrap().insert(
        0,
        json!({"rawStep":{"type":"Filter","fields":["amount"],"filter":"[amount] > 0"}}),
    );
    let emitted = generate(&opaque).unwrap();
    assert!(field(&emitted, "default", "double_amount")
        .get("originalNode")
        .is_none());
}

#[test]
fn creation_policy_handles_coltorow_headers_and_never_relabels_passthroughs() {
    let source = json!({"format":1,"properties":{"extractDataEnabled":false},"nodes":[
        {"key":"src","type":"ModelTable","alias":"source","config":{"moduleTablePath":"source.tbl"},"fields":[
            {"name":"id","dataType":"C","isDimension":true},
            {"name":"a","dataType":"N","isDimension":false},
            {"name":"b","dataType":"N","isDimension":false}]},
        {"key":"pivot","type":"ColToRow","alias":"reshape","inputs":["src"],"fields":[
            {"name":"id","dataType":"C","isDimension":true},
            {"name":"kind","dataType":"C","isDimension":true},
            {"name":"value","dataType":"N","isDimension":false}],"config":{"colToRowInfo":{
                "headers":["kind","value"],"valuesArray":[["A",{"name":"a","dataType":"N"}],["B",{"name":"b","dataType":"N"}]]}}},
        {"key":"out","type":"Output","inputs":["pivot"],"originPolicy":"creation"}
    ]});
    let wire = generate(&source).unwrap();
    assert_eq!(field(&wire, "default", "id")["originalNode"], "source");
    assert_eq!(field(&wire, "default", "kind")["originalNode"], "reshape");
    let (mut spec, _) = decompile_with_diagnostics(&wire).unwrap();
    generated(&spec);
    let pivot = node_mut(&mut spec, "pivot");
    pivot["alias"] = json!("revised_reshape");
    pivot["config"]["colToRowInfo"]["headers"][0] = json!("category");
    pivot["fields"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|f| f["name"] == "kind")
        .unwrap()["name"] = json!("category");
    node_mut(&mut spec, "default")
        .as_object_mut()
        .unwrap()
        .remove("fields");
    let edited = generate(&spec).unwrap();
    assert_eq!(
        field(&edited, "default", "category")["originalNode"],
        "revised_reshape"
    );
    assert_eq!(
        field(&edited, "default", "category")["originalField"],
        "category"
    );
    assert_eq!(
        field(&edited, "default", "value")["originalNode"],
        "revised_reshape"
    );
    assert_eq!(field(&edited, "default", "id")["originalNode"], "source");
}

#[test]
fn hints_cannot_override_field_values_and_origin_policy_is_closed() {
    for (key, value) in [
        ("originPolicy", json!("anything")),
        (
            "wire",
            json!({"fieldOmissions":{"fields":{"amount":{"dataType":"N"}}}}),
        ),
    ] {
        let mut spec = script_spec();
        node_mut(&mut spec, "out")[key] = value;
        assert!(validate_spec(&spec).iter().any(|d| !d.is_warning()));
    }
    let mut spec = creation_spec();
    node_mut(&mut spec, "src")["originPolicy"] = json!("creation");
    assert!(validate_spec(&spec)
        .iter()
        .any(|d| d.rule == "structure.node.originPolicy"));
}

#[test]
fn empty_select_steps_and_zero_count_are_kept_then_recomputed() {
    let mut source = creation_spec();
    node_mut(&mut source, "calc")["steps"] = json!([]);
    let mut wire = generate(&source).unwrap();
    wire["dataFlow"]["nodes"]["calc"]["steps"] = json!([]);
    wire["dataFlow"]["nodes"]["calc"]["stepCount"] = json!(0);
    let (mut spec, _) = decompile_with_diagnostics(&wire).unwrap();
    generated(&spec);
    assert_eq!(generate(&spec).unwrap(), wire);
    node_mut(&mut spec, "calc")["steps"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"Filter","fields":["amount"],"filter":"[amount] > 0"}));
    let edited = generate(&spec).unwrap();
    assert_eq!(edited["dataFlow"]["nodes"]["calc"]["stepCount"], 1);
}

fn one_filter_wire() -> Value {
    let mut source = creation_spec();
    node_mut(&mut source, "calc")["steps"] = json!([
        {"type":"Filter","fields":["amount"],"filter":"[amount] > 0"}
    ]);
    generate(&source).unwrap()
}

#[test]
fn redundant_step_count_follows_removal_of_the_last_step() {
    let mut wire = one_filter_wire();
    wire["dataFlow"]["nodes"]["calc"]["stepCount"] = json!(1);
    let (mut spec, diags) = decompile_with_diagnostics(&wire).unwrap();
    generated(&spec);
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(generate(&spec).unwrap(), wire);
    let calc = node_mut(&mut spec, "calc");
    assert!(calc.pointer("/config/stepCount").is_none());
    assert_eq!(calc["wire"]["stepCount"], "present");
    calc["steps"] = json!([]);
    let edited = generate(&spec).unwrap();
    assert_eq!(edited["dataFlow"]["nodes"]["calc"]["stepCount"], 0);
}

#[test]
fn excess_counts_keep_existing_semantics_and_conflicting_counts_archive() {
    let mut wire = one_filter_wire();
    wire["dataFlow"]["nodes"]["calc"]["stepCount"] = json!(4);
    let (mut spec, _) = decompile_with_diagnostics(&wire).unwrap();
    generated(&spec);
    assert_eq!(generate(&spec).unwrap(), wire);
    let calc = node_mut(&mut spec, "calc");
    assert_eq!(calc["config"]["stepCount"], 4);
    calc["steps"] = json!([]);
    assert_eq!(
        generate(&spec).unwrap()["dataFlow"]["nodes"]["calc"]["stepCount"],
        4
    );

    for count in [json!(0), json!(-1), json!(1.5), json!("1")] {
        let mut conflicting = one_filter_wire();
        conflicting["dataFlow"]["nodes"]["calc"]["stepCount"] = count;
        let (spec, diags) = decompile_with_diagnostics(&conflicting).unwrap();
        assert!(
            spec.get("archive").is_some(),
            "invalid or undersized count must remain verbatim: {spec}"
        );
        assert_eq!(generate(&spec).unwrap(), conflicting);
        assert!(diags.iter().any(|d| d.rule == "warn.decompile.archive"));
    }
}

#[test]
fn empty_pivot_is_passthrough_and_cannot_prove_a_claimed_creator() {
    let source = json!({"format":1,"properties":{"extractDataEnabled":false},"nodes":[
        {"key":"src","type":"ModelTable","alias":"source","config":{"moduleTablePath":"source.tbl"},"fields":[
            {"name":"amount","dataType":"N","isDimension":false}]},
        {"key":"pivot","type":"ColToRow","alias":"reshape","inputs":["src"],"fields":[
            {"name":"amount","dataType":"N","isDimension":false}],"config":{"colToRowInfo":{
                "headers":["amount"],"valuesArray":[]}}},
        {"key":"out","type":"Output","inputs":["pivot"],"originPolicy":"creation"}
    ]});
    for mapping in [
        json!({"headers":["amount"],"valuesArray":[]}),
        json!({"headers":[],"valuesArray":[[]]}),
    ] {
        let mut spec = source.clone();
        node_mut(&mut spec, "pivot")["config"]["colToRowInfo"] = mapping;
        let wire = generate(&spec).unwrap();
        assert_eq!(field(&wire, "default", "amount")["originalNode"], "source");

        let mut forged = wire;
        for array in ["fields", "measures"] {
            forged["dataFlow"]["nodes"]["default"][array][0]["originalNode"] = json!("reshape");
        }
        forged["measures"][0]["originalNode"] = json!("reshape");
        let (back, diags) = decompile_with_diagnostics(&forged).unwrap();
        assert!(back.get("archive").is_some());
        assert_eq!(generate(&back).unwrap(), forged);
        assert!(
            diags.iter().any(|d| d.message.contains("cannot be proven")),
            "{diags:?}"
        );
    }
    // A real mapping creates the output even when it reuses an input name.
    let mut active = source;
    node_mut(&mut active, "pivot")["config"]["colToRowInfo"]["valuesArray"] = json!([
        [{"name":"amount","dataType":"N"}]
    ]);
    assert_eq!(
        field(&generate(&active).unwrap(), "default", "amount")["originalNode"],
        "reshape"
    );
}

#[test]
fn schema_and_runtime_require_integral_field_metadata_and_omission_guards() {
    let doc = tblgen::schema::schema_document();
    let typed = &doc["schema"]["oneOf"][0]["properties"];
    let nodes = typed["nodes"]["items"]["oneOf"].as_array().unwrap();
    let join = nodes
        .iter()
        .find(|n| n["properties"]["type"]["const"] == "Join")
        .unwrap();
    let script = nodes
        .iter()
        .find(|n| n["properties"]["type"]["const"] == "Script")
        .unwrap();
    for key in ["length", "decimal"] {
        assert_eq!(
            doc["schema"]["$defs"]["field"]["properties"][key]["type"],
            "integer"
        );
        assert_eq!(
            join["properties"]["fields"]["items"]["properties"][key]["type"],
            "integer"
        );
        assert_eq!(
            script["properties"]["wire"]["properties"]["fieldOmissions"]["properties"]["fields"]
                ["additionalProperties"]["properties"][key]["type"],
            "integer"
        );
        assert_eq!(
            typed["wire"]["properties"]["fieldOmissions"]["properties"]["measures"]
                ["additionalProperties"]["properties"][key]["type"],
            "integer"
        );

        let mut bad_field = script_spec();
        node_mut(&mut bad_field, "src")["fields"][0][key] = json!(18.5);
        assert!(validate_spec(&bad_field)
            .iter()
            .any(|d| d.rule == "structure.field.type"));
        let mut bad_guard = script_spec();
        let mut guard = json!({});
        guard[key] = json!(18.5);
        node_mut(&mut bad_guard, "src")["wire"] =
            json!({"fieldOmissions":{"fields":{"amount":guard}}});
        assert!(validate_spec(&bad_guard)
            .iter()
            .any(|d| d.rule == "structure.wire"));
    }
}
