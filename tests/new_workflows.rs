//! CLI workflows that must preserve source identity and model shape.
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(tag: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("tblgen-workflow-{}-{tag}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_tblgen"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }

    fn read(&self, path: &str) -> Value {
        serde_json::from_slice(&fs::read(self.0.join(path)).unwrap()).unwrap()
    }

    fn write(&self, path: &str, value: &Value) {
        let file = self.0.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, serde_json::to_vec(value).unwrap()).unwrap();
    }

    fn source(&self, path: &str, unique: &str, measure: bool) {
        let fields = [
            json!({"name":"id","dbfield":"ID","dataType":"C","length":20,"isDimension":true}),
            json!({"name":"version","dbfield":"VERSION","dataType":"C","length":20,"isDimension":true}),
        ];
        let extra = json!({"name":unique,"dbfield":unique.to_uppercase(),
            "dataType":if measure {"N"} else {"C"},"length":20,"isDimension":!measure});
        let mut dimensions = fields.to_vec();
        let mut measures = Vec::new();
        if measure {
            measures.push(extra);
        } else {
            dimensions.push(extra);
        }
        let file = self.0.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            file,
            serde_json::to_vec(&json!({"dimensions":dimensions,"measures":measures})).unwrap(),
        )
        .unwrap();
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn node<'a>(wire: &'a Value, kind: &str) -> &'a Value {
    wire["dataFlow"]["nodes"]
        .as_object()
        .unwrap()
        .values()
        .find(|node| node["type"] == kind)
        .unwrap()
}

