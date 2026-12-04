//! Designer-local edits must survive a typed round trip without leaking into
//! the next projection. Unsupported edits retain the raw fidelity boundary.

use serde_json::{json, Value};
use tblgen::{decompile, generate, validate_spec};

fn intent() -> Value {
    json!({"name":"key_count","aggType":"COUNT","hidden":false,
        "dataType":"I","length":19,"decimal":0,"isDimension":false})
}

fn spec() -> Value {
    json!({"format":1,"properties":{"extractDataEnabled":false},"nodes":[
        {"key":"src","type":"Script","config":{"scriptName":"synthetic.action.ts"},"fields":[
            {"name":"groupkey","dataType":"C","isDimension":true,"length":16},
            {"name":"text_key","dataType":"C","isDimension":true,"length":32}
        ]},
        {"key":"agg","type":"Agg","inputs":["src"],"config":{"groupFields":["GROUPKEY"]},"fields":[
            {"name":"groupkey","inputField":"groupkey","dataType":"C","isDimension":true,"length":16},
            {"name":"key_count","inputField":"text_key","dbfield":"KEY_COUNT","dataType":"I","isDimension":false,
             "length":19,"decimal":0,"aggType":"COUNT","modifiedInfo":intent()}
        ]},
        {"key":"out","type":"Output","inputs":["agg"]}
    ]})
}

