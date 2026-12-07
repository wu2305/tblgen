use super::TrackedNames;
use serde_json::{json, Value};

// Hand-labelled equivalence classes keep the reference independent of both
// production name comparison and the production multiset index.
fn key(name: &str) -> &str {
    match name {
        "a" | "A" => "A",
        "b" => "B",
        "ß" | "SS" => "SS",
        _ => panic!("unexpected test symbol {name:?}"),
    }
}

#[derive(Debug, Clone, Copy)]
enum Action {
    Add(&'static str),
    Remove(&'static [&'static str]),
    Rename(&'static str, &'static str),
    Keep,
    Opaque,
}

impl Action {
    fn wire(self) -> Value {
        match self {
            Self::Add(name) => json!({"type":"AddField", "fields":[name],
                "addField":{"name":name,"dataType":"I","isDimension":true,"exp":"1"}}),
            Self::Remove(names) => json!({"type":"RemoveField","fields":names}),
            Self::Rename(from, to) => {
                json!({"type":"Refactor","fields":[from],"refactor":{"rename":to}})
            }
            Self::Keep => json!({"type":"ToUppercase","fields":["a"]}),
            Self::Opaque => json!({"type":"SplitField","fields":["a"],
                "split":{"splitString":",","splitOff":"All","splitType":"Column"}}),
        }
    }

    fn apply(self, fields: &mut Vec<&'static str>) -> Result<bool, &'static str> {
        match self {
            Self::Add(name) => {
                if fields.iter().any(|f| key(f) == key(name)) {
                    return Err("addField/name");
                }
                fields.push(name);
            }
            Self::Remove(operands) => {
                fields.retain(|f| !operands.iter().any(|r| key(r) == key(f)));
            }
            Self::Rename(from, to) => {
                if let Some(slot) = fields.iter().position(|f| key(f) == key(from)) {
                    if key(from) != key(to) && fields.iter().any(|f| key(f) == key(to)) {
                        return Err("refactor/rename");
                    }
                    fields[slot] = to;
                }
            }
            Self::Keep => {}
            Self::Opaque => return Ok(false),
        }
        Ok(true)
    }
}

fn assert_state(actual: &TrackedNames, expected: &[&str], initial: &[&str], prefix: &[Action]) {
    assert_eq!(
        actual.ordered, expected,
        "initial={initial:?} steps={prefix:?}"
    );
    for probe in ["a", "A", "b", "ß", "SS"] {
        let count = expected.iter().filter(|f| key(f) == key(probe)).count();
        assert_eq!(
            actual.contains(probe),
            count != 0,
            "lookup {probe:?}; initial={initial:?} steps={prefix:?}"
        );
        assert_eq!(
            actual.counts.get(key(probe)).copied().unwrap_or(0),
            count,
            "multiplicity {probe:?}; initial={initial:?} steps={prefix:?}"
        );
    }
}

fn compare_sequence(initial: &[&'static str], steps: &[Action]) {
    let mut actual = TrackedNames::new(initial.iter().map(|s| (*s).to_owned()).collect());
    let mut expected = initial.to_vec();
    assert_state(&actual, &expected, initial, &[]);
    for (i, action) in steps.iter().enumerate() {
        let prefix = &steps[..=i];
        let step = action.wire();
        let operands = step["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let result = action.apply(&mut expected);
        assert_eq!(
            actual.evolve(&step, &operands),
            result,
            "initial={initial:?} steps={prefix:?}"
        );
        if result == Ok(false) {
            break; // Unknown projection ends the caller's proof.
        }
        assert_state(&actual, &expected, initial, prefix);
        if result == Err("refactor/rename") {
            break; // A rejected add is skipped; a rejected rename ends tracking.
        }
    }
}

#[test]
fn indexed_projection_matches_a_list_after_each_transition() {
    use Action::*;
    let actions = [
        Add("a"),
        Add("b"),
        Add("ß"),
        Rename("a", "A"),
        Rename("a", "b"),
        Rename("SS", "a"),
        Rename("b", "SS"),
        Remove(&["a", "b"]),
        Remove(&["SS"]),
        Keep,
        Opaque,
    ];
    for initial in [&[][..], &["b"], &["a", "ß", "A"], &["SS", "b", "ß"]] {
        for first in actions {
            for second in actions {
                for third in actions {
                    compare_sequence(initial, &[first, second, third]);
                }
            }
        }
    }
}
