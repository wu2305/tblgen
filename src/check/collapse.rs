//! The designer hides *all* ancestors of a collapsed node before linking
//! the remaining nodes. Its context menu tests each fold independently:
//! a saved fold must also be safe after other folds have been expanded.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use super::{warn, NodeInfo};
use crate::model::{cite, ptr_escape, Diag};

pub(crate) struct Conflict {
    pub root: String,
    input: String,
    consumer: String,
}

impl Conflict {
    pub fn diagnostic(&self) -> Diag {
        warn(
            format!("/dataFlow/nodes/{}/collapsed", ptr_escape(&self.root)),
            "editor.collapsed.shared",
            &format!(
                "{}:17720 getCollapsedNodes; {}:1766 inferCollapseInfo, 1175 updateData, 4558 GraphDrawing.initData",
                cite::BUILDER_TS, cite::DATAFLOW_TS
            ),
            format!(
                "collapse of {:?} hides upstream {:?} also used by {:?} outside the branch (designer outgoings risk)",
                self.root, self.input, self.consumer
            ),
        )
    }
}

pub(super) fn conflicts(
    nodes: &Map<String, Value>,
    infos: &HashMap<String, NodeInfo>,
    order: &[String],
) -> Vec<Conflict> {
    let mut roots = order
        .iter()
        .filter(|id| nodes[*id].get("collapsed").and_then(Value::as_bool) == Some(true))
        .peekable();
    if roots.peek().is_none() {
        return Vec::new();
    }
    // Index consumers once. Use wire keys and input order for stable witnesses.
    let mut consumers: HashMap<&str, Vec<&str>> = HashMap::new();
    for key in order {
        for input in &infos[key].inputs {
            consumers.entry(input).or_default().push(key);
        }
    }
    // No fork can escape a fold on a linear pipeline, even with many nested folds.
    if consumers.values().all(|uses| uses.len() <= 1) {
        return Vec::new();
    }
    let mut result = Vec::new();
    for root in roots {
        let mut inside = HashSet::from([root.as_str()]);
        let mut branch = vec![root.as_str()];
        let mut i = 0;
        while i < branch.len() {
            for input in &infos[branch[i]].inputs {
                if inside.insert(input.as_str()) {
                    branch.push(input);
                }
            }
            i += 1;
        }
        // The root remains visible. A fork that rejoins inside the fold is safe.
        for &input in &branch[1..] {
            if let Some(&consumer) = consumers[input].iter().find(|&&id| !inside.contains(id)) {
                result.push(Conflict {
                    root: root.clone(),
                    input: input.to_owned(),
                    consumer: consumer.to_owned(),
                });
                break;
            }
        }
    }
    result
}
