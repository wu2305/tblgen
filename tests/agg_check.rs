use serde_json::{json, Value};
use tblgen::check::check;
use tblgen::decompile::decompile_with_diagnostics;
use tblgen::gen::{generate, validate_spec};
use tblgen::model::Diag;

fn errors(tbl: &Value) -> Vec<Diag> {
    check(tbl).into_iter().filter(|d| !d.is_warning()).collect()
}

fn agg_wire(group_output: &str, upstream_group: &str, with_map: bool) -> Value {
    let src_fields = json!([
        {"name": upstream_group, "dbfield": upstream_group, "dataType": "D", "isDimension": true},
        {"name": "JYS", "dbfield": "JYS", "dataType": "N", "isDimension": false, "length": 18, "decimal": 2},
        {"name": "HELPER", "dbfield": "HELPER", "dataType": "C", "isDimension": true}
    ]);
    let group_field = json!({"name": group_output, "dbfield": "WEEK_END_OUT", "dataType": "D", "isDimension": true, "inputField": upstream_group});
    let hidden_helper = json!({"name": "辅助字段", "dbfield": "HELPER", "dataType": "C", "isDimension": true, "inputField": "HELPER", "hidden": true});
    let measure_field = json!({"name": "交易数", "dbfield": "JYS", "dataType": "N", "isDimension": false, "length": 18, "decimal": 2, "inputField": "JYS", "aggType": "SUM"});
    let output_group = json!({"name": group_output, "dbfield": "WEEK_END_OUT", "dataType": "D", "isDimension": true, "inputField": group_output});
    let output_measure = json!({"name": "交易数", "dbfield": "JYS", "dataType": "N", "isDimension": false, "length": 18, "decimal": 2, "inputField": "交易数", "aggType": "SUM"});
    let mut agg = json!({
        "id": "wk", "type": "Agg", "alias": "wk", "inputNodes": ["src"],
        "groupFields": [group_output],
        "fields": [group_field.clone(), hidden_helper.clone(), measure_field.clone()],
        "dimensions": [group_field.clone(), hidden_helper.clone()],
        "measures": [measure_field.clone()]
    });
    if with_map {
        agg["groupFieldsMap"] = json!({group_output: upstream_group});
    }
    json!({
        "version": "4.19.0", "properties": {"modelDataType": "DataFlow", "extractDataEnabled": false},
        "dimensions": [output_group.clone()], "measures": [output_measure.clone()],
        "dataFlow": {"nodes": {
            "src": {"id": "src", "type": "FileInput", "alias": "src", "fileName": "x", "fields": src_fields},
            "wk": agg,
            "default": {"id": "default", "type": "Output", "alias": "out", "inputNodes": ["wk"],
                "fields": [output_group.clone(), output_measure.clone()], "dimensions": [output_group], "measures": [output_measure]}
        }}
    })
}

fn base_wire() -> Value {
    agg_wire("周结束日", "WEEK_END", true)
}

fn mutate(mut wire: Value, f: impl FnOnce(&mut Value)) -> Value {
    f(&mut wire["dataFlow"]["nodes"]["wk"]);
    wire
}

fn agg_spec() -> Value {
    json!({"format": 1, "properties": {"extractDataEnabled": false}, "nodes": [
        {"key": "src", "type": "FileInput", "alias": "src", "config": {"fileName": "x"}, "fields": [
            {"name": "WEEK_END", "dbfield": "WEEK_END", "dataType": "D", "isDimension": true},
            {"name": "JYS", "dbfield": "JYS", "dataType": "N", "isDimension": false, "length": 18, "decimal": 2}
        ]},
        {"key": "wk", "type": "Agg", "alias": "wk", "inputs": ["src"],
         "config": {"groupFields": ["周结束日"], "groupFieldsMap": {"周结束日": "WEEK_END"}},
         "fields": [
            {"name": "周结束日", "dbfield": "WEEK_END_OUT", "dataType": "D", "isDimension": true, "inputField": "WEEK_END"},
            {"name": "交易数", "dbfield": "JYS", "dataType": "N", "isDimension": false, "length": 18, "decimal": 2, "inputField": "JYS", "aggType": "SUM"}
         ]},
        {"key": "out", "type": "Output", "alias": "out", "inputs": ["wk"]}
    ]})
}

fn metric(name: &str, input: &str, function: &str, data_type: &str) -> Value {
    json!({
        "name": name, "dbfield": name.to_uppercase(), "dataType": data_type,
        "isDimension": false, "inputField": input, "aggType": function
    })
}

fn result_wire(metrics: Vec<Value>) -> Value {
    let group = json!({"name":"group_key","dbfield":"GROUP_KEY","dataType":"C",
        "isDimension":true,"inputField":"group_key"});
    let mut fields = vec![group.clone()];
    fields.extend(metrics.clone());
    let output: Vec<_> = fields
        .iter()
        .map(|field| {
            let mut copy = field.clone();
            copy["inputField"] = field["name"].clone();
            copy
        })
        .collect();
    json!({
        "version":"4.19.0", "properties":{"modelDataType":"DataFlow","extractDataEnabled":false},
        "dimensions":[output[0].clone()], "measures":output[1..],
        "dataFlow":{"nodes":{
            "src":{"id":"src","type":"FileInput","alias":"src","fileName":"x","fields":[
                {"name":"group_key","dbfield":"GROUP_KEY","dataType":"C","isDimension":true},
                {"name":"text_key","dbfield":"TEXT_KEY","dataType":"C","isDimension":true},
                {"name":"amount","dbfield":"AMOUNT","dataType":"N","isDimension":false},
                {"name":"amount_copy","dbfield":"AMOUNT_COPY","dataType":"N","isDimension":false}
            ]},
            "agg":{"id":"agg","type":"Agg","alias":"agg","inputNodes":["src"],
                "groupFields":["group_key"],"fields":fields,"dimensions":[group],"measures":metrics},
            "default":{"id":"default","type":"Output","alias":"out","inputNodes":["agg"],
                "fields":output,"dimensions":[output[0].clone()],"measures":output[1..]}
        }}
    })
}

fn result_risks(wire: &Value) -> Vec<Diag> {
    check(wire)
        .into_iter()
        .filter(|d| {
            matches!(
                d.rule.as_str(),
                "warn.agg.count.type" | "warn.agg.inputField.shared"
            )
        })
        .collect()
}

