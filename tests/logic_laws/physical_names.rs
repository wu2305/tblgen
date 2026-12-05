//! This checks tblgen's emitted projection order and spelling. BI 4.20.116
//! resolves display names in Join.getFields and normalizes physical names
//! separately in DwTableFieldBuilder.initDbField when initializing fields.
use serde_json::json;
use tblgen::generate;

#[test]
fn join_allocates_the_first_free_physical_name_in_projection_order() {
    // Physical suffixes can also be original names. Each expected row is written
    // out so the test does not duplicate the allocator's search or case folding.
    for (requested, expected) in [
        (["x", "X1", "x2", "X"], ["x", "X1", "x2", "X3"]),
        (["x", "X2", "X", "x"], ["x", "X2", "X1", "x3"]),
        (["x", "X", "x1", "X1"], ["x", "X1", "x11", "X12"]),
        (["ß", "SS1", "ss2", "SS"], ["ß", "SS1", "ss2", "SS3"]),
        (["x2", "X", "y", "z"], ["x2", "X", "y", "z"]),
    ] {
        let source = |key: &str, columns: [usize; 2]| {
            let fields = columns.map(|i| json!({
                "name":format!("c{i}"), "dbfield":requested[i], "dataType":"I", "isDimension":true
            }));
            json!({"key":key,"type":"FileInput","alias":key,
                "config":{"fileName":format!("{key}.xlsx#S")},"fields":fields})
        };
        let inputs = ["l", "r", "l", "r"];
        let projection: Vec<_> = inputs
            .iter()
            .enumerate()
            .map(|(i, input)| json!({"name":format!("c{i}"), "inputNode":input}))
            .collect();
        let spec = json!({"format":1, "properties":{"extractDataEnabled":false}, "nodes":[
            source("l", [0,2]), source("r", [1,3]),
            {"key":"j","type":"Join","alias":"j","inputs":["l","r"],"fields":projection,
             "config":{"joinConditions":[{"leftTable":"l","rightTable":"r","joinType":"InnerJoin",
                "clauses":[{"leftExp":"[l].[c0]","operator":"=","rightExp":"[r].[c1]"}]}]}},
            {"key":"out","type":"Output","alias":"out","inputs":["j"]}
        ]});
        let wire = generate(&spec).unwrap_or_else(|e| panic!("requested={requested:?}: {e:?}"));
        let fields = wire["dataFlow"]["nodes"]["j"]["fields"].as_array().unwrap();
        assert_eq!(fields.len(), expected.len(), "requested={requested:?}");
        for (i, field) in fields.iter().enumerate() {
            assert_eq!(field["name"], format!("c{i}"), "requested={requested:?}");
            assert_eq!(field["inputNode"], inputs[i], "requested={requested:?}");
            assert_eq!(
                field["dbfield"], expected[i],
                "requested={requested:?}, column={i}"
            );
        }
    }
}
