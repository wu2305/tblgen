use serde_json::{json, Value};
use tblgen::check::check;

fn wire(nodes: Value) -> Value {
    json!({"properties":{"modelDataType":"DataFlow"},"dataFlow":{"nodes":nodes}})
}

fn has(tbl: &Value, rule: &str) -> bool {
    check(tbl).iter().any(|d| d.rule == rule)
}

fn src(key: &str, fields: &[&str]) -> Value {
    json!({"id":key,"type":"ModelTable","alias":key,"moduleTablePath":"x.tbl","fields":fields.iter().map(|n| json!({"name":n,"dataType":"C","isDimension":true})).collect::<Vec<_>>()})
}

#[test]
fn join_inputfield_explicit_and_implicit_fallback_are_execution_refs() {
    let mut nodes = json!({"a":src("a",&["城市","X"]),"b":src("b",&["城市","Y"])});
    let join =
        |fields| json!({"id":"j","type":"Join","alias":"j","inputNodes":["a","b"],"fields":fields});
    nodes["j"] = join(json!([{"name":"城市","dataType":"C","isDimension":true,"inputNode":"a"}]));
    assert!(!has(&wire(nodes.clone()), "field.inputField.missing"));

    nodes["j"] = join(
        json!([{"name":"城市","dataType":"C","isDimension":true,"inputNode":"a","inputField":"不存在"}]),
    );
    assert!(has(&wire(nodes.clone()), "field.inputField.missing"));

    nodes["j"] =
        join(json!([{"name":"城市别名","dataType":"C","isDimension":true,"inputNode":"a"}]));
    assert!(has(&wire(nodes.clone()), "field.inputField.missing"));

    nodes["j"] = join(
        json!([{"name":"城市别名","dataType":"C","isDimension":true,"inputNode":"a","inputField":"城市"}]),
    );
    assert!(!has(&wire(nodes.clone()), "field.inputField.missing"));

    // Unqualified multi-input matches are ambiguous; bracket qualification is
    // the legal explicit form and is checked as alias + field.
    nodes["j"] =
        join(json!([{"name":"城市","dataType":"C","isDimension":true,"inputField":"城市"}]));
    assert!(has(&wire(nodes.clone()), "field.inputField.ambiguous"));
    nodes["j"] = join(json!([{"name":"X","dataType":"C","isDimension":true,"inputField":"X"}]));
    assert!(has(&wire(nodes.clone()), "field.inputNode.missing"));
    nodes["j"] = join(json!([{"name":"X","dataType":"C","isDimension":true}]));
    assert!(has(&wire(nodes.clone()), "field.inputNode.missing"));
    nodes["j"] =
        join(json!([{"name":"城市","dataType":"C","isDimension":true,"inputField":"[a].[城市]"}]));
    assert!(!has(&wire(nodes.clone()), "field.inputField.missing"));
    assert!(!has(&wire(nodes.clone()), "field.inputField.ambiguous"));
    nodes["j"] = join(
        json!([{"name":"城市","dataType":"C","isDimension":true,"inputNode":"不存在","inputField":"[a].[城市]"}]),
    );
    assert!(!has(&wire(nodes.clone()), "field.inputNode.missing"));
    nodes["j"] = join(
        json!([{"name":"城市","dataType":"C","isDimension":true,"inputNode":"","inputField":"城市"}]),
    );
    assert!(has(&wire(nodes.clone()), "field.inputField.ambiguous"));
    nodes["j"] = join(
        json!([{"name":"城市","dataType":"C","isDimension":true,"inputField":"[a].[不存在]"}]),
    );
    assert!(has(&wire(nodes.clone()), "field.inputField.missing"));
    nodes["j"] = join(
        json!([{"name":"城市","dataType":"C","isDimension":true,"inputField":"[missing].[城市]"}]),
    );
    assert!(has(&wire(nodes), "field.inputField.missing"));
}

#[test]
fn join_inputnode_requires_effective_alias_not_key_when_alias_exists() {
    let mut dim = src("dim_src", &["城市"]);
    dim["alias"] = json!("dimsrc");
    let nodes = json!({
        "fact": src("fact",&["X"]),
        "dim_src": dim,
        "j": {"id":"j","type":"Join","alias":"j","inputNodes":["fact","dim_src"],
          "fields":[{"name":"城市","dataType":"C","isDimension":true,"inputNode":"dim_src","inputField":"城市"}]}
    });
    assert!(has(&wire(nodes.clone()), "field.inputNode.missing"));
    let mut good = nodes;
    good["j"]["fields"][0]["inputNode"] = json!("dimsrc");
    assert!(!has(&wire(good), "field.inputNode.missing"));
}