#[test]
fn agg_decompiles_typed_and_inputfield_errors_map_back_to_spec() {
    let spec = agg_spec();
    assert!(
        validate_spec(&spec).iter().all(Diag::is_warning),
        "{:?}",
        validate_spec(&spec)
    );
    let wire = generate(&spec).unwrap();
    let (roundtrip, diags) = decompile_with_diagnostics(&wire).unwrap();
    assert!(roundtrip.get("nodes").is_some(), "{roundtrip:?}");
    assert!(
        !diags.iter().any(|d| d.rule == "warn.decompile.archive"),
        "{diags:?}"
    );
    let agg = roundtrip["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["type"] == "Agg")
        .unwrap();
    assert_eq!(agg["config"]["groupFieldsMap"]["周结束日"], "WEEK_END");

    let mut bad = spec;
    bad["nodes"][1]["fields"][0]["inputField"] = json!("NO_SUCH_FIELD");
    let ds: Vec<_> = validate_spec(&bad)
        .into_iter()
        .filter(|d| !d.is_warning())
        .collect();
    assert!(
        ds.iter()
            .any(|d| d.rule == "field.inputField.missing"
                && d.path == "/nodes/1/fields/0/inputField"),
        "{ds:?}"
    );
}

#[test]
fn agg_accepts_server_legal_map_mirror_hidden_global_and_max_shapes() {
    assert!(
        errors(&base_wire()).is_empty(),
        "{:?}",
        errors(&base_wire())
    );
    assert!(errors(&agg_wire("WEEK_END", "WEEK_END", false)).is_empty());

    // Server evidence: partial, empty, absent, or even inaccurate groupFieldsMap
    // does not drive the tested Agg SQL when fields.inputField is present.
    for change in ["empty", "missing", "bad-target"] {
        let bad = mutate(base_wire(), |wk| match change {
            "empty" => wk["groupFieldsMap"] = json!({}),
            "missing" => {
                wk.as_object_mut().unwrap().remove("groupFieldsMap");
            }
            _ => wk["groupFieldsMap"]["周结束日"] = json!("NO_SUCH_FIELD"),
        });
        assert!(errors(&bad).is_empty(), "{change}: {:?}", errors(&bad));
    }

    // Hidden ungrouped helpers and incomplete node mirrors are legal in the
    // tested execution path.
    let bad = mutate(base_wire(), |wk| {
        wk["measures"] = json!([]);
        wk["dimensions"]
            .as_array_mut()
            .unwrap()
            .retain(|f| f["name"] != "辅助字段");
    });
    assert!(errors(&bad).is_empty(), "{:?}", errors(&bad));

    // Empty grouping forwards rows, even with explicit MAX declarations.
    let mut max_dim = base_wire();
    let wk = &mut max_dim["dataFlow"]["nodes"]["wk"];
    wk["groupFields"] = json!([]);
    wk.as_object_mut().unwrap().remove("groupFieldsMap");
    for array in ["fields", "dimensions"] {
        for f in wk[array].as_array_mut().unwrap() {
            if f["name"] == "周结束日" {
                f["aggType"] = json!("MAX");
            }
        }
    }
    assert!(errors(&max_dim).is_empty(), "{:?}", errors(&max_dim));
}

#[test]
fn agg_rejects_visible_direct_dimension_removed_from_groupfields() {
    let bad = mutate(base_wire(), |wk| wk["groupFields"] = json!(["辅助字段"]));
    let ds = errors(&bad);
    assert!(
        ds.iter().any(|d| d.rule == "agg.groupby.missing"
            && d.path == "/dataFlow/nodes/wk/fields/0/name"
            && d.message.contains("周结束日")),
        "{ds:?}"
    );
}

#[test]
fn agg_rejects_missing_primary_inputfield_but_not_stale_mirror_copy() {
    let bad = mutate(base_wire(), |wk| {
        wk["fields"][2]["inputField"] = json!("NO_SUCH_FIELD");
        wk["fields"][2]["extractable"] = json!(false);
        wk["measures"][0]["inputField"] = json!("NO_SUCH_FIELD");
    });
    let ds = errors(&bad);
    let matches: Vec<_> = ds
        .iter()
        .filter(|d| d.rule == "field.inputField.missing")
        .collect();
    assert_eq!(matches.len(), 1, "{ds:?}");
    assert_eq!(matches[0].path, "/dataFlow/nodes/wk/fields/2/inputField");

    // A missing inputField alone is not proof of a missing binding: the
    // physical-name fallback is used when extraction is enabled (the default).
    let fallback = mutate(base_wire(), |wk| {
        wk["fields"][2]["inputField"] = json!("NO_SUCH_FIELD");
    });
    assert!(errors(&fallback).is_empty(), "{:?}", check(&fallback));

    let mirror_only = mutate(base_wire(), |wk| {
        wk["measures"][0]["inputField"] = json!("NO_SUCH_FIELD");
    });
    assert!(
        errors(&mirror_only).is_empty(),
        "{:?}",
        errors(&mirror_only)
    );
}

#[test]
fn agg_rejects_alias_without_inputfield_when_implicit_fallback_missing() {
    let mut aliased = agg_wire("结束日别名", "WEEK_END", true);
    let wk = &mut aliased["dataFlow"]["nodes"]["wk"];
    for array in ["fields", "dimensions"] {
        for f in wk[array].as_array_mut().unwrap() {
            if f["name"] == "结束日别名" {
                f.as_object_mut().unwrap().remove("inputField");
            }
        }
    }
    let ds = errors(&aliased);
    let matches: Vec<_> = ds
        .iter()
        .filter(|d| d.rule == "field.inputField.missing")
        .collect();
    assert_eq!(matches.len(), 1, "{ds:?}");
    assert_eq!(matches[0].path, "/dataFlow/nodes/wk/fields/0/inputField");
    assert!(matches[0]
        .message
        .contains("implicit same-named upstream field"));

    // The legal fallback: without inputField, the same output name exists upstream.
    let mut legal = agg_wire("WEEK_END", "WEEK_END", false);
    let wk = &mut legal["dataFlow"]["nodes"]["wk"];
    for array in ["fields", "dimensions"] {
        for f in wk[array].as_array_mut().unwrap() {
            if f["name"] == "WEEK_END" {
                f.as_object_mut().unwrap().remove("inputField");
            }
        }
    }
    assert!(errors(&legal).is_empty(), "{:?}", errors(&legal));
}

#[test]
fn agg_mirror_aggtype_conflict_is_warning_because_fields_wins() {
    let bad = mutate(base_wire(), |wk| {
        wk["measures"][0]["aggType"] = json!("MAX")
    });
    assert!(errors(&bad).is_empty(), "{:?}", errors(&bad));
    let ds = check(&bad);
    assert!(
        ds.iter().any(|d| d.is_warning()
            && d.rule == "warn.agg.aggtype.conflict"
            && d.path == "/dataFlow/nodes/wk/measures/0/aggType"),
        "{ds:?}"
    );
}

#[test]
fn agg_mirror_conflicts_follow_primary_then_partition_order() {
    let mut wire = result_wire(vec![
        metric("Straße", "amount", "SUM", "N"),
        metric("TAX", "amount_copy", "MAX", "N"),
    ]);
    let agg = &mut wire["dataFlow"]["nodes"]["agg"];
    agg["dimensions"] = json!([
        {"name":"tax", "aggType":"MIN"},
        {"name":"STRASSE", "aggType":"sum"},
        {"name":"strasse", "aggType":"MAX"},
        {"name":"Straße", "aggType":"  "}
    ]);
    agg["measures"] = json!([
        {"name":"sTrAsSe", "aggType":"MIN"},
        {"name":"TAX", "aggType":"max"},
        {"name":"STRASSE", "aggType":"COUNT"}
    ]);
    let paths: Vec<_> = check(&wire)
        .into_iter()
        .filter(|diag| diag.rule == "warn.agg.aggtype.conflict")
        .map(|diag| diag.path)
        .collect();
    assert_eq!(
        paths,
        [
            "/dataFlow/nodes/agg/dimensions/2/aggType",
            "/dataFlow/nodes/agg/measures/0/aggType",
            "/dataFlow/nodes/agg/measures/2/aggType",
            "/dataFlow/nodes/agg/dimensions/0/aggType",
        ]
    );
}

#[test]
fn agg_and_select_reject_duplicate_visible_primary_output_fields() {
    let channel_direct = json!({"name":"客源渠道","dbfield":"KYQD","inputField":"客源渠道","dataType":"C","isDimension":false});
    let channel_sum = json!({"name":"客源渠道","dbfield":"KYQD","inputField":"客源渠道","aggType":"SUM","dataType":"C","isDimension":false});
    let wire = json!({"properties":{"modelDataType":"DataFlow"},"dataFlow":{"nodes":{
        "src":{"id":"src","type":"FileInput","alias":"src","fileName":"x",
          "fields":[
            {"name":"营业日","dataType":"D","isDimension":true},
            {"name":"客源渠道","dataType":"C","isDimension":false},
            {"name":"间夜数","dataType":"N","isDimension":false}
          ]},
        "mtd_total":{"id":"mtd_total","type":"Agg","alias":"mtd_total","inputNodes":["src"],
          "groupFields":["营业日","客源渠道"],
          "fields":[
            {"name":"营业日","dbfield":"DATA_DATE","inputField":"营业日","dataType":"D","isDimension":true},
            channel_direct.clone(),
            channel_sum.clone(),
            {"name":"间夜数月累计","dbfield":"JYS_MTD","inputField":"间夜数","aggType":"SUM","dataType":"N","isDimension":false}
          ]},
        "mtd_total_out":{"id":"mtd_total_out","type":"Select","alias":"mtd_total_out","inputNodes":["mtd_total"],
          "fields":[
            {"name":"营业日","dbfield":"DATA_DATE","inputField":"营业日","dataType":"D","isDimension":true},
            channel_direct.clone(),
            channel_direct.clone(),
            {"name":"间夜数月累计","dbfield":"JYS_MTD","inputField":"间夜数月累计","dataType":"N","isDimension":false}
          ]}
    }}});
    let ds = errors(&wire);
    let paths: Vec<_> = ds
        .iter()
        .filter(|d| d.rule == "field.duplicate")
        .map(|d| d.path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "/dataFlow/nodes/mtd_total/fields/2/name",
            "/dataFlow/nodes/mtd_total_out/fields/2/name"
        ],
        "{ds:?}"
    );
}

