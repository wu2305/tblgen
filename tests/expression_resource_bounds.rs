//! Keep malformed expression handling bounded without changing lexer rules.

use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tblgen::model::{exp_bracket_refs, exp_table_qualifiers};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "tblgen-expression-resources-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, value: &Value) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        path
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn unclosed_suffix_preserves_complete_references_and_qualification() {
    let prefix = concat!(
        "[表]\u{3000}. [列] + [单个.名称] + [别]]名] + ",
        "'[字符串]' + \"[双引号]\" + /* [注释] */ [已有] // [行注释]\n + "
    );
    for suffix in ["[[[[", "[未闭合]] [[[", "[未闭合 /* [仍是标识符]]"] {
        let expression = format!("{prefix}{suffix}");
        assert_eq!(
            exp_bracket_refs(&expression),
            vec![
                ("表".to_string(), true),
                ("列".to_string(), true),
                ("单个.名称".to_string(), false),
                ("别]名".to_string(), false),
                ("已有".to_string(), false),
            ],
            "{expression}"
        );
        assert_eq!(exp_table_qualifiers(&expression), ["表"]);
    }
    // A complete chain head still qualifies even if its final component is
    // unfinished; the scanner does not invent a field from that component.
    let partial_chain = "[表] . [未闭合]] [[[";
    assert_eq!(exp_bracket_refs(partial_chain), [("表".to_string(), true)]);
    assert_eq!(exp_table_qualifiers(partial_chain), ["表"]);
}

#[test]
fn repeated_unclosed_brackets_finish_with_typed_and_wire_diagnostics() {
    let sandbox = Sandbox::new();
    let mut spec = json!({
        "format":1, "properties":{"extractDataEnabled":false}, "nodes":[
            {"key":"src", "type":"ModelTable", "config":{"moduleTablePath":"x.tbl"},
             "fields":[{"name":"X", "dataType":"C", "isDimension":true}]},
            {"key":"sel", "type":"Select", "inputs":["src"],
             "steps":[{"type":"Filter", "fields":["X"], "filter":"[X] = 1"}]},
            {"key":"out", "type":"Output", "inputs":["sel"]}
        ]
    });
    let mut wire = tblgen::generate(&spec).unwrap();
    let expression = format!("[X] + {}", "[".repeat(1_048_576));
    spec["nodes"][1]["steps"][0]["filter"] = json!(expression);
    wire["dataFlow"]["nodes"]["sel"]["steps"][0]["filter"] = json!(expression);
    let spec_path = sandbox.write("unclosed.spec.json", &spec);
    let wire_path = sandbox.write("unclosed.tbl", &wire);
    let report_path = sandbox.0.join("report.json");
    let stderr_path = sandbox.0.join("stderr.txt");

    // One MiB takes milliseconds on the linear path. A 30-second deadline
    // leaves ample room for slow CI while terminating the old quadratic
    // scan, whose release build already needed >5 seconds for 128 KiB.
    // File-backed output also avoids pipe backpressure while polling.
    let mut child = Command::new(env!("CARGO_BIN_EXE_tblgen"))
        .args(["check", "--jobs", "1"])
        .arg(&spec_path)
        .arg(&wire_path)
        .stdout(Stdio::from(std::fs::File::create(&report_path).unwrap()))
        .stderr(Stdio::from(std::fs::File::create(&stderr_path).unwrap()))
        .spawn()
        .unwrap();
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() >= Duration::from_secs(30) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("unterminated bracket scanning exceeded its generous 30-second deadline");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(1), "{status}");
    assert!(std::fs::read(&stderr_path).unwrap().is_empty());
    let report: Value = serde_json::from_slice(&std::fs::read(&report_path).unwrap()).unwrap();
    let files = report["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0]["file"], spec_path.to_str().unwrap());
    assert_eq!(files[0]["scope"], "spec");
    assert_eq!(files[0]["warnings"], json!([]));
    assert_eq!(files[0]["errors"].as_array().unwrap().len(), 1);
    assert_eq!(files[0]["errors"][0]["rule"], "err.exp.syntax");
    assert_eq!(files[0]["errors"][0]["path"], "/nodes/1/steps/0/filter");
    assert_eq!(files[1]["file"], wire_path.to_str().unwrap());
    assert_eq!(files[1]["scope"], "dataflow");
    assert_eq!(files[1]["errors"], json!([]));
    assert_eq!(files[1]["warnings"].as_array().unwrap().len(), 1);
    assert_eq!(files[1]["warnings"][0]["rule"], "warn.exp.syntax");
    assert_eq!(
        files[1]["warnings"][0]["path"],
        "/dataFlow/nodes/sel/steps/0/filter"
    );
}
