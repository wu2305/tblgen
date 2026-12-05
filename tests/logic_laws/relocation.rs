use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use tblgen::author::verify_destination;

struct TemporaryProject(PathBuf);

impl TemporaryProject {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("tblgen-relocation-{}-{stamp}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for TemporaryProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn relocation_preserves_source_identity_for_every_declared_role() {
    let project = TemporaryProject::new();
    let tables = project.0.join("P/data/tables");
    let original = tables.join("original");
    let moved = tables.join("moved");
    for directory in [&original, &moved] {
        fs::create_dir_all(directory).unwrap();
        fs::write(directory.join("local.tbl"), "{}").unwrap();
    }
    fs::write(tables.join("shared.tbl"), "{}").unwrap();

    let anchor = original.join("anchor.tbl");
    let destination = moved.join("output.tbl");
    let project_source = "$DATA:/shared.tbl";
    let stable = json!({"sources": {"a": project_source, "z/~": "../shared.tbl"}});
    verify_destination(&stable, &anchor, &destination).unwrap();

    // Both folders contain the same local file contents. Moving a model still
    // changes the identity of a folder-relative source, whichever role holds it.
    for (sources, expected_path) in [
        (
            json!({"a": "local.tbl", "z/~": project_source}),
            "/sources/a",
        ),
        (
            json!({"a": project_source, "z/~": "local.tbl"}),
            "/sources/z~1~0",
        ),
    ] {
        let document = json!({"sources": sources});
        verify_destination(&document, &anchor, &original.join("output.tbl")).unwrap();
        let error = verify_destination(&document, &anchor, &destination)
            .expect_err("moving to another folder changes the local source");
        assert_eq!(error.rule, "author.relocation");
        assert_eq!(error.path, expected_path);
    }
}
