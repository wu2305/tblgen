use serde_json::{json, Map, Value};
use tblgen::gen::validate_spec;
use tblgen::model::{ptr, ptr_push};

// Include lookalikes, an actual empty key, array-like keys, and Unicode.
// Each path addresses a different scalar so accidentally finding a sibling fails.
const KEYS: [&str; 13] = [
    "", "/", "~", "~0", "~1", "a/b", "a~1b", "0", "01", "-", "λ", "e\u{301}", "é",
];

#[test]
fn constructed_pointers_select_the_intended_leaf_across_objects_and_arrays() {
    let mut children = Map::new();
    for (i, first) in KEYS.iter().enumerate() {
        let mut leaves = Map::new();
        for (j, last) in KEYS.iter().enumerate() {
            leaves.insert((*last).to_owned(), json!(i * KEYS.len() + j));
        }
        children.insert((*first).to_owned(), json!([null, leaves]));
    }
    let doc = Value::Object(children);
    assert_eq!(doc.pointer(&ptr(&[])), Some(&doc));
    for (i, &first) in KEYS.iter().enumerate() {
        for (j, &last) in KEYS.iter().enumerate() {
            let segments = [first, "1", last];
            let built = ptr(&segments);
            let appended = segments
                .iter()
                .fold(String::new(), |path, seg| ptr_push(&path, seg));
            let expected = json!(i * KEYS.len() + j);
            assert_eq!(
                doc.pointer(&built),
                Some(&expected),
                "segments {segments:?}"
            );
            assert_eq!(
                doc.pointer(&appended),
                Some(&expected),
                "pushed segments {segments:?}"
            );
        }
    }
}

#[test]
fn diagnostics_for_unexpected_keys_identify_every_distinct_offending_value() {
    for (i, key) in KEYS.iter().enumerate() {
        let marker = json!(100 + i);
        let mut spec = json!({"format":1, "rawTable":{}});
        spec[*key] = marker.clone();
        let diagnostics = validate_spec(&spec);
        let [diag] = diagnostics.as_slice() else {
            panic!("expected one diagnostic for {key:?}, got {diagnostics:?}");
        };
        assert_eq!(diag.rule, "structure.rawTable.key");
        assert_eq!(
            spec.pointer(&diag.path),
            Some(&marker),
            "offending key {key:?}"
        );
    }
}
