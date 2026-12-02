use super::*;

pub(super) fn apply(plan: &mut Plan, step: &Value, path: &str) -> Result<()> {
    let op = string(&step["op"], &ptr_push(path, "op"))?;
    match op {
        "unpivot" => unpivot::apply(plan, step, path),
        "derive" => derive(plan, step, path),
        "rename" => rename(plan, step, path),
        _ => Err(error(
            &ptr_push(path, "op"),
            "operation",
            format!("unsupported operation {op:?}"),
        )),
    }
}

impl Plan {
    pub(super) fn next_key(&self) -> String {
        format!("s{}", self.nodes.len())
    }
    fn select_node(&self, steps: Vec<Value>) -> Value {
        let key = self.next_key();
        json!({"key":key,"type":"Select","alias":key,"inputs":[self.head],"steps":steps})
    }
}

fn rename(plan: &mut Plan, step: &Value, path: &str) -> Result<()> {
    keys(step, path, &["op", "column", "to"])?;
    let c = plan
        .scope
        .bind(&step["column"], &ptr_push(path, "column"))?;
    let (old, id) = (c.name().to_owned(), c.id.clone());
    let to = string(&step["to"], &ptr_push(path, "to"))?;
    if plan
        .scope
        .0
        .iter()
        .any(|c| field_eq(c.name(), to) && c.id != id)
    {
        return Err(error(
            &ptr_push(path, "to"),
            "duplicate",
            "rename collides with a visible name",
        ));
    }
    let node = plan.select_node(vec![
        json!({"type":"Refactor","fields":[old],"refactor":{"rename":to}}),
    ]);
    let c = plan.scope.0.iter_mut().find(|c| c.id == id).unwrap();
    c.field["name"] = json!(to);
    c.binding = to.into();
    plan.push(
        node,
        path,
        json!({"op":"rename","id":id,"from":old,"to":to}),
    );
    Ok(())
}

fn derive(plan: &mut Plan, s: &Value, path: &str) -> Result<()> {
    keys(
        s,
        path,
        &["op", "name", "expr", "dbfield", "isDimension", "replace"],
    )?;
    let name = string(&s["name"], &ptr_push(path, "name"))?;
    let role = s["isDimension"].as_bool().ok_or_else(|| {
        error(
            &ptr_push(path, "isDimension"),
            "metadata",
            "declare the computed field role",
        )
    })?;
    let replace = match s.get("replace") {
        Some(v) => v
            .as_bool()
            .ok_or_else(|| error(&ptr_push(path, "replace"), "boolean", "expected boolean"))?,
        None => false,
    };
    let old = plan.scope.0.iter().position(|c| field_eq(c.name(), name));
    if old.is_some() != replace {
        return Err(error(
            &ptr_push(path, "name"),
            "duplicate",
            "derive inserts a new name; replace:true requires an existing column",
        ));
    }
    let expr = bind_expr(&plan.scope, &s["expr"], &ptr_push(path, "expr"))?;
    if expr.data_type() == "predicate" {
        return Err(error(
            &ptr_push(path, "expr"),
            "type",
            "a predicate is only valid in a filter",
        ));
    }
    let key = plan.next_key();
    let mut field = expr.shape.clone();
    field["name"] = json!(name);
    field["isDimension"] = json!(role);
    let default_db = format!("author_{key}");
    let db = match s.get("dbfield") {
        Some(v) => string(v, &ptr_push(path, "dbfield"))?,
        None => old
            .and_then(|i| plan.scope.0[i].field["dbfield"].as_str())
            .unwrap_or(&default_db),
    };
    if plan.scope.0.iter().enumerate().any(|(i, c)| {
        Some(i) != old && c.field["dbfield"].as_str().is_some_and(|s| field_eq(s, db))
    }) {
        return Err(error(
            path,
            "dbfield",
            "computed dbfield collides; supply a unique dbfield",
        ));
    }
    field["dbfield"] = json!(db);
    let id = format!("derived/{key}");
    let col = Column {
        id: id.clone(),
        binding: name.into(),
        role: None,
        field: field.clone(),
        dependencies: expr.dependencies(),
    };
    let mut steps = vec![];
    let mut created = name.to_owned();
    if old.is_some() {
        created = format!("author_tmp_{key}");
        while plan.scope.0.iter().any(|c| field_eq(c.name(), &created)) {
            created.push('_')
        }
    }
    field["name"] = json!(created);
    field["exp"] = json!(expr.render());
    steps.push(json!({"type":"AddField","fields":[created],"addField":field}));
    if let Some(i) = old {
        steps.push(json!({"type":"RemoveField","fields":[plan.scope.0[i].name()]}));
        steps.push(json!({"type":"Refactor","fields":[created],"refactor":{"rename":name}}));
        plan.scope.0[i] = col;
    } else {
        plan.scope.0.push(col)
    }
    let mut node = plan.select_node(steps);
    if replace {
        node["fields"] = json!(plan.scope.0.iter().map(|c| &c.field).collect::<Vec<_>>())
    }
    plan.push(
        node,
        path,
        json!({"op":"derive","id":id,"expression":expr.explain(),"replace":replace}),
    );
    Ok(())
}
