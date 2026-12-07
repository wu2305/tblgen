use serde_json::json;
use tblgen::{decompile_with_diagnostics, generate};

#[test]
fn generated_roundtrip_ignores_timestamps_only_at_node_roots() {
    let base = generate(&json!({
        "format": 1,
        "nodes": [
            {
                "key": "source",
                "type": "FileInput",
                "config": {"fileName": "input.csv"},
                "fields": [{"name": "x", "dataType": "C", "isDimension": true}]
            },
            {"key": "default", "type": "Output", "inputs": ["source"]}
        ]
    }))
    .unwrap();

    let mut table_metadata = base.clone();
    table_metadata["lastModifyTime"] = json!("table value");
    let mut nested_metadata = base;
    nested_metadata["dataFlow"]["nodes"]["source"]["metadata"] = json!([
        {"lastModifyTime": "nested value"}
    ]);

    for (location, expected) in [("table", table_metadata), ("nested", nested_metadata)] {
        for timestamp in [json!("cache value"), json!(null)] {
            let mut saved = expected.clone();
            saved["dataFlow"]["nodes"]["source"]["lastModifyTime"] = timestamp.clone();
            saved["dataFlow"]["nodes"]["default"]["lastModifyTime"] = timestamp;

            let (spec, diagnostics) = decompile_with_diagnostics(&saved).unwrap();
            assert!(
                spec["nodes"].is_array(),
                "{location} metadata must still allow generated form: {diagnostics:?}"
            );
            let regenerated = generate(&spec).unwrap();
            assert_eq!(regenerated, expected, "{location} metadata must survive");
            assert_eq!(decompile_with_diagnostics(&regenerated).unwrap().0, spec);
        }
    }
}

#[test]
fn generated_roundtrip_preserves_subprocess_last_modify_time() {
    let field = json!({"name": "x", "dataType": "C", "isDimension": true});
    let base = generate(&json!({
        "format": 1,
        "nodes": [
            {
                "key": "source",
                "type": "FileInput",
                "config": {"fileName": "input.csv"},
                "fields": [field.clone()]
            },
            {
                "key": "subprocess",
                "type": "SubProcess",
                "config": {"subProcessId": "process"},
                "fields": [field]
            },
            {"key": "default", "type": "Output", "inputs": ["subprocess"]}
        ],
        "subProcesses": {
            "process": {"caption": "Source process", "rootNodeId": "source", "nodeIds": ["source"]}
        }
    }))
    .unwrap();

    // The designer writes this timestamp when the subprocess root changes.
    let mut expected = base;
    expected["dataFlow"]["subProcesses"]["process"]["lastModifyTime"] =
        json!(1_647_314_143_589_u64);
    let mut saved = expected.clone();
    saved["dataFlow"]["nodes"]["subprocess"]["lastModifyTime"] = json!(1_647_314_143_590_u64);

    let (spec, diagnostics) = decompile_with_diagnostics(&saved).unwrap();
    assert!(
        spec["nodes"].is_array(),
        "subprocess metadata must still allow generated form: {diagnostics:?}"
    );
    assert_eq!(generate(&spec).unwrap(), expected);

    saved["dataFlow"]["nodes"]["subprocess"]["fields"][0]["custom"] = json!(true);
    let (archive, diagnostics) = decompile_with_diagnostics(&saved).unwrap();
    assert!(
        archive["archive"].is_object(),
        "opaque node with a saved timestamp requires verbatim archival: {diagnostics:?}"
    );
    assert_eq!(generate(&archive).unwrap(), saved);
}
