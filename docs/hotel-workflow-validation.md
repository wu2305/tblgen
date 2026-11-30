# 酒店加工工作流改进与验证记录

验证日期：2026-11-30。

基线是 tblgen `v0.1.9`（`76d8a8930594cc2ac483e6635bf2a50998f9a49f`）。真实模型取自 `wu2305/zysf-bi@28b1655137ec8a4450b354dacb4e3b56c5a6fc57`，只在本地用于验收，没有把业务模型或脚本复制进 tblgen 仓库。提交中的回归测试和三份新增配方使用合成声明。

本记录区分生成器的离线证据、模型声明核对与引擎运行证据。当前结果不证明数据库中的数据、平台执行或设计器重新保存后的行为。

## 已交付的范围

| 清单 | 处理结果 | 证据与边界 |
| --- | --- | --- |
| T-01、T-02 | 兼容节点省略分区、空数组、冗余计数、部分派生属性省略和受支持的设计器血缘表示 | 最终仍要求重生成与规范化输入逐值相等；真实冲突继续 archive，并给出诊断 |
| T-03 | Ods 贯通 model/schema/gen/decompile | 支持独立源/目标数据源、顶层字段与 Output 数组省略；不把所有 Ods 固定为旧版保存格式 |
| T-04 | `new dsl` 支持多输入、重复 `--join-on` 和复合键 | 同一有向表对的条件为 AND；后续右表必须是新输入。混合 Join 类型继续使用完整 spec |
| T-05 | 新增 `new ods` | `--source-*` 描述 DbTable 源，普通目标选项描述模型目标；支持 `length: -1`、布尔配置与显式旧版本 |
| T-06 | 已知占位脚本及依赖模型产生 warning | 新旧模板都有识别；普通 throw/TODO 不据此判定未完成；没有警告仍不等于运行正确 |
| T-07 | 平台表达式增加保守词法检查 | typed spec 为 `err.exp.syntax`，wire 为 `warn.exp.syntax`；不解析原生 SQL、不判断函数或 NULL 语义 |
| T-08 | 本地覆盖时 `update` 明确报告未检查远端 | 独立探针确认远端检查与网络调用均为 0 |
| T-09 | 保留现有正确路径规则，补回归与文档 | 项目位置从最终 `-o` 推导；无项目时必须给 `--script-out` 或 `--no-script`，没有静默迁移路径 |
| S-01～S-04 | 修正能力、形态、命令和高频约束 | 包含 Ods、archive 边界、update、typed/rawOnly 区别、Join/Filter/AddField/ColToRow 规则 |
| S-05～S-07 | 技能前置模型解释、适用边界与任务分流 | 区分新建、转正、检查、只改脚本、读改存量 |
| S-08～S-11 | 四项交付证据、诊断表、三配方和集中约束 | 以实际诊断推进；同一问题无新证据时停止盲试，不设置整个任务固定三轮上限 |

实现入口：[反解](../src/decompile.rs)、[生成](../src/gen.rs)、[新建](../src/new.rs)、[脚本检查](../src/script.rs)、[表达式词法检查](../src/expr.rs)、[技能](../skill/tblgen/SKILL.md)。

## 反解的保证与新增表示

`decompile_with_diagnostics` 保持旧 `decompile` API 可用，新增回退原因与 JSON 路径。CLI 将这些诊断写入 stderr，spec 仍单独写入 stdout 或输出文件。

typed 反解的比较仍只归一化 `dataFlow.nodes.*.lastModifyTime`；对象键顺序不参与 JSON 值比较。archive 保留时间戳及其他原值。不会通过删除未知元数据提高 typed 成功率。

新 `wire` 提示只控制已支持的保存形式，包括分区省略、空数组和冗余计数。稀疏 `fieldOmissions` 保存派生属性值作为 guard：只有新计算仍得到该值时才省略，编辑后值不同就重新输出。提示不能提供替换字段数组，也不能覆盖数据类型或伪造来源。

Output 可显式使用 `originPolicy: "creation"` 表达设计器保存的字段出生位置。它只证明直接 typed 前驱中 Select/AddField 或 ColToRow headers 创建的字段，跟踪受支持的改名和删除；遇到不透明步骤就不作该证明。`originalNode/originalField` 仍来自当前图，不使用旧声明作为证明。普通规格不启用该选项，默认血缘行为保持不变。

## 11 个真实模型的往返结果

对每个输入执行 `decompile → gen`，再进行上述规范化后的完整 JSON 值比较。基线的 11 个模型均为 archive；本次结果全部为 nodes，并且 **rawNode = 0、rawStep = 0**。

