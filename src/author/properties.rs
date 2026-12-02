//! Conditional uniqueness and metric contracts. This pass explains the plan;
//! it does not alter joins, aggregate functions or row filters.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
struct Grain {
    key: Option<Vec<String>>,
    evidence: Vec<Value>,
    reason: String,
}

impl Grain {
    fn unknown(&mut self, reason: &str) {
        self.key = None;
        self.reason = reason.into();
        self.evidence.clear();
    }
    fn explain(&self) -> Value {
        json!({"keyIds":self.key,"evidence":self.evidence,"reason":self.reason})
    }
}

fn warn(diags: &mut Vec<Diag>, path: &str, rule: &str, message: impl Into<String>) {
    diags.push(Diag::spec(path, format!("warn.author.{rule}"), message));
}

fn evidence(v: &Value, p: &str) -> Result<()> {
    let kind = string(&v["kind"], &ptr_push(p, "kind"))?;
    match kind {
        "declared" => keys(v, p, &["kind"]),
        "databaseConstraint" => {
            keys(v, p, &["kind", "reference"])?;
            string(&v["reference"], &ptr_push(p, "reference"))?;
            Ok(())
        }
        "dataCheck" => {
            keys(v, p, &["kind", "scope", "reference", "result"])?;
            for k in ["scope", "reference"] {
                string(&v[k], &ptr_push(p, k))?;
            }
            if !matches!(v["result"].as_str(), Some("unique" | "duplicates")) {
                return Err(error(
                    &ptr_push(p, "result"),
                    "evidence",
                    "expected unique or duplicates",
                ));
            }
            Ok(())
        }
        _ => Err(error(
            p,
            "evidence",
            "expected declared, databaseConstraint or scoped dataCheck",
        )),
    }
}

fn key_ids(scope: &Scope, value: &Value, p: &str) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for (i, r) in array(value, p)?.iter().enumerate() {
        let id = scope.bind(r, &format!("{p}/{i}"))?.id.clone();
        if ids.contains(&id) {
            return Err(error(p, "duplicate", "duplicate key column"));
        }
        ids.push(id);
    }
    if ids.is_empty() {
        return Err(error(p, "empty", "declare at least one key column"));
    }
    Ok(ids)
}

fn source_grain(doc: &Value, root: &Scope) -> Result<Grain> {
    let mut grain = Grain::default();
    grain.unknown("no business grain declared for the source");
    if let Some(g) = doc.get("sourceGrain") {
        let p = "/contracts/sourceGrain";
        keys(g, p, &["columns", "evidence"])?;
        let ids = key_ids(root, &g["columns"], &ptr_push(p, "columns"))?;
        evidence(&g["evidence"], &ptr_push(p, "evidence"))?;
        grain.reason = "author-selected business key; uniqueness depends on the supplied evidence and its scope".into();
        if g["evidence"]["result"] != "duplicates" {
            grain.key = Some(ids);
        }
        grain.evidence.push(g["evidence"].clone());
    }
    Ok(grain)
}

fn metric_contracts(doc: &Value, root: &Scope) -> Result<BTreeMap<String, Value>> {
    let mut result = BTreeMap::new();
    if let Some(ms) = doc.get("metrics") {
        for (i, m) in array(ms, "/contracts/metrics")?.iter().enumerate() {
            let p = format!("/contracts/metrics/{i}");
            keys(m, &p, &["column", "kind", "policy"])?;
            let col = root.bind(&m["column"], &ptr_push(&p, "column"))?;
            if !matches!(
                m["kind"].as_str(),
                Some("additive" | "weighted" | "ratio" | "snapshot" | "cumulative" | "unknown")
            ) {
                return Err(error(
                    &ptr_push(&p, "kind"),
                    "metric",
                    "unsupported metric kind",
                ));
            }
            if m.get("policy").is_some() {
                string(&m["policy"], &ptr_push(&p, "policy"))?;
            }
            if result.insert(col.id.clone(), m.clone()).is_some() {
                return Err(error(&p, "duplicate", "duplicate metric contract"));
            }
        }
    }
    Ok(result)
}

#[derive(Clone)]
struct MetricOrigins {
    sources: BTreeSet<String>,
    /// Every possible mapped value has a known, transparently copied contract.
    /// Partial evidence can forbid SUM but cannot establish additivity.
    complete: bool,
}

/// A fresh column ID does not change the meaning of a direct column copy.
/// Inspect the validated author AST as well as its bound identity: a single
/// dependency alone does not prove that arithmetic or opaque text is a copy.
fn copied_metric<'a>(
    expression: &Value,
    bound: &Value,
    origins: &'a BTreeMap<String, MetricOrigins>,
) -> Option<&'a MetricOrigins> {
    expression.get("col")?;
    let dependencies = bound["dependencies"].as_array()?;
    let [dependency] = dependencies.as_slice() else {
        return None;
    };
    origins.get(dependency.as_str()?)
}

