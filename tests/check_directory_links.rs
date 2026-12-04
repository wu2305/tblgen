#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "tblgen-directory-links-{}-{}",
            std::process::id(),
            name
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn fixture(&self, path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dataflow_sql.tbl"),
            path,
        )
        .unwrap();
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(args: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tblgen"))
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let output = child.wait_with_output().unwrap();
            panic!("directory traversal did not terminate: {:?}", output);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn ancestor_links_report_cycles_once_without_repeating_files() {
    let sandbox = Sandbox::new("cycles");
    sandbox.fixture(&sandbox.0.join("model.tbl"));
    symlink(".", sandbox.0.join("a")).unwrap();
    symlink(".", sandbox.0.join("b")).unwrap();
    symlink(".", sandbox.0.join(".hidden")).unwrap();
    symlink(".", sandbox.0.join("node_modules")).unwrap();

    let serial = run(&["check", sandbox.0.to_str().unwrap(), "--jobs", "1"]);
    assert_eq!(serial.status.code(), Some(2), "{:?}", serial);
    let report: serde_json::Value = serde_json::from_slice(&serial.stdout).unwrap();
    let files = report["files"].as_array().unwrap();
    assert_eq!(files.len(), 3, "{}", report);
    for (file, name) in files[..2].iter().zip(["a", "b"]) {
        assert_eq!(file["file"], sandbox.0.join(name).to_str().unwrap());
        assert_eq!(file["errors"][0]["rule"], "io");
        assert!(file["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("cycle"));
    }
    assert_eq!(files[2]["scope"], "dataflow");
    assert!(files[2]["errors"].as_array().unwrap().is_empty());
    let parallel = run(&["check", sandbox.0.to_str().unwrap(), "--jobs", "4"]);
    assert_eq!(parallel.status.code(), serial.status.code());
    assert_eq!(parallel.stdout, serial.stdout);
    assert_eq!(parallel.stderr, serial.stderr);
}

#[test]
fn repeated_directory_aliases_are_visited_once_per_explicit_argument() {
    let sandbox = Sandbox::new("aliases");
    let scan = sandbox.0.join("scan");
    let target = sandbox.0.join("target");
    fs::create_dir(&scan).unwrap();
    sandbox.fixture(&target.join("model.tbl"));
    symlink("../target", scan.join("a")).unwrap();
    symlink("../target", scan.join("b")).unwrap();

    let check = run(&["check", scan.to_str().unwrap()]);
    assert_eq!(check.status.code(), Some(0), "{:?}", check);
    let report: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(report["files"].as_array().unwrap().len(), 1);
    assert_eq!(
        report["files"][0]["file"],
        scan.join("a/model.tbl").to_str().unwrap()
    );

    // Explicit repeated arguments retain their original meaning.
    for path in [&scan, &scan.join("a/model.tbl")] {
        let check = run(&["check", path.to_str().unwrap(), path.to_str().unwrap()]);
        assert_eq!(check.status.code(), Some(0), "{:?}", check);
        let report: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
        assert_eq!(report["files"].as_array().unwrap().len(), 2);
    }

    let excluded = run(&[
        "check",
        scan.to_str().unwrap(),
        "--exclude",
        target.to_str().unwrap(),
    ]);
    assert_eq!(excluded.status.code(), Some(0), "{:?}", excluded);
    let report: serde_json::Value = serde_json::from_slice(&excluded.stdout).unwrap();
    assert!(report["files"].as_array().unwrap().is_empty());
}
