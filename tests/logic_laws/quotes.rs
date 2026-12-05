use tblgen::expr::{syntax_issue, SyntaxIssue};

#[test]
fn paired_backslashes_leave_the_matching_quote_at_a_token_boundary() {
    for prefix in ["", "界🦀 + "] {
        for quote in ['\'', '"'] {
            for pairs in 0..=4 {
                let backslashes = "\\\\".repeat(pairs);
                let literal = format!("{prefix}{quote}{backslashes}{quote}");
                assert_eq!(syntax_issue(&literal), None, "{literal:?}");

                let expression = format!("{literal}]");
                assert_eq!(
                    syntax_issue(&expression),
                    Some(SyntaxIssue {
                        offset: literal.len(),
                        message: "unexpected closing bracket",
                    }),
                    "{expression:?}"
                );
            }
        }
    }
}

#[test]
fn adding_one_backslash_keeps_the_matching_quote_and_following_bracket_inside() {
    for prefix in ["", "界🦀 + "] {
        for quote in ['\'', '"'] {
            for pairs in 0..=4 {
                let backslashes = "\\\\".repeat(pairs);
                let open_literal = format!("{prefix}{quote}{backslashes}\\{quote}");
                assert_eq!(
                    syntax_issue(&open_literal),
                    Some(SyntaxIssue {
                        offset: prefix.len(),
                        message: "unterminated quoted string",
                    }),
                    "{open_literal:?}"
                );

                let expression = format!("{open_literal}]{quote}");
                assert_eq!(syntax_issue(&expression), None, "{expression:?}");
            }
        }
    }
}

#[test]
fn quote_boundary_controls_field_references_and_table_qualifiers() {
    use tblgen::model::{exp_bracket_refs, exp_table_qualifiers};

    // ExpLexer.parseString emits STRING; ExpCompiler.processToken treats it as a constant.
    for quote in ['\'', '"'] {
        for pairs in 0..=3 {
            let backslashes = "\\\\".repeat(pairs);
            let exposed = format!("{quote}{backslashes}{quote} + [维表].[金额] + [本列]");
            let enclosed = format!("{quote}{backslashes}\\{quote} + [维表].[金额]{quote} + [本列]");

            assert_eq!(syntax_issue(&exposed), None, "{exposed:?}");
            assert_eq!(syntax_issue(&enclosed), None, "{enclosed:?}");
            assert_eq!(
                exp_bracket_refs(&exposed),
                [
                    ("维表".into(), true),
                    ("金额".into(), true),
                    ("本列".into(), false)
                ],
                "{exposed:?}"
            );
            assert_eq!(exp_table_qualifiers(&exposed), ["维表"], "{exposed:?}");
            assert_eq!(
                exp_bracket_refs(&enclosed),
                [("本列".into(), false)],
                "{enclosed:?}"
            );
            assert!(exp_table_qualifiers(&enclosed).is_empty(), "{enclosed:?}");
        }
    }
}
