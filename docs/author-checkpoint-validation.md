# Issue #50 接续验证

## 版本与状态

2026-12-03 接续 [issue #50](https://cnb.cool/wu2305/tblgen/-/issues/50) 指定的
`devin/author-etl-checkpoint-20261203`，起点为
`797677593c90bced958ba0298493de9462f7a8c1`。没有重新开功能分支或修改 main。

本轮代码与测试固定到 `f4f7d4450908b05aa2bb542f49fdec08523fcdcd`：

- `f856aae74be3639e1bb92bdde4d7f0d14e98bc97`：指标合同在透明复制和 unpivot 中的传递。
- `e9897a024686db9b3f66bb2942ac1cbd6ad64fe5`：独立顺序回归、宽转长行值回归、严格引擎结果验收和 CNB CI 接线。
- `76100b8f40829774205c3b263626ac41d44186be`：独立审查发现的 SQLite oracle 字符串转义问题及真实编译反例。
- `f4f7d4450908b05aa2bb542f49fdec08523fcdcd`：预备 7 个原始列序引擎复跑场景，离线编译和行值 smoke 通过。

原输出列序 WIP 已经过独立静态审查及本轮离线反例验证，予以保留；实际 SuccBI 查询列序仍未复验。当前环境没有已配置的 SuccBI/succsync 服务会话。合同物理表名的历史缺列问题也未被本轮证明已解决。

Git 推送实际失败：`could not read Username for 'https://cnb.cool'`。本轮提交暂在上述本地同名分支，未更新远端、issue 评论或创建接续 PR。PR #49 仍对应旧的 `devin/author-contracts`；不能把其状态当成本轮交付状态。

## 已复现并修复的问题

### 指标限制被无计算的列复制绕过

源 `total` 声明为 cumulative 时，直接 `SUM(total)` 会报告 `author.metric`。
原实现先 `derive copy = {col: total}` 再 `SUM(copy)` 却退出 0，仅留下未知口径告警。
同一漏洞也可通过透明 unpivot 映射触发。

修复保留合同来源 ID 集合，并区分全部值均有依据和部分值有依据。纯列复制、复制链、replace 后改名保持原限制；unpivot 即使混合多个来源，也保留已知 weighted、ratio、snapshot、cumulative 约束。仅全部映射均有 additive 依据时消除未知口径告警。算术、cast、opaque 不根据单一依赖继承类别，COUNT 也不误用 SUM 的限制。

`tests/author_metrics.rs` 的 8 项回归覆盖这些边界，`explain.properties.metricOrigins` 保留传播来源与覆盖状态。它不改变 Join、聚合函数或数据行。

### 引擎验收脚本掩盖输出列序错误

原 `preview_author_foundation.py` 用列名找到索引，再把返回行重排到合同顺序，最后据此报告匹配。这可以检查按名称对应的值，却无法检出 issue #50 中的 a/b 列序反例。

现在记录原始 `columns` 和 `actual`，分别报告 `column_order_matches` 与 `values_match_by_name`，两者同时成立才得到 `matches:true`。缺列、重复列名和行宽异常失败；空结果也必须满足列序。`scripts/test_author_preview_results.py` 包含 5 项结果比较测试，以及 1 项编译和执行 7 个新增配方的离线 smoke 测试。比较测试包含“按名称值正确、原始列序错误”的负例及重复行丢失反例。禁止用 succsync 的 `--columns` 客户端重排替代这项验收。

复跑脚本已增加反序、名称交换、同源双别名、物理名交换、derive 后 rename、Agg 后反序、unpivot 后反序七个场景；与原有十二个场景合计十九个。新增配方已离线编译并按合成值核对，十九个场景的实际引擎预览均未在本轮运行。

### 测试解释器的字符串规则不一致

固定提交 `e9897a0` 的干净独立审查未发现生产代码阻断，但复现了新 oracle 的字符串错误：平台表达式用反斜杠转义，SQLite 使用不同规则，原样传递会把一个反斜杠变成两个，或让 `O'Reilly` 的表达式解析失败。

已在 `76100b8` 将已知平台字面量转换为 SQLite 编码，未知表示明确拒绝。新增 4 个经真实 author derive 编译的字符串案例和 3 个 opaque 表示拒绝案例，通用宽转长与酒店六场景再次通过。这项修复只影响测试解释器，未改变生产表达式生成规则。

原独立审查者使用新版解释器复跑两个原始反例及未知表示，确认该发现关闭。
随后对 `76100b8..f4f7d44` 的七个复跑配方做定向审查，确认预期值、重复次数、十行预览上限与原始列序门禁一致，无新增阻断。未把测试代码审查写成实际引擎执行。

## 输出列序 WIP 的离线证据

`tests/author_output_order.rs` 有 6 项回归，执行 288 组源列序／重塑列序组合，另有一个明确失败控制。该解释器不读取 `Plan::appended`：Select/Output 字段数组只能选择和改名，AddField 追加，RemoveField 删除，Refactor 原位改名，源和 Agg／ColToRow 顺序独立变化。

覆盖全排列、同源双别名、名称与物理名交换、括号字段名、derive／replace／rename／select，以及 Agg 和 unpivot 后不能复用旧列序依据。失败控制证明仅调整 Select/Output 字段数组不会被解释器自动“修好”。

这是在列出的操作规则下对生成图的验证；不是对真实引擎实现的替代证明。旧 SQLite 脚本仍用于值与多重性检查，不用于关闭引擎列序验收。

## 干净小模型试用

两项试用均由 `gpt-6-luna`、high reasoning、`fork_turns:none` 独立执行。每个目录仅提供固定二进制、技能及通用作者文档／例子、必要上游字段声明、业务要求和输出合同。未提供旧目标图、实施补丁、其他代理答案或旧目标下载链接。源声明来自 `wu2305/zysf-bi@28b1655137ec8a4450b354dacb4e3b56c5a6fc57`。

这是会话上下文隔离和限定材料的试用，不声称使用了操作系统权限隔离。两名试用者都通过带调用日志的本地 wrapper 使用工具，没有模型服务依赖，也没有执行远端提取。

| 任务 | 工具调用 | 失败调用 | 作者修复 | 离线合同与 check |
| --- | ---: | ---: | ---: | --- |
| 日经营 | 7 | 2 | 1 | 42/42 列；scope=dataflow，0 errors / 0 warnings |
| 渠道 | 4 | 0 | 0 | 5/5 列、8 组渠道；scope=dataflow，0 errors / 0 warnings |

日报同一稿的 explain 和 gen 各失败一次，原因是给派生列加了源角色限定。一次修改为当前作用域引用后通过；失败稿及两个错误响应均保留。这也促成了作者文档中派生列引用规则的补充。

最终 author explain/gen 分别保留日经营 2 条、渠道 1 条不同的 `warn.author.cardinality`；重复调用会重复报告同一警告。check 的零警告不能覆盖这些作者层诊断。试用者未声称引擎结果、数据唯一性或完整业务验收已通过。

### 作者成本口径

采用 `ensure_ascii=false`、无额外空白的 UTF-8 JSON 字节数：

| 任务 | 最终作者文件 | 本次独立编写的 catalog | 保留的失败稿 |
| --- | ---: | ---: | ---: |
| 日经营 | 7,883 B | 383 B | 7,979 B |
| 渠道 | 2,686 B | 160 B | 0 B |

最终输入合计 11,112 B，包含两个目录的 543 B。本轮两个试用独立编写 catalog，没有把第二个目录成本记为零，也未把失败稿排除出返工记录。作者没有手写中间节点 ID、连线或全量透传 schema。

wrapper 产生的 stdout 分别为 355,305 B、162,700 B，stderr 为 2,238 B、751 B；其中完整 explain 分别为 320,639 B、148,826 B。产生的工具输出不等于实际注入模型的全部上下文，后者及精确 token 在当前运行接口中不可取得，不报告净 token 降幅。大 explain 可写入文件后按阶段读取。

## 独立行值与多重性验证

新增 `scripts/author_row_oracle.py`，在内存 SQLite 上执行受限 wire 操作，每一步物化结果，不支持的节点／步骤明确失败。输入均为合成值，预期由手写业务匹配和映射独立产生，不读取旧目标 ETL 或 explain 来生成答案。该解释器按合同标识结果列，不证明平台实际列序或数据库精度行为。

通用 `scripts/test_author_unpivot_rows.py` 验证 keep 为 40 行、drop-all-null 为 26 行，包括重复源行和映射、零、NULL、整数边界、小数、溢出、字符类型拒绝及含 `]` 的字段名。完整 i32 边界使用 N(14,2) 合成源；酒店夹具遵守实际源精度范围。

两份试用作者文件已使用最终构建重新生成并复验：

| 模型 | 右键正常 | 右键重复 | 空输入 | 字段合同 |
| --- | ---: | ---: | ---: | --- |
| 日经营 | 7 行／6 种 | 14 行／6 种 | 0 行 | 42 列精确匹配 |
| 渠道 | 56 行／40 种 | 80 行／40 种 | 0 行 | 5 列精确匹配 |

同时检查 Output 与顶层维度／度量的元数据和可选属性省略。六个故意错误全部被检出：两模型的 LEFT→INNER、快照删除第二复合键、漏一个渠道、增加 rooms>0 过滤、免费均价误用 OTA。实际源键唯一性没有因这些合成检查被认定为已证明。

酒店作者文件、声明快照、调用日志、合成夹具和逐行结果保存在私有复跑材料中；公共工具仓库只跟踪通用回归。

## 本轮执行的验证

环境：rustc/cargo 1.100.1，Python 3.12.16，SQLite 3.53.1。
最终二进制 SHA-256：`fd41521373ae62d6a816cd5afcdb7cb955dff78bc55feae2a4c01aa8829d5aae`。

| 命令／范围 | 本轮结果 |
| --- | --- |
| `cargo test --locked` | 242 passed，0 failed |
| `cargo build --locked` | 通过 |
| `python3 scripts/test_author_rows.py` | 单表／聚合、NULL、重复值通过 |
| `python3 scripts/test_author_relations.py` | 角色、双键、嵌套、ON／后置过滤通过 |
| `python3 scripts/test_author_unpivot_rows.py` | 40／26 行、整数边界、4 个真实编译字符串及 3 个未知表示拒绝案例通过 |
| `python3 scripts/test_author_preview_results.py` | 6 passed，含 7 个新复跑配方的离线 smoke |
| `python3 scripts/test_launcher.py` | 5 passed |
| 酒店最终构建复验 | 6 场景、6 个错误注入全部符合预期 |
| 修改过的 Rust 文件 `rustfmt --check` | 通过 |

全仓 `cargo fmt --check` 在当前工具链下返回 1，差异涉及 23 个从交接 SHA 起未修改的文件。本轮没有把这些历史格式差异混入功能改动，也没有将全仓格式检查报告为通过。11 个历史酒店 typed 往返保留历史记录，本轮未重新执行该整套业务样本；当前 Cargo 兼容回归已运行。

CNB 的普通分支 push 流程已增加三套离线语义脚本和预览结果单元检查。远端 CI 尚未运行，因为推送受凭据阻塞。

## 节点状态与下一步

| 验收 | 当前状态 |
| --- | --- |
| N0–N5 | 复用前任实现；当前 Cargo 和相关离线回归通过，历史引擎证据仍按历史 SHA 解释 |
| N6 | 关闭透明复制／映射丢失指标限制的已复现漏洞，新增来源解释和 8 项反例 |
| N7-A1 | 当前构建离线回归通过；未重跑历史 11 模型业务集合 |
| N7-A2 | 两份新作者模型及字段、行值、多重性合成复验通过 |
| N7-A3 | 未完成：无可用 SuccBI 会话；原合同物理表缺列与实际列序待验 |
| N7-A4 | 两个干净小模型独立交付通过，失败稿／调用日志保留 |
| N7-A5 | 作者输入、目录、返工及工具输出字节已记录；实际上下文／token 不可得 |
| N7-A6 | 未完成：提交留在指定本地分支，CNB Git/API 写入凭据缺失 |

取得 CNB 写入能力后，正常快进推送此分支，并从该分支新建接续 PR，引用 #49 和 #50。不要强推或修改旧 PR 分支来隐藏接续关系。

取得已配置的 SuccBI DEV 工作区后，运行 `scripts/preview_author_foundation.py` 的十九个场景，保存 SQL 和原始 columns/rows；酒店合同目标物理名缺列继续单独诊断。只有这些必要项目有证据闭环后，才能把 N7 整体标为完成。
