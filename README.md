# tblgen

离线生成、校验和反解 SuccBI DataFlow、Ods `.tbl` 模型，并按平台规则检查整个项目的命令行工具。`examples/` 使用合成输入声明，不连接真实数据库、工作簿或服务。

## 仓库镜像

CNB 仓库 <https://cnb.cool/wu2305/tblgen> 是权威仓库；GitHub 仓库 <https://github.com/wu2305/tblgen> 是只读镜像。镜像由 `.github/workflows/cnb-mirror.yml` 每 30 分钟同步一次，也可以在 GitHub Actions 中手动触发；它会按 CNB 的分支与标签强制覆盖并裁剪 GitHub 侧引用。改动必须先提交到 CNB，不要直接在 GitHub 镜像上开发。

## 使用

从对应版本的 CNB Release 下载适合当前平台的二进制（Windows 为 `tblgen.exe`），不需要安装 Rust。Release 同时提供 `SHA256SUMS` 校验文件与 `tblgen-skill-<tag>.zip` 技能包，先核对摘要再使用：

```sh
shasum -a 256 -c SHA256SUMS   # Linux/macOS；Windows 用 certutil -hashfile <文件> SHA256
```

把二进制放入 PATH 后，以下命令在仓库根目录运行；`-o` 的目标必须尚不存在。

```sh
tblgen schema
tblgen check examples/budget.spec.json
tblgen gen examples/budget.spec.json -o my-budget.tbl
tblgen check my-budget.tbl
tblgen decompile my-budget.tbl -o editable.json
tblgen new script --table ods_demo --schema ods --extract true \
  --fields "键=k:C:20,金额=amount:N:18.2:m" -o projects/P/data/tables/ods/ods_demo.tbl
tblgen check projects/P
```

`schema` 返回完整规格和节点、步骤示例。`new script` 创建脚本骨架，`new dsl` 创建声明式引用模型，`new ods` 创建 DbTable 贴源模型。`--extract` 决定提取（ETL，写入 `--table`）还是查询逻辑；spec 未写 `version` 时默认平台保存版本 `4.19.0`，存量声明的版本会保留。

`check` 接受目录：在项目目录（含 `data/`）内会解析模型引用和脚本路径，核对字段沿袭和 Script 节点与脚本 `fieldsInfo` 的字段名，并检查 `.action.ts` 规则。带 `dataFlow` 的 Ods 也会检查。已知未完成脚本会报告 `warn.script.placeholder`，依赖模型会报告 `warn.ref.script.placeholder`；警告不改变成功退出码。它只做离线校验，不能证明数据库、SQL 或脚本实际运行成功。

目录扫描会跟随目录符号链接；每个显式目录参数内，同一实际目录只扫描一次，指回祖先的循环返回 I/O 诊断和退出码 2。排序与串并行结果一致，显式重复的文件或目录参数仍分别处理。

### 加工图折叠

设计器收起节点时会隐藏它的全部上游。若另一条分支仍引用其中的节点，打开流程图可能报 `outgoings` 错误。`tblgen check` 用 `warn.editor.collapsed.shared` 标出折叠位置、共享上游和外部引用方。检查逐个判断折叠点，和设计器右键菜单的条件一致，分支在折叠范围内重新汇合、或仅复用折叠点本身都可以保留。

`decompile` 保留原折叠设置。用 `gen` 生成时，工具会把冲突节点的 `collapsed` 改为 `false` 并输出警告，原文件、字段和连线保持不变。若冲突的折叠点包含 `rawNode`，为避免只展开部分分支导致断线，工具保留全部折叠设置并提示手工处理。`archive` 和 `rawTable` 按原样生成，需对生成的 `.tbl` 执行 `check`。手动修复时在对应节点上选择「展开」，画布打不开时可在资源 JSON 中将对应的 `collapsed` 改为 `false`。

### 作者接口