fn inherit_metrics(
    doc: &Value,
    path: &str,
    operation: &Value,
    columns: &[Value],
    origins: &mut BTreeMap<String, MetricOrigins>,
) {
    match operation["op"].as_str() {
        Some("derive") => {
            if let Some(origin) = copied_metric(
                &doc.pointer(path).unwrap()["expr"],
                &operation["expression"],
                origins,
            ) {
                let origin = origin.clone();
                origins.insert(operation["id"].as_str().unwrap().into(), origin);
            }
        }
        Some("unpivot") => {
            let rows = doc.pointer(path).unwrap()["rows"].as_array().unwrap();
            let bound = operation["mappings"].as_array().unwrap();
            for (i, header) in operation["headers"].as_array().unwrap().iter().enumerate() {
                // Keep known restrictions even when other mapping rows are
                // unknown. Granting additivity requires complete evidence.
                let mut origin = MetricOrigins {
                    sources: BTreeSet::new(),
                    complete: true,
                };
                for (row, expressions) in rows.iter().zip(bound) {
                    if let Some(source) = copied_metric(&row[i], &expressions[i], origins) {
                        origin.sources.extend(source.sources.iter().cloned());
                        origin.complete &= source.complete;
                    } else {
                        origin.complete = false;
                    }
                }
                if !origin.sources.is_empty() {
                    let column = columns
                        .iter()
                        .find(|c| &c["field"]["name"] == header)
                        .unwrap();
                    origins.insert(column["id"].as_str().unwrap().into(), origin);
                }
            }
        }
        _ => {}
    }
}

fn relate(grain: &mut Grain, op: &Value, path: &str, diags: &mut Vec<Diag>) {
    let relation = &op["role"];
    let cardinality = &op["expectedCardinality"];
    warn(
        diags,
        path,
        "cardinality",
        format!(
            "relation {relation} may fan out; check right-side uniqueness on the full keys {}",
            op["keys"]
        ),
    );
    if !matches!(op["joinType"].as_str(), Some("LeftJoin" | "InnerJoin"))
        || !matches!(cardinality.as_str(), Some("many-to-one" | "one-to-one"))
    {
        grain.unknown("join may add unmatched right rows or multiply a left key");
    } else if grain.key.is_some() {
        grain.evidence.push(json!({"kind":"declared","relation":relation,"keys":op["keys"],"expectedCardinality":cardinality,"verified":false}));
        grain.reason = "conditional on the declared relationship cardinality".into();
    }
}

