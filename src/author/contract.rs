use super::*;
use serde_json::Map;
use std::collections::HashSet;

pub(super) const META: &[&str] = &[
    "name",
    "dbfield",
    "dataType",
    "length",
    "decimal",
    "isDimension",
];
pub(super) fn metadata(f: &Value, path: &str, target: bool) -> Result<()> {
    if target || f.get("dbfield").is_some() {
        string(&f["dbfield"], &ptr_push(path, "dbfield"))?;
    }
    for k in ["name", "dataType"] {
        string(&f[k], &ptr_push(path, k))?;
    }
    if !f["isDimension"].is_boolean() {
        return Err(error(
            &ptr_push(path, "isDimension"),
            "metadata",
            "expected boolean role",
        ));
    }
    let ty = f["dataType"].as_str().unwrap();
    if !matches!(
        ty,
        "C" | "N" | "I" | "D" | "T" | "P" | "M" | "X" | "J" | "U"
    ) {
        return Err(error(
            &ptr_push(path, "dataType"),
            "type",
            format!("unknown platform dataType {ty:?}"),
        ));
    }
    for k in ["length", "decimal"] {
        if f.get(k).is_some() && f[k].as_i64().is_none() {
            return Err(error(&ptr_push(path, k), "metadata", "expected integer"));
        }
    }
    if target && ty != "N" {
        if f["length"].as_i64().is_some_and(|n| n < -1) {
            return Err(error(
                &ptr_push(path, "length"),
                "length",
                "length must be nonnegative or -1",
            ));
        }
        if f["decimal"].as_i64().is_some_and(|n| n != 0) {
            return Err(error(
                &ptr_push(path, "decimal"),
                "precision",
                "non-numeric field cannot declare fractional digits",
            ));
        }
    }
    if ty == "N" && target {
        let (Some(l), Some(d)) = (f["length"].as_i64(), f["decimal"].as_i64()) else {
            return Err(error(
                path,
                "precision",
                "numeric output needs length and decimal",
            ));
        };
        if l < 1 || d < 0 || d > l {
            return Err(error(
                path,
                "precision",
                "invalid numeric precision or scale",
            ));
        }
    }
    if ty == "C" && target && !matches!(f["length"].as_i64(), Some(-1) | Some(1..)) {
        return Err(error(
            path,
            "length",
            "character output needs a positive length or -1",
        ));
    }
    Ok(())
}

/// A storage contract may widen a value, but it cannot perform a cast/round.
pub(super) fn compatible(src: &Value, dest: &Value, path: &str) -> Result<()> {
    let ty = &src["dataType"];
    if ty != &dest["dataType"] {
        return Err(error(
            path,
            "conversion",
            format!(
                "{} ({ty}) needs an explicit conversion to {}",
                src["name"], dest["dataType"]
            ),
        ));
    }
    let (l, d) = (src["length"].as_i64(), src["decimal"].as_i64());
    match ty.as_str() {
        Some("N") => {
            let tl = dest["length"].as_i64().unwrap();
            let td = dest["decimal"].as_i64().unwrap();
            if !matches!((l,d),(Some(l),Some(d)) if l>0 && d>=0 && d<=l && td>=d && tl-td>=l-d) {
                return Err(error(path,"precision",format!("cannot prove lossless numeric widening from ({l:?},{d:?}) to ({tl},{td}); use an explicit conversion")));
            }
        }
        Some("C")
            if dest["length"] != -1
                && !matches!(l,Some(n) if n>0 && n<=dest["length"].as_i64().unwrap()) =>
        {
            return Err(error(
                path,
                "length",
                "cannot prove lossless character widening",
            ))
        }
        _ => {}
    }
    Ok(())
}

