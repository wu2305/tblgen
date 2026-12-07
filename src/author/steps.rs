use super::*;

pub(super) fn apply(plan: &mut Plan, step: &Value, path: &str) -> Result<()> {
    let op = string(&step["op"], &ptr_push(path, "op"))?;
    match op {
        "unpivot" => unpivot::apply(plan, step, path),
        "derive" => derive(plan, step, path),
        "rename" => rename(plan, step, path),
        "filter" => filter(plan, step, path),
        "select" | "exclude" => project(plan, step, path, op),
        "aggregate" => aggregate(plan, step, path),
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
        .any(|c| (field_eq(c.name(), to) || field_eq(&c.binding, to)) && c.id != id)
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
    let old = if replace {
        let c = plan.scope.bind(&s["name"], &ptr_push(path, "name"))?;
        Some(plan.scope.0.iter().position(|x| x.id == c.id).unwrap())
    } else {
        None
    };
    if plan
        .scope
        .0
        .iter()
        .enumerate()
        .any(|(i, c)| Some(i) != old && (field_eq(c.name(), name) || field_eq(&c.binding, name)))
    {
        return Err(error(
            &ptr_push(path, "name"),
            "duplicate",
            "computed name collides with a visible column",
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
    plan.appended.insert(id, plan.nodes.len());
    Ok(())
}

fn filter(plan: &mut Plan, s: &Value, path: &str) -> Result<()> {
    keys(s, path, &["op", "expr"])?;
    let expr = bind_expr(&plan.scope, &s["expr"], &ptr_push(path, "expr"))?;
    if expr.data_type() != "predicate" {
        return Err(error(
            &ptr_push(path, "expr"),
            "type",
            "filter requires a predicate",
        ));
    }
    let deps = expr.dependencies();
    // Filter is a row predicate. The platform dispatches the step once per
    // operand; keep the expression's full dependencies in explain only.
    let anchor = plan
        .scope
        .0
        .iter()
        .find(|c| deps.contains(&c.id))
        .or_else(|| plan.scope.0.first())
        .ok_or_else(|| error(path, "empty", "filter requires a visible column"))?;
    let node = plan.select_node(vec![
        json!({"type":"Filter","fields":[anchor.name()],"filter":expr.render()}),
    ]);
    plan.push(node, path, json!({"op":"filter","expr":expr.explain()}));
    Ok(())
}
fn bound_list(scope: &Scope, list: &Value, path: &str) -> Result<Vec<Column>> {
    let mut seen = std::collections::HashSet::new();
    array(list, path)?
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let p = format!("{path}/{i}");
            let c = scope.bind(r, &p)?;
            if !seen.insert(&c.id) {
                return Err(error(
                    &p,
                    "duplicate",
                    format!("repeated field {}", c.binding),
                ));
            }
            Ok(c.clone())
        })
        .collect()
}
fn project(plan: &mut Plan, s: &Value, path: &str, op: &str) -> Result<()> {
    keys(s, path, &["op", "columns"])?;
    let selected = bound_list(&plan.scope, &s["columns"], &ptr_push(path, "columns"))?;
    let (listed, unlisted): (Vec<_>, Vec<_>) = plan
        .scope
        .0
        .iter()
        .cloned()
        .partition(|c| selected.iter().any(|s| s.id == c.id));
    let (keep, drop) = if op == "exclude" {
        (unlisted, listed)
    } else {
        (selected, unlisted)
    };
    if keep.is_empty() {
        return Err(error(
            &ptr_push(path, "columns"),
            "empty",
            "projection leaves no visible fields",
        ));
    }
    let mut steps = vec![];
    if !drop.is_empty() {
        steps.push(json!({"type":"RemoveField","fields":drop.iter().map(Column::name).collect::<Vec<_>>()}))
    }
    let mut node = plan.select_node(steps);
    node["fields"] = json!(keep.iter().map(|c| &c.field).collect::<Vec<_>>());
    plan.scope = Scope(keep);
    plan.push(node, path, json!({"op":op,"columns":s["columns"]}));
    Ok(())
}

struct AggregateInputs {
    operands: Vec<String>,
    global_control: Option<String>,
}

/// The platform aggregates by input query field. Give each metric its own
/// field so COUNT(x), SUM(x), and grouping by x can coexist. Reserve a local
/// aggregate control name for a global result; an upstream constant would be
/// restored as a grouping column by the designer and lose the empty-input row.
fn aggregate_inputs(
    plan: &mut Plan,
    metrics: &[Value],
    groups: &[String],
    path: &str,
) -> Result<AggregateInputs> {
    let key = plan.next_key();
    let mut reserved = std::collections::HashSet::new();
    for f in plan.scope.0.iter().map(|c| &c.field).chain(metrics.iter()) {
        for k in ["name", "dbfield"] {
            if let Some(v) = f[k].as_str() {
                reserved.insert(v.to_uppercase());
            }
        }
    }
    let mut fresh = |tag: &str| {
        let mut n = format!("author_{key}_{tag}");
        while !reserved.insert(n.to_uppercase()) {
            n.push('_')
        }
        n
    };
    let mut steps = Vec::new();
    let mut operands = Vec::new();
    for (i, m) in metrics.iter().enumerate() {
        let input = plan
            .scope
            .bind(&m["column"], &format!("{path}/metrics/{i}/column"))?;
        let name = fresh(&format!("operand{i}"));
        let mut f = input.field.clone();
        f["name"] = json!(name);
        f["dbfield"] = json!(name);
        f["exp"] = json!(format!("[{}]", input.name().replace(']', "]]")));
        steps.push(json!({"type":"AddField","fields":[name],"addField":f}));
        operands.push(name);
    }
    let global_control = groups.is_empty().then(|| fresh("global"));
    // Agg refresh enumerates every predecessor column, including undeclared
    // numeric measures which would reappear as visible SUM results. Copy the
    // operands first, then remove original columns that are not grouping keys.
    let drop: Vec<_> = plan
        .scope
        .0
        .iter()
        .filter(|column| !groups.iter().any(|group| field_eq(group, column.name())))
        .map(Column::name)
        .collect();
    if !drop.is_empty() {
        steps.push(json!({"type":"RemoveField","fields":drop}));
    }
    let node = plan.select_node(steps);
    plan.push(
        node,
        path,
        json!({"op":"aggregateInputs","metricOperands":operands}),
    );
    Ok(AggregateInputs {
        operands,
        global_control,
    })
}

fn aggregate(plan: &mut Plan, s: &Value, path: &str) -> Result<()> {
    keys(s, path, &["op", "groupBy", "metrics"])?;
    let mut columns = bound_list(&plan.scope, &s["groupBy"], &ptr_push(path, "groupBy"))?;
    let groups: Vec<_> = columns.iter().map(|c| c.name().to_owned()).collect();
    let group_ids: Vec<_> = columns.iter().map(|c| c.id.clone()).collect();
    let mut fields = vec![];
    for c in &mut columns {
        c.field["isDimension"] = json!(true);
        let mut f = c.field.clone();
        f["inputField"] = json!(c.name());
        fields.push(f);
    }
    let metrics = array(&s["metrics"], &ptr_push(path, "metrics"))?;
    if metrics.is_empty() {
        return Err(error(
            &ptr_push(path, "metrics"),
            "empty",
            "aggregate requires explicit metrics",
        ));
    }
    let inputs = aggregate_inputs(plan, metrics, &groups, path)?;
    if let Some(control) = &inputs.global_control {
        // The contributor requires a nonempty groupFields list to enter its
        // aggregate branch. A real local aggregate expression is retained by
        // designer refresh; isAggFun keeps it out of SQL GROUP BY. It must not
        // bind an upstream field: the backend would retain that bare query
        // column instead of installing MAX(1). Remove the control below before
        // any author-visible consumer, including another aggregate or filter.
        fields.push(json!({
            "name": control, "dbfield": control,
            "dataType": "I", "length": 19, "decimal": 0,
            "isDimension": true, "hidden": false,
            "exp": "MAX(1)", "isAggFun": true,
            "modifiedInfo": {
                "name": control, "dataType": "I", "length": 19, "decimal": 0,
                "isDimension": true, "hidden": false
            }
        }));
    }
    let mut metric_plan = vec![];
    let key = plan.next_key();
    for (i, m) in metrics.iter().enumerate() {
        let p = format!("{path}/metrics/{i}");
        keys(m, &p, &["fn", "column", "name", "dbfield"])?;
        let name = string(&m["name"], &ptr_push(&p, "name"))?;
        let function = string(&m["fn"], &ptr_push(&p, "fn"))?;
        let input = plan.scope.bind(&m["column"], &ptr_push(&p, "column"))?;
        let default_db = format!("author_{key}_{i}");
        let db = match m.get("dbfield") {
            Some(v) => string(v, &ptr_push(&p, "dbfield"))?,
            None => &default_db,
        };
        if columns.iter().any(|c| {
            field_eq(c.name(), name)
                || field_eq(&c.binding, name)
                || c.field["dbfield"].as_str().is_some_and(|s| field_eq(s, db))
        }) {
            return Err(error(
                &p,
                "duplicate",
                "group/metric name or physical field collision",
            ));
        }
        let mut f = json!({"name":name,"dbfield":db,"isDimension":false});
        match function {
            // Explicit metadata prevents a COUNT from inheriting its operand's decimal scale.
            "COUNT" => {
                f["dataType"] = json!("I");
                f["length"] = json!(19);
                f["decimal"] = json!(0);
            }
            "SUM" => {
                match input.field["dataType"].as_str() {
                    Some("I") => {
                        f["length"] = json!(19);
                        f["decimal"] = json!(0);
                    }
                    Some("N") => {
                        f["length"] = input.field["length"].clone();
                        f["decimal"] = input.field["decimal"].clone();
                    }
                    _ => {
                        return Err(error(
                            &ptr_push(&p, "column"),
                            "type",
                            "SUM requires numeric operand",
                        ))
                    }
                }
                f["dataType"] = json!("N");
                contract::metadata(&f, &p, true)?;
            }
            _ => {
                return Err(error(
                    &ptr_push(&p, "fn"),
                    "aggregate",
                    "supported aggregate functions: SUM, COUNT(column)",
                ))
            }
        }
        let id = format!("metric/{key}/{i}");
        columns.push(Column {
            id: id.clone(),
            role: None,
            binding: name.into(),
            field: f.clone(),
            dependencies: vec![input.id.clone()],
        });
        f["aggType"] = json!(function);
        f["inputField"] = json!(inputs.operands[i]);
        f["hidden"] = json!(false);
        // The designer refreshes Agg fields from their operands and then
        // reapplies explicit edits. Preserve the complete metric intent: type
        // alone does not retain its name, function, role or visibility.
        f["modifiedInfo"] = json!({
            "name": name,
            "aggType": function,
            "hidden": false,
            "dataType": f["dataType"],
            "length": f["length"],
            "decimal": f["decimal"],
            "isDimension": false
        });
        fields.push(f);
        metric_plan.push(json!({"id":id,"fn":function,"inputId":input.id}));
    }
    // The designer stores direct group identifiers in uppercase and compares
    // them to uppercase field names while refreshing. Preserve field spelling
    // in the actual projection and normalize only these lookup identifiers.
    // The server needs this too: getCalcFieldsBeforeGroup matches the
    // uppercased field name against groupFields case-sensitively, so a
    // lowercase global control would be added after grouping instead of
    // switching the query into aggregate mode.
    let groups: Vec<_> = groups
        .iter()
        .chain(inputs.global_control.iter())
        .map(|name| name.to_uppercase())
        .collect();
    let node = json!({"key":key,"alias":key,"type":"Agg","inputs":[plan.head],"config":{"groupFields":groups},"fields":fields});
    plan.scope = Scope(columns);
    plan.push(
        node,
        path,
        json!({"op":"aggregate","groupIds":group_ids,"metrics":metric_plan,
            "globalControl": inputs.global_control}),
    );
    if let Some(control) = inputs.global_control {
        let node = plan.select_node(vec![json!({"type":"RemoveField","fields":[control]})]);
        plan.push(
            node,
            path,
            json!({"op":"aggregateCleanup","removed":[control]}),
        );
    }
    Ok(())
}