| 模型 | 本次形态 | 完整值比较 | Output creation 策略 |
| --- | --- | --- | --- |
| ads_hotel_oper_day_mth.tbl | typed nodes | 相等 | 不需要 |
| dim_hotel_store.tbl | typed nodes | 相等 | 不需要 |
| dwd_htl_channel_daily_fact.tbl | typed nodes | 相等 | default |
| dwd_htl_coupon_verify_fact.tbl | typed nodes | 相等 | default |
| dwd_htl_daily_oper_fact.tbl | typed nodes | 相等 | default |
| dwd_htl_inv_flow_dtl.tbl | typed nodes | 相等 | 不需要 |
| hotel_coupon_verification.tbl | typed nodes | 相等 | 不需要 |
| hotel_daily_data_v2.tbl | typed nodes | 相等 | 不需要 |
| hotel_detail.tbl | typed nodes | 相等 | 不需要 |
| hotel_params_snapshot.tbl | typed nodes | 相等 | 不需要 |
| ods_u8c_ic_general_flow.tbl | typed nodes | 相等 | 不需要 |

这里的 11/11 是该固定样本集的结果，不能外推为任意设计器模型都能 typed 反解。反例测试仍要求未知字段元数据、不能证明的来源、非空分区冲突等安全保真回退。

## 占位脚本检测

同一份酒店项目验收集包含 11 个模型、3 份脚本，共 14 个文件。

| 检查构建 | errors | warnings | 退出码 |
| --- | ---: | ---: | ---: |
| v0.1.9 基线 | 0 | 0 | 0 |
| 本次构建 | 0 | 4 | 0 |

两份尚未接入的脚本产生 `warn.script.placeholder`，两个引用它们的模型产生 `warn.ref.script.placeholder`。脚本自身状态与依赖影响属于不同报告位置。第三份已实现脚本没有被误报。

脚本警告原文，两份相同：

```text
onProcessData still contains the known placeholder '占位模型未接入' error; a successful offline check or field preview does not verify data processing
```

模型警告原文：

```text
referenced script /DEV/data/script/11bc2e26fba4842c1b24195ce973c068.action(.ts) is unfinished: onProcessData still contains the known placeholder '占位模型未接入' error; a successful offline check or field preview does not verify data processing

referenced script /DEV/data/script/f6a4d631cf77b42e405fc44ee317590e.action(.ts) is unfinished: onProcessData still contains the known placeholder '占位模型未接入' error; a successful offline check or field preview does not verify data processing
```

新 transform 模板也明确标为未完成，并保留实际执行 guard。删除注释标记但仍保留 `TRANSFORM_READY = false` 和已知 guard 时，仍会告警。该规则不泛化为任意 false 常量或任意抛错，参数遮蔽、注释和字符串中的相似内容有排除测试。

## 小模型使用测试

按照用户要求，两项任务使用 `gpt-6-luna` 子代理，以全新上下文读取开发二进制和新版技能。测试者只得到输入模型、业务要求与输出契约，没有得到原目标模型、实现补丁或其他代理的解答。测试产物写入独立临时项目，不修改源项目。

### 渠道日事实模型

任务要求：日报日期原样作为营业日，排除空日期，左连接酒店维，展开八个渠道，保留零间夜，电竞/免费价格明确为 NULL，输出五个既定字段。

测试者实际执行 `schema`、`check`、`gen`、产物检查及目录检查，最终 spec 和模型均为 **0 errors / 0 warnings**。过程中修正了非法空 decimal、改名字段缺 inputField、Join 使用 key 而非 alias 三个问题，没有使用 raw 绕过。

独立检查生成图确认：

- 日期过滤直接引用源日期，没有额外日期偏移。
- 门店关联为 LeftJoin，使用指定酒店 ID。
- ColToRow 有 OTA、散客、会员、协议、钟点、其他、电竞、免费八行映射，没有删除零间夜的过滤。
- 电竞和免费平均房价项均为 JSON null。
- 输出顺序、逻辑名、物理名、类型与维度/度量角色符合任务契约。
- 小模型按上游真实声明采用“钟点房均价”字段，没有照抄任务说明中不准确的简称。

这些是图与字段契约的离线核对，没有验证平台的空值、数值转换、关联基数或实际数据行。

### 日经营事实模型

测试者从三份输入声明和 42 字段输出契约出发，实际使用 `new dsl` 创建多表复合键骨架，再补过滤、投影与两列常量。最终 spec、目标模型和五个模型组成的项目检查均为 **0 errors / 0 warnings**。

独立检查生成图及全部字段确认：