#[test]
fn typed_local_edits_roundtrip_without_inheriting_local_intent() {
    let wire = generate(&spec()).unwrap();
    assert_eq!(
        wire["dataFlow"]["nodes"]["agg"]["fields"][1]["modifiedInfo"],
        intent()
    );
    assert_eq!(
        wire["dataFlow"]["nodes"]["agg"]["measures"][0]["modifiedInfo"],
        intent()
    );
    for field in [
        &wire["dataFlow"]["nodes"]["default"]["fields"][1],
        &wire["dataFlow"]["nodes"]["default"]["measures"][0],
        &wire["measures"][0],
    ] {
        assert!(field.get("modifiedInfo").is_none(), "{field}");
        assert_eq!(field["aggType"], "COUNT", "{field}");
        assert_eq!(field["dataType"], "I");
    }
    let recovered = decompile(&wire).unwrap();
    assert!(
        recovered["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|n| n.get("rawNode").is_none()),
        "{recovered}"
    );
    assert_eq!(generate(&recovered).unwrap(), wire);

    // A different projection may explicitly own its own edit map. Clearing an
    // inherited map must not erase this declaration.
    let mut explicit = spec();
    explicit["nodes"][2]["fields"] = json!([
        {"name":"count_out","inputField":"key_count","dataType":"I","isDimension":false,
         "modifiedInfo":{"name":"count_out","hidden":false}}
    ]);
    let output = generate(&explicit).unwrap();
    assert_eq!(
        output["dataFlow"]["nodes"]["default"]["fields"][0]["modifiedInfo"],
        json!({"name":"count_out","hidden":false})
    );
}

#[test]
fn aggregate_expression_markers_roundtrip_and_stay_in_their_projection() {
    for marker in [true, false] {
        let mut input = spec();
        input["nodes"][1]["fields"][1]["exp"] = json!("COUNT([text_key])");
        input["nodes"][1]["fields"][1]["isAggFun"] = json!(marker);
        input["nodes"]
            .as_array_mut()
            .unwrap()
            .insert(2, json!({"key":"select","type":"Select","inputs":["agg"]}));
        input["nodes"][3]["inputs"] = json!(["select"]);
        let wire = generate(&input).unwrap();
        for array in ["fields", "measures"] {
            let field = wire["dataFlow"]["nodes"]["agg"][array]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["name"] == "key_count")
                .unwrap();
            assert_eq!(field["isAggFun"], marker);
            assert_eq!(field["exp"], "COUNT([text_key])");
        }
        for key in ["select", "default"] {
            for array in ["fields", "measures"] {
                for field in wire["dataFlow"]["nodes"][key][array].as_array().unwrap() {
                    assert!(field.get("isAggFun").is_none(), "{field}");
                    assert!(field.get("exp").is_none(), "{field}");
                }
            }
        }
        assert!(wire["measures"][0].get("isAggFun").is_none());
        let recovered = decompile(&wire).unwrap();
        assert!(
            recovered["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|node| node.get("rawNode").is_none()),
            "{recovered}"
        );
        assert_eq!(generate(&recovered).unwrap(), wire);
    }
}

#[test]
fn explicit_downstream_expression_keeps_its_own_aggregate_marker() {
    for marker in [true, false] {
        let mut input = spec();
        input["nodes"][1]["fields"][1]["exp"] = json!("COUNT([text_key])");
        input["nodes"][1]["fields"][1]["isAggFun"] = json!(!marker);
        input["nodes"][2]["fields"] = json!([
            {"name":"next_count","dataType":"I","isDimension":false,
             "exp":"MAX([key_count])","isAggFun":marker}
        ]);
        let wire = generate(&input).unwrap();
        for field in [
            &wire["dataFlow"]["nodes"]["default"]["fields"][0],
            &wire["dataFlow"]["nodes"]["default"]["measures"][0],
            &wire["measures"][0],
        ] {
            assert_eq!(field["isAggFun"], marker);
            assert_eq!(field["exp"], "MAX([key_count])");
        }
        assert_eq!(generate(&decompile(&wire).unwrap()).unwrap(), wire);
    }
}

#[test]
fn aggregate_marker_is_boolean_only_and_not_an_add_field_payload() {
    for value in [json!(null), json!(0), json!("true"), json!([]), json!({})] {
        let mut bad = spec();
        bad["nodes"][1]["fields"][1]["isAggFun"] = value;
        assert!(validate_spec(&bad)
            .iter()
            .any(|diag| diag.path == "/nodes/1/fields/1/isAggFun"
                && diag.rule == "structure.field.type"));
        assert!(generate(&bad).is_err());
    }
    let bad_step = json!({"format":1,"nodes":[
        spec()["nodes"][0],
        {"key":"step","type":"Select","inputs":["src"],"steps":[
            {"type":"AddField","fields":["copy"],"addField":{
                "name":"copy","dataType":"C","isDimension":true,
                "exp":"[text_key]","isAggFun":true}}
        ]},
        {"key":"out","type":"Output","inputs":["step"]}
    ]});
    assert!(validate_spec(&bad_step)
        .iter()
        .any(|diag| diag.path == "/nodes/1/steps/0/addField/isAggFun"
            && diag.rule == "structure.step.payload.key"));
    assert!(generate(&bad_step).is_err());

    let schema = tblgen::schema::schema_document();
    assert_eq!(
        schema["schema"]["$defs"]["field"]["properties"]["isAggFun"],
        json!({"type":"boolean"})
    );
    let join = schema["schema"]["oneOf"][0]["properties"]["nodes"]["items"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["properties"]["type"]["const"] == "Join")
        .unwrap();
    assert_eq!(
        join["properties"]["fields"]["items"]["properties"]["isAggFun"],
        json!({"type":"boolean"})
    );
    assert!(
        schema["schema"]["$defs"]["payloads"]["step"]["addField"]["properties"]
            .get("isAggFun")
            .is_none()
    );
}

#[test]
fn malformed_saved_aggregate_markers_keep_their_raw_values() {
    for marker in [json!("true"), json!(1), json!(null)] {
        let mut wire = generate(&spec()).unwrap();
        for array in ["fields", "measures"] {
            let field = wire["dataFlow"]["nodes"]["agg"][array]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|field| field["name"] == "key_count")
                .unwrap();
            field["isAggFun"] = marker.clone();
        }
        let recovered = decompile(&wire).unwrap();
        assert!(recovered["nodes"]
            .as_array()
            .expect("unsupported marker should remain a local rawNode")
            .iter()
            .any(|node| node["key"] == "agg" && node.get("rawNode").is_some()));
        assert_eq!(generate(&recovered).unwrap(), wire);
    }
}

