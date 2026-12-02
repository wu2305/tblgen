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

下一步是 N1 的来源快照与封闭输出。N1–N7 尚未验收。
