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

#[test]
fn project_module_reference_rebinds_when_relocated_across_projects() {
    use tblgen::project::resolve_reference;

    // BI MetaUtils.resolveDwReferencePath resolves from the model's parent.
    // MetaUtils.resolveReferencePath folds the module name and expands
    // USERDATA under the anchor's project. A leading slash preserves the path.
    let reference = "$uSeRdAtA:/source.tbl";
    let absolute_reference = "/Origin/data/users/source.tbl";
    let anchor = "/Origin/data/tables/anchor.tbl";
    let destination = "/Target/data/tables/output.tbl";
    assert_eq!(
        resolve_reference(anchor, reference).as_deref(),
        Some(absolute_reference)
    );
    assert_eq!(
        resolve_reference(destination, reference).as_deref(),
        Some("/Target/data/users/source.tbl")
    );
    assert_eq!(
        resolve_reference(destination, absolute_reference).as_deref(),
        Some(absolute_reference)
    );

    let projects = TemporaryProject::new();
    for project in ["Origin", "Target"] {
        fs::create_dir_all(projects.0.join(project).join("data/tables")).unwrap();
    }
    let anchor = projects.0.join(anchor.trim_start_matches('/'));
    let destination = projects.0.join(destination.trim_start_matches('/'));
    let stable = json!({"sources": {"source": absolute_reference}});
    verify_destination(&stable, &anchor, &destination).unwrap();

    let moved = json!({"sources": {"source": reference}});
    let error = verify_destination(&moved, &anchor, &destination)
        .expect_err("USERDATA points to a different project after relocation");
    assert_eq!(error.rule, "author.relocation");
    assert_eq!(error.path, "/sources/source");
}