#[test]
fn aggtype_regression_keeps_legal_defaults_grouped_sum_mirror_overlap_and_text_max() {
    // Omitted aggType on a numeric measure is legal; mirror overlap with the
    // primary fields array is not an output duplicate.
    let omitted = mutate(base_wire(), |wk| {
        for f in wk["fields"].as_array_mut().unwrap() {
            if f["name"] == "交易数" {
                f.as_object_mut().unwrap().remove("aggType");
            }
        }
    });
    assert!(errors(&omitted).is_empty(), "{:?}", errors(&omitted));

    // A grouped field carrying aggType alone is legal in the tested server
    // path: grouping wins and this must not be confused with duplicate output.
    let grouped_sum = mutate(base_wire(), |wk| {
        wk["fields"][0]["aggType"] = json!("SUM");
    });
    assert!(
        !errors(&grouped_sum)
            .iter()
            .any(|d| d.rule == "field.duplicate" || d.rule == "agg.groupby.missing"),
        "{:?}",
        errors(&grouped_sum)
    );

    // A single visible text column with explicit MAX remains legal.
    let text_max = mutate(base_wire(), |wk| {
        for f in wk["fields"].as_array_mut().unwrap() {
            if f["name"] == "辅助字段" {
                f.as_object_mut().unwrap().remove("hidden");
                f["aggType"] = json!("MAX");
            }
        }
    });
    assert!(errors(&text_max).is_empty(), "{:?}", errors(&text_max));
}

#[test]
fn agg_count_checks_result_metadata_without_rejecting_character_operands() {
    for input in ["text_key", "amount"] {
        for data_type in ["I", "N"] {
            let wire = result_wire(vec![metric("count_key", input, "COUNT", data_type)]);
            let ds = check(&wire);
            assert!(ds.is_empty(), "{input}/{data_type}: {ds:?}");
        }
        for data_type in ["C", "D", "T", "P", "M", "X", "J", "U"] {
            let wire = result_wire(vec![metric("count_key", input, "COUNT", data_type)]);
            let ds = check(&wire);
            assert!(ds.iter().all(Diag::is_warning), "{ds:?}");
            let risks = result_risks(&wire);
            assert_eq!(risks.len(), 1, "{input}/{data_type}: {ds:?}");
            assert_eq!(risks[0].rule, "warn.agg.count.type");
            assert_eq!(risks[0].path, "/dataFlow/nodes/agg/fields/1/dataType");
            assert!(risks[0].message.contains("integer result"), "{risks:?}");
            assert!(risks[0].message.contains("deployed build"), "{risks:?}");
        }
    }
}

