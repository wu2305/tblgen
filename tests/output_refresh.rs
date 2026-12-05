//! Offline Output refresh inference is a logical-column check. These cases
//! do not establish designer or engine execution against a live deployment.
use serde_json::{json, Map, Value};
use tblgen::{check::check, model::Diag};

fn field(name: &str) -> Value {
    json!({"name": name, "dataType": "I", "isDimension": true})
}

fn source(key: &str, names: &[&str]) -> Value {
    json!({"id": key, "alias": key, "type": "FileInput", "fileName": "x.xlsx#Sheet1",
        "fields": names.iter().map(|name| field(name)).collect::<Vec<_>>()})
}

fn output(input: &str, names: &[&str]) -> Value {
    json!({"id": "default", "alias": "out", "type": "Output", "inputNodes": [input],
        "fields": names.iter().map(|name| field(name)).collect::<Vec<_>>()})
}

fn select(key: &str, input: &str, names: &[&str]) -> Value {
    json!({"id": key, "alias": key, "type": "Select", "inputNodes": [input],
        "fields": names.iter().map(|name| field(name)).collect::<Vec<_>>()})
}

fn bound(name: &str, alias: &str, input: &str) -> Value {
    let mut value = field(name);
    value["inputNode"] = json!(alias);
    value["inputField"] = json!(input);
    value
}

fn join(key: &str, inputs: &[&str], fields: Vec<Value>, kind: &str) -> Value {
    json!({"id": key, "alias": key, "type": "Join", "inputNodes": inputs, "fields": fields,
        "joinConditions": inputs.windows(2).map(|pair| json!({
            "joinType": kind, "leftTable": pair[0], "rightTable": pair[1],
            "clauses": [{"leftExp": format!("[{}].[key]", pair[0]), "operator": "=",
                         "rightExp": format!("[{}].[key]", pair[1])}]
        })).collect::<Vec<_>>()})
}

fn model(nodes: Value, names: &[&str]) -> Value {
    json!({"version": "4.19.0", "properties": {"modelDataType": "DataFlow", "extractDataEnabled": false},
        "dimensions": names.iter().map(|name| field(name)).collect::<Vec<_>>(), "measures": [],
        "dataFlow": {"nodes": nodes}})
}

fn basic() -> Value {
    model(
        json!({"src": source("src", &["a", "b"]), "default": output("src", &["a"])}),
        &["a"],
    )
}

fn refresh(diags: &[Diag]) -> Vec<&Diag> {
    diags
        .iter()
        .filter(|diag| diag.rule == "warn.output.refresh.passthrough")
        .collect()
}

fn assert_extras(value: &Value, expected: &[&str]) {
    let diags = check(value);
    let errors: Vec<_> = diags.iter().filter(|diag| !diag.is_warning()).collect();
    assert!(errors.is_empty(), "unexpected model errors: {errors:?}");
    assert!(
        !diags
            .iter()
            .any(|diag| diag.rule == "warn.output.refresh.limit"),
        "{diags:?}"
    );
    let actual = refresh(&diags);
    if expected.is_empty() {
        assert!(actual.is_empty(), "{actual:?}");
    } else {
        assert_eq!(actual.len(), 1, "{actual:?}");
        assert!(
            actual[0].message.contains(&format!("{expected:?}")),
            "{actual:?}"
        );
        assert!(
            actual[0].message.contains("Offline refresh inference"),
            "{actual:?}"
        );
    }
}

#[test]
fn top_level_contract_is_checked_with_present_empty_or_missing_output_cache() {
    let mut value = basic();
    assert_extras(&value, &["b"]);
    value["dataFlow"]["nodes"]["default"]["fields"] = json!([]);
    assert_extras(&value, &["b"]);
    value["dataFlow"]["nodes"]["default"]
        .as_object_mut()
        .unwrap()
        .remove("fields");
    assert_extras(&value, &["b"]);

    // A top-level field is already in the contract, even if the node's saved
    // copy is stale and omits it.
    value = basic();
    value["dimensions"].as_array_mut().unwrap().push(field("b"));
    assert_extras(&value, &[]);
}