pub(super) fn analyze(
    doc: &Value,
    root: &Scope,
    stages: &mut [Value],
    output: &[Value],
    diags: &mut Vec<Diag>,
) -> Result<Value> {
    let empty = json!({});
    let contracts = doc.get("contracts").unwrap_or(&empty);
    keys(
        contracts,
        "/contracts",
        &["sourceGrain", "metrics", "targetGrain"],
    )?;
    let mut grain = source_grain(contracts, root)?;
    let metrics = metric_contracts(contracts, root)?;
    let mut metric_origins: BTreeMap<_, _> = metrics
        .keys()
        .map(|id| {
            (
                id.clone(),
                MetricOrigins {
                    sources: [id.clone()].into(),
                    complete: true,
                },
            )
        })
        .collect();
    let mut nullable = BTreeSet::new();
    for stage in stages {
        let op = &stage["operation"];
        let path = stage["path"].as_str().unwrap();
        let cols = stage["columns"].as_array().unwrap();
        let visible = |id: &str| cols.iter().any(|c| c["id"] == id);
        inherit_metrics(doc, path, op, cols, &mut metric_origins);
        match op["op"].as_str() {
            Some("relationSource") | Some("wireRename")
                if op["op"] == "relationSource" || op["rightInput"] == true =>
            {
                stage["grain"] = json!({"keyIds":null,"reason":"independent right input; uniqueness unverified"});
                continue;
            }
            Some("relate") => {
                relate(&mut grain, op, path, diags);
                if op["joinType"] == "LeftJoin" {
                    for c in cols.iter().filter(|c| c["role"] == op["role"]) {
                        nullable.insert(c["id"].as_str().unwrap().to_owned());
                    }
                }
            }
            Some("aggregate") => {
                grain.key = Some(
                    op["groupIds"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_str().unwrap().into())
                        .collect(),
                );
                grain.evidence = vec![json!({"kind":"derived","operation":"groupBy","path":path})];
                grain.reason = "one result per explicit grouping tuple".into();
                for (i, m) in op["metrics"].as_array().unwrap().iter().enumerate() {
                    if m["fn"] != "SUM" {
                        continue;
                    }
                    if nullable.contains(m["inputId"].as_str().unwrap()) {
                        nullable.insert(m["id"].as_str().unwrap().to_owned());
                    }
                    let origins = metric_origins.get(m["inputId"].as_str().unwrap());
                    let p = format!("{path}/metrics/{i}");
                    if let Some(origins) = origins {
                        for id in &origins.sources {
                            let metric = &metrics[id];
                            if let Some(kind @ ("weighted" | "ratio" | "snapshot" | "cumulative")) =
                                metric["kind"].as_str()
                            {
                                return Err(error(&p,"metric",format!("SUM conflicts with {kind} contract from {}; declare the business calculation explicitly", metric["column"])));
                            }
                        }
                    }
                    if !origins.is_some_and(|o| {
                        o.complete && o.sources.iter().all(|id| metrics[id]["kind"] == "additive")
                    }) {
                        warn(diags,&p,"metric","SUM was requested explicitly; add an additive metric contract to justify it across these groups");
                    }
                }
            }
            Some("unpivot") if grain.key.is_some() => {
                let rows = op["mappings"].as_array().unwrap();
                if rows.len() > 1 {
                    // Only a typed, non-null, distinct literal label separates mapped rows.
                    let step = doc.pointer(path).unwrap();
                    let mapped = step["rows"].as_array().unwrap();
                    let headers = op["headers"].as_array().unwrap();
                    let discriminator = headers.iter().enumerate().find_map(|(i, h)| {
                        let labels: Option<BTreeSet<_>> = mapped
                            .iter()
                            .map(|r| r[i]["literal"].as_str().map(str::to_uppercase))
                            .collect();
                        labels
                            .filter(|s| s.len() == rows.len())
                            .and_then(|_| cols.iter().find(|c| &c["field"]["name"] == h))
                    });
                    if let Some(c) = discriminator {
                        grain
                            .key
                            .as_mut()
                            .unwrap()
                            .push(c["id"].as_str().unwrap().into());
                        grain.evidence.push(json!({"kind":"derived","condition":"literal labels distinct under engine collation","columnId":c["id"]}));
                    } else {
                        grain.unknown("multiple mapping rows without a proven discriminator");
                    }
                }
            }
            _ => {}
        }
        // Dependencies carry immediate column IDs. Propagate outer-join
        // nullability through bound derived columns and pivot mappings.
        let mapped_column = |col: &&Value| match op["op"].as_str() {
            Some("derive") => col["id"] == op["id"],
            Some("unpivot") => op["headers"]
                .as_array()
                .unwrap()
                .contains(&col["field"]["name"]),
            _ => false,
        };
        for col in cols.iter().filter(mapped_column) {
            if col["dependencies"].as_array().is_some_and(|deps| {
                deps.iter()
                    .filter_map(Value::as_str)
                    .any(|id| nullable.contains(id))
            }) {
                nullable.insert(col["id"].as_str().unwrap().to_owned());
            }
        }
        if grain
            .key
            .as_ref()
            .is_some_and(|k| k.iter().any(|id| !visible(id)))
        {
            grain.unknown("a key column left scope or was replaced");
        }
        stage["grain"] = grain.explain();
    }
    let visible = |id: &str| output.iter().any(|o| o["columnId"] == id);
    if grain
        .key
        .as_ref()
        .is_some_and(|k| k.iter().any(|id| !visible(id)))
    {
        grain.unknown("fixed output omits part of the stage key");
    }
    if let Some(target) = contracts.get("targetGrain") {
        let p = "/contracts/targetGrain";
        let mut ids = BTreeSet::new();
        let requested = array(target, p)?;
        if requested.is_empty() {
            return Err(error(p, "empty", "target grain needs output columns"));
        }
        for (i, v) in requested.iter().enumerate() {
            let path = format!("{p}/{i}");
            let name = string(v, &path)?;
            let f = output
                .iter()
                .find(|o| field_eq(o["name"].as_str().unwrap(), name))
                .ok_or_else(|| error(&path, "field.missing", "not an output column"))?;
            let id = f["columnId"].as_str().unwrap();
            if !ids.insert(id) {
                return Err(error(&path, "duplicate", "duplicate target key identity"));
            }
            if nullable.contains(id) {
                warn(
                    diags,
                    &path,
                    "nullableKey",
                    "LEFT JOIN can supply NULL here; keep unmatched rows and check key policy",
                );
            }
        }
        if !grain
            .key
            .as_ref()
            .is_some_and(|key| key.iter().all(|id| ids.contains(id.as_str())))
        {
            warn(diags,p,"grain","target uniqueness not established; check the full key, multiplicity and NULL groups on data");
        }
    }
    let metric_origins: Value = metric_origins
        .iter()
        .map(|(id, origins)| {
            (
                id.clone(),
                json!({"sourceIds":origins.sources,"allValuesClassified":origins.complete}),
            )
        })
        .collect();
    Ok(
        json!({"outputGrain":grain.explain(),"metrics":metrics,"metricOrigins":metric_origins,"targetGrain":contracts.get("targetGrain"),"nullableJoinColumnIds":nullable}),
    )
}
