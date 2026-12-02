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

## 表达式和列作用域

`steps` 自左向右绑定。rename 的格式为 `{"op":"rename","column":"原列","to":"新列"}`，保留列身份并移除旧名字。derive 的格式为 `{"op":"derive","name":"新列","expr":{"col":"原列"},"isDimension":true}`。可选 dbfield 设置中间物理名。默认不允许重名；显式 replace:true 可覆盖已有列，表达式在覆盖前绑定，新列取得新 ID 并保留在原位置。来源字段 ID 含角色与源名字；同表不同角色的 ID 独立。explain 列出作者步骤、当前逻辑名、wire 名、类型及直接依赖。

| 表达式 | 规则 |
| --- | --- |
| `{"col":"名"}` 或 `{"col":{"role":"r","name":"名"}}` | 当前可见逻辑名，自动转义平台括号标识符 |
| `{"literal":1.25,"dataType":"N"}` | C 字符串、I 整数、N 十进制字面量；C/I/N/D/T/P 支持有类型 NULL |
| `{"op":"add","args":[a,b]}` | add、sub、mul 接收 I/N；返回具精度与小数位的 N，未知输入精度报错 |
| eq、ne、lt、le、gt、ge | 两个数值，或相同的 C/D/T/P；结果为 predicate |
| isNull、isNotNull、not、and、or | 空值测试接受单个值；逻辑运算接受谓词 |
| `{"cast":{"col":"间数"},"dataType":"I","policy":"exact-i32-or-null"}` | 对 N/I 列或字面量检查整数性和 32 位有符号范围，满足才执行 TOINT；小数、溢出与 NULL 得到 NULL。拒绝文本；组合表达式先 derive 再 cast。该策略的 SuccBI 行结果需在引擎单独验证 |
| `{"opaque":"平台表达式","dataType":"N","length":18,"decimal":2}` | 显式提供结果元数据，也可声明 predicate。explain 将表达式标为 opaque，列依赖与值语义无法完全推导；仍执行后端词法和已知引用检查 |

表达式 JSON 对象封闭，拼错操作、参数个数或类型都会定位到作者路径。SQL 三值语义下，普通比较遇 NULL 得到未知，显式空值测试使用 IS NULL / IS NOT NULL。引擎行为独立验收。

## 单表步骤

filter 接受 predicate，保留作者写下的执行阶段。select 的 columns 数组指定新顺序；exclude 保留剩余列原顺序。重复引用、未知列或空结果投影报错。每个步骤对应当前作用域的 typed Select；引用的是改名后的字段。

aggregate 的 groupBy 必须显式给出；空数组表示全局聚合。metrics 的每项指定 fn、column 和结果 name，可选 dbfield。SUM 接受数值列，COUNT(column) 计非空值；不隐式去重。分组结果仅暴露分组键与指标，且保留声明顺序。组键改为维度，指标改为度量。SUM 的保存精度沿用 N 输入，I 输入使用 N(19,0)；实际累加范围、引擎溢出需按数据另验。COUNT 使用 I。参考语义为无分组时即使空输入也有一行（SUM 为 NULL，COUNT 为 0），有分组时空输入无行。运行 `python3 scripts/test_author_rows.py` 可在 SQLite 核对合成输入的行多重性、NULL、零和空输入。

用 `tblgen author schema` 查询版本化 JSON Schema；作用域、绑定、类型和安全扩容由 compile 检查。完整合成配方在 examples/orders.author.json。下列命令在仓库根目录运行：

```sh
mkdir -p demo
tblgen new ods --table orders --source-table orders --source-datasource db --extract false \
  --fields '订单号=id:I,门店=store:C:40,金额=amt:N:14.2:m,备注=note:C:120' -o demo/orders.tbl
tblgen author explain examples/orders.author.json --model-path demo/total.tbl
tblgen author gen examples/orders.author.json -o demo/total.tbl
tblgen check demo/total.tbl
```
