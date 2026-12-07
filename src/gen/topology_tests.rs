use super::prepare_nodes_inner;
use serde_json::{json, Value};

// Enumerate in declaration order, without inspecting any edges.
fn permutations(size: usize, prefix: &mut Vec<usize>, orders: &mut Vec<Vec<usize>>) {
    if prefix.len() == size {
        orders.push(prefix.clone());
        return;
    }
    for index in 0..size {
        if !prefix.contains(&index) {
            prefix.push(index);
            permutations(size, prefix, orders);
            prefix.pop();
        }
    }
}

// A prefix can execute exactly when it contains every operand before its reader.
// The longest such prefix is the schedulable part even if another component cycles.
// Enumeration is lexicographic, so the first longest prefix also resolves all ties.
fn expected_order(orders: &[Vec<usize>], parents: &[Vec<usize>]) -> (Vec<usize>, bool) {
    let mut best: &[usize] = &[];
    for order in orders {
        let length = order
            .iter()
            .enumerate()
            .take_while(|(position, node)| {
                parents[**node]
                    .iter()
                    .all(|p| order[..*position].contains(p))
            })
            .count();
        if length > best.len() {
            best = &order[..length];
        }
    }
    let blocked = (0..parents.len()).filter(|node| !best.contains(node));
    let order = best.iter().copied().chain(blocked).collect();
    (order, best.len() != parents.len())
}

#[test]
fn topology_matches_all_permutations_of_small_graphs() {
    // Four vertices already allow a cycle and an independent, nontrivial prefix.
    // The keys deliberately disagree with declaration order.
    let keys = ["z", "a", "y", "b"];
    for size in 0..=keys.len() {
        let mut orders = Vec::new();
        permutations(size, &mut Vec::new(), &mut orders);
        let edges: Vec<_> = (0..size)
            .flat_map(|child| (0..size).map(move |parent| (parent, child)))
            .filter(|(parent, child)| size < 4 || parent != child)
            .collect();
        for mask in 0..(1_u32 << edges.len()) {
            let mut parents = vec![Vec::new(); size];
            for (bit, &(parent, child)) in edges.iter().enumerate() {
                if mask & (1 << bit) != 0 {
                    parents[child].push(parent);
                }
            }
            let nodes: Vec<Value> = parents
                .iter()
                .enumerate()
                .map(|(child, parents)| {
                    let inputs: Vec<_> = parents.iter().map(|&parent| keys[parent]).collect();
                    json!({"key": keys[child], "inputs": inputs})
                })
                .collect();
            let spec = json!({"nodes":nodes});
            let mut diagnostics = Vec::new();
            let sorted = prepare_nodes_inner(&spec, &mut diagnostics, None);
            let (expected, cyclic) = expected_order(&orders, &parents);
            let actual: Vec<_> = sorted
                .iter()
                .map(|node| (node.idx, node.key.as_str()))
                .collect();
            let expected: Vec<_> = expected.iter().map(|&i| (i, keys[i])).collect();
            assert_eq!(actual, expected, "parents={parents:?}");
            let actual: Vec<_> = diagnostics
                .iter()
                .map(|d| (d.rule.as_str(), d.path.as_str()))
                .collect();
            let expected = cyclic.then_some(("graph.cycle", "/nodes"));
            assert_eq!(actual, expected.as_slice(), "parents={parents:?}");
        }
    }
}