#[test]
fn three_input_composite_join_chooses_the_requested_source() {
    let sandbox = Sandbox::new("three-inputs");
    // Same filenames require explicit aliases; references must stay intact.
    sandbox.source("left/source.tbl", "amount", true);
    sandbox.source("right/source.tbl", "label", false);
    sandbox.source("extra/source.tbl", "region", false);
    success(&sandbox.run(&[
        "new",
        "dsl",
        "--table",
        "joined",
        "--extract",
        "false",
        "--input",
        "a=left/source.tbl",
        "--input",
        "b=right/source.tbl",
        "--input",
        "c=extra/source.tbl",
        "--fields",
        "b.id,a.amount,b.label,c.region",
        "--join-on",
        "a.id=b.id",
        "--join-on",
        "a.version=b.version",
        "--join-on",
        "b.id=c.id",
        "-o",
        "joined.tbl",
        "--spec-out",
        "joined.spec.json",
    ]));
    let wire = sandbox.read("joined.tbl");
    let join = node(&wire, "Join");
    assert_eq!(join["inputNodes"].as_array().unwrap().len(), 3);
    assert_eq!(join["joinConditions"].as_array().unwrap().len(), 2);
    assert_eq!(
        join["joinConditions"][0]["clauses"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        join["joinConditions"][0]["clauses"][1],
        json!({"leftExp":"[a].[version]","operator":"=","rightExp":"[b].[version]","clauseType":0})
    );
    let id = join["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["name"] == "id")
        .unwrap();
    assert_eq!(id["inputNode"], "b");
    assert_eq!(id["originalNode"], "b");
    let spec = sandbox.read("joined.spec.json");
    assert_eq!(
        spec["nodes"][0]["config"]["moduleTablePath"],
        "left/source.tbl"
    );
    assert_eq!(tblgen::generate(&spec).unwrap(), wire);
    assert!(tblgen::check(&wire).iter().all(tblgen::Diag::is_warning));
}

#[test]
fn ambiguous_fields_invalid_keys_and_disconnected_joins_do_not_write() {
    let sandbox = Sandbox::new("join-errors");
    sandbox.source("a.tbl", "amount", true);
    sandbox.source("b.tbl", "label", false);
    sandbox.source("c.tbl", "region", false);
    let base = [
        "new",
        "dsl",
        "--table",
        "joined",
        "--extract",
        "false",
        "--input",
        "a.tbl",
        "--input",
        "b.tbl",
        "-o",
        "result.tbl",
    ];
    for extra in [
        vec!["--fields", "id", "--join-on", "id"],
        vec!["--fields", "b.id", "--join-on", "a.unknown=b.id"],
        vec!["--fields", "b.id", "--join-on", "a.id=a.id"],
        vec![
            "--fields",
            "b.id",
            "--join-on",
            "a.id=b.id",
            "--join-on",
            "a.id=b.id",
        ],
        vec![
            "--fields",
            "b.id",
            "--input",
            "c.tbl",
            "--join-on",
            "a.id=b.id",
        ],
        vec![
            "--fields",
            "b.id",
            "--input",
            "c.tbl",
            "--join-on",
            "id=id",
            "--join-on",
            "a.id=c.id",
        ],
        vec![
            "--fields",
            "b.id",
            "--input",
            "c.tbl",
            "--join-on",
            "a.id=b.id",
            "--join-on",
            "c.id=b.id",
        ],
    ] {
        let args: Vec<_> = base.iter().copied().chain(extra).collect();
        let output = sandbox.run(&args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{:?}: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!sandbox.0.join("result.tbl").exists());
    }
}

#[test]
fn legacy_two_input_shorthand_and_reserved_source_names_work() {
    let sandbox = Sandbox::new("legacy");
    sandbox.source("join.tbl", "amount", true);
    sandbox.source("out.tbl", "label", false);
    success(&sandbox.run(&[
        "new",
        "dsl",
        "--table",
        "joined",
        "--extract",
        "false",
        "--input",
        "join.tbl",
        "--input",
        "out.tbl",
        "--fields",
        "out.id,amount,label",
        "--join-on",
        "id",
        "--join-on",
        "version",
        "-o",
        "result.tbl",
    ]));
    let wire = sandbox.read("result.tbl");
    assert_eq!(
        node(&wire, "Join")["joinConditions"][0]["clauses"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(tblgen::check(&wire).iter().all(tblgen::Diag::is_warning));
    let before = fs::read(sandbox.0.join("result.tbl")).unwrap();
    let retry = sandbox.run(&[
        "new",
        "dsl",
        "--table",
        "joined",
        "--extract",
        "false",
        "--input",
        "join.tbl",
        "-o",
        "result.tbl",
    ]);
    assert_eq!(retry.status.code(), Some(2));
    assert_eq!(fs::read(sandbox.0.join("result.tbl")).unwrap(), before);
}

#[test]
fn ods_keeps_source_and_target_connections_separate() {
    let sandbox = Sandbox::new("ods");
    success(&sandbox.run(&[
        "new",
        "ods",
        "--table",
        "ods_daily",
        "--datasource",
        "warehouse",
        "--schema",
        "ods",
        "--source-table",
        "daily",
        "--source-datasource",
        "source_db",
        "--source-schema",
        "source_schema",
        "--fields",
        "主键=id:C:40,备注=note:C:-1,金额=amount:N:18.2:m",
        "--extract",
        "true",
        "-o",
        "P/data/tables/ods/daily.tbl",
        "--spec-out",
        "daily.spec.json",
    ]));
    let wire = sandbox.read("P/data/tables/ods/daily.tbl");
    assert_eq!(wire["version"], tblgen::model::SAVE_VERSION);
    assert_eq!(wire["properties"]["modelDataType"], "Ods");
    assert_eq!(wire["properties"]["datasource"], "warehouse");
    assert_eq!(wire["properties"]["dbSchema"], "ods");
    assert_eq!(wire["properties"]["dbTableName"], "ods_daily");
    assert_eq!(wire["properties"]["extractTableName"], "ods_daily");
    assert_eq!(wire["properties"]["modifyDbTableEnabled"], true);
    assert_eq!(wire["properties"]["extractDataEnabled"], true);
    let source = node(&wire, "DbTable");
    assert_eq!(source["datasource"], "source_db");
    assert_eq!(source["dbSchema"], "source_schema");
    assert_eq!(source["dbTableName"], "daily");
    assert_eq!(source["fields"][1]["length"], -1);
    for key in ["fields", "dimensions", "measures"] {
        assert!(node(&wire, "Output").get(key).is_none(), "{key}");
    }
    assert_eq!(wire["dimensions"].as_array().unwrap().len(), 2);
    assert_eq!(wire["measures"].as_array().unwrap().len(), 1);
    assert_eq!(
        tblgen::generate(&sandbox.read("daily.spec.json")).unwrap(),
        wire
    );
    success(&sandbox.run(&["check", "P/data/tables/ods/daily.tbl"]));
    assert!(!sandbox.0.join("P/data/script").exists());
    success(&sandbox.run(&[
        "new",
        "ods",
        "--table",
        "legacy_daily",
        "--source-table",
        "daily",
        "--source-datasource",
        "source_db",
        "--fields",
        "id:C",
        "--extract",
        "false",
        "--version",
        "4.0.0",
        "-o",
        "legacy.tbl",
    ]));
    assert_eq!(sandbox.read("legacy.tbl")["version"], "4.0.0");
}

#[test]
fn new_script_outside_a_project_requires_an_explicit_script_destination() {
    let sandbox = Sandbox::new("paths");
    let command = [
        "new",
        "script",
        "--table",
        "sample",
        "--extract",
        "false",
        "--fields",
        "id:C",
        "-o",
        "outside/sample.tbl",
    ];
    let failure = sandbox.run(&command);
    assert_eq!(failure.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&failure.stderr).contains("pass --script-out or --no-script"));
    assert!(!sandbox.0.join("outside").exists());
    let args: Vec<_> = command
        .iter()
        .copied()
        .chain(["--script-out", "explicit/source.action.ts"])
        .collect();
    success(&sandbox.run(&args));
    assert!(sandbox.0.join("explicit/source.action.ts").is_file());
    assert!(!sandbox.0.join("data").exists());
}

#[test]
fn default_projection_preserves_literal_dotted_field_identity() {
    let sandbox = Sandbox::new("dotted-default");
    sandbox.source("a.tbl", "a.id", false);
    let mut upstream = sandbox.read("a.tbl");
    upstream["dimensions"][2]["dbfield"] = json!("DOT_ID");
    sandbox.write("a.tbl", &upstream);
    success(&sandbox.run(&[
        "new",
        "dsl",
        "--table",
        "copy",
        "--extract",
        "false",
        "--input",
        "a.tbl",
        "-o",
        "copy.tbl",
    ]));
    let wire = sandbox.read("copy.tbl");
    let fields = node(&wire, "Output")["fields"].as_array().unwrap();
    let names: Vec<_> = fields
        .iter()
        .map(|field| field["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["id", "version", "a.id"]);
    assert_eq!(fields[2]["dbfield"], "DOT_ID");

    // Explicit selection has two meanings (literal a.id or alias a + id).
    let ambiguous = sandbox.run(&[
        "new",
        "dsl",
        "--table",
        "ambiguous",
        "--extract",
        "false",
        "--input",
        "a.tbl",
        "--fields",
        "a.id",
        "-o",
        "ambiguous.tbl",
    ]);
    assert_eq!(ambiguous.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&ambiguous.stderr).contains("ambiguous"));
    assert!(!sandbox.0.join("ambiguous.tbl").exists());
}

#[test]
fn dotted_aliases_must_not_silently_select_a_different_source() {
    let sandbox = Sandbox::new("dotted-aliases");
    sandbox.source("left.tbl", "x.id", false);
    sandbox.source("right.tbl", "label", false);
    let mut left = sandbox.read("left.tbl");
    left["dimensions"][2]["dbfield"] = json!("LEFT_ID");
    sandbox.write("left.tbl", &left);
    let mut right = sandbox.read("right.tbl");
    right["dimensions"][0]["dbfield"] = json!("RIGHT_ID");
    sandbox.write("right.tbl", &right);
    let base = [
        "new",
        "dsl",
        "--table",
        "joined",
        "--extract",
        "false",
        "--input",
        "a=left.tbl",
        "--input",
        "a.x=right.tbl",
        "-o",
        "result.tbl",
    ];
    for extra in [
        ["--fields", "a.x.id", "--join-on", "a.version=a.x.version"],
        ["--fields", "label", "--join-on", "a.id=a.x.id"],
        ["--fields", "label", "--join-on", "a.x.id=a.x.version"],
    ] {
        let args: Vec<_> = base.iter().copied().chain(extra).collect();
        let output = sandbox.run(&args);
        assert_eq!(output.status.code(), Some(2), "{:?}", args);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("ambiguous") && error.contains("a.x.id"),
            "{}",
            error
        );
        assert!(!sandbox.0.join("result.tbl").exists());
    }
    // Distinct aliases remove the ambiguity, even when a field contains a dot.
    success(&sandbox.run(&[
        "new",
        "dsl",
        "--table",
        "joined",
        "--extract",
        "false",
        "--input",
        "left=left.tbl",
        "--input",
        "right=right.tbl",
        "--fields",
        "left.x.id",
        "--join-on",
        "left.id=right.id",
        "-o",
        "result.tbl",
    ]));
    assert_eq!(
        node(&sandbox.read("result.tbl"), "Output")["fields"][0]["dbfield"],
        "LEFT_ID"
    );
}

#[test]
fn source_default_alias_does_not_claim_the_output_wire_id() {
    let sandbox = Sandbox::new("default-source");
    sandbox.source("default.tbl", "amount", true);
    sandbox.source("hotel=2026.tbl", "label", false);
    success(&sandbox.run(&[
        "new",
        "dsl",
        "--table",
        "joined",
        "--extract",
        "false",
        "--input",
        "default.tbl",
        "--input",
        "./hotel=2026.tbl",
        "--fields",
        "default.id,amount,label",
        "--join-on",
        "id",
        "-o",
        "result.tbl",
    ]));
    let wire = sandbox.read("result.tbl");
    assert_eq!(wire["dataFlow"]["nodes"]["default"]["type"], "Output");
    let source = wire["dataFlow"]["nodes"]
        .as_object()
        .unwrap()
        .values()
        .find(|node| node["alias"] == "default")
        .unwrap();
    assert_eq!(source["type"], "ModelTable");
    assert_ne!(source["id"], "default");
    assert_eq!(node(&wire, "Join")["fields"][0]["originalNode"], "default");
    let literal = wire["dataFlow"]["nodes"]
        .as_object()
        .unwrap()
        .values()
        .find(|node| node["alias"] == "hotel=2026")
        .unwrap();
    assert_eq!(literal["moduleTablePath"], "./hotel=2026.tbl");
    assert!(tblgen::check(&wire).iter().all(tblgen::Diag::is_warning));
}

#[test]
fn dsl_literal_equals_in_field_names_supports_optional_dbfield_override() {
    let sandbox = Sandbox::new("literal-field-equals");
    let date = "业务日期(营业日=上报日前一天)";
    sandbox.write(
        "daily.tbl",
        &json!({"dimensions":[
            {"name":date,"dbfield":"REPORT_DATE","dataType":"D","length":0,"isDimension":true}
        ]}),
    );
    for (selector, output, expected_column) in [
        (format!("daily.{date}"), "literal.tbl", "REPORT_DATE"),
        (
            format!("daily.{date}=DATA_DATE"),
            "override.tbl",
            "DATA_DATE",
        ),
    ] {
        success(&sandbox.run(&[
            "new",
            "dsl",
            "--table",
            "result",
            "--extract",
            "false",
            "--input",
            "daily.tbl",
            "--fields",
            &selector,
            "-o",
            output,
        ]));
        let wire = sandbox.read(output);
        let field = &node(&wire, "Output")["fields"][0];
        assert_eq!(field["name"], date);
        assert_eq!(field["dbfield"], expected_column);
        assert_eq!(field["originalField"], date);
        assert_eq!(
            node(&wire, "ModelTable")["fields"][0]["dbfield"],
            "REPORT_DATE"
        );
    }
}

#[test]
fn literal_and_override_interpretations_must_not_silently_choose_a_column() {
    let sandbox = Sandbox::new("ambiguous-field-equals");
    sandbox.write(
        "daily.tbl",
        &json!({"dimensions":[
            {"name":"a=b","dbfield":"LITERAL","dataType":"C","length":20,"isDimension":true},
            {"name":"a","dbfield":"ORIGINAL","dataType":"C","length":20,"isDimension":true}
        ]}),
    );
    for selector in ["a=b", "daily.a=b"] {
        let result = sandbox.run(&[
            "new",
            "dsl",
            "--table",
            "result",
            "--extract",
            "false",
            "--input",
            "daily.tbl",
            "--fields",
            selector,
            "-o",
            "result.tbl",
        ]);
        assert_eq!(result.status.code(), Some(2));
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("ambiguous") && error.contains("spec"),
            "{}",
            error
        );
        assert!(!sandbox.0.join("result.tbl").exists());
    }
    let invalid_override = sandbox.run(&[
        "new",
        "dsl",
        "--table",
        "result",
        "--extract",
        "false",
        "--input",
        "daily.tbl",
        "--fields",
        "a=列",
        "-o",
        "result.tbl",
    ]);
    assert_eq!(invalid_override.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&invalid_override.stderr).contains("ASCII identifier"));
    assert!(!sandbox.0.join("result.tbl").exists());
}

#[test]
fn join_equals_are_resolved_against_real_field_names() {
    let sandbox = Sandbox::new("join-field-equals");
    let date = "业务日期(营业日=上报日前一天)";
    for file in ["daily.tbl", "report.tbl"] {
        sandbox.write(
            file,
            &json!({"dimensions":[
                {"name":date,"dbfield":"REPORT_DATE","dataType":"D","length":0,"isDimension":true},
                {"name":"a=b","dbfield":"LITERAL","dataType":"C","length":20,"isDimension":true},
                {"name":"a","dbfield":"A","dataType":"C","length":20,"isDimension":true},
                {"name":"b","dbfield":"B","dataType":"C","length":20,"isDimension":true}
            ]}),
        );
    }
    let selector = format!("daily.{date}");
    let condition = format!("daily.{date}=report.{date}");
    success(&sandbox.run(&[
        "new",
        "dsl",
        "--table",
        "result",
        "--extract",
        "false",
        "--input",
        "daily.tbl",
        "--input",
        "report.tbl",
        "--fields",
        &selector,
        "--join-on",
        &condition,
        "-o",
        "result.tbl",
    ]));
    assert_eq!(
        node(&sandbox.read("result.tbl"), "Join")["joinConditions"][0]["clauses"][0],
        json!({"leftExp":format!("[daily].[{date}]"),"operator":"=","rightExp":format!("[report].[{date}]"),"clauseType":0})
    );
    let ambiguous = sandbox.run(&[
        "new",
        "dsl",
        "--table",
        "result",
        "--extract",
        "false",
        "--input",
        "daily.tbl",
        "--input",
        "report.tbl",
        "--fields",
        &selector,
        "--join-on",
        "a=b",
        "-o",
        "ambiguous.tbl",
    ]);
    assert_eq!(ambiguous.status.code(), Some(2));
    let error = String::from_utf8_lossy(&ambiguous.stderr);
    assert!(
        error.contains("ambiguous") && error.contains("full spec"),
        "{}",
        error
    );
    assert!(!sandbox.0.join("ambiguous.tbl").exists());
}

#[test]
fn join_contract_is_main_by_default_and_operations_enforce_it() {
    let sandbox = Sandbox::new("default-join-projection");
    sandbox.source("l.tbl", "amount", true);
    sandbox.source("r.tbl", "label", false);
    for kind in ["LeftJoin", "InnerJoin", "FullJoin", "SemiJoin", "AntiJoin"] {
        let mut args = vec![
            "new",
            "dsl",
            "--table",
            "j",
            "--extract",
            "false",
            "--input",
            "r=r.tbl",
            "--input",
            "l=l.tbl",
            "--join-on",
            "l.id=r.id",
            "--join-type",
            kind,
            "-o",
            "j.tbl",
        ];
        let _ = fs::remove_file(sandbox.0.join("j.tbl"));
        success(&sandbox.run(&args));
        let wire = sandbox.read("j.tbl");
        let join = node(&wire, "Join");
        let select = node(&wire, "Select");
        assert_eq!(join["inputNodes"][0], "l");
        assert_eq!(join["joinConditions"][0]["joinType"], kind);
        assert_eq!(
            node(&wire, "Output")["fields"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["id", "version", "amount"]
        );
        assert_eq!(
            join["joinConditions"][0]["clauses"][0]["rightExp"],
            "[r].[id]"
        );
        if matches!(kind, "SemiJoin" | "AntiJoin") {
            args.extend(["--fields", "r.label"]);
            fs::remove_file(sandbox.0.join("j.tbl")).unwrap();
            let fail = sandbox.run(&args);
            assert_eq!(fail.status.code(), Some(2));
            assert!(String::from_utf8_lossy(&fail.stderr).contains("cannot output right-hand"));
            continue;
        }
        assert_eq!(join["keepRepeatFields"], true);
        assert!(select["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|st| st["type"] == "RemoveField"
                && st["fields"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|f| f == "label")));
        assert!(!tblgen::check(&wire)
            .iter()
            .any(|d| d.rule.starts_with("warn.output.refresh")));
        let mut mutant = wire.clone();
        let nodes = mutant["dataFlow"]["nodes"].as_object_mut().unwrap();
        nodes.values_mut().find(|n| n["type"] == "Select").unwrap()["steps"] = json!([]);
        assert!(
            tblgen::check(&mutant)
                .iter()
                .any(|d| d.rule.starts_with("warn.output.refresh")),
            "missing negative control for {kind}"
        );
        // Explicit RHS key: retain that role, not an implicit coalesced key.
        args.extend(["--fields", "r.id,l.amount,r.label"]);
        let _ = fs::remove_file(sandbox.0.join("j.tbl"));
        success(&sandbox.run(&args));
        let mut projected = sandbox.read("j.tbl");
        let join = projected["dataFlow"]["nodes"]
            .as_object_mut()
            .unwrap()
            .values_mut()
            .find(|n| n["type"] == "Join")
            .unwrap();
        let key = join["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == "id")
            .unwrap();
        assert_eq!(key["inputNode"], "r");
        join["joinConditions"][0]["joinType"] = json!("SemiJoin");
        assert!(tblgen::check(&projected)
            .iter()
            .any(|d| d.rule.contains("join.projection.right")));
    }
}

#[test]
fn check_join_qualified_field_operands_not_literals_or_properties() {
    let s = Sandbox::new("join-on-schema");
    s.source("l.tbl", "amount", true);
    s.source("r.tbl", "label", false);
    success(&s.run(&[
        "new",
        "dsl",
        "--input",
        "l.tbl",
        "--input",
        "r.tbl",
        "--table",
        "j",
        "--extract",
        "false",
        "--join-on",
        "id",
        "-o",
        "j.tbl",
    ]));
    let mut model = s.read("j.tbl");
    let join_id = model["dataFlow"]["nodes"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(_, n)| n["type"] == "Join")
        .unwrap()
        .0
        .clone();
    for (expression, expected) in [
        ("[r].[missing]", true),
        ("[r].[id].[attr]", false),
        ("'[r].[missing]'", false),
    ] {
        model["dataFlow"]["nodes"][&join_id]["joinConditions"][0]["clauses"][0]["rightExp"] =
            json!(expression);
        let diags = tblgen::check(&model);
        assert_eq!(
            diags
                .iter()
                .any(|d| d.rule.contains("join.condition.field")),
            expected,
            "{expression}: {diags:?}"
        );
    }
    model["dataFlow"]["nodes"][&join_id]["joinConditions"][0]["clauses"][0]["rightExp"] =
        json!("[r].[unknown]");
    model["dataFlow"]["nodes"]["r"]["fields"] = json!([]);
    assert!(!tblgen::check(&model)
        .iter()
        .any(|d| d.rule.contains("join.condition.field")));
}

#[test]
fn single_input_projection_reorders_without_renaming_physical_fields() {
    let s = Sandbox::new("single-ordered");
    s.source("l.tbl", "amount", true);
    for (selector, id_db) in [("amount,id", "ID"), ("amount,id=KEY_ID", "KEY_ID")] {
        let _ = fs::remove_file(s.0.join("o.tbl"));
        success(&s.run(&[
            "new",
            "dsl",
            "--input",
            "l.tbl",
            "--table",
            "out",
            "--extract",
            "false",
            "--fields",
            selector,
            "-o",
            "o.tbl",
        ]));
        let wire = s.read("o.tbl");
        let output = &node(&wire, "Output")["fields"];
        assert_eq!(
            (output[0]["name"].as_str(), output[1]["name"].as_str()),
            (Some("amount"), Some("id"))
        );
        assert_eq!(output[1]["dbfield"], id_db);
        let temp = output[1]["inputField"].as_str().unwrap();
        let steps = node(&wire, "Select")["steps"].as_array().unwrap();
        assert!(steps
            .iter()
            .any(|step| step["type"] == "AddField" && step["fields"][0] == temp));
        assert!(steps.iter().any(|step| step["type"] == "RemoveField"
            && step["fields"].as_array().unwrap().iter().any(|f| f == "id")));
        assert!(tblgen::check(&wire).iter().all(tblgen::Diag::is_warning));
    }
}
