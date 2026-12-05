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
