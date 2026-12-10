use serde_json::{json, Value};
use tblgen::{
    check, decompile_with_diagnostics, generate, generate_with_diagnostics, validate_spec,
};

const RULE: &str = "warn.editor.collapsed.shared";

fn experiment() -> Value {
    serde_json::from_str(include_str!("fixtures/experiment.spec.json")).unwrap()
}

fn index(spec: &Value, key: &str) -> usize {
    spec["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .position(|n| n["key"] == key)
        .unwrap()
}

fn collapse(spec: &mut Value, key: &str) -> usize {
    let i = index(spec, key);
    spec["nodes"][i]["raw"] = json!({"collapsed": true});
    i
}

#[test]
fn shared_grandparent_expands_only_the_unsafe_branch_and_roundtrips() {
    let mut spec = experiment();
    // join_parts -> route1_sel -> route1_dist, plus six other routes.
    let i = collapse(&mut spec, "route1_dist");
    collapse(&mut spec, "dist_supp");
    let mut expected = generate(&experiment()).unwrap();
    expected["dataFlow"]["nodes"]["dist_supp"]["collapsed"] = json!(true);
    expected["dataFlow"]["nodes"]["route1_dist"]["collapsed"] = json!(false);
    let (wire, ds) = generate_with_diagnostics(&spec);
    assert_eq!(wire.unwrap(), expected);
    let warnings: Vec<_> = ds.iter().filter(|d| d.rule == RULE).collect();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].path, format!("/nodes/{i}/raw/collapsed"));
    assert!(warnings[0].message.contains("join_parts"));
    assert!(warnings[0].message.contains("route2_sel"));
    assert!(validate_spec(&spec).iter().any(|d| d.rule == RULE));
    assert!(check(&expected).iter().all(|d| d.rule != RULE));

    // A previously saved, broken wire must remain editable, not become an archive.
    let mut saved = expected.clone();
    saved["dataFlow"]["nodes"]["route1_dist"]["collapsed"] = json!(true);
    let (editable, diagnostics) = decompile_with_diagnostics(&saved).unwrap();
    assert!(editable["nodes"].is_array(), "{diagnostics:?}");
    assert_eq!(
        editable["nodes"][index(&editable, "route1_dist")]["raw"]["collapsed"],
        true
    );
    assert_eq!(generate(&editable).unwrap(), expected);
    let (again, _) = decompile_with_diagnostics(&expected).unwrap();
    let (second, diagnostics) = generate_with_diagnostics(&again);
    assert_eq!(second.unwrap(), expected);
    assert!(diagnostics.iter().all(|d| d.rule != RULE));
}

#[test]
fn internal_fanout_and_shared_fold_root_are_safe() {
    let mut spec = experiment();
    // All seven branches rejoin inside union_routes. The fold root itself stays visible.
    for key in ["join_parts", "union_routes"] {
        collapse(&mut spec, key);
    }
    let (wire, ds) = generate_with_diagnostics(&spec);
    assert!(ds.iter().all(|d| d.rule != RULE));
    let wire = wire.unwrap();
    for key in ["join_parts", "union_routes"] {
        assert_eq!(wire["dataFlow"]["nodes"][key]["collapsed"], true);
    }
}

#[test]
fn check_uses_wire_ids_and_escaped_paths_and_handles_cycles() {
    let mut wire = json!({"dataFlow":{"nodes":{
        "src": {"type":"DbTable"},
        "z/~": {"type":"Select", "inputNodes":["src"], "collapsed":true},
        "a": {"type":"Select", "inputNodes":["src"]},
        "out": {"type":"Union", "inputNodes":["a","z/~"]},
        "default": {"type":"Output", "inputNodes":["out"]}
    }}});
    let ds = check(&wire);
    let warning = ds.iter().find(|d| d.rule == RULE).unwrap();
    assert_eq!(warning.path, "/dataFlow/nodes/z~1~0/collapsed");
    assert!(warning.message.contains("src") && warning.message.contains("\"a\""));
    assert_eq!(wire["dataFlow"]["nodes"]["z/~"]["collapsed"], true);
    wire["dataFlow"]["nodes"]["src"]["inputNodes"] = json!(["z/~", "absent"]);
    let ds = check(&wire);
    assert!(ds.iter().any(|d| d.rule == "graph.cycle"));
    assert!(ds.iter().any(|d| d.rule == "graph.danglingInput"));
}

#[test]
fn raw_node_gets_a_diagnostic_but_keeps_its_verbatim_payload() {
    let mut spec = experiment();
    let mut wire = generate(&spec).unwrap();
    let key = "branch_direct";
    let i = index(&spec, key);
    let body = &mut wire["dataFlow"]["nodes"][key];
    body["collapsed"] = json!(true);
    spec["nodes"][i] = json!({"key":key,"rawNode":body});
    let (emitted, ds) = generate_with_diagnostics(&spec);
    assert!(
        ds.iter()
            .any(|d| d.rule == RULE && d.path == format!("/nodes/{i}/rawNode/collapsed")),
        "{ds:?}"
    );
    assert_eq!(emitted.unwrap(), wire);
}

#[test]
fn overlapping_folds_are_repaired_together_or_preserved_together() {
    let mut spec = experiment();
    let left = collapse(&mut spec, "branch_direct");
    collapse(&mut spec, "branch_missing");
    let (wire, ds) = generate_with_diagnostics(&spec);
    let mut wire = wire.unwrap();
    assert_eq!(ds.iter().filter(|d| d.rule == RULE).count(), 2);
    for key in ["branch_direct", "branch_missing"] {
        assert_eq!(wire["dataFlow"]["nodes"][key]["collapsed"], false);
        wire["dataFlow"]["nodes"][key]["collapsed"] = json!(true);
    }
    // Both use flt_person. Expanding only the typed one would leave a dangling link.
    spec["nodes"][left] = json!({
        "key": "branch_direct",
        "rawNode": wire["dataFlow"]["nodes"]["branch_direct"]
    });
    let (verbatim, ds) = generate_with_diagnostics(&spec);
    assert_eq!(verbatim.unwrap(), wire);
    assert_eq!(
        ds.iter()
            .filter(|d| d.rule == RULE && d.message.contains("manually"))
            .count(),
        2
    );
}

#[test]
fn adding_a_consumer_after_decompile_invalidates_a_previously_safe_fold() {
    let mut spec = experiment();
    collapse(&mut spec, "dist_supp");
    let good = generate(&spec).unwrap();
    let (mut edited, _) = decompile_with_diagnostics(&good).unwrap();
    edited["nodes"].as_array_mut().unwrap().push(json!({
        "key":"other_branch", "type":"Select", "inputs":["src_supp"], "steps":[]
    }));
    let (fixed, ds) = generate_with_diagnostics(&edited);
    let fixed = fixed.expect("edited graph should still compile");
    assert_eq!(fixed["dataFlow"]["nodes"]["dist_supp"]["collapsed"], false);
    assert_eq!(
        fixed["dataFlow"]["nodes"]["other_branch"]["inputNodes"],
        json!(["src_supp"])
    );
    assert!(ds
        .iter()
        .any(|d| d.rule == RULE && d.message.contains("other_branch")));
}