#[test]
fn nested_partition_leaf_bindings_count_but_folder_names_do_not() {
    let mut value = model(
        json!({
            "src": source("src", &["a", "helper"]), "default": output("src", &[])
        }),
        &[],
    );
    let mut leaf = field("public_name");
    leaf["inputField"] = json!("A");
    value["dimensions"] = json!([{"name": "helper", "dataType": "I", "isFolder": true,
        "children": [{"name": "nested", "items": [leaf]}]}]);
    assert_extras(&value, &["helper"]);
}

#[test]
fn hidden_mirror_does_not_erase_an_independent_known_extra_column() {
    for hidden_first in [false, true] {
        let mut value = basic();
        let mut visible = field("a");
        visible["inputField"] = json!("a");
        let mut hidden = visible.clone();
        hidden["hidden"] = json!(true);
        let fields = if hidden_first {
            vec![hidden, visible]
        } else {
            vec![visible, hidden]
        };
        value["dataFlow"]["nodes"]["sel"] = select("sel", "src", &[]);
        value["dataFlow"]["nodes"]["sel"]["fields"] = json!(fields);
        value["dataFlow"]["nodes"]["default"]["inputNodes"] = json!(["sel"]);
        assert_extras(&value, &["b"]);
    }
}

#[test]
fn refactor_then_addfield_can_reuse_the_old_input_name() {
    let mut value = basic();
    let mut renamed = field("x");
    renamed["inputField"] = json!("a");
    let mut added = field("a");
    added["exp"] = json!("1");
    value["dataFlow"]["nodes"]["sel"] = select("sel", "src", &[]);
    value["dataFlow"]["nodes"]["sel"]["fields"] = json!([renamed, added]);
    value["dataFlow"]["nodes"]["sel"]["steps"] = json!([
        {"type": "Refactor", "fields": ["a"], "refactor": {"rename": "x"}},
        {"type": "AddField", "fields": ["a"], "addField": added}
    ]);
    value["dataFlow"]["nodes"]["default"] = output("sel", &["x", "a"]);
    value["dimensions"] = json!([field("x"), field("a")]);
    assert_extras(&value, &["b"]);
}

fn joined(select_before: bool) -> Value {
    let mut nodes = json!({
        "left": source("left", &["a", "key", "helper"]),
        "right": source("right", &["key"]),
        "joined": join("joined", &["left", "right"], vec![
            bound("a", "left", "a"), bound("key", "left", "key"), bound("rkey", "right", "key")
        ], "LeftJoin"),
        "default": output("joined", &["a", "key", "rkey"])
    });
    if select_before {
        nodes["src"] = source("src", &["a", "key", "helper"]);
        nodes["left"] = select("left", "src", &["a", "key"]);
    }
    model(nodes, &["a", "key", "rkey"])
}

#[test]
fn join_bindings_support_qualified_input_and_qualifier_precedence() {
    for encoding in 0..4 {
        let mut value = joined(false);
        let fields = value["dataFlow"]["nodes"]["joined"]["fields"]
            .as_array_mut()
            .unwrap();
        for field in fields {
            if encoding > 0 {
                field["inputField"] = json!(format!(
                    "[{}].[{}]",
                    field["inputNode"].as_str().unwrap(),
                    field["inputField"].as_str().unwrap()
                ));
            }
            if encoding == 1 {
                field.as_object_mut().unwrap().remove("inputNode");
            } else if encoding == 3 {
                field["inputNode"] = json!("stale_alias");
            }
        }
        assert_extras(&value, &["helper"]);
    }
}

#[test]
fn select_before_join_inherits_fields_until_an_explicit_removefield() {
    let mut value = joined(true);
    assert_extras(&value, &["helper"]);
    value["dataFlow"]["nodes"]["left"]["steps"] = json!([
        {"type": "RemoveField", "fields": ["HELPER"]}
    ]);
    assert_extras(&value, &[]);
}

