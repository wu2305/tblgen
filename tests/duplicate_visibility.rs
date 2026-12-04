use serde_json::{json, Value};
use tblgen::check::check;

fn field(name: &str, hidden: bool, input: &str) -> Value {
    json!({"name":name,"dataType":"C","isDimension":true,"hidden":hidden,"inputField":input})
}

fn wire(ty: &str, fields: Vec<Value>) -> Value {
    let output =
        json!({"name":"X","dbfield":"X","dataType":"C","isDimension":true,"inputField":"X"});
    json!({"properties":{"modelDataType":"DataFlow","extractDataEnabled":false},
        "dimensions":[output],"dataFlow":{"nodes":{
        "s":{"id":"s","type":"FileInput","alias":"s","fileName":"source.xlsx#Sheet1",
            "fields":[{"name":"A","dataType":"C","isDimension":true},
                      {"name":"B","dataType":"C","isDimension":true}]},
        "p":{"id":"p","type":ty,"alias":"p","inputNodes":["s"],"fields":fields},
        "default":{"id":"default","type":"Output","alias":"out","inputNodes":["p"],
            "fields":[output],"dimensions":[output]}
    }}})
}

fn assert_duplicates(ty: &str, fields: Vec<Value>, expected: &[(usize, bool)]) {
    let diags = check(&wire(ty, fields));
    let actual: Vec<_> = diags
        .iter()
        .filter(|d| {
            matches!(
                d.rule.as_str(),
                "field.duplicate" | "warn.field.duplicate.hidden"
            )
        })
        .map(|d| (d.path.clone(), d.is_warning()))
        .collect();
    let expected: Vec<_> = expected
        .iter()
        .map(|(i, warning)| (format!("/dataFlow/nodes/p/fields/{i}/name"), *warning))
        .collect();
    assert_eq!(actual, expected, "{ty}: {diags:?}");
}

#[test]
fn visible_duplicates_survive_every_hidden_position_and_case_fold() {
    for ty in ["Select", "Agg", "Union"] {
        for names in [["X", "x", "X"], ["straße", "STRASSE", "Straße"]] {
            for (hidden, expected) in [
                ([false, true, false], [(1, true), (2, false)]),
                ([true, false, false], [(1, true), (2, false)]),
                ([false, false, true], [(1, false), (2, true)]),
            ] {
                let fields = names
                    .iter()
                    .zip(hidden)
                    .map(|(name, hidden)| field(name, hidden, "A"))
                    .collect();
                assert_duplicates(ty, fields, &expected);
            }
        }
    }
}

#[test]
fn multiple_hidden_mirrors_keep_the_visible_witness() {
    for ty in ["Select", "Union"] {
        assert_duplicates(
            ty,
            [false, true, true, false]
                .map(|hidden| field("X", hidden, "A"))
                .into(),
            &[(1, true), (2, true), (3, false)],
        );
        assert_duplicates(
            ty,
            [true, true, false, true, false]
                .map(|hidden| field("X", hidden, "A"))
                .into(),
            &[(1, true), (2, true), (3, true), (4, false)],
        );
    }
}

#[test]
fn same_binding_hidden_mirrors_remain_warnings() {
    for ty in ["Select", "Union"] {
        let mut first = field("X", false, "A");
        first["inputNode"] = json!("s");
        let mut mirror = field("x", true, "a");
        mirror["inputNode"] = json!("S");
        mirror["exp"] = json!(" \t ");
        assert_duplicates(
            ty,
            vec![first, mirror.clone(), mirror],
            &[(1, true), (2, true)],
        );
    }
}

#[test]
fn distinct_bindings_are_remembered_across_unbound_hidden_entries() {
    assert_duplicates(
        "Select",
        ["", "A", "", "B"]
            .map(|input| field("X", true, input))
            .into(),
        &[(1, true), (2, true), (3, false)],
    );
    // Remember both distinct bindings: the last A still conflicts with B.
    assert_duplicates(
        "Select",
        ["A", "B", "A"].map(|input| field("X", true, input)).into(),
        &[(1, false), (2, false)],
    );
    let mut first = field("X", true, "A");
    first["inputNode"] = json!("left");
    let mut second = field("X", true, "A");
    second["inputNode"] = json!("right");
    assert_duplicates("Select", vec![first, second], &[(1, false)]);
}

#[test]
fn calculated_hidden_collision_evidence_survives_later_plain_entries() {
    let plain = field("X", true, "A");
    let mut calculated = plain.clone();
    calculated["exp"] = json!("'calculated'");
    assert_duplicates(
        "Select",
        vec![plain.clone(), calculated, plain.clone(), plain],
        &[(1, false), (2, false), (3, false)],
    );
}

#[test]
fn invalid_fields_are_skipped_until_original_invalid_restores_them() {
    let mut invalid_visible = field("X", false, "A");
    invalid_visible["invalid"] = json!(true);
    let rest = [field("X", true, "A"), field("X", false, "A")];
    assert_duplicates(
        "Select",
        vec![invalid_visible.clone(), rest[0].clone(), rest[1].clone()],
        &[(2, true)],
    );
    invalid_visible["isOriginalFieldInvalid"] = json!(true);
    assert_duplicates(
        "Select",
        vec![invalid_visible, rest[0].clone(), rest[1].clone()],
        &[(1, true), (2, false)],
    );

    let mut invalid_binding = field("X", true, "B");
    invalid_binding["invalid"] = json!(true);
    let plain = field("X", true, "A");
    assert_duplicates(
        "Select",
        vec![plain.clone(), invalid_binding.clone(), plain.clone()],
        &[(2, true)],
    );
    invalid_binding["isOriginalFieldInvalid"] = json!(true);
    assert_duplicates(
        "Select",
        vec![plain.clone(), invalid_binding, plain],
        &[(1, false), (2, false)],
    );
}

#[test]
fn union_ignores_hidden_runtime_collisions_but_keeps_visible_duplicates() {
    let visible = field("X", false, "A");
    let mut hidden = field("X", true, "B");
    hidden["exp"] = json!("'hidden'");
    assert_duplicates(
        "Union",
        vec![visible.clone(), hidden.clone(), hidden.clone()],
        &[(1, true), (2, true)],
    );
    assert_duplicates(
        "Union",
        vec![visible.clone(), hidden, visible],
        &[(1, true), (2, false)],
    );
}

#[test]
fn cli_rejects_visible_hidden_visible_duplicates() {
    let path = std::env::temp_dir().join(format!(
        "tblgen-duplicate-visibility-{}.tbl",
        std::process::id()
    ));
    let doc = wire(
        "Select",
        [false, true, false]
            .map(|hidden| field("X", hidden, "A"))
            .into(),
    );
    std::fs::write(&path, serde_json::to_vec(&doc).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_tblgen"))
        .arg("check")
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(1), "{report}");
    assert_eq!(report["files"][0]["errors"][0]["rule"], "field.duplicate");
    assert_eq!(
        report["files"][0]["errors"][0]["path"],
        "/dataFlow/nodes/p/fields/2/name"
    );
}
