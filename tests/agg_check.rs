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

    // Global aggregation and explicit MAX dimensions remain legal.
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
    let bad = mutate(base_wire(), |wk| wk["groupFields"] = json!([]));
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
        wk["measures"][0]["inputField"] = json!("NO_SUCH_FIELD");
    });
    let ds = errors(&bad);
    let matches: Vec<_> = ds
        .iter()
        .filter(|d| d.rule == "field.inputField.missing")
        .collect();
    assert_eq!(matches.len(), 1, "{ds:?}");
    assert_eq!(matches[0].path, "/dataFlow/nodes/wk/fields/2/inputField");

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