#[test]
fn select_inputfield_is_metadata_not_execution_ref() {
    let nodes = json!({
        "a": src("a",&["X"]),
        "s": {"id":"s","type":"Select","alias":"s","inputNodes":["a"],"fields":[{"name":"X","dataType":"C","isDimension":true,"inputField":"不存在"}]}
    });
    assert!(!has(&wire(nodes), "field.inputField.missing"));
}

#[test]
fn union_map_values_must_resolve_in_their_own_input() {
    let nodes = json!({
        "a": src("a",&["城市"]),"b":src("b",&["酒店名称"]),
        "u": {"id":"u","type":"Union","alias":"u","inputNodes":["a","b"],
          "unionMapArray":[{"visible":true,"values":["城市","酒店名称"]}],
          "fields":[{"name":"城市","dataType":"C","isDimension":true}]}
    });
    assert!(!has(&wire(nodes.clone()), "union.mapinput"));
    let mut bad = nodes.clone();
    bad["u"]["unionMapArray"][0]["values"][1] = json!("不存在");
    assert!(has(&wire(bad), "union.mapinput"));

    let mut bad_ref = nodes.clone();
    bad_ref["u"]["fields"][0]["inputField"] = json!("不存在");
    assert!(has(&wire(bad_ref), "union.mapkey"));

    let mut bad_alias = nodes;
    bad_alias["u"]["fields"][0]["name"] = json!("城市别名");
    assert!(has(&wire(bad_alias), "union.mapkey"));
}

#[test]
fn coltorow_explicit_inputfield_is_execution_ref_but_nested_inputfield_is_not() {
    let nodes = json!({
        "a": src("a",&["酒店门店ID","OTA间夜"]),
        "p": {"id":"p","type":"ColToRow","alias":"p","inputNodes":["a"],
          "fields":[{"name":"酒店门店ID","dataType":"C","isDimension":true,"inputField":"不存在"}],
          "colToRowInfo":{"headers":["间夜数"],"valuesArray":[[{"name":"OTA间夜","inputField":"不存在"}]]}}
    });
    assert!(has(&wire(nodes.clone()), "field.inputField.missing"));
    assert!(!has(&wire(nodes), "field.notfound"));
}

#[test]
fn coltorow_generated_header_identity_is_legal_but_not_an_upstream_candidate() {
    let base = |fields| {
        json!({
            "a": src("a",&["酒店门店ID","OTA间夜"]),
            "p": {"id":"p","type":"ColToRow","alias":"p","inputNodes":["a"],
              "fields":fields,
              "colToRowInfo":{"headers":["间夜数"],"valuesArray":[[{"name":"OTA间夜"}]]}}
        })
    };
    let generated = json!([
        {"name":"间夜数","dataType":"N","isDimension":false,"inputField":"间夜数"}
    ]);
    assert!(!has(&wire(base(generated)), "field.inputField.missing"));

    let wrong_generated = json!([
        {"name":"间夜数","dataType":"N","isDimension":false,"inputField":"不存在"}
    ]);
    assert!(has(
        &wire(base(wrong_generated)),
        "field.inputField.missing"
    ));

    let ordinary_uses_header = json!([
        {"name":"酒店门店ID","dataType":"C","isDimension":true,"inputField":"间夜数"}
    ]);
    assert!(has(
        &wire(base(ordinary_uses_header)),
        "field.inputField.missing"
    ));
}

#[test]
fn join_qualified_reference_with_dot_whitespace_is_not_normalized_when_inputnode_exists() {
    let nodes = json!({
        "dim":src("dim",&["城市"]),
        "j":{
            "id":"j","type":"Join","alias":"j","inputNodes":["dim"],
            "fields":[{"name":"城市","dataType":"C","isDimension":true,"inputNode":"dim","inputField":"[dim] . [城市]"}]
        }
    });
    assert!(has(&wire(nodes), "field.inputField.missing"));

    let nodes = json!({
        "dim":src("dim",&["城市"]),
        "j":{
            "id":"j","type":"Join","alias":"j","inputNodes":["dim"],
            "fields":[{"name":"城市","dataType":"C","isDimension":true,"inputField":"[dim] . [城市]"}]
        }
    });
    assert!(!has(&wire(nodes), "field.inputField.missing"));
}
