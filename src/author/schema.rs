//! Discoverable structural grammar. Binding, precision and scope are checked by compile.
use super::*;
fn obj(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
fn list(items: Value) -> Value {
    json!({"type":"array","items":items})
}
pub fn document() -> Value {
    let text = json!({"type":"string","minLength":1});
    let int = json!({"type":"integer"});
    let boolean = json!({"type":"boolean"});
    let ty = json!({"enum":["C","N","I","D","T","P","M","X","J","U"]});
    let col = json!({"$ref":"#/definitions/column"});
    let expr = json!({"$ref":"#/definitions/expression"});
    let cols = list(col.clone());
    let metric = obj(
        json!({"fn":{"enum":["SUM","COUNT"]},"column":col,"name":text,"dbfield":text}),
        &["fn", "column", "name"],
    );
    let segment = json!({"type":"string","minLength":1,"pattern":"^[^.]+$"});
    let pair = obj(json!({"left":text,"right":text}), &["left", "right"]);
    let relation = obj(
        json!({"name":segment,"from":text,"to":text,"joinType":{"enum":["LeftJoin","InnerJoin"]},
        "keys":{"type":"array","minItems":1,"items":pair},"on":expr,
        "expectedCardinality":{"enum":["one-to-one","many-to-one","one-to-many","many-to-many"]}}),
        &["name", "from", "to", "keys", "joinType"],
    );
    let catalog = obj(json!({"relations":list(relation)}), &["relations"]);
    let mapped = obj(
        json!({"name":text,"dbfield":text,"dataType":ty,"length":int,"decimal":int,"isDimension":boolean}),
        &["name", "dbfield", "dataType", "isDimension"],
    );
    let empty = json!({"oneOf":[{"const":"keep"},obj(json!({"dropWhenAllNull":cols}),&["dropWhenAllNull"])]});
    let ev = json!({"oneOf":[
        obj(json!({"kind":{"const":"declared"}}),&["kind"]),
        obj(json!({"kind":{"const":"databaseConstraint"},"reference":text}),&["kind","reference"]),
        obj(json!({"kind":{"const":"dataCheck"},"scope":text,"reference":text,"result":{"enum":["unique","duplicates"]}}),&["kind","scope","reference","result"])
    ]});
    let grain = obj(
        json!({"columns":cols,"evidence":ev}),
        &["columns", "evidence"],
    );
    let semantics = obj(
        json!({"column":col,"kind":{"enum":["additive","weighted","ratio","snapshot","cumulative","unknown"]},"policy":text}),
        &["column", "kind"],
    );
    let contracts = obj(
        json!({"sourceGrain":grain,"targetGrain":list(text.clone()),"metrics":list(semantics)}),
        &[],
    );
    let steps = json!({"oneOf":[
        obj(json!({"op":{"const":"unpivot"},"keep":cols,"columns":list(mapped),"rows":list(list(expr.clone())),"emptyGroups":empty}),&["op","keep","columns","rows","emptyGroups"]),
        obj(json!({"op":{"const":"relate"},"path":{"type":"array","minItems":1,"items":segment},"as":segment,"on":expr}),&["op","path"]),
        obj(json!({"op":{"const":"filter"},"expr":expr}),&["op","expr"]),
        obj(json!({"op":{"const":"derive"},"name":text,"expr":expr,"isDimension":boolean,"dbfield":text,"replace":boolean}),&["op","name","expr","isDimension"]),
        obj(json!({"op":{"const":"rename"},"column":col,"to":text}),&["op","column","to"]),
        obj(json!({"op":{"enum":["select","exclude"]},"columns":cols}),&["op","columns"]),
        obj(json!({"op":{"const":"aggregate"},"groupBy":cols,"metrics":{"type":"array","minItems":1,"items":metric}}),&["op","groupBy","metrics"])
    ]});
    let output = obj(
        json!({"source":col,"name":text,"dbfield":text,"dataType":ty,"length":int,"decimal":int,"isDimension":boolean}),
        &["name", "dbfield", "dataType", "isDimension"],
    );
    let mut schema = obj(
        json!({"authorVersion":{"const":1},"sources":{"type":"object","minProperties":1,"additionalProperties":text},
        "from":text,"contracts":contracts,"catalog":{"oneOf":[text,{"$ref":"#/definitions/catalog"}]},"steps":list(steps),"properties":{"type":"object"},"output":{"type":"array","minItems":1,"items":output}}),
        &["authorVersion", "sources", "from", "output"],
    );
    schema["$schema"] = json!("http://json-schema.org/draft-07/schema#");
    schema["title"] = json!("tblgen author v1");
    schema["definitions"] = json!({
        "catalog":catalog,
        "column":{"oneOf":[text,obj(json!({"role":text,"name":text}),&["role","name"])]},
        "expression":{"oneOf":[
            obj(json!({"col":col}),&["col"]),
            obj(json!({"literal":{"type":["string","number","null"]},"dataType":{"enum":["I","C","N","D","T","P"]}}),&["literal","dataType"]),
            obj(json!({"op":{"enum":OPERATORS},"args":list(expr.clone())}),&["op","args"]),
            obj(json!({"cast":expr,"dataType":{"const":"I"},"policy":{"const":"exact-i32-or-null"}}),&["cast","dataType","policy"]),
            obj(json!({"opaque":text,"dataType":{"enum":["C","N","I","D","T","P","M","X","J","U","predicate"]},"length":int,"decimal":int}),&["opaque","dataType"])
        ]}
    });
    schema
}