从上游模型和固定输出合同生成单表加工时可使用 `tblgen author gen model.author.json -o target.tbl`。通过 `author schema` 查询语法，`author explain` 检查列绑定与类型，`author spec` 查看 lowered spec。参见[作者格式](docs/author.md)及[完整合成样例](examples/orders.author.json)。

`author gen` 在最终输入仍有非契约列时生成末端筛选。已有 `.tbl` 的 `check` 按顶层维度/度量合同、可推导的 Select 步骤和左/全关联输入，使用 `warn.output.refresh.passthrough` 提示刷新 Output 时可能带入的额外字段。Output 的字段缓存缺失或过时时仍按顶层合同检查；遇到未知步骤或歧义绑定，只保留能够证明的字段信息。累计推导超过 65,536 个列名或 16 MiB 列名文本时，以 `warn.output.refresh.limit` 明确报告尚未验证。实机刷新和物理表结构需要独立验证。页面“原始字段”中的 `[节点].[字段]` 是血缘标签；不同度量可以显示同一标签，应按逻辑字段名和物理列名分别核对。

Agg 的可见直接计数字段声明为已知非数值类型时，`check` 报告 `warn.agg.count.type`；已知单前序的输入被前一字段消费、后续聚合已无独立操作数时报告 `warn.agg.inputField.shared`。字符输入的 `COUNT` 合法；隐藏字段也可能先消费输入，不能只检查可见字段是否同名。空分组配置与未投影直接分组分别有 `warn.agg.groupby.empty` 和 `warn.agg.groupby.unprojected`。这些风险告警不改变成功退出码。

`author` 的全局聚合继续写 `groupBy: []`。编译器自动生成原生 Agg 的局部聚合控制字段、独立操作数和清理 Select，并固化 Output 自己的名称、类型与角色合同；不用新增作者参数或手写 SQL、临时列及连线。固定源码方法已核验两轮字段刷新和有界查询编译，实际保存、完整引擎与物理提取仍需独立验收。证据及限制见[保存一致性验收](docs/save-consistency.md)。

### 多表、复合键与 Ods

```sh
tblgen new dsl --table dwd_example --schema dwd --extract true \
  --input 'daily=../ods/daily.tbl' --input 'snap=../ods/snapshot.tbl' \
  --input 'store=../dim/store.tbl' \
  --join-on daily.version_id=snap.version_id \
  --join-on daily.store_id=snap.store_id \
  --join-on daily.store_id=store.store_id \
  --fields 'daily.store_id,daily.amount,snap.cost,store.store_name' \
  -o projects/P/data/tables/dwd/dwd_example.tbl --spec-out dwd_example.spec.json

tblgen new ods --table ods_example --schema ods --datasource defdw \
  --source-table source_table --source-schema public --source-datasource source_db \
  --fields '主键=id:C:40,备注=note:C:-1,金额=amount:N:18.2:m' --extract true \
  -o projects/P/data/tables/ods/ods_example.tbl --spec-out ods_example.spec.json
```

`--input alias=ref` 区分同名输入；`--fields alias.字段[=dbfield]` 指定字段来源，同名裸字段会报歧义。输出物理名覆盖不改变上游。重复的 `--join-on` 把同一表对的条件合成复合键，后续表对的左表必须已连接、右表必须是新输入。所有边共用 `--join-type`（默认 `LeftJoin`）；混合连接类型、重命名两个来源的同名输出列使用完整 spec。

DSL 根据已读取字段声明处理逻辑名中的点号或 `=`，例如 `daily.业务日期(营业日=上报日前一天)=DATA_DATE`。存在多种有效字段解释时明确报歧义；使用不冲突的 alias 或完整 spec。文件名本身含 `=` 时写为 `./hotel=2026.tbl`。

Ods 的 `--source-*` 属于源 DbTable，`--table/--schema/--datasource` 属于目标模型，源目标可以使用同一数据源。旧版本可显式传 `--version 4.0.0`。`new script` 根据最终 `-o` 位置寻找项目；无法定位且没有 `--script-out`/`--no-script` 时会报错。

