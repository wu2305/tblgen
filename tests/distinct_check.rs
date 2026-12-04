use serde_json::{json, Value};
use tblgen::check::check;
use tblgen::gen::{generate, generate_with_diagnostics, validate_spec};
use tblgen::model::Diag;

fn errors(diags: &[Diag]) -> Vec<&Diag> {
    diags.iter().filter(|d| !d.is_warning()).collect()
}

fn has_rule(diags: &[Diag], rule: &str) -> bool {
    diags.iter().any(|d| d.rule == rule)
}

fn field(name: &str) -> Value {
    json!({"name":name,"dataType":"C","isDimension":true})
}

fn distinct_spec(fields: Vec<Value>) -> Value {
    json!({
        "format": 1,
        "properties": {"extractDataEnabled": false},
        "nodes": [
            {"key":"src","type":"FileInput","alias":"src",
             "config":{"fileName":"orders.xlsx#Sheet1"},
             "fields":[field("订单号"),field("记录时间")]},
            {"key":"dedup","type":"Distinct","alias":"dedup","inputs":["src"],
             "config":{
                 "distinctFields":["订单号"],
                 "distinctSorts":[{"exp":"记录时间","type":"desc"}]
             },
             "fields":fields},
            {"key":"out","type":"Output","alias":"out","inputs":["dedup"]}
        ]
    })
}

#[test]
fn distinct_node_generates_passthrough_fields_and_wire_config() {
    let spec = distinct_spec(vec![field("订单号"), field("记录时间")]);
    let (wire, diags) = generate_with_diagnostics(&spec);
    assert!(wire.is_some(), "{diags:?}");
    let wire = wire.unwrap();
    let node = wire.pointer("/dataFlow/nodes/dedup").unwrap();
    assert_eq!(node["distinctFields"], json!(["订单号"]));
    assert_eq!(
        node["distinctSorts"],
        json!([{"exp":"记录时间","type":"desc"}])
    );
    assert_eq!(node["fields"].as_array().unwrap().len(), 2);
    assert_eq!(node["fields"][0]["inputField"], "订单号");
    assert!(node["fields"][0].get("inputNode").is_none());
    assert!(errors(&check(&wire)).is_empty(), "{:?}", check(&wire));
}

#[test]
fn distinct_node_rejects_declared_field_missing_from_input() {
    let spec = distinct_spec(vec![field("订单号"), field("不存在")]);
    let (wire, diags) = generate_with_diagnostics(&spec);
    assert!(wire.is_none());
    let missing = diags
        .iter()
        .find(|d| d.rule == "field.notfound")
        .unwrap_or_else(|| panic!("missing field.notfound in {diags:?}"));
    assert_eq!(missing.path, "/nodes/1/fields/1");
}

fn distinct_wire(input_field: Option<&str>) -> Value {
    let mut dedup_field = field("订单号");
    if let Some(input_field) = input_field {
        dedup_field["inputField"] = json!(input_field);
    }
    json!({"properties":{"modelDataType":"DataFlow"},"dataFlow":{"nodes":{
        "src":{"id":"src","type":"FileInput","alias":"src","fileName":"orders.xlsx#Sheet1",
               "fields":[field("订单号"),field("记录时间")]},
        "dedup":{"id":"dedup","type":"Distinct","alias":"dedup","inputNodes":["src"],
                 "distinctFields":["订单号"],
                 "fields":[dedup_field,field("记录时间")]},
        "default":{"id":"default","type":"Output","alias":"out","inputNodes":["dedup"],"fields":[]}
    }}})
}

#[test]
fn wire_distinct_explicit_inputfield_is_checked_while_implicit_shape_is_conservative() {
    // Server execution for an independent Distinct node is still unproven;
    // omitted inputField therefore remains conservative rather than a hard error.
    let good = distinct_wire(None);
    assert!(
        !has_rule(&check(&good), "field.inputField.missing"),
        "{:?}",
        check(&good)
    );

    let bad = distinct_wire(Some("不存在"));
    assert!(
        has_rule(&check(&bad), "field.inputField.missing"),
        "{:?}",
        check(&bad)
    );
}

fn select_distinct_wire(step_field: &str) -> Value {
    json!({"properties":{"modelDataType":"DataFlow"},"dataFlow":{"nodes":{
        "src":{"id":"src","type":"FileInput","alias":"src","fileName":"orders.xlsx#Sheet1",
               "fields":[field("订单号"),field("记录时间")]},
        "sel":{"id":"sel","type":"Select","alias":"sel","inputNodes":["src"],
               "fields":[field("订单号"),field("记录时间")],
               "steps":[{"type":"Distinct","fields":[step_field]}]},
        "default":{"id":"default","type":"Output","alias":"out","inputNodes":["sel"],"fields":[]}
    }}})
}

#[test]
fn wire_select_distinct_step_checks_against_tracked_fields() {
    let good = select_distinct_wire("订单号");
    assert!(
        !has_rule(&check(&good), "err.dataflow.stepField.notfound"),
        "{:?}",
        check(&good)
    );

    let bad = select_distinct_wire("不存在");
    let diags = check(&bad);
    let missing = diags
        .iter()
        .find(|d| d.rule == "err.dataflow.stepField.notfound")
        .unwrap_or_else(|| panic!("missing stepField.notfound in {diags:?}"));
    assert_eq!(missing.path, "/dataFlow/nodes/sel/steps/0/fields/0");
}

#[test]
fn typed_select_distinct_requires_rawstep_escape() {
    let base = json!({
        "format":1,
        "properties":{"extractDataEnabled":false},
        "nodes":[
            {"key":"src","type":"FileInput","config":{"fileName":"orders.xlsx#Sheet1"},
             "fields":[field("订单号")]},
            {"key":"sel","type":"Select","inputs":["src"],"fields":[field("订单号")],
             "steps":[{"type":"Distinct","fields":["订单号"]}]},
            {"key":"out","type":"Output","inputs":["sel"]}
        ]
    });
    assert!(has_rule(&validate_spec(&base), "coverage.step.unknown"));

    let mut raw = base;
    raw["nodes"][1]["steps"][0] = json!({"rawStep":{"type":"Distinct","fields":["订单号"]}});
    let wire = generate(&raw).unwrap();
    assert_eq!(
        wire.pointer("/dataFlow/nodes/sel/steps/0/type").unwrap(),
        "Distinct"
    );
}

#[test]
fn distinct_config_shape_is_closed_and_typed() {
    let mut spec = distinct_spec(vec![field("订单号")]);
    spec["nodes"][1]["config"]["distinctFields"] = json!("订单号");
    assert!(has_rule(&validate_spec(&spec), "structure.config"));

    let mut spec = distinct_spec(vec![field("订单号")]);
    spec["nodes"][1]["config"]["distinctSorts"] = json!([{"exp":"记录时间"}]);
    assert!(has_rule(&validate_spec(&spec), "field.required"));

    let mut spec = distinct_spec(vec![field("订单号")]);
    spec["nodes"][1]["config"]["distinctSorts"] =
        json!([{"exp":"记录时间","type":"desc","extra":true}]);
    assert!(has_rule(&validate_spec(&spec), "structure.config.key"));
}