fn validate_contract(contract: &Value) -> Result<&[Value]> {
    let entries = array(contract, "/output")?;
    if entries.is_empty() {
        return Err(error("/output", "empty", "output must contain fields"));
    }
    let mut names = HashSet::new();
    let mut physical = HashSet::new();
    for (i, f) in entries.iter().enumerate() {
        let p = format!("/output/{i}");
        keys(
            f,
            &p,
            &[
                "name",
                "dbfield",
                "dataType",
                "length",
                "decimal",
                "isDimension",
                "source",
            ],
        )?;
        metadata(f, &p, true)?;
        if let Some(r) = f.get("source") {
            let p = ptr_push(&p, "source");
            if r.is_object() {
                keys(r, &p, &["role", "name"])?;
                string(&r["role"], &ptr_push(&p, "role"))?;
                string(&r["name"], &ptr_push(&p, "name"))?;
            } else {
                string(r, &p)?;
            }
        }
        for (seen, k) in [(&mut names, "name"), (&mut physical, "dbfield")] {
            if !seen.insert(f[k].as_str().unwrap().to_uppercase()) {
                return Err(error(
                    &ptr_push(&p, k),
                    "duplicate",
                    format!("duplicate output {k} {}", f[k]),
                ));
            }
        }
    }
    Ok(entries)
}

pub(super) fn output(
    contract: &Value,
    scope: &Scope,
    head: &str,
) -> Result<(Value, Value, Vec<Value>)> {
    let mut fields = vec![];
    let mut bindings = vec![];
    let mut hints = Value::Null;
    let mut top = Value::Null;
    for (i, f) in validate_contract(contract)?.iter().enumerate() {
        let p = format!("/output/{i}");
        let name = f["name"].as_str().unwrap();
        let source = f.get("source").unwrap_or(&f["name"]);
        let col = scope.bind(
            source,
            &ptr_push(
                &p,
                if f.get("source").is_some() {
                    "source"
                } else {
                    "name"
                },
            ),
        )?;
        compatible(&col.field, f, &p)?;
        let mut out = f.clone();
        out.as_object_mut().unwrap().remove("source");
        // Output refresh starts from its predecessor and reapplies this node's
        // local edits. Pin the public contract here: a later physical copy may
        // have a private name, and storage widening or role changes must also
        // survive refresh. Never copy an upstream node's modifiedInfo.
        let mut edits = Map::new();
        for key in ["name", "dataType", "length", "decimal", "isDimension"] {
            if let Some(value) = f.get(key) {
                edits.insert(key.into(), value.clone());
            }
        }
        out["hidden"] = json!(false);
        edits.insert("hidden".into(), json!(false));
        out["modifiedInfo"] = Value::Object(edits);
        out["inputField"] = json!(col.name());
        fields.push(out);
        bindings.push(json!({"name":name,"columnId":col.id}));
        let partition = if f["isDimension"] == true {
            "dimensions"
        } else {
            "measures"
        };
        for k in ["length", "decimal"] {
            if f.get(k).is_none() {
                if let Some(val) = col.field.get(k) {
                    for arr in ["fields", partition] {
                        hints["fieldOmissions"][arr][name][k] = val.clone()
                    }
                    top["fieldOmissions"][partition][name][k] = val.clone();
                }
            }
        }
    }
    let mut node =
        json!({"key":"out","alias":"out","type":"Output","inputs":[head],"fields":fields});
    if !hints.is_null() {
        node["wire"] = hints
    }
    Ok((node, top, bindings))
}