`new script --script-name <名称>` 可指定脚本名，缺省为 `md5(--table)`；`--script-out` 指定脚本文件位置，不能与 `--no-script` 同用。全部可选参数以 `tblgen --help` 为准。

### 存量反解与验证范围

`decompile` 优先生成可编辑 nodes，并以受限 `wire` 提示保留已支持的保存表示；真实冲突或未知内容仍保真回退。stderr JSON 给出 rawNode/archive 的原因和位置，stdout 的规格结构不变。不要通过删除未知属性来强迫 typed 反解。

归档使用 `dataFlow.nodes` 的键作为节点 ID。遇到空键或非对象节点体时，`decompile` 会在对应的输入路径报告结构错误并以退出码 1 结束。

保存形式的提示不会覆盖新推导的字段值：省略属性带有原推导值作为 guard，值变化后重新输出。Output 的可选 `originPolicy: "creation"` 支持设计器记录计算列/宽转长列出生节点的写法，只从直接 typed 前驱的 AddField 或 ColToRow headers 推导；默认血缘规则保持不变，旧 `original*` 声明不能作为证明。

`archive`/`rawTable` 不重推导字段。它们的 spec 检查也不能替代产物检查：修改后先 `gen`，再检查生成的 `.tbl`。表达式检查只识别括号、引号、注释等词法错误，不解析 SQL、验证函数或判断 NULL 语义；typed spec 的确定错误为 `err.exp.syntax`，wire 上为 `warn.exp.syntax`。

最小完整配方：[`filter`](examples/filter.spec.json)、[`join`](examples/join.spec.json)、[`sql`](examples/sql.spec.json)。使用方式与修改任务路由见 [tblgen 技能](skill/tblgen/SKILL.md)。

### Agent 技能包

`tblgen-skill-<tag>.zip` 内含 `tblgen/SKILL.md`、`tblgen/run.py`、`tblgen/release.json` 和 `tblgen/examples/` 下的业务示例。解压后按 `SKILL.md` 的说明调用 `run.py`（macOS/Linux 用 `python3`，Windows 用 `py -3`，用 SKILL.md 所在目录的绝对路径，不依赖当前目录）。`run.py` 默认跟踪远程 latest Release：它按 Release 元数据校验并安装最新技能包，再按该包内 `release.json` 清单下载对应平台二进制、校验 SHA-256 后执行；`python3 run.py update` 强制检查，`TBLGEN_AUTO_UPDATE=0` 可关闭。设置 `TBLGEN_MIRROR` 可改从镜像下载，镜像需保留 Release 索引与产物布局；设置 `TBLGEN_BIN` 表示本地覆盖并停止更新跟踪，详见 SKILL.md「启动器问题排查」。源码树中的 `skill/tblgen/` 是模板，`release.json` 由打包流程生成，源码树内不能直接运行。

## 构建

| 发行平台 | Rust target | 产物名 |
| --- | --- | --- |
| macOS-arm64 | `aarch64-apple-darwin` | `tblgen-v0.1.1-macos-arm64` |
| Linux-amd64 | `x86_64-unknown-linux-musl` | `tblgen-v0.1.1-linux-amd64` |
| Windows-amd64 | `x86_64-pc-windows-gnu` | `tblgen-v0.1.1-windows-amd64.exe` |

产物名前缀 `tblgen-` 后接发布标签（`vX.Y.Z`），上表使用 v0.1.1 演示命名规则。

维护者可运行 `cargo test --locked` 和 `cargo build --release --locked --target <TARGET>`。交叉编译需要相应目标标准库和链接器；发布前在目标系统运行 `schema` 及 `gen → check` 冒烟测试。