- 直接过滤已有营业日字段，没有再次减一天。
- 日报左连接快照，同一条件组含参数版本 ID、酒店 ID 两个 AND 条件。
- 日报再左连接酒店维，连接字段符合任务要求。
- 42 个字段的顺序、名称、物理列、类型、维度/度量角色及已声明长度、精度均匹配契约。
- 40 个非恒定输出的源节点及源字段逐项匹配契约；另外两列明确为数值 NULL，没有推测成本或利润公式。

该测试还暴露了快捷字段选择将逻辑名中的 `=` 误当物理列覆盖符的问题。测试者先用简单字段生成骨架，再在完整 spec 中完成了任务。工具随后补充输入感知解析，对字面字段名与物理列覆盖的有效解释进行消歧，并增加回归；这次工具修复不被计作小模型最初尝试已经成功。

测试者还依据诊断修正了 snapshot 标识与实际 alias 不一致、两个计算列缺少物理列声明的问题。它没有因离线通过宣称引擎可执行。

### 独立审查推动的修正

除了正常往返与新建测试，还用反例检查了包含点号的字段/别名、`default` 源文件名、仅删除脚本标记、冗余步骤计数和字段出生来源。

- 字段选择不再静默选择重叠 alias；默认全选保留含点字段的真实身份。
- `default` 输入保留用户可见 alias，内部节点 key 避开 Output 的固定 wire ID。
- 删除 transform 注释标记但未实现 guard 时仍会告警。
- 保存的 `stepCount` 恰等实际步骤数时只保留出现形式；删除步骤会重算，不残留旧计数。真正超额的显式配置保持原语义。
- 空 ColToRow 映射是透传，不能宣称创建字段；creation 策略对这一边界进行约束。
- 新增 wire guard 的长度与精度类型与运行时整数校验保持一致。

## 自动化与打包验证

最终 `cargo test --locked`：**169 passed / 0 failed**；`cargo build --locked` 成功。新增的五组回归共 37 项，覆盖保存形式、字段修改与血缘、Ods、新建多表复合键、字段选择歧义、占位状态、表达式词法和三配方。

| 新增测试文件 | 通过数 |
| --- | ---: |
| compatibility | 14 |
| new_workflows | 11 |
| expression_syntax | 6 |
| script_readiness | 5 |
| recipes | 1 |

所有修复完成后，使用最终二进制再次验证 11 个真实模型的 typed 往返和 14 文件检查。两位小模型的最终 spec 也用最终二进制重新生成，与试验交付模型逐值相等，spec、产物与各自项目检查仍为 0 errors / 0 warnings。

旧真实 fixture 测试仍明确区分形态：`dataflow_pres.tbl` 保持 archive 并要求逐值保真；`dataflow_sql.tbl` 成为 nodes，只归一化时间戳后要求逐值相等。没有放宽成“任意形态均可”。

`scripts/test_launcher.py`：**5 passed / 0 failed**。在临时目录使用三份明确标为测试的非可执行资产验证打包，ZIP 包含 SKILL.md、run.py、release.json 与五份配方，文件内容、顺序、固定时间戳和摘要均符合契约。这不是三平台构建或发布测试。

`TBLGEN_BIN + update` 的独立验证把网络入口换成一旦调用即失败的探针，结果：

```text
exit: 0
tblgen launcher: local TBLGEN_BIN override active; remote version not checked (bundle v0.0.0)
check_latest: 0 calls
urllib.request.urlopen: 0 calls
socket.create_connection: 0 calls
```

技能 frontmatter 通过 skill-creator 的 quick_validate；三份新配方通过生成及 wire 检查。完整配方：[单表过滤](../examples/filter.spec.json)、[双表 Join](../examples/join.spec.json)、[原生 Sql](../examples/sql.spec.json)。

## 复核命令与未验证项

仓库内验证：

```sh
cargo test --locked
python3 scripts/test_launcher.py
```

持有上述版本业务模型时，可对每个模型分别运行：

```sh
tblgen decompile input.tbl -o editable.spec.json
tblgen check editable.spec.json
tblgen gen editable.spec.json -o regenerated.tbl
tblgen check regenerated.tbl
tblgen check /path/to/projects/DEV
```

引用检查需要保留正确的项目位置。比较 generated 往返时只移除节点 `lastModifyTime`；archive 往返必须保留全部值。输出文件需要使用尚不存在的路径。

本轮未连接 SuccBI 引擎，环境未提供 `succsync` 可执行程序；未执行 `preview --sql`、数据库查询或 ETL，也未验证真实数据的 Join 基数、日期/NULL 语义、度量数值或设计器保存往返。三平台发布产物没有构建或上传，版本标签没有发布。

原酒店项目的两份占位脚本仍未转正。本次交付使工具能准确识别它们的未完成状态，不包含凭空补齐其业务加工逻辑。