#[test]
fn agg_count_risk_ignores_hidden_filtered_expression_group_and_mirror_metadata() {
    for exemption in ["hidden", "filtered", "expression", "group", "mirror"] {
        let mut wire = result_wire(vec![metric("count_key", "text_key", "COUNT", "C")]);
        let agg = &mut wire["dataFlow"]["nodes"]["agg"];
        match exemption {
            "hidden" => agg["fields"][1]["hidden"] = json!(true),
            "filtered" => agg["fields"][1]["invalid"] = json!(true),
            "expression" => agg["fields"][1]["exp"] = json!("tostr(count([text_key]))"),
            "group" => agg["groupFields"] = json!(["group_key", "count_key"]),
            "mirror" => agg["fields"][1]["dataType"] = json!("I"),
            _ => unreachable!(),
        }
        assert!(
            result_risks(&wire).is_empty(),
            "{exemption}: {:?}",
            check(&wire)
        );
        assert!(errors(&wire).is_empty(), "{exemption}: {:?}", errors(&wire));
    }

    let mut restored = result_wire(vec![metric("count_key", "text_key", "COUNT", "C")]);
    let field = &mut restored["dataFlow"]["nodes"]["agg"]["fields"][1];
    field["invalid"] = json!(true);
    field["isOriginalFieldInvalid"] = json!(true);
    assert_eq!(result_risks(&restored).len(), 1, "{:?}", check(&restored));

    // Unknown or malformed codes already have their own type diagnostics.
    for data_type in ["Z", "VARCHAR", ""] {
        let wire = result_wire(vec![metric("count_key", "text_key", "COUNT", data_type)]);
        assert!(
            result_risks(&wire).is_empty(),
            "{data_type}: {:?}",
            check(&wire)
        );
    }
}

#[test]
fn agg_shared_direct_aggregate_inputs_warn_once_per_extra_output() {
    let wire = result_wire(vec![
        metric("maximum", "amount", "MAX", "N"),
        metric("total", "AMOUNT", "SUM", "N"),
        metric("minimum", "amount", "MIN", "N"),
    ]);
    let ds = check(&wire);
    assert!(ds.iter().all(Diag::is_warning), "{ds:?}");
    let risks = result_risks(&wire);
    assert_eq!(risks.len(), 2, "{ds:?}");
    assert!(risks.iter().all(|d| d.rule == "warn.agg.inputField.shared"));
    assert_eq!(risks[0].path, "/dataFlow/nodes/agg/fields/2/inputField");
    assert_eq!(risks[1].path, "/dataFlow/nodes/agg/fields/3/inputField");
    assert!(risks[0].message.contains("maximum"), "{risks:?}");
    assert!(risks[0].message.contains("total"), "{risks:?}");
    assert!(risks[0].message.contains("may collapse"), "{risks:?}");
}

#[test]
fn agg_shared_inputs_follow_platform_unicode_name_folding() {
    let mut wire = result_wire(vec![
        metric("maximum", "straße", "MAX", "N"),
        metric("total", "STRASSE", "SUM", "N"),
    ]);
    wire["dataFlow"]["nodes"]["src"]["fields"][2]["name"] = json!("straße");
    assert!(errors(&wire).is_empty(), "{:?}", check(&wire));
    assert_eq!(result_risks(&wire).len(), 1, "{:?}", check(&wire));
}

#[test]
fn agg_shared_input_risk_excludes_independent_and_unneeded_later_results() {
    for exemption in ["independent", "hidden", "filtered", "expression"] {
        let mut wire = result_wire(vec![
            metric("maximum", "amount", "MAX", "N"),
            metric("total", "amount", "SUM", "N"),
        ]);
        let agg = &mut wire["dataFlow"]["nodes"]["agg"];
        match exemption {
            "independent" => agg["fields"][2]["inputField"] = json!("amount_copy"),
            "hidden" => agg["fields"][2]["hidden"] = json!(true),
            "filtered" => agg["fields"][2]["invalid"] = json!(true),
            "expression" => agg["fields"][2]["exp"] = json!("sum([amount])"),
            _ => unreachable!(),
        }
        assert!(
            result_risks(&wire).is_empty(),
            "{exemption}: {:?}",
            check(&wire)
        );
        assert!(errors(&wire).is_empty(), "{exemption}: {:?}", errors(&wire));
    }

    // A second metadata mirror is not a second executable output.
    let mut mirror = result_wire(vec![metric("maximum", "amount", "MAX", "N")]);
    mirror["dataFlow"]["nodes"]["agg"]["measures"]
        .as_array_mut()
        .unwrap()
        .push(metric("total", "amount", "SUM", "N"));
    assert!(result_risks(&mirror).is_empty(), "{:?}", check(&mirror));
    assert!(errors(&mirror).is_empty(), "{:?}", errors(&mirror));
}

#[test]
fn agg_empty_grouping_forwards_dimensions_and_does_not_apply_count() {
    let mut spec = agg_spec();
    spec["nodes"][1]["fields"][1] = metric("count_key", "JYS", "COUNT", "C");
    for groups in [json!([]), json!(["", " \t", "\u{1c}"])] {
        spec["nodes"][1]["config"]["groupFields"] = groups;
        let ds = validate_spec(&spec);
        assert!(ds.iter().all(Diag::is_warning), "{ds:?}");
        assert_eq!(ds.len(), 1, "{ds:?}");
        assert_eq!(ds[0].rule, "warn.agg.groupby.empty");
        assert_eq!(ds[0].path, "/nodes/1/config/groupFields");
        assert!(ds[0].message.contains("forwards"), "{ds:?}");
        assert!(generate(&spec).is_ok(), "{ds:?}");
    }

    // With no explicit aggregate declarations this is an ordinary passthrough.
    spec["nodes"][1]["fields"][1]
        .as_object_mut()
        .unwrap()
        .remove("aggType");
    assert!(
        validate_spec(&spec).is_empty(),
        "{:?}",
        validate_spec(&spec)
    );

    // Input conversion still runs in this branch and can consume a shared input.
    let mut wire = result_wire(vec![
        metric("maximum", "amount", "MAX", "N"),
        metric("total", "amount", "SUM", "N"),
    ]);
    wire["dataFlow"]["nodes"]["agg"]["groupFields"] = json!([]);
    let ds = check(&wire);
    assert!(ds.iter().all(Diag::is_warning), "{ds:?}");
    assert_eq!(
        ds.iter()
            .filter(|d| d.rule == "warn.agg.groupby.empty")
            .count(),
        1
    );
    assert_eq!(result_risks(&wire).len(), 1, "{ds:?}");
}

