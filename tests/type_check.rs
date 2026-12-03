use serde_json::{json, Value};
use tblgen::check::check;
use tblgen::gen::generate_with_diagnostics;
use tblgen::model::Diag;

fn rules(diags: &[Diag]) -> Vec<&str> {
    diags.iter().map(|d| d.rule.as_str()).collect()
}

fn field(name: &str, data_type: &str) -> Value {
    json!({"name":name,"dataType":data_type,"isDimension":true,"length":30,"decimal":0})
}

fn select_type_spec(select_data_type: &str, steps: Value) -> Value {
    json!({
        "format":1,
        "properties":{"extractDataEnabled":false},
        "nodes":[
            {"key":"src","type":"FileInput","alias":"src","config":{"fileName":"orders.xlsx#Sheet1"},
             "fields":[field("间夜数","C"),field("客源渠道","C")]},
            {"key":"sel","type":"Select","alias":"sel","inputs":["src"],"steps":steps,
             "fields":[{"name":"间夜数","dataType":select_data_type,"isDimension":false,"length":18,"decimal":2},field("客源渠道","C")]},
            {"key":"out","type":"Output","alias":"out","inputs":["sel"]}
        ]
    })
}

#[test]
fn datatype_domain_rejects_long_names_and_warns_unknown_single_codes() {
    let invalid = select_type_spec("INVALID", json!([]));
    let (_, diags) = generate_with_diagnostics(&invalid);
    assert!(
        diags
            .iter()
            .any(|d| d.rule == "field.dataType.domain" && !d.is_warning()),
        "{:?}",
        rules(&diags)
    );

    let unknown = select_type_spec("Z", json!([]));
    let (_, diags) = generate_with_diagnostics(&unknown);
    assert_eq!(
        diags
            .iter()
            .filter(|d| d.rule == "warn.field.dataType.unknown")
            .count(),
        1,
        "{:?}",
        rules(&diags)
    );
    assert!(
        !diags.iter().any(|d| d.rule == "field.dataType.domain"),
        "{:?}",
        rules(&diags)
    );
}

#[test]
fn select_declared_type_without_refactor_warns_as_unconverted() {
    let spec = select_type_spec("N", json!([]));
    let (wire, diags) = generate_with_diagnostics(&spec);
    assert!(wire.is_some(), "{diags:?}");
    assert!(
        diags
            .iter()
            .any(|d| d.rule == "warn.field.type.unconverted"),
        "{:?}",
        rules(&diags)
    );
    let wire_diags = check(&wire.unwrap());
    let hit = wire_diags
        .iter()
        .find(|d| d.rule == "warn.field.type.unconverted")
        .unwrap_or_else(|| panic!("missing conversion warning in {wire_diags:?}"));
    assert_eq!(hit.path, "/dataFlow/nodes/sel/fields/0/dataType");
}

#[test]
fn refactor_datatype_is_a_real_conversion_and_suppresses_the_warning() {
    let spec = select_type_spec(
        "N",
        json!([{"type":"Refactor","fields":["间夜数"],"refactor":{"dataType":"N"}}]),
    );
    let (wire, diags) = generate_with_diagnostics(&spec);
    assert!(wire.is_some(), "{diags:?}");
    let wire_diags = check(&wire.unwrap());
    assert!(
        !wire_diags
            .iter()
            .any(|d| d.rule == "warn.field.type.unconverted"),
        "{wire_diags:?}"
    );
}

#[test]
fn calculated_expression_is_not_treated_as_a_plain_unconverted_projection() {
    let mut spec = select_type_spec("N", json!([]));
    spec["nodes"][1]["steps"] = json!([{"type":"AddField","fields":["间夜数N"],
        "addField":{"name":"间夜数N","dataType":"N","isDimension":false,"exp":"tonum([间夜数])"}}]);
    spec["nodes"][1]["fields"] = json!([
        field("间夜数","C"),
        field("客源渠道","C"),
        {"name":"间夜数N","dataType":"N","isDimension":false,"length":18,"decimal":2}
    ]);
    let (wire, diags) = generate_with_diagnostics(&spec);
    assert!(wire.is_some(), "{diags:?}");
    let wire_diags = check(&wire.unwrap());
    assert!(
        !wire_diags
            .iter()
            .any(|d| d.rule == "warn.field.type.unconverted"),
        "{wire_diags:?}"
    );
}

#[test]
fn identity_expression_declared_numeric_still_warns_as_unconverted() {
    let mut spec = select_type_spec("N", json!([]));
    spec["nodes"][1]["steps"] = json!([{"type":"AddField","fields":["间夜数N"],
        "addField":{"name":"间夜数N","dataType":"N","isDimension":false,"exp":"[间夜数]"}}]);
    spec["nodes"][1]["fields"] = json!([
        field("间夜数","C"),
        field("客源渠道","C"),
        {"name":"间夜数N","dataType":"N","isDimension":false,"length":18,"decimal":2}
    ]);
    let (wire, diags) = generate_with_diagnostics(&spec);
    assert!(wire.is_some(), "{diags:?}");
    let wire_diags = check(&wire.unwrap());
    assert!(
        wire_diags
            .iter()
            .any(|d| d.rule == "warn.field.type.unconverted"),
        "{wire_diags:?}"
    );
}

#[test]
fn json_and_other_are_platform_field_types() {
    for data_type in ["J", "U"] {
        let spec = select_type_spec(data_type, json!([]));
        let (_, diags) = generate_with_diagnostics(&spec);
        assert!(
            !diags
                .iter()
                .any(|d| d.rule == "warn.field.dataType.unknown"),
            "{data_type}: {:?}",
            rules(&diags)
        );
    }
}
