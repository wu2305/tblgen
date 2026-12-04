# Issue #54 CF-01 / CF-02 合成回归夹具

这里的模型、输入行、独立预期及坏响应全部是离线合成数据。没有文件来自真实设计器的普通保存、属性修改保存、第二次保存、酒店引擎返回或物理提取。这些文件不能命名为已采集的 W1/W2，也不能据此把 Issue #54 的平台阶段标记为通过。

## 可复跑入口

在仓库根目录使用本次构建的显式二进制：

```sh
TBLGEN="$PWD/target/debug/tblgen" python3 -B scripts/test_save_consistency.py -v
```

入口记录该二进制的绝对路径和 SHA-256。它复制夹具到临时目录，将作者模型交给真实 `tblgen author gen`，将 typed spec 交给真实 `tblgen gen`，并用真实 `tblgen check` 检查三个 typed spec 及全部六份生成 wire。作者模型的来源路径以生成模型所在目录为锚，因此临时目录保留 `sources/` 结构。仓库夹具不在运行时改写。

测试要求显式 `TBLGEN`；不能静默切换到另一份 PATH 二进制，也不能在 `-O` / `PYTHONOPTIMIZE` 下运行。源 `.tbl` 只提供合成逻辑字段元数据，行数据完全来自 `rows_and_expected.json`，不读取外部工作簿或数据库。

## 模型与独立判据

| 文件 | 目的 | 独立验收 |
| --- | --- | --- |
| `cf01_count_character.author.json` | 字符键分组 COUNT 正例 | `mixed` 中 `alpha` 与空字符串各计一次，NULL 不计；全 NULL 组计 0；NULL 分组键保留 |
| `cf01_count_global.author.json` | 字符键全局 COUNT 的原生节点生成与行值对照 | 六行输入的三个非 NULL 值得到整数 3；空输入仍有一行整数 0；新产物零告警且真实清理局部控制字段；旧未投影 marker 另作精确告警负控 |
| `cf01_count_left_join.author.json` | 外连接后的字符键 COUNT 正例 | 多条匹配、匹配 NULL、无匹配及 NULL 连接键；四个左侧组都保留，计数为 2、0、0、0 |
| `cf01_bad_count_type.spec.json` | 手写的错误声明变体 | 仅凭数值仍得到正确计数，但 COUNT 声明为 C，必须触发特定类型告警并被独立 I 元数据断言拒绝 |
| `cf02_independent_operands.spec.json` | 独立复制操作数安全对照 | `[amount]` 分别复制到 `max_operand` / `sum_operand`，同组 2、3 得到按序三列 `groupkey, maximum, total`，值为 `g, 3, 5` |
| `cf02_shared_operand.spec.json` | 同源 MAX / SUM 风险形状 | 两个字段直接读取 `amount`，必须有特定共享操作数告警；数学期望仍为三列 `g, 3, 5`，不能把缺列当成合理结果 |

CF-01 的作者输出、Agg 主字段及已存在的各层镜像必须声明 `dataType: I`、长度整数 19、小数位整数 0，角色为度量。布尔 `false` 不得因 Python 的 `False == 0` 被接受为数值小数位。这是该夹具的明确合同；通用 checker 对既有 wire 的警告边界并不等同于完整的保存类型证明。

作者聚合产物保存完整七项 `modifiedInfo`、规范化直接分组引用，并在复制操作数之后删除无关原字段。全局聚合另有不绑定上游的 `MAX(1)` 控制字段和紧随 Agg 的 RemoveField；该字段真实参与中间结果，不能在 oracle 中凭输出列表直接省略。固定源码已核对字符 COUNT、数值 COUNT、数值 COUNT＋SUM 的分组 Agg，以及全局 Agg 到 Output 的两轮字段合同。这份源码方法证据独立于本离线行值 oracle。实际保存请求、完整图生命周期和数据库阶段仍需单独记录，详见 [源码核验与剩余边界](../../../docs/save-consistency.md)。

CF-02 没有扩展作者语言的聚合函数集合；MAX 由已有 typed spec 路径生成。独立复制操作数是已知控制形状，本夹具不声称已在当前线上构建验证保存或执行行为。

