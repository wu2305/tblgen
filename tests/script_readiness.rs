use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tblgen::check_file;
use tblgen::script::check_readiness;

// Synthetic legacy sources: preserve the relevant released-template
// behavior without including customer scripts or business fields.
const LEGACY_PLACEHOLDER: &str = r#"
function onProcessData(context: IDataFlowScriptNodeContext): DbTableInfo | any[][] {
  if (context.isPreview) { return null; }
  throw new Error("占位模型未接入：ods_demo 数据来源确认后补齐加工");
}
"#;

const LEGACY_TRANSFORM: &str = r#"
const PREVIEW_MAX_ROWS = 200;
function onProcessData(context: IDataFlowScriptNodeContext): DbTableInfo | any[][] {
  let output = context.getOutput();
  if (context.getInputCount() === 0) {
    if (context.isPreview) { return null; }
    throw new Error("ods_demo 未连线：请将上游模型连到本脚本节点");
  }
  let input = context.getInput(0);
  let idx = fieldIndex(input);
  let maxRows = context.isPreview ? PREVIEW_MAX_ROWS : -1;
  let written = 0;
  while (input.hasNext()) {
    let row = input.nextRow();
    // TODO：按目标字段逐个取值计算后写出，示例：
    // output.writeRow([str(cell(row, idx, "SRC_FIELD"))]);
    written++;
    if (maxRows > 0 && written >= maxRows) {
      console.info("预览模式：已写出 " + written + " 行，停止继续写出");
      break;
    }
  }
  console.info("ods_demo 写出 " + written + " 行");
  return null;
}
"#;

struct Project(PathBuf);

impl Project {
    fn new(tag: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("tblgen-readiness-{}-{}", std::process::id(), tag));
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(root.join("P/data/script")).unwrap();
        fs::create_dir_all(root.join("P/data/tables")).unwrap();
        Self(root)
    }

    fn script(&self) -> PathBuf {
        self.0.join("P/data/script/demo.action.ts")
    }

    fn model(&self) -> PathBuf {
        self.0.join("P/data/tables/demo.tbl")
    }

    fn write_model(&self) {
        let spec = json!({
            "format": 1,
            "properties": {"extractDataEnabled": false},
            "nodes": [
                {"key": "script", "type": "Script", "config": {"scriptName": "demo"},
                 "fields": [{"name": "value", "dataType": "C", "isDimension": true,
                             "dbfield": "VALUE", "length": 20}]},
                {"key": "out", "type": "Output", "inputs": ["script"]}
            ]
        });
        let mut wire = tblgen::generate(&spec).unwrap();
        let mut duplicate = wire["dataFlow"]["nodes"]["script"].clone();
        duplicate["id"] = json!("second_script");
        duplicate["alias"] = json!("second_script");
        wire["dataFlow"]["nodes"]["second_script"] = duplicate;
        fs::write(self.model(), serde_json::to_vec(&wire).unwrap()).unwrap();
    }

    fn check(&self, path: &Path, jobs: &str) -> (i32, Value) {
        let out = Command::new(env!("CARGO_BIN_EXE_tblgen"))
            .args(["check", path.to_str().unwrap(), "--jobs", jobs])
            .output()
            .unwrap();
        let value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "invalid report: {e}; stderr={}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.code().unwrap(), value)
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn detects_explicit_markers_and_known_legacy_scaffolds() {
    for source in [
        LEGACY_PLACEHOLDER,
        LEGACY_TRANSFORM,
        "// tblgen: readiness=placeholder\nfunction onProcessData() {}",
        "// tblgen: readiness=transform-incomplete\nfunction onProcessData() {}",
    ] {
        let diag = check_readiness(source).expect("unfinished scaffold must be reported");
        assert_eq!(diag.rule, "warn.script.placeholder");
        assert!(diag.is_warning());
    }

    // Marker and old throw in the same source still produce one warning.
    let marked = format!("// tblgen: readiness=placeholder\n{LEGACY_PLACEHOLDER}");
    let diags = tblgen::script::check_script("/P/data/script/demo.action.ts", &marked);
    assert_eq!(diags.len(), 1, "{diags:?}");

    let fields = tblgen::new::parse_fields("value=VALUE:C:20", false).unwrap();
    for transform in [false, true] {
        let source = tblgen::new::script_source(transform, "demo", "ods_demo", "", &fields);
        assert!(
            check_readiness(&source).is_some(),
            "generated template must declare its state"
        );
    }
}

#[test]
fn unfinished_transform_guard_survives_removing_only_the_comment_marker() {
    let fields = tblgen::new::parse_fields("value=VALUE:C:20", false).unwrap();
    let generated = tblgen::new::script_source(true, "demo", "ods_demo", "", &fields);
    let unmarked = generated.replacen("// tblgen: readiness=transform-incomplete\n", "", 1);
    assert_ne!(generated, unmarked);
    let diagnostic = check_readiness(&unmarked).expect("disabled known transform must still warn");
    assert_eq!(diagnostic.rule, "warn.script.placeholder");
    assert!(diagnostic.message.contains("TRANSFORM_READY = false"));

    let enabled = unmarked.replace(
        "const TRANSFORM_READY = false;",
        "const TRANSFORM_READY = true;",
    );
    assert!(
        check_readiness(&enabled).is_none(),
        "enabled guard is not proof of an unfinished script"
    );
    let shadowed = unmarked.replace(
        "function onProcessData(context:",
        "function onProcessData(TRANSFORM_READY: boolean, context:",
    );
    assert!(
        check_readiness(&shadowed).is_none(),
        "a parameter is not the disabled global constant"
    );

    let guard = r#"  if (!TRANSFORM_READY) {
    if (context.isPreview) {
      return null;
    }
    throw new Error("转换模板未实现：ods_demo 请补齐映射与写出逻辑");
  }
"#;
    let without_guard = unmarked.replacen(guard, "", 1);
    assert_ne!(unmarked, without_guard);
    assert!(
        check_readiness(&without_guard).is_none(),
        "a leftover constant alone is insufficient"
    );

    for decoy in [
        "// const TRANSFORM_READY = false;",
        "/* const TRANSFORM_READY = false; */",
        "const example = 'const TRANSFORM_READY = false;';",
    ] {
        let source = unmarked.replace("const TRANSFORM_READY = false;", decoy);
        assert!(
            check_readiness(&source).is_none(),
            "quoted/commented constant must not count"
        );
    }
    for decoy in [
        format!("/* {guard} */"),
        format!("const example = {};", serde_json::to_string(guard).unwrap()),
    ] {
        let source = unmarked.replacen(guard, &decoy, 1);
        assert!(
            check_readiness(&source).is_none(),
            "quoted/commented guard must not count"
        );
    }

    let other_error = unmarked.replace(
        "转换模板未实现：ods_demo 请补齐映射与写出逻辑",
        "input is unavailable",
    );
    assert!(
        check_readiness(&other_error).is_none(),
        "an ordinary guard/throw is not a template"
    );
}