#[test]
fn nested_left_and_full_joins_follow_ancestor_refreshes() {
    for kind in ["LeftJoin", "FullJoin"] {
        let mut value = joined(true);
        value["dataFlow"]["nodes"]["third"] = source("third", &["key"]);
        value["dataFlow"]["nodes"]["outer"] = join(
            "outer",
            &["joined", "third"],
            vec![
                bound("a", "joined", "a"),
                bound("key", "joined", "key"),
                bound("rkey", "joined", "rkey"),
                bound("third_key", "third", "key"),
            ],
            kind,
        );
        value["dataFlow"]["nodes"]["default"] = output("outer", &["a", "key", "rkey", "third_key"]);
        value["dimensions"]
            .as_array_mut()
            .unwrap()
            .push(field("third_key"));
        assert_extras(&value, &["helper"]);
        value["dataFlow"]["nodes"]["last"] =
            select("last", "outer", &["a", "key", "rkey", "third_key"]);
        value["dataFlow"]["nodes"]["last"]["steps"] =
            json!([{"type": "RemoveField", "fields": ["helper"]}]);
        value["dataFlow"]["nodes"]["default"]["inputNodes"] = json!(["last"]);
        assert_extras(&value, &[]);
    }
}

#[test]
fn hidden_and_invalid_fields_follow_existing_visibility_rules() {
    let mut value = basic();
    value["dataFlow"]["nodes"]["src"]["fields"][1]["invalid"] = json!(true);
    assert_extras(&value, &[]);
    value["dataFlow"]["nodes"]["src"]["fields"][1]["isOriginalFieldInvalid"] = json!(true);
    assert_extras(&value, &["b"]);
    value["dataFlow"]["nodes"]["src"]["fields"][1]["hidden"] = json!(true);
    assert_extras(&value, &[]);
}

#[test]
fn ambiguous_saved_binding_does_not_erase_unrelated_known_names() {
    let mut value = joined(false);
    value["dataFlow"]["nodes"]["joined"]["fields"]
        .as_array_mut()
        .unwrap()
        .push(bound("a_copy", "left", "a"));
    assert_extras(&value, &["helper"]);
}

fn opaque_step() -> Value {
    json!({"type": "SplitField", "fields": ["a"],
        "split": {"splitString": ",", "splitOff": "All", "splitType": "Column"}})
}

#[test]
fn opaque_step_stops_old_shape_proof_but_later_addfield_is_known() {
    let mut value = basic();
    value["dataFlow"]["nodes"]["sel"] = select("sel", "src", &["a"]);
    value["dataFlow"]["nodes"]["sel"]["steps"] = json!([opaque_step()]);
    value["dataFlow"]["nodes"]["default"]["inputNodes"] = json!(["sel"]);
    assert_extras(&value, &[]);
    let mut added = field("known_after_split");
    added["exp"] = json!("1");
    value["dataFlow"]["nodes"]["sel"]["steps"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "type": "AddField", "fields": ["a"], "addField": added
        }));
    assert_extras(&value, &["known_after_split"]);
    value["dataFlow"]["nodes"]["sel"]["steps"]
        .as_array_mut()
        .unwrap()
        .push(opaque_step());
    assert_extras(&value, &[]);
}

#[test]
fn unknown_join_input_does_not_hide_an_independently_bound_sibling_column() {
    let mut value = joined(true);
    value["dataFlow"]["nodes"]["left"]["steps"] = json!([opaque_step()]);
    value["dataFlow"]["nodes"]["right"]["fields"]
        .as_array_mut()
        .unwrap()
        .push(field("independent"));
    value["dataFlow"]["nodes"]["joined"]["fields"]
        .as_array_mut()
        .unwrap()
        .push(bound("independent", "right", "independent"));
    assert_extras(&value, &["independent"]);
}

#[test]
fn deep_select_chain_is_iterative_and_cycles_do_not_invent_fields() {
    let mut value = basic();
    let mut previous = "src".to_owned();
    for index in 0..1500 {
        let key = format!("s{index}");
        value["dataFlow"]["nodes"][&key] = select(&key, &previous, &["a"]);
        previous = key;
    }
    value["dataFlow"]["nodes"]["default"]["inputNodes"] = json!([previous]);
    assert_extras(&value, &["b"]);
    value["dataFlow"]["nodes"]["s0"]["inputNodes"] = json!([previous]);
    let diags = check(&value);
    assert!(
        diags.iter().any(|diag| diag.rule == "graph.cycle"),
        "{diags:?}"
    );
    assert!(refresh(&diags).is_empty(), "{diags:?}");
}

