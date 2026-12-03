//! Closed, typed expression AST. Only the explicit opaque leaf contains platform text.
use super::*;
pub const OPERATORS: &[&str] = &[
    "add",
    "sub",
    "mul",
    "eq",
    "ne",
    "lt",
    "le",
    "gt",
    "ge",
    "and",
    "or",
    "not",
    "isNull",
    "isNotNull",
];

#[derive(Debug, Clone)]
pub enum Expr {
    Column { id: String, name: String },
    Literal(Value),
    Call(String, Vec<BoundExpr>),
    ExactI32(Box<BoundExpr>),
    Opaque(String),
}
#[derive(Debug, Clone)]
pub struct BoundExpr {
    pub expr: Expr,
    /// dataType, length and decimal only. "predicate" is internal.
    pub shape: Value,
}
pub(super) fn field_reference(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

impl BoundExpr {
    pub fn data_type(&self) -> &str {
        self.shape["dataType"].as_str().unwrap()
    }
    pub fn dependencies(&self) -> Vec<String> {
        let mut ids = vec![];
        self.visit(&mut |e| {
            if let Expr::Column { id, .. } = e {
                if !ids.contains(id) {
                    ids.push(id.clone())
                }
            }
        });
        ids
    }
    pub fn opaque(&self) -> bool {
        let mut opaque = false;
        self.visit(&mut |e| opaque |= matches!(e, Expr::Opaque(_)));
        opaque
    }
    fn visit(&self, f: &mut impl FnMut(&Expr)) {
        f(&self.expr);
        match &self.expr {
            Expr::Call(_, args) => {
                for arg in args {
                    arg.visit(f)
                }
            }
            Expr::ExactI32(arg) => arg.visit(f),
            _ => {}
        }
    }
    pub fn render(&self) -> String {
        self.render_with(&|_, name| field_reference(name))
    }
    pub(super) fn render_with(&self, column: &impl Fn(&str, &str) -> String) -> String {
        match &self.expr {
            Expr::Column { id, name } => column(id, name),
            Expr::Literal(Value::String(s)) => {
                format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
            }
            Expr::Literal(v) if v.is_null() => "NULL".into(),
            Expr::Literal(v) => v.to_string(),
            // A platform // comment can run to EOF and swallow the generated delimiter.
            Expr::Opaque(s) if s.contains("//") => format!("({s}\n)"),
            Expr::Opaque(s) => format!("({s})"),
            Expr::ExactI32(arg) => {
                let x = arg.render_with(column);
                format!("(CASE WHEN ({x} >= -2147483648 AND {x} <= 2147483647 AND FLOOR({x}) = {x}) THEN TOINT({x}) ELSE NULL END)")
            }
            Expr::Call(op, args) => {
                let a = args[0].render_with(column);
                match op.as_str() {
                    "isNull" => format!("({a} IS NULL)"),
                    "isNotNull" => format!("({a} IS NOT NULL)"),
                    "not" => format!("(NOT {a})"),
                    _ => {
                        let sym = match op.as_str() {
                            "add" => "+",
                            "sub" => "-",
                            "mul" => "*",
                            "eq" => "=",
                            "ne" => "!=",
                            "lt" => "<",
                            "le" => "<=",
                            "gt" => ">",
                            "ge" => ">=",
                            "and" => "AND",
                            "or" => "OR",
                            _ => unreachable!(),
                        };
                        format!("({a} {sym} {})", args[1].render_with(column))
                    }
                }
            }
        }
    }
    pub fn explain(&self) -> Value {
        json!({"expression":self.render(),"shape":self.shape,"dependencies":self.dependencies(),"analysis":if self.opaque(){"opaque: dependencies and value semantics unknown"}else{"bound"}})
    }
}
fn shape(f: &Value) -> Value {
    ["dataType", "length", "decimal"]
        .iter()
        .filter_map(|&k| f.get(k).map(|v| (k.to_owned(), v.clone())))
        .collect()
}
fn numeric(t: &str) -> bool {
    matches!(t, "I" | "N")
}
fn numeric_shape(a: &BoundExpr, path: &str) -> Result<(i64, i64)> {
    if a.data_type() == "I" {
        return Ok((19, 0));
    }
    let (p, s) = (a.shape["length"].as_i64(), a.shape["decimal"].as_i64());
    match (p, s) {
        (Some(p), Some(s)) if p > 0 && (0..=p).contains(&s) => Ok((p, s)),
        _ => Err(error(
            path,
            "type",
            "arithmetic needs known numeric precision and scale",
        )),
    }
}
fn literal(v: &Value, path: &str) -> Result<BoundExpr> {
    keys(v, path, &["literal", "dataType"])?;
    let ty = string(&v["dataType"], &ptr_push(path, "dataType"))?;
    let val = &v["literal"];
    let shape = match (ty, val) {
        ("C", Value::String(s)) => json!({"dataType":"C","length":s.chars().count().max(1)}),
        ("I", v) if v.as_i64().is_some() => json!({"dataType":"I"}),
        ("N", Value::Number(n)) => {
            let text = n.to_string();
            let digits = text.trim_start_matches('-');
            if digits.contains(['e', 'E']) {
                return Err(error(
                    path,
                    "literal",
                    "write a decimal literal without exponent",
                ));
            }
            let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
            json!({"dataType":"N","length":(whole.trim_start_matches('0').len()+frac.len()).max(1),"decimal":frac.len()})
        }
        ("N", Value::Null) => json!({"dataType":"N","length":1,"decimal":0}),
        ("C", Value::Null) => json!({"dataType":"C","length":1}),
        ("I" | "D" | "T" | "P", Value::Null) => json!({"dataType":ty}),
        _ => {
            return Err(error(
                path,
                "literal",
                "literal incompatible with declared type",
            ))
        }
    };
    Ok(BoundExpr {
        expr: Expr::Literal(val.clone()),
        shape,
    })
}
fn call(scope: &Scope, v: &Value, path: &str) -> Result<BoundExpr> {
    keys(v, path, &["op", "args"])?;
    let op = string(&v["op"], &ptr_push(path, "op"))?;
    if !OPERATORS.contains(&op) {
        return Err(error(
            &ptr_push(path, "op"),
            "function",
            format!("unsupported expression operator {op:?}"),
        ));
    }
    let args = array(&v["args"], &ptr_push(path, "args"))?;
    let arity = if matches!(op, "isNull" | "isNotNull" | "not") {
        1
    } else {
        2
    };
    if args.len() != arity {
        return Err(error(
            &ptr_push(path, "args"),
            "arity",
            format!("{op} requires {arity} arguments"),
        ));
    }
    let args = args
        .iter()
        .enumerate()
        .map(|(i, a)| bind_expr(scope, a, &format!("{path}/args/{i}")))
        .collect::<Result<Vec<_>>>()?;
    let first = args[0].data_type();
    let second = args.get(1).map(BoundExpr::data_type).unwrap_or("");
    let predicate = json!({"dataType":"predicate"});
    let shape = match op {
        "add" | "sub" | "mul" if numeric(first) && numeric(second) => {
            let (p, s) = numeric_shape(&args[0], path)?;
            let (q, t) = numeric_shape(&args[1], path)?;
            let overflow = || error(path, "precision", "precision out of range");
            let (length, scale) = if op == "mul" {
                (
                    p.checked_add(q).ok_or_else(overflow)?,
                    s.checked_add(t).ok_or_else(overflow)?,
                )
            } else {
                let d = s.max(t);
                (
                    (p - s)
                        .max(q - t)
                        .checked_add(d)
                        .and_then(|x| x.checked_add(1))
                        .ok_or_else(overflow)?,
                    d,
                )
            };
            json!({"dataType":"N","length":length,"decimal":scale})
        }
        "and" | "or" if first == "predicate" && second == "predicate" => predicate,
        "not" if first == "predicate" => predicate,
        "isNull" | "isNotNull" if first != "predicate" => predicate,
        "eq" | "ne" | "lt" | "le" | "gt" | "ge"
            if (numeric(first) && numeric(second))
                || (first == second && matches!(first, "C" | "D" | "T" | "P")) =>
        {
            if args
                .iter()
                .any(|a| matches!(a.expr, Expr::Literal(Value::Null)))
            {
                return Err(error(
                    path,
                    "type",
                    "use isNull or isNotNull with a NULL literal",
                ));
            }
            predicate
        }
        _ => {
            return Err(error(
                path,
                "type",
                format!("invalid operand types for {op}: {first}, {second}"),
            ))
        }
    };
    Ok(BoundExpr {
        expr: Expr::Call(op.into(), args),
        shape,
    })
}
pub fn bind_expr(scope: &Scope, v: &Value, path: &str) -> Result<BoundExpr> {
    if let Some(reference) = v.get("col") {
        keys(v, path, &["col"])?;
        let c = scope.bind(reference, &ptr_push(path, "col"))?;
        return Ok(BoundExpr {
            expr: Expr::Column {
                id: c.id.clone(),
                name: c.name().into(),
            },
            shape: shape(&c.field),
        });
    }
    if v.get("literal").is_some() {
        return literal(v, path);
    }
    if v.get("op").is_some() {
        return call(scope, v, path);
    }
    if let Some(cast) = v.get("cast") {
        keys(v, path, &["cast", "dataType", "policy"])?;
        let arg = bind_expr(scope, cast, &ptr_push(path, "cast"))?;
        if v["dataType"] != "I" || v["policy"] != "exact-i32-or-null" || !numeric(arg.data_type()) {
            return Err(error(path,"cast","supported cast: I/N to I with policy exact-i32-or-null; invalid text is not coerced"));
        }
        // Repeating a volatile native expression in a guard could convert a different value.
        if !matches!(arg.expr, Expr::Column { .. } | Expr::Literal(_)) {
            return Err(error(
                path,
                "cast",
                "derive the cast operand as a column first",
            ));
        }
        return Ok(BoundExpr {
            expr: Expr::ExactI32(Box::new(arg)),
            shape: json!({"dataType":"I"}),
        });
    }
    if let Some(raw) = v.get("opaque") {
        keys(v, path, &["opaque", "dataType", "length", "decimal"])?;
        let raw = string(raw, &ptr_push(path, "opaque"))?;
        let mut f = shape(v);
        f["name"] = json!("opaque");
        f["dbfield"] = json!("opaque");
        f["isDimension"] = json!(false);
        if v["dataType"] != "predicate" {
            contract::metadata(&f, path, true)?
        }
        return Ok(BoundExpr {
            expr: Expr::Opaque(raw.into()),
            shape: shape(v),
        });
    }
    Err(error(
        path,
        "expression",
        "expected col, literal, op, cast, or explicit opaque expression",
    ))
}