/// Materialize just the suffix whose order cannot be proved. Output.fields
/// and Select.fields alone do not change executable projection order.
/// Each copy has its own wire identity, even for two aliases of one source.
/// Logical output bindings continue to point to the original author IDs.
pub(super) fn prepare_output(plan: &mut Plan, node: &mut Value, bindings: &[Value]) {
    let key = plan.next_key();
    let fields = node["fields"].as_array_mut().unwrap();
    let by_id: BTreeMap<_, _> = plan.scope.0.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut columns: Vec<_> = bindings
        .iter()
        .map(|b| by_id[b["columnId"].as_str().unwrap()].clone())
        .collect();
    let targets: BTreeMap<_, _> = fields
        .iter()
        .enumerate()
        .map(|(i, f)| (f["name"].as_str().unwrap().to_uppercase(), i))
        .collect();
    let physical: BTreeMap<_, _> = fields
        .iter()
        .enumerate()
        .map(|(i, f)| (f["dbfield"].as_str().unwrap().to_uppercase(), i))
        .collect();
    let mut previous = None;
    let prefix = columns
        .iter()
        .enumerate()
        .take_while(|(i, col)| {
            let rank = plan.appended.get(&col.id).copied().unwrap_or(0);
            // The Output renamer also works in the predecessor namespace. A
            // different output slot cannot safely use this column's current name.
            let safe = targets
                .get(&col.name().to_uppercase())
                .is_none_or(|j| j == i)
                && col.field["dbfield"]
                    .as_str()
                    .and_then(|db| physical.get(&db.to_uppercase()))
                    .is_none_or(|j| j == i)
                && !col.name().trim_start().starts_with('[')
                && previous.is_none_or(|prior| rank > prior);
            previous = Some(rank);
            safe
        })
        .count();
    let retained: HashSet<_> = columns[..prefix]
        .iter()
        .map(|c| c.name().to_uppercase())
        .collect();
    let drop: Vec<_> = plan
        .scope
        .0
        .iter()
        .filter(|c| !retained.contains(&c.name().to_uppercase()))
        .map(Column::name)
        .collect();
    // Designer Output.getFields() starts from *all* predecessor fields on
    // refresh. A correctly ordered Output declaration alone is not a fence.
    if prefix == fields.len() && drop.is_empty() {
        return;
    }

    let mut reserved: HashSet<_> = plan
        .scope
        .0
        .iter()
        .map(|c| &c.field)
        .chain(fields.iter())
        .flat_map(|f| {
            ["name", "dbfield"]
                .into_iter()
                .filter_map(|k| f[k].as_str().map(str::to_uppercase))
        })
        .collect();
    let mut steps = Vec::new();
    let mut step_paths = Vec::new();
    let mut copies = Vec::new();
    for (i, (col, field)) in columns
        .iter_mut()
        .zip(fields.iter_mut())
        .enumerate()
        .skip(prefix)
    {
        let src = col.name().to_owned();
        let mut name = format!("author_{key}_out_{i}");
        while !reserved.insert(name.to_uppercase()) {
            name.push('_');
        }
        col.field["name"] = json!(name);
        // Only the query binding is private. The physical copy already
        // carries its final storage name before the Output projection.
        col.field["dbfield"] = field["dbfield"].clone();
        let mut operand = col.field.clone();
        operand["exp"] = json!(expression::field_reference(&src));
        steps.push(json!({"type":"AddField","fields":[name],"addField":operand}));
        step_paths.push(format!("/output/{i}"));
        field["inputField"] = json!(name);
        copies.push(json!({"outputIndex":i,"columnId":col.id,"sourceField":src,"wireField":name}));
    }
    if !drop.is_empty() {
        steps.push(json!({"type":"RemoveField","fields":drop}));
    }
    let select = json!({"type":"Select","key":key,"alias":key,"inputs":[plan.head],"steps":steps});
    plan.scope = Scope(columns);
    plan.push(
        select,
        "/output",
        json!({"op":"outputInputs","copies":copies,"stepPaths":step_paths}),
    );
    node["inputs"] = json!([key]);
}

fn compare(f: &Value, w: &Value, path: &str) -> Result<()> {
    for &k in META {
        if f.get(k) != w.get(k) {
            return Err(error(
                &ptr_push(path, k),
                "contract",
                format!("expected {:?}, generated {:?}", f.get(k), w.get(k)),
            ));
        }
    }
    Ok(())
}
/// Compare ordered Output fields AND authoritative top-level partitions, including absence.
pub fn check_contract(contract: &Value, wire: &Value) -> Result<()> {
    let expected = validate_contract(contract)?;
    let actual = wire
        .pointer("/dataFlow/nodes/default/fields")
        .and_then(Value::as_array)
        .ok_or_else(|| error("/output", "contract", "default Output has no fields"))?;
    if expected.len() != actual.len() {
        return Err(error("/output", "contract", "field count mismatch"));
    }
    for (i, (f, w)) in expected.iter().zip(actual).enumerate() {
        compare(f, w, &format!("/output/{i}"))?
    }
    for (key, dim) in [("dimensions", true), ("measures", false)] {
        let mut partition = match wire.get(key) {
            Some(v) => array(v, &ptr_push("", key))?,
            None => &[],
        }
        .iter();
        for (i, f) in expected
            .iter()
            .enumerate()
            .filter(|(_, f)| f["isDimension"] == dim)
        {
            compare(
                f,
                partition.next().unwrap_or(&Value::Null),
                &format!("/output/{i}"),
            )?;
        }
        if partition.next().is_some() {
            return Err(error("/output", "contract", format!("extra {key}")));
        }
    }
    Ok(())
}
