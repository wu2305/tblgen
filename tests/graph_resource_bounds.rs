//! Resource regressions for flat documents with deep dependency graphs.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tblgen::validate_spec;

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("tblgen-graph-resources-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, spec: &Value) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, serde_json::to_vec(spec).unwrap()).unwrap();
        path
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn chain_spec(kind: &str, depth: usize) -> Value {
    let mut nodes = vec![json!({
        "key":"src", "type":"ModelTable", "config":{"moduleTablePath":"x.tbl"},
        "fields":[{"name":"X", "dataType":"C", "isDimension":true}]
    })];
    let mut predecessor = "src".to_string();
    for i in 0..depth {
        let key = format!("n{i:05}");
        let mut node = json!({"key":key, "type":kind, "inputs":[predecessor]});
        if kind == "Output" {
            // Keep the default Output at the end of the chain.
            node["id"] = json!(key);
        }
        nodes.push(node);
        predecessor = key;
    }
    nodes.extend([
        json!({"key":"filtered", "type":"Select", "inputs":[predecessor],
            "steps":[{"type":"Filter", "fields":["X"], "filter":"[X] = 1"}]}),
        json!({"key":"out", "id":"default", "type":"Output", "inputs":["filtered"]}),
    ]);
    json!({"format":1, "properties":{"extractDataEnabled":false}, "nodes":nodes})
}

fn check(paths: &[PathBuf], jobs: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tblgen"))
        .args(["check", "--jobs", jobs])
        .args(paths)
        .output()
        .unwrap()
}

fn assert_success(output: &Output) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "status: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
}

fn assert_complete_wire(path: &Path, depth: usize) {
    let output = Command::new(env!("CARGO_BIN_EXE_tblgen"))
        .arg("gen")
        .arg(path)
        .output()
        .unwrap();
    assert_success(&output);
    let wire: Value = serde_json::from_slice(&output.stdout).unwrap();
    let nodes = wire["dataFlow"]["nodes"].as_object().unwrap();
    assert_eq!(nodes.len(), depth + 3);
    for node in nodes.values() {
        let fields = node["fields"].as_array().unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0]["name"], "X");
    }
    assert_eq!(nodes["default"]["inputNodes"], json!(["filtered"]));
    assert_eq!(wire["dimensions"][0]["name"], "X");
}

#[test]
fn long_select_and_output_chains_generate_and_check_under_all_worker_counts() {
    // 12,000 identity Selects previously passed release generation/serial
    // checking but aborted the whole process on a check worker's stack.
    // Output inheritance used the same unbounded recursive resolver.
    const DEPTH: usize = 12_000;
    let sandbox = Sandbox::new();
    let mut paths = Vec::new();
    for kind in ["Select", "Output"] {
        let path = sandbox.write(&format!("{kind}.spec.json"), &chain_spec(kind, DEPTH));
        assert_complete_wire(&path, DEPTH);
        paths.push(path);
    }
    // Four actual tasks exercise both worker settings, including shared
    // inputs. Compare complete bytes, not a truncated report excerpt.
    paths.extend(paths.clone());
    let serial = check(&paths, "1");
    assert_success(&serial);
    let report: Value = serde_json::from_slice(&serial.stdout).unwrap();
    let files = report["files"].as_array().unwrap();
    assert_eq!(files.len(), paths.len());
    for (file, path) in files.iter().zip(&paths) {
        assert_eq!(file["file"], path.to_str().unwrap());
        assert_eq!(file["errors"], json!([]));
        assert_eq!(file["warnings"], json!([]));
        assert_eq!(file["scope"], "spec");
    }
    for jobs in ["2", "4"] {
        let parallel = check(&paths, jobs);
        assert_success(&parallel);
        assert_eq!(parallel.stdout, serial.stdout, "jobs={jobs}");
        assert_eq!(parallel.stderr, serial.stderr, "jobs={jobs}");
    }
}

#[test]
fn name_resolution_keeps_explicit_projection_boundaries() {
    let mut spec = chain_spec("Select", 2);
    spec["nodes"][0]["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"Y", "dataType":"C", "isDimension":true}));
    // The Output projection removes Y before the identity Select. Resolving
    // the later Filter must stop at that projection, even though src has Y.
    spec["nodes"][1] = json!({"key":"n00000", "id":"projection", "type":"Output",
        "inputs":["src"], "fields":[{"name":"X", "dataType":"C", "isDimension":true}]});
    spec["nodes"][3]["steps"][0]["filter"] = json!("[Y] = 1");
    let diagnostics = validate_spec(&spec);
    assert!(
        diagnostics
            .iter()
            .any(|d| d.rule == "err.exp.ref.notfound" && d.path == "/nodes/3/steps/0/filter"),
        "{diagnostics:?}"
    );
}

#[test]
fn name_resolution_stops_at_unknown_shapes_and_cycles() {
    let mut unknown = chain_spec("Select", 2);
    unknown["nodes"][0] = json!({"key":"src", "rawNode":{
        "type":"ModelTable", "id":"src", "moduleTablePath":"x.tbl"
    }});
    let mut opaque = chain_spec("Select", 2);
    opaque["nodes"][1]["steps"] = json!([{"rawStep":{"type":"VendorStep"}}]);
    for spec in [unknown, opaque] {
        let diagnostics = validate_spec(&spec);
        assert!(
            diagnostics.iter().any(|d| d.rule == "field.required"),
            "{diagnostics:?}"
        );
        assert!(
            !diagnostics.iter().any(|d| d.rule == "err.exp.ref.notfound"),
            "{diagnostics:?}"
        );
    }

    let cycle = json!({"format":1, "nodes":[
        {"key":"a", "type":"Select", "inputs":["b"],
         "steps":[{"type":"Filter", "filter":"[unknown] = 1"}]},
        {"key":"b", "id":"b", "type":"Output", "inputs":["a"]},
        {"key":"out", "id":"default", "type":"Output", "inputs":["a"]}
    ]});
    let diagnostics = validate_spec(&cycle);
    assert!(
        diagnostics.iter().any(|d| d.rule == "graph.cycle"),
        "{diagnostics:?}"
    );
    assert!(
        !diagnostics.iter().any(|d| d.rule == "err.exp.ref.notfound"),
        "{diagnostics:?}"
    );
}