#[test]
fn agg_loader_retained_fields_can_consume_inputs_before_visible_results() {
    for earlier in [
        "hidden",
        "expression",
        "group",
        "default",
        "blank_default",
        "isAggFun",
        "restored",
    ] {
        let mut wire = result_wire(vec![
            metric("maximum", "amount", "MAX", "N"),
            metric("total", "amount", "SUM", "N"),
        ]);
        let agg = &mut wire["dataFlow"]["nodes"]["agg"];
        match earlier {
            "hidden" => agg["fields"][1]["hidden"] = json!(true),
            "expression" => agg["fields"][1]["exp"] = json!("1"),
            "group" => agg["groupFields"] = json!(["group_key", "maximum"]),
            "default" => {
                agg["fields"][1].as_object_mut().unwrap().remove("aggType");
            }
            "blank_default" => agg["fields"][1]["aggType"] = json!(" "),
            "isAggFun" => agg["fields"][1]["isAggFun"] = json!(true),
            "restored" => {
                agg["fields"][1]["invalid"] = json!(true);
                agg["fields"][1]["isOriginalFieldInvalid"] = json!(true);
            }
            _ => unreachable!(),
        }
        let ds = check(&wire);
        assert!(errors(&wire).is_empty(), "{earlier}: {ds:?}");
        let risks = result_risks(&wire);
        assert_eq!(risks.len(), 1, "{earlier}: {ds:?}");
        assert_eq!(risks[0].rule, "warn.agg.inputField.shared");
        assert_eq!(risks[0].path, "/dataFlow/nodes/agg/fields/2/inputField");
        assert!(risks[0].message.contains("maximum"), "{risks:?}");
    }

    // A filtered earlier field is absent before conversion and consumes nothing.
    let mut filtered = result_wire(vec![
        metric("maximum", "amount", "MAX", "N"),
        metric("total", "amount", "SUM", "N"),
    ]);
    filtered["dataFlow"]["nodes"]["agg"]["fields"][1]["invalid"] = json!(true);
    assert!(result_risks(&filtered).is_empty(), "{:?}", check(&filtered));
}

#[test]
fn agg_ordered_consumption_risks_map_to_minimal_spec_edits() {
    for change in [
        "hidden",
        "expression",
        "group",
        "default",
        "physical_fallback",
    ] {
        let mut spec = agg_spec();
        let agg = &mut spec["nodes"][1];
        agg["fields"]
            .as_array_mut()
            .unwrap()
            .push(metric("maximum", "JYS", "MAX", "N"));
        match change {
            "hidden" => agg["fields"][1]["hidden"] = json!(true),
            "expression" => agg["fields"][1]["exp"] = json!("1"),
            "group" => agg["config"]["groupFields"] = json!(["周结束日", "交易数"]),
            "default" => {
                agg["fields"][1].as_object_mut().unwrap().remove("aggType");
            }
            "physical_fallback" => {
                agg["fields"][1]
                    .as_object_mut()
                    .unwrap()
                    .remove("inputField");
            }
            _ => unreachable!(),
        }
        let ds = validate_spec(&spec);
        assert_eq!(ds.len(), 1, "{change}: {ds:?}");
        assert!(ds[0].is_warning(), "{change}: {ds:?}");
        assert_eq!(ds[0].rule, "warn.agg.inputField.shared");
        assert_eq!(ds[0].path, "/nodes/1/fields/2/inputField");
        assert!(generate(&spec).is_ok(), "{change}: {ds:?}");
    }
}

#[test]
fn agg_later_default_or_hidden_grouped_results_still_need_their_inputs() {
    for later in ["default", "group", "hidden_group"] {
        let mut wire = result_wire(vec![
            metric("maximum", "amount", "MAX", "N"),
            metric("total", "amount", "SUM", "N"),
        ]);
        let agg = &mut wire["dataFlow"]["nodes"]["agg"];
        if later == "default" {
            agg["fields"][2].as_object_mut().unwrap().remove("aggType");
        } else {
            agg["groupFields"] = json!(["group_key", "total"]);
            if later == "hidden_group" {
                agg["fields"][2]["hidden"] = json!(true);
            }
        }
        let risks = result_risks(&wire);
        assert_eq!(risks.len(), 1, "{later}: {:?}", check(&wire));
        assert_eq!(risks[0].path, "/dataFlow/nodes/agg/fields/2/inputField");
    }
}

#[test]
fn agg_input_conversion_uses_available_qualified_and_physical_fallbacks_in_order() {
    let baseline = result_wire(vec![
        metric("maximum", "amount", "MAX", "N"),
        metric("total", "amount", "SUM", "N"),
    ]);
    let mut physical = baseline.clone();
    physical["dataFlow"]["nodes"]["agg"]["fields"][2]["dbfield"] = json!("amount_copy");
    assert!(result_risks(&physical).is_empty(), "{:?}", check(&physical));
    physical["dataFlow"]["nodes"]["agg"]["fields"][2]["extractable"] = json!(false);
    assert_eq!(result_risks(&physical).len(), 1, "{:?}", check(&physical));

    let mut qualified = baseline.clone();
    qualified["dataFlow"]["nodes"]["src"]["fields"][3]["name"] = json!("[src].[amount]");
    qualified["dataFlow"]["nodes"]["agg"]["fields"][1]["inputNode"] = json!("src");
    // The first output consumes the qualified field, leaving plain amount for total.
    assert!(
        result_risks(&qualified).is_empty(),
        "{:?}",
        check(&qualified)
    );

    for earlier in [true, false] {
        let mut fallback = baseline.clone();
        let index = if earlier { 1 } else { 2 };
        let field = &mut fallback["dataFlow"]["nodes"]["agg"]["fields"][index];
        field.as_object_mut().unwrap().remove("inputField");
        field["dbfield"] = json!("amount");
        let risks = result_risks(&fallback);
        assert_eq!(risks.len(), 1, "{earlier}: {:?}", check(&fallback));
        assert_eq!(
            risks[0].path,
            if earlier {
                "/dataFlow/nodes/agg/fields/2/inputField"
            } else {
                "/dataFlow/nodes/agg/fields/2/dbfield"
            }
        );
    }
}

