# 旧分支意图处置（2026-12-03）

基线是 `main@68c951562f78fa495a36864ee9a7f804e159fd3b`。本页按修改意图记录去向，不以 patch-id 或 tip 的文件差异数代替语义核验。两个旧分支本次均保留，不强推、不删除，也不把其旧实现整批搬入当前 main。

| 分支 | 固定 tip | main / 分支独有提交数 | tip 内容差异 |
| --- | --- | --- | --- |
| `fix/dataflow-wire-shape` | `b9fe7d412f3acd31a80e197f4150b87ac3732265` | 62 / 3（分支侧含一个 merge） | 67 文件 |
| `docs/skill-cli-sync` | `dc83060af0655b424debf703c8fa6915a8b10122` | 73 / 1 | 67 文件 |

以上是固定基线下的历史计数，不随新修复提交自动更新。`git cherry` 的 `+` 只表示没有相同 patch-id；不能据此认定能力缺失。

## `2a2d8f751761a8619009cb76817e242896b15bc8`

| 原意图 | 当前处置及依据 |
| --- | --- |
| 计算字段统一以出生节点写 `original*`，并传播至全部下游 | 不引入这项全局行为。当前 `src/gen.rs` 的 Output `originPolicy: "creation"` 是显式选择，只对可证明的 typed AddField / ColToRow 生效；`tests/compatibility.rs` 覆盖默认不变、未知步骤、空 pivot、改名及伪造声明。旧分支包含更多不可同等证明的来源，不能无审查扩大策略。 |
| 所有源字段删除 `original*` | 不采用全局删除。当前推导与 `src/decompile.rs` 的有 guard 的 wire 提示分别负责语义及可证明保存表示；未知内容继续保真回退。旧声明本身不作为来源证明。 |
| 所有 ModelTable 字段补 identity `inputField` | 不改当前默认。`src/gen.rs` 明确区分 ModelTable 与 FileInput 的字段映射；当前检查按执行时的显示名/物理名和显式来源验证。补齐某个设计器样本的键不能代替全体 ModelTable 的兼容性证明。 |
| 对所有节点/顶层度量删除 `isDimension:false`；反解无角色字段 | 不引入全局清理或放宽。显式角色、保存省略与 AddField 必填角色是不同合同；本轮保留当前 typed 检查及 archive 保真边界。个别尚不能 typed 表示的存量形状可另补带 guard 的兼容案例，不据此删除所有 false。 |
| AddField 默认 `extractable:true` | 不采纳隐式新默认。保持当前属性推导、显式配置及保存表示边界；尚无需要该默认才能修复当前八项反例的证据。 |
| 重写两个示例及相应测试期望 | 不移植依赖上述全局策略的产物/断言。当前示例继续由当前生成器和已有保存兼容测试验收。 |

这些处置是保留当前已测试设计的明确选择，不表示旧分支全部想法已被实现；其提交身份保留以便今后针对独立兼容样本讨论。

## `b9fe7d412f3acd31a80e197f4150b87ac3732265`

| 原意图 | 当前处置及依据 |
| --- | --- |
| README 的发行文件名不再暗示旧版本是当前版本 | 已被当前 README 的“上表使用 v0.1.1 演示命名规则”说明替代。实际标签由打包流程生成。 |
| 技能命令表补 `--jobs` / `--exclude` | 当前 `skill/tblgen/SKILL.md` 命令表和 worker 说明已包含。 |
| 修正 originalNode 的 root-only 注释 | 本轮重写 `src/check/lineage.rs` 的顶部注释：检查的是非空原点是否命名现存有效别名，不证明字段实际出生点。旧分支“必须是出生节点”的描述仍超过 checker 的能力，故不原样照搬。 |

## `dc83060af0655b424debf703c8fa6915a8b10122`

| 原意图 | 当前处置及依据 |
| --- | --- |
| check 并行、排除参数及默认最多四个 worker | 当前 CLI help 和技能已包含。此次目录循环修复另在 README/help 明确同一目录别名与显式重复参数的行为。 |
| new 通用 datasource / schema / version 参数 | CLI help、README 的 Ods 双数据源示例及技能已包含；版本说明区分新建默认与存量保留。 |
| script-name 默认 md5(table)、script-out/no-script | CLI help 及 `src/main.rs` 已实现；本轮 README 补精确说明。无需为去重文档而复活旧版技能全文。 |
| join-type、input、join-on 说明 | 当前命令已支持多输入/复合键；README/技能按新语法说明。旧单键文本已过时。 |
| 固定 SuccSync preview 节点白名单和拒绝条件 | 不抄入未经重新核验的外部工具版本限制。当前技能保留适用边界和 Sql/Script 限制；重放材料记录实际 launcher 路径及 SHA。外部工具能力须由那个版本的 help/实际响应确认。 |

分支归档是后续仓库维护决定。这里已经保留三笔独有提交的身份和每项意图去向；没有为了减少分支数量改变生成语义或删除历史。