#[test]
fn modification_shape_and_types_are_closed_at_exact_paths() {
    for (value, suffix, rule) in [
        (json!(false), "", "structure.field.type"),
        (json!({"length":"19"}), "/length", "structure.field.type"),
        (json!({"decimal":false}), "/decimal", "structure.field.type"),
        (json!({"hidden":"false"}), "/hidden", "structure.field.type"),
        (
            json!({"isDimension":0}),
            "/isDimension",
            "structure.field.type",
        ),
        (json!({"aggType":[]}), "/aggType", "structure.field.type"),
        (json!({"name":null}), "/name", "structure.field.type"),
        (json!({"name":""}), "/name", "field.required"),
        (json!({"dataType":""}), "/dataType", "field.required"),
        (
            json!({"aggType":"count"}),
            "/aggType",
            "field.aggType.domain",
        ),
        (json!({"aggType":""}), "/aggType", "field.aggType.domain"),
        (
            json!({"dataType":"INT"}),
            "/dataType",
            "field.dataType.domain",
        ),
        (
            json!({"inputField":"text_key"}),
            "/inputField",
            "structure.field.key",
        ),
        (
            json!({"modifiedInfo":{}}),
            "/modifiedInfo",
            "structure.field.key",
        ),
        (json!({"isAggFun":true}), "/isAggFun", "structure.field.key"),
        (
            json!({"unknown/key":true}),
            "/unknown~1key",
            "structure.field.key",
        ),
    ] {
        let mut bad = spec();
        bad["nodes"][1]["fields"][1]["modifiedInfo"] = value;
        let path = format!("/nodes/1/fields/1/modifiedInfo{suffix}");
        let diags = validate_spec(&bad);
        assert!(
            diags.iter().any(|d| d.path == path && d.rule == rule),
            "{path}: {diags:?}"
        );
        assert!(generate(&bad).is_err(), "{bad}");
    }
    let schema = tblgen::schema::schema_document();
    let join = schema["schema"]["oneOf"][0]["properties"]["nodes"]["items"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["properties"]["type"]["const"] == "Join")
        .unwrap();
    for object in [
        &schema["schema"]["$defs"]["field"]["properties"]["modifiedInfo"],
        &join["properties"]["fields"]["items"]["properties"]["modifiedInfo"],
    ] {
        assert_eq!(object["type"], "object");
        assert_eq!(object["additionalProperties"], false);
        assert_eq!(object["properties"].as_object().unwrap().len(), 7);
        assert!(object["properties"].get("modifiedInfo").is_none());
    }
    let add_field = &schema["schema"]["$defs"]["payloads"]["step"]["addField"];
    assert_eq!(add_field["additionalProperties"], false);
    assert!(add_field["properties"].get("modifiedInfo").is_none());
    let bad_step = json!({"format":1,"nodes":[
        spec()["nodes"][0],
        {"key":"step","type":"Select","inputs":["src"],"steps":[
            {"type":"AddField","fields":["copy"],"addField":{
                "name":"copy","dataType":"C","isDimension":true,"exp":"[text_key]",
                "modifiedInfo":{"name":"stale"}}}
        ]},
        {"key":"out","type":"Output","inputs":["step"]}
    ]});
    assert!(validate_spec(&bad_step)
        .iter()
        .any(|d| d.rule == "structure.step.payload.key"
            && d.path == "/nodes/1/steps/0/addField/modifiedInfo"));
    assert!(generate(&bad_step).is_err());
}

#[test]
fn unsupported_designer_edits_are_preserved_via_raw_fallback() {
    let mut wire = generate(&spec()).unwrap();
    for array in ["fields", "measures"] {
        let field = wire["dataFlow"]["nodes"]["agg"][array]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|f| f["name"] == "key_count")
            .unwrap();
        field["modifiedInfo"]["designerExtension"] = json!({"keep":[1,"x"]});
    }
    let recovered = decompile(&wire).unwrap();
    let nodes = recovered["nodes"]
        .as_array()
        .expect("unknown local edits should stay a local rawNode");
    assert!(nodes
        .iter()
        .any(|node| node["key"] == "agg" && node.get("rawNode").is_some()));
    assert!(nodes
        .iter()
        .filter(|node| node["key"] != "agg")
        .all(|node| node.get("rawNode").is_none()));
    assert_eq!(generate(&recovered).unwrap(), wire);
}
