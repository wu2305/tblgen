use serde_json::{json, Value};
use tblgen::expr::syntax_issue;
use tblgen::{check, generate, validate_spec};

fn filter_spec(expression: &str) -> Value {
    json!({
        "format": 1,
        "properties": {"extractDataEnabled": false},
        "nodes": [
            {"key":"src", "type":"FileInput", "alias":"src",
             "config":{"fileName":"example.xlsx#Sheet1"},
             "fields":[{"name":"营业日", "dataType":"D", "isDimension":true}]},
            {"key":"sel", "type":"Select", "alias":"sel", "inputs":["src"],
             "steps":[{"type":"Filter", "fields":["营业日"], "filter":expression}]},
            {"key":"out", "type":"Output", "alias":"out", "inputs":["sel"]}
        ]
    })
}

#[test]
fn delimiters_inside_strings_identifiers_and_comments_are_not_syntax_errors() {
    for expression in [
        "[营业日] != NULL",
        "([酒店].[营业日] >= '2026-01-01')",
        "F('it''s )', [名称含]]括号], \"(text\")",
        r#"F('it\'s ]', "quoted \" )")"#,
        "[营业日] /* ignored ) ' [ */ != NULL",
        "([营业日] // ignored ) ' [\n != NULL)",
        "UnknownPlatformFunction([营业日])",
    ] {
        assert_eq!(syntax_issue(expression), None, "{expression}");
    }
}

#[test]
fn lexical_errors_report_the_opening_or_unexpected_delimiter() {
    for (expression, offset, message) in [
        ("([营业日] != NULL", 0, "unclosed parenthesis"),
        ("[营业日", 0, "unterminated bracket identifier"),
        ("'abc", 0, "unterminated quoted string"),
        ("/* comment", 0, "unterminated block comment"),
        (
            "营业日 + )",
            "营业日 + ".len(),
            "unexpected closing parenthesis",
        ),
        ("1 + ]", 4, "unexpected closing bracket"),
    ] {
        let issue = syntax_issue(expression).expect(expression);
        assert_eq!(issue.offset, offset, "{expression}");
        assert_eq!(issue.message, message, "{expression}");
    }
}

#[test]
fn malformed_typed_filter_is_an_error_at_the_spec_expression() {
    let spec = filter_spec("([营业日] != NULL");
    let diagnostics = validate_spec(&spec);
    assert!(
        diagnostics
            .iter()
            .any(|d| d.rule == "err.exp.syntax" && d.path == "/nodes/1/steps/0/filter"),
        "{diagnostics:?}"
    );
    assert!(generate(&spec).is_err());
}

#[test]
fn expression_comments_are_ignored_by_syntax_and_reference_checks() {
    for expression in [
        "[营业日] /* [ghost] ' ) */ != NULL",
        "[营业日] != NULL // [ghost] ' )",
    ] {
        let spec = filter_spec(expression);
        let diagnostics = validate_spec(&spec);
        assert!(diagnostics.is_empty(), "{expression}: {diagnostics:?}");
        let wire = generate(&spec).unwrap();
        assert!(check(&wire).is_empty(), "{expression}");
    }
}

#[test]
fn wire_syntax_check_is_advisory_and_independent_of_field_tracking() {
    let mut wire = generate(&filter_spec("[营业日] != NULL")).unwrap();
    wire["dataFlow"]["nodes"]["sel"]["steps"][0]["filter"] = json!("([营业日] != NULL");
    wire["dataFlow"]["nodes"]["src"]
        .as_object_mut()
        .unwrap()
        .remove("fields");
    let diagnostics = check(&wire);
    assert!(
        diagnostics.iter().any(|d| d.rule == "warn.exp.syntax"
            && d.path == "/dataFlow/nodes/sel/steps/0/filter"
            && d.is_warning()),
        "{diagnostics:?}"
    );
}

#[test]
fn raw_sql_and_unknown_raw_nodes_are_not_parsed_as_platform_expressions() {
    let spec = json!({
        "format":1, "properties":{"extractDataEnabled":false},
        "nodes":[
            {"key":"sql", "type":"Sql", "alias":"sql",
             "config":{"datasource":"defdw", "sql":"select 'unclosed"},
             "fields":[{"name":"x", "dataType":"C", "isDimension":true}]},
            {"key":"out", "type":"Output", "alias":"out", "inputs":["sql"]}
        ]
    });
    assert!(!validate_spec(&spec)
        .iter()
        .any(|d| d.rule.contains("exp.syntax")));
    let wire = json!({"dataFlow":{"nodes":{
        "vendor":{"type":"VendorExpression", "fields":[{"exp":"'opaque"}]}
    }}});
    assert!(!check(&wire).iter().any(|d| d.rule.contains("exp.syntax")));
}

#[test]
fn java_expression_lexer_does_not_support_sql_comments_nested_comments_or_doubled_quotes() {
    assert_eq!(syntax_issue("1 // comment"), None);
    assert_eq!(syntax_issue("/* outer /* inner */ [field]"), None);
    // `--` is not a comment introducer in ExpLexer. It is tokenized as minus/
    // negative operators, so delimiters after it remain significant.
    assert!(syntax_issue("1 -- comment (").is_some());
    // The first `*/` closes a block comment; Java does not nest comments.
    assert!(syntax_issue("/* outer /* inner */ (").is_some());
    // A backslash-escaped quote does not close the string.
    assert_eq!(syntax_issue(r#"'it\'s'"#), None);
    // Map delimiters participate in balancing just like parentheses.
    assert!(syntax_issue("{1:2").is_some());
    assert!(syntax_issue("1 + }").is_some());
}

#[test]
fn node_filter_clause_expressions_are_lexed_but_right_values_stay_constants() {
    let mut spec = filter_spec("[营业日] != NULL");
    spec["nodes"][1]["config"] = json!({"filter":{"matchAll":true,"enabled":true,"clauses":[
        {"leftExp":"([营业日]","operator":"==","rightValue":"2026-01-01"},
        {"leftExp":"[营业日]","operator":"==","rightValue":"'unterminated"},
        {"leftExp":"[营业日]","operator":"==","rightValue":"=([营业日]"}
    ]}});
    let diagnostics = validate_spec(&spec);
    assert!(
        diagnostics
            .iter()
            .any(|d| d.rule == "err.exp.syntax"
                && d.path == "/nodes/1/config/filter/clauses/0/leftExp"),
        "{diagnostics:?}"
    );
    assert!(
        !diagnostics
            .iter()
            .any(|d| d.path == "/nodes/1/config/filter/clauses/1/rightValue"),
        "{diagnostics:?}"
    );
    assert!(
        diagnostics.iter().any(|d| d.rule == "err.exp.syntax"
            && d.path == "/nodes/1/config/filter/clauses/2/rightValue"),
        "{diagnostics:?}"
    );
}
