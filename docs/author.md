# 作者文档 v1

`authorVersion: 1` 是独立的作者文档版本。来源声明 `sources` 是角色到模型引用的对象，`from` 选择起始角色。`author resolve` 按项目规则相对最终模型解析来源，读取上游的有序叶子定义，输出角色、模型身份、字段与 schemaMd5。摘要仅用于识别版本变化。Rust `author::compile` 只使用传入的快照。非项目内的普通相对路径以模型所在目录解析。

```json
{
  "authorVersion": 1,
  "sources": {"orders": "orders.tbl"},
  "from": "orders",
  "properties": {"extractDataEnabled": false},
  "output": [
    {"source": {"role": "orders", "name": "金额"}, "name": "订单金额",
     "dbfield": "amount", "dataType": "N", "length": 18, "decimal": 2, "isDimension": false}
  ]
}
```

`output` 数组固定投影与字段顺序。每项明确逻辑名、物理名、平台类型与角色，`source` 缺省绑定同名可见列。字符串是完整逻辑名，遵循平台大小写折叠。N 需要精度与小数位，C 需要长度（-1 代表不限长）。数值扩容同时检查整数位、小数位。收窄和跨类型不能通过修改合同完成。日期长度作为保存元数据处理。输出省略的整数长度等可选元数据按合同保持省略。角色只影响维度/度量分区。编译会同时对比 wire 的 Output 与顶层分区。

```sh
tblgen author resolve model.author.json --model-path projects/P/data/tables/target.tbl
tblgen author explain model.author.json --model-path projects/P/data/tables/target.tbl
tblgen author spec model.author.json --model-path projects/P/data/tables/target.tbl -o lowered.json
tblgen author gen model.author.json -o projects/P/data/tables/target.tbl
tblgen check projects/P
```

诊断包含作者文件、JSON Pointer、规则与原因。`author spec` 和 `author gen` 走同一个现有生成器。缺省解析锚点为生成目标路径（gen -o）或作者文件位置；需要一致的项目定位时显式指定 --model-path。