#[test]
fn agg_direct_fields_supply_name_inputs_before_physical_fallbacks() {
    for blank in [None, Some(""), Some(" \t"), Some("\u{1c}")] {
        let mut wire = result_wire(vec![
            metric("amount", "amount", "MAX", "N"),
            metric("total", "amount", "SUM", "N"),
        ]);
        let first = &mut wire["dataFlow"]["nodes"]["agg"]["fields"][1];
        match blank {
            None => {
                first.as_object_mut().unwrap().remove("inputField");
            }
            Some(value) => first["inputField"] = json!(value),
        }
        first["extractable"] = json!(false);
        first["exp"] = json!("\u{1c}");
        let risks = result_risks(&wire);
        assert_eq!(risks.len(), 1, "{blank:?}: {:?}", check(&wire));
        assert_eq!(risks[0].path, "/dataFlow/nodes/agg/fields/2/inputField");

        // An actual expression prevents the loader from supplying name as input.
        wire["dataFlow"]["nodes"]["agg"]["fields"][1]["exp"] = json!("1");
        assert!(result_risks(&wire).is_empty(), "{:?}", check(&wire));
    }

    let mut later = result_wire(vec![
        metric("maximum", "amount", "MAX", "N"),
        metric("amount", "amount", "SUM", "N"),
    ]);
    let second = &mut later["dataFlow"]["nodes"]["agg"]["fields"][2];
    second.as_object_mut().unwrap().remove("inputField");
    second["extractable"] = json!(false);
    let risks = result_risks(&later);
    assert_eq!(risks.len(), 1, "{:?}", check(&later));
    assert_eq!(risks[0].path, "/dataFlow/nodes/agg/fields/2/name");

    let mut qualified = result_wire(vec![
        metric("amount", "amount", "MAX", "N"),
        metric("total", "amount", "SUM", "N"),
    ]);
    qualified["dataFlow"]["nodes"]["src"]["fields"][3]["name"] = json!("[src].[amount]");
    let first = &mut qualified["dataFlow"]["nodes"]["agg"]["fields"][1];
    first.as_object_mut().unwrap().remove("inputField");
    first["inputNode"] = json!("src");
    first["extractable"] = json!(false);
    assert!(
        result_risks(&qualified).is_empty(),
        "{:?}",
        check(&qualified)
    );
}

#[test]
fn agg_direct_count_does_not_keep_a_stale_aggregate_expression_flag() {
    for function in ["COUNT", "DISTINCTCOUNT"] {
        for exp in [None, Some(""), Some(" \t"), Some("\u{1c}")] {
            let mut wire = result_wire(vec![metric("count_key", "text_key", function, "C")]);
            let field = &mut wire["dataFlow"]["nodes"]["agg"]["fields"][1];
            field["isAggFun"] = json!(true);
            if let Some(exp) = exp {
                field["exp"] = json!(exp);
            }
            let risks = result_risks(&wire);
            assert_eq!(risks.len(), 1, "{function}/{exp:?}: {:?}", check(&wire));
            assert_eq!(risks[0].rule, "warn.agg.count.type");
            assert_eq!(risks[0].path, "/dataFlow/nodes/agg/fields/1/dataType");
        }
        // With an actual expression the loader keeps isAggFun; its result
        // cannot be inferred from the raw aggregation declaration alone.
        let mut expression = result_wire(vec![metric("count_key", "text_key", function, "C")]);
        let field = &mut expression["dataFlow"]["nodes"]["agg"]["fields"][1];
        field["isAggFun"] = json!(true);
        field["exp"] = json!("TOSTR(COUNT([text_key]))");
        assert!(
            result_risks(&expression).is_empty(),
            "{:?}",
            check(&expression)
        );
    }
}

#[test]
fn agg_count_variants_and_loader_enum_values_are_checked_separately() {
    for function in ["COUNT", "DISTINCTCOUNT"] {
        let wire = result_wire(vec![metric("count_key", "text_key", function, "C")]);
        let risks = result_risks(&wire);
        assert_eq!(risks.len(), 1, "{function}: {:?}", check(&wire));
        assert_eq!(risks[0].rule, "warn.agg.count.type");
        assert_eq!(risks[0].path, "/dataFlow/nodes/agg/fields/1/dataType");
    }
    for function in ["max", "count", "MEDIAN", " COUNT", "\u{a0}"] {
        let mut wire = result_wire(vec![metric("result", "amount", function, "N")]);
        let ds = errors(&wire);
        assert_eq!(ds.len(), 1, "{function}: {ds:?}");
        assert_eq!(ds[0].rule, "agg.aggtype.invalid");
        assert_eq!(ds[0].path, "/dataFlow/nodes/agg/fields/1/aggType");
        wire["dataFlow"]["nodes"]["agg"]["fields"][1]["invalid"] = json!(true);
        assert!(errors(&wire).is_empty(), "{:?}", check(&wire));
        wire["dataFlow"]["nodes"]["agg"]["fields"][1]["isOriginalFieldInvalid"] = json!(true);
        assert_eq!(errors(&wire).len(), 1, "{:?}", check(&wire));
    }
    for blank in ["", " ", "\t\r\n", "\u{1c}"] {
        let wire = result_wire(vec![metric("result", "amount", blank, "N")]);
        assert!(errors(&wire).is_empty(), "{blank:?}: {:?}", check(&wire));
    }
    // Invalid enum text in a mirror is not read by the node field loader.
    let mut mirror = result_wire(vec![metric("result", "amount", "MAX", "N")]);
    mirror["dataFlow"]["nodes"]["agg"]["measures"][0]["aggType"] = json!("max");
    assert!(errors(&mirror).is_empty(), "{:?}", check(&mirror));
}

#[test]
fn agg_count_original_input_lookup_requires_exact_names_despite_conversion_fallbacks() {
    for function in ["COUNT", "DISTINCTCOUNT"] {
        for change in [
            "case",
            "unicode_case",
            "physical",
            "qualified",
            "blank_direct",
            "blank_expression",
        ] {
            let mut wire = result_wire(vec![metric("count_key", "text_key", function, "I")]);
            let nodes = &mut wire["dataFlow"]["nodes"];
            if change == "qualified" {
                nodes["src"]["fields"][1]["name"] = json!("[src].[text_key]");
            } else if change == "unicode_case" {
                nodes["src"]["fields"][1]["name"] = json!("Straße");
            }
            let field = &mut nodes["agg"]["fields"][1];
            match change {
                "case" => field["inputField"] = json!("TEXT_KEY"),
                "unicode_case" => field["inputField"] = json!("STRASSE"),
                "physical" => {
                    field["inputField"] = json!("missing");
                    field["dbfield"] = json!("text_key");
                }
                "qualified" => field["inputNode"] = json!("src"),
                "blank_direct" => {
                    field["inputField"] = json!(" \t");
                    field["dbfield"] = json!("text_key");
                }
                "blank_expression" => {
                    field.as_object_mut().unwrap().remove("inputField");
                    field["exp"] = json!("1");
                    field["dbfield"] = json!("text_key");
                }
                _ => unreachable!(),
            }
            let ds = errors(&wire);
            assert_eq!(ds.len(), 1, "{function}/{change}: {ds:?}");
            assert_eq!(ds[0].rule, "agg.count.inputField");
            assert_eq!(
                ds[0].path,
                if change == "blank_direct" {
                    "/dataFlow/nodes/agg/fields/1/name"
                } else {
                    "/dataFlow/nodes/agg/fields/1/inputField"
                }
            );
            assert!(
                ds[0]
                    .message
                    .contains(if matches!(change, "case" | "unicode_case") {
                        "differs in case"
                    } else if change == "blank_expression" {
                        "no inputField"
                    } else {
                        "is not an upstream logical name"
                    }),
                "{ds:?}"
            );
        }

        let mut matched = result_wire(vec![metric("text_key", "text_key", function, "I")]);
        let field = &mut matched["dataFlow"]["nodes"]["agg"]["fields"][1];
        field.as_object_mut().unwrap().remove("inputField");
        field["exp"] = json!("\u{1c}");
        field["inputNode"] = json!("src");
        field["extractable"] = json!(false);
        assert!(
            check(&matched).is_empty(),
            "{function}: {:?}",
            check(&matched)
        );
    }
}