## 独立行值与精度

`rows_and_expected.json` 手写七组输入和预期，不从生成 wire、`Output.fields`、SQLite 结果或测试中的模拟响应推导期望。小型 COUNT / LEFT JOIN / MAX / SUM 案例还运行独立写出的 SQLite 查询，与同一份手写预期互相核对。

较大数字使用精确 JSON 解码和 Decimal／整数运算，不经过二进制浮点。另行固定：

- `9007199254740993 + 2 = 9007199254740995`；
- `100000000000000000000000000000.01 + 0.02 = 100000000000000000000000000000.03`；
- MAX/SUM 忽略 NULL，全 NULL 组的两个结果均为 NULL。

第二个小数案例超过默认 Decimal 精度，测试还主动把调用方精度降为 6、指数限制缩为 -2 至 2 并关闭溢出异常，要求独立计算上下文中的求和仍精确。SQL 参考仅用于精度能被 SQLite 忠实保留的整数和字符串案例，不把 SQLite 浮点计算当作大额小数参考。

N 的逻辑行值比较接受整数和 Decimal 的精确数学等价，例如 `3` 与 `3.0`。I 则必须是 JSON 整数，不能是布尔、小数或字符串。此规则不代表平台返回的驱动类型；真实返回类型和完整字段元数据必须由独立证据工具验收。

## 坏例必须按特定原因被检出

`simulated_bad_results.json` 明确是模拟的原始列／行，不是平台响应。十二项负控覆盖丢失 MAX 列、列序互换、重复列名、错误 SUM、重复结果行、COUNT(*)、外连接 COUNT(*)、字符串／布尔／小数形式的 COUNT、空表 COUNT 返回 NULL，以及精确小数差一分。

每项指定 `columns`、`values` 或 `type` 的失败类别。只有 `SyntheticMismatch` 且类别完全匹配才算检出。编译失败、结构错误、未知语义、SQLite 异常或其他异常都会让测试失败，不会当作坏例已检出。

另外直接修改真实生成 wire 中的 COUNT 复制操作数为常量 1，保留正确整数元数据；它必须因 NULL／外连接计数错误而失败，防止以 COUNT(*) 替代 COUNT(column)。这是显式的测试突变，不是声称平台会进行的保存变换。

两项测试针对验证器自我修正：

1. 从 Agg 主字段删除 MAX，但保留 Output 和维度／度量镜像中的 MAX 声明。离线执行必须观察到两列 `groupkey, total`，随后报明确缺列；不能用保存字段补回第三列。
2. 互换 `Output.fields` 中 MAX/SUM 的顺序，不能据此重排已产生的实际列。原始列序与原始位置值一起接受比较。

## 有界 oracle 的边界

`scripts/save_consistency_oracle.py` 仅解释这些夹具需要的源节点、显式直引复制、纯重命名／删列、单个二路 LEFT JOIN、分组 COUNT/MAX/SUM 及经过验证的全局标记 COUNT。它复用已有刷新 oracle 的显式步骤与保存映射规则；保存字段可以映射或隐藏已有列，遗漏字段不会自动成为投影白名单。

全局 SUM、Agg 内联表达式、源节点／Join 的隐藏或无效字段、自定义 Join 别名、额外连接表达式及节点过滤器等未覆盖形状明确拒绝；节点、Select 步骤和连接条件的配置键均有白名单。不会交给复用函数后意外忽略表达式、可见性或精度差异。门禁包含这些支持边界的反例，另把一个带恒假过滤器的变体交给真实 `gen/check`，确认编译成功仍不能被有界 oracle 当作无过滤器执行。

共享操作数的两个数学表达式在本地分别求值。因此该 oracle 能证明独立期望、列／值比较及回归门禁敏感性，不能复现未知版本平台内部的列身份折叠。实际保存和执行仍需同版本、未经整理的证据。W0/W1/W2、执行返回和物理提取的阶段状态由独立证据工具记录；本入口只承担合成 `gen/check` 和逻辑行值验收。
