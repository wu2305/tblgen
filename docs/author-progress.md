# 作者接口验收记录

## 基线与恢复

2026-12-03 从 CNB clone 后执行 `git fetch origin main`，实际 SHA 为
`ffb482f5149db536958cce94b451f24902eba482`，Cargo 0.1.10，与交接一致。
新分支 `devin/author-contracts` 从干净工作树创建。用 `git rev-parse HEAD` 定位当前版本。

| 验收 | 实测或复核位置 | 结论 |
| --- | --- | --- |
| N0-A1 | CNB main、Cargo.toml、git status | 基线已固定 |
| N0-A2 | gen::compile_generated、compute_generated_fields；new::read_input、dsl_spec_with_joins；decompile；tests/{new_workflows,compatibility,dataflow,agg_check,projection_check,type_check,expression_syntax}.rs | 复用有序叶子、Select 字段演进、多输入和复合键、Ods、保存兼容与 PR #47 检查。新增范围是作者绑定、封闭输出及业务性质。 |
| N0-A3、N0-A4 | main.rs 的 new dsl 分支、new::parse_dsl_fields 对照技能 | 已修正选择器语法，保留 Script/Ods 声明与实际转换步骤的区别。 |
| N0-A5 | hotel-workflow-validation.md（2026-11-30，固定业务样本 28b1655） | 11 份往返与两次旧入口试用是历史证据。本轮运行 Cargo 门禁，验证新入口的酒店合同和独立试用，分开记录平台预览。 |

### N0 独立复核与反例

审查提交 `67728c645974c9a0f8b4d04c59116c296a601150`。复核者指出 A2 未列出部分支持的边界，A5 遗漏历史测试计数。以下矩阵和本次实测补齐记录。

| 能力 | 已完成 | 基线的限制／待做 |
| --- | --- | --- |
| 确定性后端、保存兼容 | 预算样例两次 gen，cmp 字节相等；typed、wire hints、raw/archive 回归通过 | 新作者入口需要复用该后端 |
| 字段与投影 | read_input 有序叶子；Select 支持已知增删改，Output 继承 | 新入口需要快照身份、列绑定与固定合同 |
| Join | 多输入、有序复合键 | 旧 CLI 各边共用 Join 类型；命名关系与角色复用待做 |
| Ods、Agg、投影、类型、词法与 Distinct | new_workflows、agg_check、projection_check、type_check、expression_syntax、distinct_check 等通过 | 词法检查范围有限；grain 和度量口径待做 |

两个独立工作树的 `cargo test --locked` 均通过 199 项。2026-11-30 的 169 项测试、11 个酒店往返、两次小模型试用均属历史记录。N0 反例用 C(20) 上游：选择 `a.n:N:18.2` 和 `a.n=RENAMED:N:18.2` 均退出 2；`a.n=RENAMED` 退出 0 并保留 C(20)。Script 的 `n:N:18.2:m` 产生数值度量。

下一步是 N1 的来源快照与封闭输出。N1–N7 尚未验收。
