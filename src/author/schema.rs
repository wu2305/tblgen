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
    let steps = json!({"oneOf":[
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
        "from":text,"steps":list(steps),"properties":{"type":"object"},"output":{"type":"array","minItems":1,"items":output}}),
        &["authorVersion", "sources", "from", "output"],
    );
    schema["$schema"] = json!("http://json-schema.org/draft-07/schema#");
    schema["title"] = json!("tblgen author v1");
    schema["definitions"] = json!({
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