#[test]
fn agg_count_original_input_lookup_keeps_hidden_grouped_expression_and_restored_fields() {
    for change in ["hidden", "group", "expression", "isAggFun", "restored"] {
        let mut wire = result_wire(vec![metric("count_key", "TEXT_KEY", "COUNT", "I")]);
        let agg = &mut wire["dataFlow"]["nodes"]["agg"];
        match change {
            "hidden" => agg["fields"][1]["hidden"] = json!(true),
            "group" => agg["groupFields"] = json!(["group_key", "count_key"]),
            "expression" => agg["fields"][1]["exp"] = json!("1"),
            "isAggFun" => {
                agg["fields"][1]["exp"] = json!("COUNT([text_key])");
                agg["fields"][1]["isAggFun"] = json!(true);
            }
            "restored" => {
                agg["fields"][1]["invalid"] = json!(true);
                agg["fields"][1]["isOriginalFieldInvalid"] = json!(true);
            }
            _ => unreachable!(),
        }
        let ds = errors(&wire);
        assert_eq!(ds.len(), 1, "{change}: {ds:?}");
        assert_eq!(ds[0].rule, "agg.count.inputField");
        assert_eq!(ds[0].path, "/dataFlow/nodes/agg/fields/1/inputField");
    }
    let mut filtered = result_wire(vec![metric("count_key", "TEXT_KEY", "COUNT", "I")]);
    filtered["dataFlow"]["nodes"]["agg"]["fields"][1]["invalid"] = json!(true);
    assert!(errors(&filtered).is_empty(), "{:?}", check(&filtered));
    let mut mirror = result_wire(vec![metric("count_key", "text_key", "COUNT", "I")]);
    mirror["dataFlow"]["nodes"]["agg"]["measures"][0]["inputField"] = json!("TEXT_KEY");
    assert!(errors(&mirror).is_empty(), "{:?}", check(&mirror));
}

#[test]
fn agg_count_original_input_lookup_needs_grouping_and_known_nonempty_predecessor_fields() {
    let baseline = result_wire(vec![metric("count_key", "TEXT_KEY", "COUNT", "I")]);
    for groups in [json!([]), json!(["", " \t", "\u{1c}"])] {
        let mut wire = baseline.clone();
        wire["dataFlow"]["nodes"]["agg"]["groupFields"] = groups;
        assert!(errors(&wire).is_empty(), "{:?}", check(&wire));
    }
    for unknown in [
        "missing_fields",
        "empty_fields",
        "filtered_fields",
        "multiple_inputs",
    ] {
        let mut wire = baseline.clone();
        let nodes = &mut wire["dataFlow"]["nodes"];
        match unknown {
            "missing_fields" => {
                nodes["src"].as_object_mut().unwrap().remove("fields");
            }
            "empty_fields" => nodes["src"]["fields"] = json!([]),
            "filtered_fields" => {
                for field in nodes["src"]["fields"].as_array_mut().unwrap() {
                    field["invalid"] = json!(true);
                }
            }
            "multiple_inputs" => nodes["agg"]["inputNodes"] = json!(["src", "src"]),
            _ => unreachable!(),
        }
        let ds = check(&wire);
        assert!(
            !ds.iter().any(|d| d.rule == "agg.count.inputField"),
            "{unknown}: {ds:?}"
        );
    }
}

#[test]
fn agg_unprojected_group_risk_requires_a_known_literal_upstream_reference() {
    let mut spec = agg_spec();
    spec["nodes"][1]["config"]["groupFields"] = json!(["week_end"]);
    spec["nodes"][1]["fields"] = json!([metric("count_key", "JYS", "COUNT", "I")]);
    let ds = validate_spec(&spec);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert!(ds[0].is_warning(), "{ds:?}");
    assert_eq!(ds[0].rule, "warn.agg.groupby.unprojected");
    assert_eq!(ds[0].path, "/nodes/1/config/groupFields/0");
    let wire = generate(&spec).unwrap();
    for group in ["missing", "[src].[WEEK_END]"] {
        let mut unknown = wire.clone();
        unknown["dataFlow"]["nodes"]["wk"]["groupFields"] = json!([group]);
        unknown["dataFlow"]["nodes"]["src"]["fields"][0]["name"] = json!(group);
        if group == "missing" {
            unknown["dataFlow"]["nodes"]["src"]["fields"][0]["name"] = json!("WEEK_END");
        }
        let ds = check(&unknown);
        assert!(
            !ds.iter().any(|d| d.rule == "warn.agg.groupby.unprojected"),
            "{group}: {ds:?}"
        );
    }
    let mut projected = agg_spec();
    projected["nodes"][1]["config"]["groupFields"] = json!(["week_end"]);
    projected["nodes"][1]["fields"][0]["name"] = json!("WEEK_END");
    assert!(
        validate_spec(&projected).is_empty(),
        "{:?}",
        validate_spec(&projected)
    );
}

