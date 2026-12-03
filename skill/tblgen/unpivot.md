# 宽转长

每个输入行按 `rows` 顺序定义一组候选输出行。`keep` 绑定需透传的列，`columns` 定义新列的逻辑名、物理名、类型和维度／度量。每一行的单元格数必须等于新列数。

```json
{
  "op": "unpivot",
  "keep": ["日期"],
  "columns": [
    {"name":"仪表","dbfield":"meter","dataType":"C","length":16,"isDimension":true},
    {"name":"读数","dbfield":"reading","dataType":"I","isDimension":false}
  ],
  "rows": [
    [{"literal":"东","dataType":"C"}, {"col":"东读数"}],
    [{"literal":"西","dataType":"C"}, {"cast":{"col":"西数值"},"dataType":"I","policy":"exact-i32-or-null"}],
    [{"literal":"备用","dataType":"C"}, {"literal":null,"dataType":"I"}]
  ],
  "emptyGroups": "keep"
}
```

单元格采用与 derive 相同的类型化表达式。字符串常量使用 literal，列引用使用 col，缺失值使用带实际目标类型的 null 字面量。类型不同需显式转换。对 N→I，示例的策略仅接受 32 位范围内的整值，其他值及 NULL 产生 NULL。

`"emptyGroups":"keep"` 保留每个映射行，包括所有读数为空的行。另一种写法 `"emptyGroups":{"dropWhenAllNull":["读数"]}` 仅在所列结果全为空时丢弃该行。零是有效值。业务输出仍由顶层 output 按顺序声明。
