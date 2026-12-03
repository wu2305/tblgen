# 作者接口验收记录

## 2026-12-03 接续提示

后续工作已按 [issue #50](https://cnb.cool/wu2305/tblgen/-/issues/50) 转到既有
`devin/author-etl-checkpoint-20261203` 分支。下面的起步及早期节点记录属于历史证据；
本轮修复、242 项 Rust 回归、两项干净小模型交付、酒店合成行值复验及外部阻塞，见
[接续验证记录](author-checkpoint-validation.md)。后续已推送接续分支并创建 PR #51。N7-A3 实机预览已完成，19 个基础场景及酒店 DEV 映射通过，原物理字段合同仍缺列。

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

### 实现与独审记录

固定提交可在同一 CNB 仓库的提交页面或本地 git 对象中查看。

| 验收 | 实现／离线复验 SHA | 独立审查与复验 |
| --- | --- | --- |
| N0-A1～A5 | `68eb4cb` | 修复能力矩阵、历史计数及 DSL 文档。 |
| N1-A1～A6 | `e30dc84` | 两目录同名来源、未用字段缺 dbfield、公共合同 API 拒绝非法合同、I(0) 存量哨兵均已复验。 |
| N2-A1～A6 | `cd813d0` | 嵌套 opaque 优先级与行末注释原反例通过。 |
| N3-A1～A6 | `1837db9`；引擎修复 `0edabf8` | 离线排查多字段 Filter。引擎另发现全局 Agg 无分组时返回明细，同列 SUM/COUNT 合并；已增加操作数隔离与全局分组标记。 |
| N4-A1～A6 | `9e7332d` | 限定符形状的字面列和替换键后错误复用均已复验。独立 SQLite 验证不同角色、双键、嵌套、ON／后置过滤、重复键及未匹配行。 |
| N5-A1～A5 | `3abee4c`、`e7b93e2` | 修复同名映射的假血缘、N(2,2) 的零／NULL，以及有关系复用时的映射单元格错误位置。八类渠道绑定经离线独审。 |
| N6-A1～A6 | `176202a`、`e7b93e2`、`7af28f2` | 修复右侧内部改名破坏左键证据、派生可空列遗漏告警和 COUNT 误报。依据在 explain 的 properties 与 stages 中。 |
| N7-A1～A6 | 集成进行中 | 已有命名关系、通用 unpivot、显式整数策略及酒店合同的两个独立作者项目。原始预览仅存于私有证据目录。 |

引擎 2026-12-03 的只读对照发现最终物理表名会影响查询输出。日经营的别名与未选上游字段冲突经 `e5703dd` 修复，合同目标名的 SQL 仍缺出租间夜、营业收入、房费收入；渠道合同目标名缺客源渠道、间夜数、平均房价。对照表名的 SQL 在隔离 PostgreSQL 夹具上精确匹配日经营 7 行和渠道 48 行。完整字段合同的模型生成、只读引擎、替代名称对照分开判定。
