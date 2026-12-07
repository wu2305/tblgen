use super::{prepare_nodes_inner, resolve_field_names};
use serde_json::json;
use std::collections::HashMap;

#[test]
fn warming_the_name_cache_preserves_each_nodes_independent_projection() {
    let spec = json!({"nodes": [
        {"key":"source","type":"ModelTable","fields":[{"name":"u"},{"name":"v"}]},
        {"key":"left","type":"Select","alias":"q","inputs":["source"],
         "steps":[{"type":"RemoveField","fields":["u"]}]},
        {"key":"right","type":"Select","alias":"q","inputs":["source"],
         "steps":[{"type":"Refactor","fields":["v"],"refactor":{"rename":"w"}}]},
        {"key":"opaque","type":"Select","inputs":["left"],"steps":[{"rawStep":{"type":"X"}}]},
        {"key":"reset","type":"Select","inputs":["opaque"],"fields":[{"name":"u"}]},
        {"key":"identity","type":"Output","inputs":["reset"]},
        {"key":"raw_unknown","rawNode":{"type":"X"}},
        {"key":"raw_empty","rawNode":{"type":"X","fields":[]}},
        {"key":"raw_known","rawNode":{"type":"X","fields":[{"name":"v"},{"name":"u"}]}},
        {"key":"after_unknown","type":"Select","inputs":["raw_unknown"]},
        {"key":"after_empty","type":"Select","inputs":["raw_empty"]},
        {"key":"from_empty","type":"Select","inputs":["after_empty"],
         "steps":[{"type":"AddField","addField":{"name":"w"}}]}
    ]});
    let mut diags = Vec::new();
    let nodes = prepare_nodes_inner(&spec, &mut diags, None);
    assert!(diags.is_empty(), "{diags:?}");
    let indices = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.key.clone(), i))
        .collect();

    // Hand-written ordered layouts distinguish unknown, known empty and a
    // fresh explicit projection after an opaque step. Both branches use alias q.
    let projections: &[(&str, Option<&[&str]>)] = &[
        ("source", Some(&["u", "v"])),
        ("left", Some(&["v"])),
        ("right", Some(&["u", "w"])),
        ("opaque", None),
        ("reset", Some(&["u"])),
        ("identity", Some(&["u"])),
        ("raw_unknown", None),
        ("raw_empty", Some(&[])),
        ("raw_known", Some(&["v", "u"])),
        ("after_unknown", None),
        ("after_empty", Some(&[])),
        ("from_empty", Some(&["w"])),
    ];
    for &(prime, _) in projections {
        for &(query, expected) in projections {
            let mut cache = HashMap::new();
            resolve_field_names(&nodes, &indices, prime, &mut cache);
            let names = resolve_field_names(&nodes, &indices, query, &mut cache);
            let borrowed = names
                .as_ref()
                .map(|v| v.iter().map(String::as_str).collect::<Vec<_>>());
            assert_eq!(
                borrowed.as_deref(),
                expected,
                "primed {prime}, queried {query}"
            );
        }
    }
}