仓库通过 `rust-toolchain.toml` 固定 Rust 1.100.1、rustfmt 和 Clippy。分支推送和发布标签都会检查格式，对所有 Cargo 目标执行 Clippy 默认 lint 组检查，并运行 Rust 测试和统一离线门禁。标签门禁直接测试待上传的 Linux 二进制。维护者可在 Linux/POSIX 上运行以下命令。

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D clippy::all
cargo test --locked
cargo build --release --locked
python3 -m venv .ci-venv
.ci-venv/bin/python -m pip install -r requirements-ci.txt
TBLGEN="$PWD/target/release/tblgen" .ci-venv/bin/python scripts/check_author.py
```

统一入口要求显式 `TBLGEN` 并打印二进制 SHA；无效路径或 Python `-O` 直接失败。它运行十三套离线检查，包括独立 JSON Schema 校验、逐步行值解释器、预览验收负控、输出刷新合同检查、保存一致性夹具与证据比较、全局聚合及后续消费者检查、Union 关系运算与 typed 往返，以及必须先取得真实拒读证据的权限检查。刷新检查按显式步骤计算列集合和样本值，并验证删除末端 `RemoveField` 的变异模型会失败；Select/Output 的字段快照不充当隐式裁剪。保存一致性夹具验证 COUNT 的类型与非空语义、MAX/SUM 的三列合同，并拒绝类型漂移、丢列和错误版本的合成证据。无法建立权限条件时失败，不以跳过断言视为通过。这些检查使用合成数据，真实业务服务另行验收。

十九项通用引擎预览与酒店原合同是两组验收。[酒店只读重放入口](docs/hotel-preview-acceptance.md) 固定日经营/渠道、原合同/DEV 对齐变体四项，保存原始响应、输入哈希和未验证状态；离线 mock 通过不能关闭酒店验收。

三个平台二进制齐备后，用 `python3 scripts/package_skill.py <tag> <dist目录>` 生成技能包 zip（写入 dist 目录，已存在则拒绝覆盖）；它读取 `skill/tblgen/` 下的模板并按二进制实测 SHA-256 生成 `release.json` 清单。

## 按标签发布

维护者先更新 Cargo.toml/Cargo.lock 的版本并合入 main，再从该提交推送同版本的 vX.Y.Z 标签。CNB 的 tag_push 事件运行测试，交叉构建三个目标，在 Linux 上运行生成与校验冒烟，将三个二进制及 SHA256SUMS 上传到对应 Release。普通分支推送不会发布；不要移动已发布的标签。

## 工程进度

- **保存与执行一致性**：[Issue #54 验收与源码核验](docs/save-consistency.md)提供 CF-01/CF-02 合成正反例、独立预期、完整快照差分及原始返回比较。固定源码已复现聚合输入消费和 COUNT 类型变化；生成器补齐独立操作数、原生全局聚合控制字段、清理投影及 Output 局部字段意图，作者输入保持不变。三类实际全局聚合产物的 Agg、后继 Select 与 Output 通过两条属性轨的连续两轮源码字段方法核验；首次完整文档仍有差异，第二轮稳定，详见原始差分。实际连续保存、完整引擎与数据库驱动返回、物理提取仍待验证。
- **酒店加工工作流**：[验证记录](docs/hotel-workflow-validation.md)包含 11 个存量模型的反解往返、占位脚本告警和小模型独立重建试验，明确区分离线证据与尚未验证的引擎行为。
- **DataFlow 修复与回归**：typed `gen` 在返回前校验生成的 wire；原实验中的 8 个 AddField 操作数错误和 10 个 Union 映射错误均已有回归覆盖。参见 [测试样本来源](tests/fixtures/PROVENANCE.md)。
- **性能与校验覆盖**：[基准记录](benches/README.md)与[功能消融](benches/check-ablation.md)区分了算法提速和跳过检查的代价，附原始配对计时和复跑方法。
- **Select 步骤索引**：[S1 spike](benches/select-step-spike.md)保留有序投影语义，用多重集索引加速字段存在性查询；实验 wire 纯检查配对中位数下降 25.5%，附小输入代价和等价证据。
- **后续工作**：[优化交接清单](benches/optimization-handoff.md)列出 28 项候选。建议优先测 CLI 各阶段和 typed 生成基线，并单独核查血缘警告的有效性；这些是待验证方向，不是已交付功能。
