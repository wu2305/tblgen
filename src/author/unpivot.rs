//! Lower typed mapping rows to the platform's ColToRow. Nontrivial cells
//! are evaluated on the input row before reshaping it.
use super::*;
use std::collections::BTreeSet;

fn reserve(field: &Value, used: &mut [BTreeSet<String>; 2], path: &str) -> Result<()> {
    for (set, property) in used.iter_mut().zip(["name", "dbfield"]) {
        if let Some(name) = field[property].as_str() {
            if !set.insert(name.to_uppercase()) {
                return Err(error(
                    path,
                    "duplicate",
                    format!("duplicate pivot output {property} {name:?}"),
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn apply(plan: &mut Plan, step: &Value, path: &str) -> Result<()> {
    keys(
        step,
        path,
        &["op", "keep", "columns", "rows", "emptyGroups"],
    )?;
    let key = plan.next_key();
    let mut used = Default::default();
    let mut columns = Vec::new();
    let mut fields = Vec::new();
    for (i, reference) in array(&step["keep"], &format!("{path}/keep"))?
        .iter()
        .enumerate()
    {
        let p = format!("{path}/keep/{i}");
        let col = plan.scope.bind(reference, &p)?;
        reserve(&col.field, &mut used, &p)?;
        columns.push(col.clone());
        let mut f = col.field.clone();
        f["inputField"] = json!(col.name());
        fields.push(f);
    }
    let first = fields.len();
    let headers = array(&step["columns"], &format!("{path}/columns"))?;
    if headers.is_empty() {
        return Err(error(
            &format!("{path}/columns"),
            "empty",
            "declare pivot outputs",
        ));
    }
    for (i, f) in headers.iter().enumerate() {
        let p = format!("{path}/columns/{i}");
        keys(f, &p, contract::META)?;
        contract::metadata(f, &p, true)?;
        reserve(f, &mut used, &p)?;
        let binding = f["name"].as_str().unwrap();
        let mut wire_field = f.clone();
        if plan.scope.0.iter().any(|c| field_eq(c.name(), binding)) {
            // Reshaping fields with an upstream namesake are otherwise resolved
            // as passthroughs by spec v1 and acquire the wrong source metadata.
            let mut name = format!("author_pivot_{key}_{i}");
            while plan.scope.0.iter().any(|c| field_eq(c.name(), &name))
                || headers
                    .iter()
                    .any(|h| h["name"].as_str().is_some_and(|v| field_eq(v, &name)))
            {
                name.push('_');
            }
            wire_field["name"] = json!(name);
        }
        columns.push(Column {
            id: format!("pivot/{key}/{i}"),
            binding: binding.into(),
            role: None,
            field: wire_field.clone(),
            dependencies: vec![],
        });
        fields.push(wire_field);
    }

    let rows = array(&step["rows"], &format!("{path}/rows"))?;
    if rows.is_empty() {
        return Err(error(
            &format!("{path}/rows"),
            "empty",
            "declare at least one mapping row",
        ));
    }
    let mut values = Vec::with_capacity(rows.len());
    let mut preparations = Vec::new();
    let mut cell_paths = Vec::new();
    let mut expressions = Vec::new();
    let mut occupied: BTreeSet<_> = plan
        .scope
        .0
        .iter()
        .flat_map(|c| [&c.field["name"], &c.field["dbfield"]])
        .chain(fields.iter().flat_map(|f| [&f["name"], &f["dbfield"]]))
        .filter_map(Value::as_str)
        .map(str::to_uppercase)
        .collect();
    for (r, cells) in rows.iter().enumerate() {
        let row_path = format!("{path}/rows/{r}");
        let cells = array(cells, &row_path)?;
        if cells.len() != headers.len() {
            return Err(error(
                &row_path,
                "width",
                "mapping row width must equal columns",
            ));
        }
        let mut row = Vec::with_capacity(cells.len());
        let mut bound = Vec::with_capacity(cells.len());
        for (i, (cell, field)) in cells.iter().zip(headers).enumerate() {
            let p = format!("{row_path}/{i}");
            let expr = bind_expr(&plan.scope, cell, &p)?;
            // A numeric zero or NULL fits even a decimal with no integer digits.
            // Binding has checked decimal syntax and rejected exponents; use
            // the exact digits because a nonzero decimal can underflow in f64.
            let exact = expr.data_type() == field["dataType"].as_str().unwrap()
                && match &expr.expr {
                    Expr::Literal(Value::Null) => true,
                    Expr::Literal(Value::Number(n)) if expr.data_type() == "N" => n
                        .to_string()
                        .bytes()
                        .all(|digit| matches!(digit, b'-' | b'.' | b'0')),
                    _ => false,
                };
            if !exact {
                contract::compatible(&expr.shape, field, &p)?;
            }
            let deps = &mut columns[first + i].dependencies;
            for id in expr.dependencies() {
                if !deps.contains(&id) {
                    deps.push(id);
                }
            }
            bound.push(expr.explain());
            let cell = match &expr.expr {
                Expr::Column { name, .. } => json!({"name":name,"dataType":field["dataType"]}),
                Expr::Literal(v) if v.is_null() || v.is_string() => v.clone(),
                _ => {
                    let mut name = format!("author_cell_{key}_{r}_{i}");
                    while !occupied.insert(name.to_uppercase()) {
                        name.push('_');
                    }
                    let mut f = expr.shape.clone();
                    f["name"] = json!(name);
                    f["dbfield"] = json!(name);
                    f["isDimension"] = field["isDimension"].clone();
                    f["exp"] = json!(expr.render());
                    preparations.push(json!({"type":"AddField","fields":[name],"addField":f}));
                    cell_paths.push(p);
                    json!({"name":name,"dataType":field["dataType"]})
                }
            };
            row.push(cell);
        }
        values.push(row);
        expressions.push(bound);
    }
    if !preparations.is_empty() {
        plan.push(json!({"key":key,"alias":key,"type":"Select","inputs":[plan.head],"steps":preparations}),
                  path,json!({"op":"pivotCells","stepPaths":cell_paths}));
    }
    let pivot = plan.next_key();
    let header_names: Vec<_> = fields[first..].iter().map(|f| &f["name"]).collect();
    plan.scope = Scope(columns);
    plan.push(json!({"key":pivot,"alias":pivot,"type":"ColToRow","inputs":[plan.head],"fields":fields,
            "config":{"colToRowInfo":{"headers":header_names,"valuesArray":values}}}),
        path, json!({"op":"unpivot","headers":header_names,"mappings":expressions,"emptyGroups":step["emptyGroups"]}));
    if step["emptyGroups"] == "keep" {
        return Ok(());
    }

    let policy = &step["emptyGroups"];
    let p = format!("{path}/emptyGroups");
    keys(policy, &p, &["dropWhenAllNull"])?;
    let refs = array(&policy["dropWhenAllNull"], &format!("{p}/dropWhenAllNull"))?;
    if refs.is_empty() {
        return Err(error(
            &p,
            "empty",
            "name one or more mapped outputs to test",
        ));
    }
    let mut names = Vec::new();
    let mut predicates = Vec::new();
    for (i, reference) in refs.iter().enumerate() {
        let c = plan
            .scope
            .bind(reference, &format!("{p}/dropWhenAllNull/{i}"))?;
        if !header_names.contains(&&c.field["name"]) {
            return Err(error(
                &p,
                "column",
                "empty-group tests require mapped outputs",
            ));
        }
        names.push(c.name());
        predicates.push(format!("[{}] IS NOT NULL", c.name().replace(']', "]]")));
    }
    let key = plan.next_key();
    let filter = json!({"type":"Filter","fields":[names[0]],"filter":predicates.join(" OR ")});
    plan.push(
        json!({"key":key,"alias":key,"type":"Select","inputs":[plan.head],"steps":[filter]}),
        path,
        json!({"op":"filter","reason":"dropWhenAllNull"}),
    );
    Ok(())
}