#[test]
fn does_not_treat_generic_todos_throws_or_quoted_examples_as_placeholders() {
    let sources = [
        r#"function onProcessData(context) {
          // TODO: improve retry diagnostics
          if (!context.getInputCount()) { throw new Error("input is required"); }
          return processRows(context);
        }"#,
        r#"function onProcessData(context) {
          // throw new Error("占位模型未接入：comment only");
          let example = 'throw new Error("占位模型未接入：quoted example")';
          return processRows(context);
        }"#,
        r#"const example = "// tblgen: readiness=placeholder";
          function onProcessData(context) { return processRows(context); }"#,
        r#"function onQueryData(context) {
          throw new Error("占位模型未接入：not a processing entrypoint");
        }"#,
        r#"function onProcessDataX(context) {
          throw new Error("占位模型未接入：different function");
        }"#,
        r#"// prose mentions tblgen: readiness=placeholder as an example
          function onProcessData(context) { return processRows(context); }"#,
    ];
    for source in sources {
        assert!(
            check_readiness(source).is_none(),
            "false readiness warning for {source}"
        );
    }
    // A completed mapping can retain old TODO/example comments; writing
    // either directly or through a helper changes the legacy body.
    for write in [
        "output.writeRow([row[0]]);",
        "writeMappedRow(output, row, idx);",
    ] {
        let implemented =
            LEGACY_TRANSFORM.replace("    written++;", &format!("    {write}\n    written++;"));
        assert!(check_readiness(&implemented).is_none());
    }
}

#[test]
fn script_reports_split_readiness_warnings_from_actual_errors() {
    let project = Project::new("direct");
    fs::write(project.script(), LEGACY_PLACEHOLDER).unwrap();
    let report = check_file(&project.script()).unwrap();
    assert_eq!(report.scope, "script");
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.warnings.len(), 1);
    assert_eq!(report.warnings[0].rule, "warn.script.placeholder");
    assert_eq!(project.check(&project.script(), "1").0, 0);

    fs::write(
        project.script(),
        format!("{LEGACY_PLACEHOLDER}\nlet p = context.params;"),
    )
    .unwrap();
    let report = check_file(&project.script()).unwrap();
    assert_eq!(report.errors.len(), 1);
    assert_eq!(report.errors[0].rule, "script.params");
    assert_eq!(report.warnings.len(), 1);
    assert_eq!(report.warnings[0].rule, "warn.script.placeholder");
    assert_eq!(project.check(&project.script(), "1").0, 1);
}

#[test]
fn single_model_and_directory_checks_preserve_dependency_readiness() {
    let project = Project::new("references");
    project.write_model();
    fs::write(project.script(), LEGACY_PLACEHOLDER).unwrap();

    let report = check_file(&project.model()).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        report.warnings.len(),
        1,
        "duplicate Script nodes must not repeat the warning"
    );
    assert_eq!(report.warnings[0].rule, "warn.ref.script.placeholder");
    assert!(report.warnings[0].path.ends_with("/scriptName"));
    assert_eq!(report.warnings[0].source, "/P/data/script/demo.action(.ts)");

    let single = project.check(&project.model(), "1");
    assert_eq!(single.0, 0);
    assert_eq!(
        single.1["files"][0]["warnings"][0]["rule"],
        "warn.ref.script.placeholder"
    );

    let serial = project.check(&project.0, "1");
    let parallel = project.check(&project.0, "4");
    assert_eq!(serial.0, 0);
    assert_eq!(serial, parallel);
    let files = serial.1["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    for file in files {
        assert!(file["errors"].as_array().unwrap().is_empty());
        assert_eq!(file["warnings"].as_array().unwrap().len(), 1);
        let rule = if file["scope"] == "script" {
            "warn.script.placeholder"
        } else {
            "warn.ref.script.placeholder"
        };
        assert_eq!(file["warnings"][0]["rule"], rule);
    }

    // References use the same readiness check when only the deployed
    // .action source is available, and prefer .action.ts when both exist.
    fs::rename(project.script(), project.script().with_extension("")).unwrap();
    assert_eq!(check_file(&project.model()).unwrap().warnings.len(), 1);
    fs::write(
        project.script(),
        "function onProcessData(context) { return processRows(context); }",
    )
    .unwrap();
    assert!(check_file(&project.model()).unwrap().warnings.is_empty());
}
