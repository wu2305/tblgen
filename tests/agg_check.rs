use serde_json::{json, Value};
use tblgen::check::check;
use tblgen::decompile::decompile_with_diagnostics;
use tblgen::gen::{generate, validate_spec};
use tblgen::model::Diag;

fn errors(tbl: &Value) -> Vec<Diag> {
    check(tbl).into_iter().filter(|d| !d.is_warning()).collect()
}

fn rules(diags: &[Diag]) -> Vec<String> {
    diags.iter().map(|d| d.rule.clone()).collect()
}

fn agg_wire(group_output: &str, upstream_group: &str, with_map: bool) -> Value {
    let src_fields = json!([
        {"name": upstream_group, "dbfield": upstream_group, "dataType": "D", "isDimension": true},
        {"name": "JYS", "dbfield": "JYS", "dataType": "N", "isDimension": false, "length": 18, "decimal": 2},
        {"name": "HELPER", "dbfield": "HELPER", "dataType": "C", "isDimension": true}
    ]);
    let group_field = json!({
        "name": group_output,
        "dbfield": "WEEK_END_OUT",
        "dataType": "D",
        "isDimension": true,
        "inputField": upstream_group
    });
    let hidden_helper = json!({
        "name": "辅助字段",
        "dbfield": "HELPER",
        "dataType": "C",
        "isDimension": true,
        "inputField": "HELPER",
        "hidden": true
    });
    let measure_field = json!({
        "name": "交易数",
        "dbfield": "JYS",
        "dataType": "N",
        "isDimension": false,
        "length": 18,
        "decimal": 2,
        "inputField": "JYS",
        "aggType": "SUM"
    });
    let output_group = json!({
        "name": group_output,
        "dbfield": "WEEK_END_OUT",
        "dataType": "D",
        "isDimension": true,
        "inputField": group_output
    });
    let output_measure = json!({
        "name": "交易数",
        "dbfield": "JYS",
        "dataType": "N",
        "isDimension": false,
        "length": 18,
        "decimal": 2,
        "inputField": "交易数",
        "aggType": "SUM"
    });
    let mut agg = json!({
        "id": "wk",
        "type": "Agg",
        "alias": "wk",
        "inputNodes": ["src"],
        "groupFields": [group_output],
        "fields": [group_field.clone(), hidden_helper.clone(), measure_field.clone()],
        "dimensions": [group_field.clone(), hidden_helper.clone()],
        "measures": [measure_field.clone()]
    });
    if with_map {
        agg["groupFieldsMap"] = json!({group_output: upstream_group});
    }
    json!({
        "version": "4.19.0",
        "properties": {"modelDataType": "DataFlow", "extractDataEnabled": false},
        "dimensions": [output_group.clone()],
        "measures": [output_measure.clone()],
        "dataFlow": {"nodes": {
            "src": {"id": "src", "type": "FileInput", "alias": "src", "fileName": "x", "fields": src_fields},
            "wk": agg,
            "default": {
                "id": "default", "type": "Output", "alias": "out", "inputNodes": ["wk"],
                "fields": [output_group.clone(), output_measure.clone()],
                "dimensions": [output_group],
                "measures": [output_measure]
            }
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
fn agg_groupfieldsmap_decompiles_as_typed_and_spec_validation_uses_same_rules() {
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
    bad["nodes"][1]["config"]["groupFieldsMap"]["周结束日"] = json!("NO_SUCH_FIELD");
    let ds: Vec<_> = validate_spec(&bad)
        .into_iter()
        .filter(|d| !d.is_warning())
        .collect();
    assert!(
        ds.iter().any(|d| d.rule == "agg.groupfieldsmap.input"
            && d.path == "/nodes/1/config/groupFieldsMap/周结束日"),
        "{ds:?}"
    );
}

#[test]
fn agg_accepts_aliased_map_default_identity_hidden_helpers_global_and_max_dimension() {
    // Aliased grouping: output display name differs from the upstream field.
    assert!(
        errors(&base_wire()).is_empty(),
        "{:?}",
        errors(&base_wire())
    );

    // Legal default mapping: without groupFieldsMap the group name itself is
    // the upstream field name.
    assert!(errors(&agg_wire("WEEK_END", "WEEK_END", false)).is_empty());

    // Global aggregation: no grouping keys and no direct visible dimension.
    let mut global = base_wire();
    let wk = &mut global["dataFlow"]["nodes"]["wk"];
    wk["groupFields"] = json!([]);
    wk.as_object_mut().unwrap().remove("groupFieldsMap");
    for array in ["fields", "dimensions"] {
        wk[array]
            .as_array_mut()
            .unwrap()
            .retain(|f| f["name"] != "周结束日");
    }
    global["dimensions"] = json!([]);
    let out = &mut global["dataFlow"]["nodes"]["default"];
    out["fields"]
        .as_array_mut()
        .unwrap()
        .retain(|f| f["name"] != "周结束日");
    out.as_object_mut().unwrap().remove("dimensions");
    assert!(errors(&global).is_empty(), "{:?}", errors(&global));

    // A visible text/date dimension with explicit MAX is an aggregate, not a
    // direct projection; it need not appear in groupFields.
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
fn agg_rejects_group_field_removed_while_output_and_map_still_declare_it() {
    let bad = mutate(base_wire(), |wk| {
        wk["groupFields"] = json!([]);
    });
    let ds = errors(&bad);
    let rs = rules(&ds);
    assert!(rs.contains(&"agg.groupby.missing".to_string()), "{ds:?}");
    assert!(
        rs.contains(&"agg.groupfieldsmap.orphan".to_string()),
        "{ds:?}"
    );
    assert!(
        ds.iter()
            .any(|d| d.path.contains("/dataFlow/nodes/wk") && d.message.contains("周结束日")),
        "{ds:?}"
    );
}

#[test]
fn agg_rejects_missing_nonidentity_groupfieldsmap_entry() {
    let bad = mutate(base_wire(), |wk| {
        wk["groupFieldsMap"] = json!({});
    });
    let ds = errors(&bad);
    assert!(
        ds.iter()
            .any(|d| d.rule == "agg.groupfieldsmap.missing" && d.message.contains("周结束日")),
        "{ds:?}"
    );
}

#[test]
fn agg_rejects_missing_identity_groupfieldsmap_entry_when_map_is_present() {
    // Deleting one item from an existing map is invalid even for an identity
    // mapping; omitting the whole groupFieldsMap property remains the legal
    // legacy default covered by the acceptance test above.
    let bad = mutate(agg_wire("WEEK_END", "WEEK_END", true), |wk| {
        wk["groupFieldsMap"] = json!({});
    });
    let ds = errors(&bad);
    assert!(
        ds.iter().any(|d| d.rule == "agg.groupfieldsmap.missing"
            && d.path == "/dataFlow/nodes/wk/groupFields/0"
            && d.message.contains("WEEK_END")),
        "{ds:?}"
    );
}

#[test]
fn agg_rejects_groupfieldsmap_value_missing_upstream() {
    let bad = mutate(base_wire(), |wk| {
        wk["groupFieldsMap"]["周结束日"] = json!("NO_SUCH_FIELD");
    });
    let ds = errors(&bad);
    assert!(
        ds.iter().any(|d| d.rule == "agg.groupfieldsmap.input"
            && d.path == "/dataFlow/nodes/wk/groupFieldsMap/周结束日"
            && d.message.contains("NO_SUCH_FIELD")),
        "{ds:?}"
    );
}

#[test]
fn agg_rejects_conflicting_aggtype_between_fields_and_measures() {
    let bad = mutate(base_wire(), |wk| {
        wk["measures"][0]["aggType"] = json!("MAX");
    });
    let ds = errors(&bad);
    assert!(
        ds.iter().any(|d| d.rule == "agg.aggtype.conflict"
            && d.path == "/dataFlow/nodes/wk/measures/0/aggType"
            && d.message.contains("SUM")
            && d.message.contains("MAX")),
        "{ds:?}"
    );
}

#[test]
fn agg_rejects_measure_declared_in_fields_but_missing_from_measures() {
    let bad = mutate(base_wire(), |wk| {
        wk["measures"] = json!([]);
    });
    let ds = errors(&bad);
    assert!(
        ds.iter().any(|d| d.rule == "agg.partition.missing"
            && d.path == "/dataFlow/nodes/wk/fields/2/name"
            && d.message.contains("交易数")),
        "{ds:?}"
    );
}

#[test]
fn agg_rejects_inputfield_missing_upstream_once_for_mirror_copies() {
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
    assert!(matches[0].message.contains("wk"));
    assert!(matches[0].message.contains("交易数"));
    assert!(matches[0].message.contains("NO_SUCH_FIELD"));
}
