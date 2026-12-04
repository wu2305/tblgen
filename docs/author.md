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

仅调整字段数组不能证明引擎查询按该顺序返回。编译器会用 typed AddField／RemoveField 固定无法证明顺序的输出后缀，并为同源的多个别名生成独立操作数。`explain` 的 `outputInputs.copies` 保留这些副本的源列身份。离线的元数据核对和顺序回归分别检验合同与生成步骤；实际引擎验收还须比较预览响应原始 `columns` 的顺序，不能用客户端重排后的结果代替。当前验收边界见[接续验证记录](author-checkpoint-validation.md)。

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

derive 的结果属于当前加工作用域，包括 replace:true 的结果。后续步骤或 output 用新列名字符串引用，例如 `"source":"新列"`；不能给它附上原输入的 role。`{"role":"orders","name":"新列"}` 只会查找 orders 角色中实际存在的列，不会自动指向派生列。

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

全局聚合采用原生 Agg／Select 降低，作者语法和指标集合不变。独立操作数、内部控制字段、字段编辑意图和清理步骤全部由编译器生成，后续 filter 或 aggregate 只看到业务列。输出合同的名称、显式精度和角色由 Output 自己保存；无需在作者稿中填写 `modifiedInfo`、`isAggFun` 或内部字段。运行 `scripts/test_author_global_aggregate.py` 可核对全局聚合、后续消费者、空输入、重复匹配、输出别名及有界 oracle 的拒绝边界。源码与实机验收的区别见[保存一致性](save-consistency.md)。

用 `tblgen author schema` 查询版本化 JSON Schema；作用域、绑定、类型和安全扩容由 compile 检查。完整合成配方在 examples/orders.author.json。下列命令在仓库根目录运行：

```sh
mkdir -p demo
tblgen new ods --table orders --source-table orders --source-datasource db --extract false \
  --fields '订单号=id:I,门店=store:C:40,金额=amt:N:14.2:m,备注=note:C:120' -o demo/orders.tbl
tblgen author explain examples/orders.author.json --model-path demo/total.tbl
tblgen author gen examples/orders.author.json -o demo/total.tbl
tblgen check demo/total.tbl
```

## 命名关系

`catalog` 接受含 `relations` 数组的内联对象，也可写外部 JSON 路径。外部文件相对作者文件定位；sources 仍相对最终模型或项目定位。可在多个加工中复用同一份 catalog，各自声明用到的 sources。完整双角色、嵌套、三表样例见 examples/trading.author.json 与 examples/trading.relations.json。

```json
{
  "relations": [
    {"name":"buyer","from":"trades","to":"accounts","joinType":"LeftJoin",
     "keys":[{"left":"buyer_id","right":"id"},{"left":"revision","right":"revision"}],
     "expectedCardinality":"many-to-one"}
  ]
}
```

- 每个 `(from,name)` 唯一。关系明确列出两端源角色、相同类型的有序等值键、LeftJoin 或 InnerJoin。名称使用原始逻辑列；键的 ID 在改名后保持，删除或替换使原键不可用。复合键全部参与 ON，以 AND 连接。不会推断遗漏的业务键。
- `{"op":"relate","path":["buyer","region"]}` 从根开始逐段展开。结果用 `{"role":"buyer.region","name":"name"}` 绑定。叶子 `as` 可指定同一关系的新实例名。嵌套的前缀可引用已声明实例（包括带 ON 的别名）。段与别名不得含点；源字段名可含点。每段必须唯一，重复经过同一声明会给出循环诊断。
- 同一实例、相同声明与 ON 的重复引用复用原 Join。在同一路径要求不同条件会报错，另给 `as` 可分别使用。双角色的字段保留不同 ID，即使指向同一物理源。相同逻辑名须用角色限定。
- catalog 关系和 relate 步骤都可写 `on`，结构为 predicate AST。用 `{"col":{"role":"left","name":"buyer_id"}}` 或 right 绑定端点，支持 typed 字面量作条件参数。两处 ON 与键共同放在 Join。后续独立 filter 则作用于连接结果。LEFT JOIN 的 ON 不会被提前变成后置过滤。使用 opaque ON 会得到无法证明绑定的诊断。
- `expectedCardinality` 支持 one-to-one、many-to-one、one-to-many、many-to-many。explain 给出声明位置、端点来源/角色、键 ID、ON 表达式、Join 节点、实例复用及未验证标记。真正基数由数据决定。
- Rust 读外部 catalog 时，先 `resolve_catalog(doc, author_path)`，再 `compile_with_catalog(doc, &snapshot, &catalog)`。固定的 catalog 与源快照可在无文件 I/O 的条件下编译。内联形式也可继续用 `compile(doc, &snapshot)`。
- 运行 `python3 scripts/test_author_relations.py`。该离线检查从生成 wire 重建 SQLite 查询，按行多重集验证双键、同表双角色、嵌套、重复与未匹配行、ON 与后置过滤；实际平台结果由 preview 验证。

## 粒度与度量合同

顶层可选 `contracts`，例如：

```json
{
  "sourceGrain": {"columns":["订单号"],"evidence":{"kind":"declared"}},
  "targetGrain": ["销售点"],
  "metrics": [{"column":"金额","kind":"additive"}]
}
```

`sourceGrain` 与 `metrics.column` 对应起始源列。`targetGrain` 使用最终输出名。`declared` 表示业务声明，`databaseConstraint` 另需约束的 `reference`，`dataCheck` 需检查的 `scope`、`reference` 及结果 `unique` 或 `duplicates`。编译器展示所给证据及其范围，不查询数据库。explain 按阶段列出键 ID、依据和失效原因。关联声明的基数需要按完整键在数据上核实，LEFT JOIN 的可空目标键有单独诊断。

明确的 SUM 接受 additive 口径；对未知口径报告警告，对 weighted、ratio、snapshot 或 cumulative 原指标报告冲突。加权比率可分别聚合分子和分母，再用显式表达式计算并约定零分母行为。需要人工提供跨日累计的取数规则。

纯列复制 `derive.expr={"col":...}`、改名及透明 unpivot 映射保留已有指标约束。复制、覆盖或宽转长产生新列 ID，不会把累计值等已知限制变为未知。unpivot 混合多个来源时，任一已知不可 SUM 的来源仍会触发冲突；只有所有映射值都有已知 additive 依据时才消除未知口径告警。算术、cast 和 opaque 表达式不据单一依赖推定业务类别，后续 SUM 仍需要说明口径。

`explain.properties.metrics` 是原始声明；`metricOrigins` 的 `sourceIds` 和 `allValuesClassified` 展示约束来源及覆盖情况。此分析不会查询实际数据，也不根据后续 Filter 猜测某个映射分支必然不可达。
