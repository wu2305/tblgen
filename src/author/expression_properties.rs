use super::{bind_expr, Scope, Source};
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn scope() -> Scope {
    let source = Source {
        identity: "s".into(),
        reference: "s.tbl".into(),
        fields: vec![json!({"name":"v","dbfield":"v","dataType":"I","isDimension":true})],
    };
    let mut scope = source.scope("left");
    scope.0.extend(source.scope("right").0);
    scope
}

fn col(role: &str) -> Value {
    json!({"col":{"role":role,"name":"v"}})
}

fn cast(arg: Value) -> Value {
    json!({"cast":arg,"dataType":"I","policy":"exact-i32-or-null"})
}

fn add(left: &Value, right: &Value) -> Value {
    json!({"op":"add","args":[left,right]})
}

#[test]
fn typed_expression_leaves_determine_unique_dependencies_and_opacity() {
    let scope = scope();
    let left = scope.0[0].id.as_str();
    let right = scope.0[1].id.as_str();
    assert_ne!(left, right);
    let leaves = [
        (col("left"), Some(left), false),
        (col("right"), Some(right), false),
        (cast(col("left")), Some(left), false),
        (cast(col("right")), Some(right), false),
        (json!({"literal":4,"dataType":"I"}), None, false),
        (json!({"opaque":"[v] + 7","dataType":"I"}), None, true),
    ];
    // Compute the oracle from the chosen leaf labels, independently of the
    // bound tree. Both bracketings must preserve explicit dependencies and
    // opaque descendants, including when several leaves share one column ID.
    for (a, aid, a_opaque) in &leaves {
        for (b, bid, b_opaque) in &leaves {
            for (c, cid, c_opaque) in &leaves {
                let expected: BTreeSet<_> = [*aid, *bid, *cid].into_iter().flatten().collect();
                for tree in [add(&add(a, b), c), add(a, &add(b, c))] {
                    let ast = json!({"op":"isNull","args":[tree]});
                    let bound = bind_expr(&scope, &ast, "/expr").unwrap();
                    let ids = bound.dependencies();
                    let unique: BTreeSet<_> = ids.iter().map(String::as_str).collect();
                    assert_eq!(unique, expected, "{ast}");
                    assert_eq!(ids.len(), expected.len(), "duplicate dependency in {ast}");
                    assert_eq!(bound.opaque(), *a_opaque || *b_opaque || *c_opaque, "{ast}");
                }
            }
        }
    }
}

#[test]
fn rendering_with_role_ids_matches_rebinding_with_distinct_wire_names() {
    let scope = scope();
    let mut renamed = scope.clone();
    renamed.0[0].field["name"] = json!("left_symbol");
    renamed.0[1].field["name"] = json!("right_symbol");
    // Keep the author's binding "v" in both scopes. Only the names emitted
    // for the two endpoints change. Opaque text must stay untouched.
    for (cast_role, direct_role) in [("left", "right"), ("right", "left")] {
        let raw = json!({"opaque":"[v] + 7","dataType":"I"});
        let left = add(&cast(col(cast_role)), &raw);
        let right = add(&col(direct_role), &col(cast_role));
        let ast = json!({"op":"lt","args":[left,right]});
        let original = bind_expr(&scope, &ast, "/expr").unwrap();
        let rebound = bind_expr(&renamed, &ast, "/expr").unwrap();
        let rendered = original.render_with(&|id, _| {
            if id == scope.0[0].id {
                "[left_symbol]".into()
            } else {
                assert_eq!(id, scope.0[1].id);
                "[right_symbol]".into()
            }
        });
        assert_eq!(rendered, rebound.render(), "{ast}");
        for token in ["[left_symbol]", "[right_symbol]", "[v] + 7"] {
            assert!(rendered.contains(token), "missing {token} in {rendered}");
        }
    }
}
