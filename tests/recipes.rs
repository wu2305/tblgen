use serde_json::Value;
use tblgen::{check, generate_with_diagnostics};

#[test]
fn packaged_recipes_generate_the_documented_field_contracts() {
    for (source, names) in [
        (
            include_str!("../examples/filter.spec.json"),
            vec!["订单号", "金额"],
        ),
        (
            include_str!("../examples/join.spec.json"),
            vec!["订单号", "门店键", "金额", "门店名称"],
        ),
        (
            include_str!("../examples/sql.spec.json"),
            vec!["订单号", "金额"],
        ),
    ] {
        let spec: Value = serde_json::from_str(source).unwrap();
        let (wire, diagnostics) = generate_with_diagnostics(&spec);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let wire = wire.expect("recipe is generatable");
        assert!(check(&wire).is_empty());
        let actual: Vec<&str> = wire["dataFlow"]["nodes"]["default"]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect();
        assert_eq!(actual, names);
        assert_eq!(wire["properties"]["extractDataEnabled"], false);
    }
}