#[test]
fn agg_unprojected_groups_preserve_occurrences_and_retained_unicode_projections() {
    let mut wire = agg_wire("Straße", "Straße", false);
    wire["dataFlow"]["nodes"]["wk"]["groupFields"] = json!(["HELPER", "STRASSE", "helper", "JYS"]);
    wire["dataFlow"]["nodes"]["wk"]["fields"][0]["invalid"] = json!(true);
    for (restored, expected) in [(false, vec![0, 1, 2, 3]), (true, vec![0, 2, 3])] {
        wire["dataFlow"]["nodes"]["wk"]["fields"][0]["isOriginalFieldInvalid"] = json!(restored);
        let paths: Vec<_> = check(&wire)
            .into_iter()
            .filter(|d| d.rule == "warn.agg.groupby.unprojected")
            .map(|d| d.path)
            .collect();
        assert_eq!(
            paths,
            expected
                .iter()
                .map(|index| format!("/dataFlow/nodes/wk/groupFields/{index}"))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn agg_shared_input_risk_does_not_replace_proven_structure_errors() {
    let duplicate = result_wire(vec![
        metric("same", "amount", "MAX", "N"),
        metric("same", "amount", "SUM", "N"),
    ]);
    assert!(
        result_risks(&duplicate).is_empty(),
        "{:?}",
        check(&duplicate)
    );
    assert!(
        errors(&duplicate)
            .iter()
            .any(|d| d.rule == "field.duplicate" && d.path == "/dataFlow/nodes/agg/fields/2/name"),
        "{:?}",
        errors(&duplicate)
    );

    let missing = result_wire(vec![
        metric("maximum", "absent", "MAX", "N"),
        metric("total", "absent", "SUM", "N"),
    ]);
    assert!(result_risks(&missing).is_empty(), "{:?}", check(&missing));
    assert_eq!(
        errors(&missing)
            .iter()
            .filter(|d| d.rule == "field.inputField.missing")
            .count(),
        2,
        "{:?}",
        errors(&missing)
    );
}

#[test]
fn agg_result_risk_warnings_map_to_spec_paths_without_blocking_generation() {
    let mut spec = agg_spec();
    spec["nodes"][1]["fields"][1] = metric("count_key", "JYS", "COUNT", "C");
    spec["nodes"][1]["fields"]
        .as_array_mut()
        .unwrap()
        .push(metric("maximum", "JYS", "MAX", "N"));
    let ds = validate_spec(&spec);
    assert!(ds.iter().all(Diag::is_warning), "{ds:?}");
    assert!(
        ds.iter()
            .any(|d| d.rule == "warn.agg.count.type" && d.path == "/nodes/1/fields/1/dataType"),
        "{ds:?}"
    );
    assert!(
        ds.iter()
            .any(|d| d.rule == "warn.agg.inputField.shared"
                && d.path == "/nodes/1/fields/2/inputField"),
        "{ds:?}"
    );
    assert!(generate(&spec).is_ok(), "{ds:?}");
}

#[test]
fn qualified_groups_use_the_backend_leaf_and_case_sensitive_mapping() {
    let mut spec = agg_spec();
    // Direct keys must bypass their map entry. Qualified keys resolve the
    // last segment before the case-insensitive comparison to the result name.
    for (group, map) in [
        ("周结束日", json!({"周结束日": "wrong"})),
        ("[wk].[周结束日]", json!({})),
        ("[src].[nested].[Week]", json!({"Week": "周结束日"})),
    ] {
        spec["nodes"][1]["config"] = json!({"groupFields":[group], "groupFieldsMap":map});
        let diagnostics = validate_spec(&spec);
        assert!(diagnostics.is_empty(), "{group}: {diagnostics:?}");
        let wire = generate(&spec).unwrap();
        assert!(check(&wire).is_empty(), "{group}");
        assert_eq!(wire["dataFlow"]["nodes"]["wk"]["groupFields"][0], group);
    }
    for (group, map) in [
        ("[src].[WEEK]", json!({"Week":"周结束日"})),
        ("[src].[Week]", json!({"Week":"unrelated"})),
        ("[src] . [Week]", json!({"Week":"周结束日"})),
        ("[src].[]", json!({"":"周结束日"})),
    ] {
        spec["nodes"][1]["config"] = json!({"groupFields":[group], "groupFieldsMap":map});
        let ds = validate_spec(&spec);
        assert!(
            ds.iter()
                .any(|d| d.rule == "agg.groupby.missing" && d.path == "/nodes/1/fields/0/name"),
            "{group}: {ds:?}"
        );
        assert!(generate(&spec).is_err(), "{group}");
    }
}

#[test]
fn invalid_group_map_diagnostics_follow_loading_and_access() {
    // The original loader accepts unused nulls. The query helper requires a
    // string once the contributor substitutes the null for a qualified key.
    for (group, map, bad_path) in [
        ("周结束日", json!({"a/~":null}), None),
        (
            "[s].[a/~]",
            json!({"a/~":null}),
            Some("/dataFlow/nodes/wk/groupFieldsMap/a~1~0"),
        ),
        (
            "周结束日",
            json!({"a/~":7}),
            Some("/dataFlow/nodes/wk/groupFieldsMap/a~1~0"),
        ),
        (
            "周结束日",
            Value::Null,
            Some("/dataFlow/nodes/wk/groupFieldsMap"),
        ),
    ] {
        let wire = mutate(base_wire(), |agg| {
            agg["groupFields"] = json!([group]);
            agg["groupFieldsMap"] = map;
        });
        let ds = errors(&wire);
        let map_errors: Vec<_> = ds
            .iter()
            .filter(|d| d.rule == "agg.groupfieldmap.invalid")
            .map(|d| d.path.as_str())
            .collect();
        assert_eq!(
            map_errors,
            bad_path.into_iter().collect::<Vec<_>>(),
            "{ds:?}"
        );
        if bad_path.is_none() {
            assert!(ds.is_empty(), "{ds:?}");
        }
    }
}

#[test]
fn wire_group_fields_follow_loader_types_and_blank_handling() {
    for (groups, bad_path) in [
        (Value::Null, Some("/dataFlow/nodes/wk/groupFields")),
        (json!("周结束日"), Some("/dataFlow/nodes/wk/groupFields")),
        (
            json!({"field":"周结束日"}),
            Some("/dataFlow/nodes/wk/groupFields"),
        ),
        (
            json!([null, "周结束日", 7]),
            Some("/dataFlow/nodes/wk/groupFields/2"),
        ),
        (json!([null, " \t", "\u{1c}", "周结束日"]), None),
    ] {
        let wire = mutate(base_wire(), |agg| agg["groupFields"] = groups);
        let ds = errors(&wire);
        let paths: Vec<_> = ds
            .iter()
            .filter(|d| d.rule == "agg.groupfields.invalid")
            .map(|d| d.path.as_str())
            .collect();
        assert_eq!(paths, bad_path.into_iter().collect::<Vec<_>>(), "{ds:?}");
        if bad_path.is_none() {
            assert!(ds.is_empty(), "{ds:?}");
        }
    }
    let mut absent = base_wire();
    absent["dataFlow"]["nodes"]["wk"]
        .as_object_mut()
        .unwrap()
        .remove("groupFields");
    assert!(errors(&absent).is_empty(), "{:?}", errors(&absent));
}