#[test]
fn wide_linear_select_chain_is_charged_once_not_per_node() {
    // 65 names over 1100 nodes exceeded the 65,536 budget when each Select
    // cloned its parent's layout, although only one layout is ever live.
    let names: Vec<String> = (0..64).map(|i| format!("f{i}")).collect();
    let contract: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut value = model(json!({}), &contract);
    let mut all = contract.clone();
    all.push("extra");
    value["dataFlow"]["nodes"]["src"] = source("src", &all);
    let mut previous = "src".to_owned();
    for index in 0..1100 {
        let key = format!("s{index}");
        value["dataFlow"]["nodes"][&key] = select(&key, &previous, &contract);
        previous = key;
    }
    value["dataFlow"]["nodes"]["default"] = output(&previous, &contract);
    assert_extras(&value, &["extra"]);
}

#[test]
fn many_equal_join_names_keep_deterministic_suffixes() {
    let mut nodes = Map::new();
    let keys: Vec<_> = (0..64).map(|index| format!("src{index}")).collect();
    for key in &keys {
        nodes.insert(key.clone(), source(key, &["key"]));
    }
    let inputs: Vec<_> = keys.iter().map(String::as_str).collect();
    nodes.insert(
        "joined".into(),
        join(
            "joined",
            &inputs,
            vec![bound("key", &keys[0], "key")],
            "LeftJoin",
        ),
    );
    nodes.insert("default".into(), output("joined", &["key"]));
    let expected: Vec<_> = (1..64).map(|index| format!("key({index})")).collect();
    let expected: Vec<_> = expected.iter().map(String::as_str).collect();
    assert_extras(&model(json!(nodes), &["key"]), &expected);
}

#[test]
fn repeated_join_input_is_unknown_instead_of_exponentially_expanding() {
    let mut nodes = json!({"src": source("src", &["key"])});
    let mut previous = "src".to_owned();
    for index in 0..48 {
        let key = format!("j{index}");
        nodes[&key] = join(
            &key,
            &[&previous, &previous],
            vec![bound("key", &previous, "key")],
            "LeftJoin",
        );
        previous = key;
    }
    nodes["default"] = output(&previous, &["key"]);
    let diags = check(&model(nodes, &["key"]));
    assert!(
        diags
            .iter()
            .any(|diag| diag.rule == "warn.editor.inputNodes.duplicate"),
        "{diags:?}"
    );
    assert!(refresh(&diags).is_empty(), "{diags:?}");
    assert!(
        !diags
            .iter()
            .any(|diag| diag.rule == "warn.output.refresh.limit"),
        "{diags:?}"
    );
}

#[test]
fn shared_dag_with_distinct_aliases_hits_an_explicit_refresh_budget() {
    let mut nodes = json!({"src": source("src", &["key"])});
    let mut previous = "src".to_owned();
    for index in 0..24 {
        let left = format!("l{index}");
        let right = format!("r{index}");
        let key = format!("j{index}");
        nodes[&left] = select(&left, &previous, &["key"]);
        nodes[&right] = select(&right, &previous, &["key"]);
        nodes[&key] = join(
            &key,
            &[&left, &right],
            vec![bound("key", &left, "key")],
            "FullJoin",
        );
        previous = key;
    }
    nodes["default"] = output(&previous, &["key"]);
    let diags = check(&model(nodes, &["key"]));
    assert!(diags.iter().all(Diag::is_warning), "{diags:?}");
    let limits: Vec<_> = diags
        .iter()
        .filter(|diag| diag.rule == "warn.output.refresh.limit")
        .collect();
    assert_eq!(limits.len(), 1, "{diags:?}");
    assert!(limits[0].message.contains("65536"), "{limits:?}");
    assert!(
        limits[0].message.contains("remains unverified"),
        "{limits:?}"
    );
    assert!(refresh(&diags).is_empty(), "{diags:?}");
}
