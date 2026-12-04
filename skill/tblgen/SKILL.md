---
name: tblgen
description: 离线生成、校验、反解和维护 SuccBI 的 .tbl 加工模型（DataFlow、Ods）及其 .action.ts 平台脚本。用于新建、占位转正、字段与引用检查、读取存量模型，把 SQL 加工意图转换为节点图。仅处理这些平台产物；纯 SQL 查询和无关 TypeScript 开发不使用本技能。不连接数据库、不执行 SQL、不部署。仅改脚本逻辑时走脚本维护路径；archive 阅读与诊断仍适用，但不得把 archive 当成可自动推导字段的规格。
---

# tblgen：制作与检查 .tbl 加工模型

## 先理解模型

1. `.tbl` 保存节点图、字段和模型配置。SQL 可以表达业务意图，节点图决定平台怎样加工；原生 SQL 使用 `Sql` 节点。
2. `extractDataEnabled: true` 与有效 `dbTableName` 共同决定提取落表；`false` 是查询逻辑。不写开关会告警，只有 `true` 而无表名也不会成为有效提取模型。
3. `name` 是逻辑字段名，`dbfield` 是物理列名，`inputField` 指向上游逻辑名；Join 的 `inputNode` 指向上游别名。改名要维护引用，不能用中文名猜物理列。

离线检查通过只证明所列检查范围。占位脚本、SQL 能生成、预览零行均不能证明加工已转正或业务结果正确。

## 先按任务选路径

| 任务 | 操作路径 | 完成证据 |
| --- | --- | --- |
| 新建 | 已确认输入 → `new` 或完整 spec → `check` → `gen` → 检查最终产物和项目 | 保存 spec、产物、检查报告；占位骨架明确标为未完成 |
| 占位转正 | 找到引用脚本/输入 → 实现真实加工 → 同步字段契约 → 检查项目 → 按可用能力验证引擎与结果 | 占位告警已消除，并说明实际执行了哪些验证 |
| 检查 | 对用户指定的文件或项目运行 `check`，按 scope、rule、path 解读 | 原样保留 errors/warnings；不要为清空报告随意改口径 |
| 只改脚本 | 输出字段契约不变时只改 `.action.ts`；字段/类型改变时同步 Script 节点和下游 | 脚本和依赖模型检查；未执行就明确写未执行 |
| 读/改存量 | `decompile` 后先看形态和 stderr；按下方能力表选择编辑路径 | 无修改往返与改后检查分别说明 |

### 从上游模型按固定合同生成

以下命令使用已安装的二进制 `tblgen`。技能包启动器使用 `python3 "$RUN" author ...`。例如 `tblgen author gen model.author.json -o projects/P/data/tables/dwd/result.tbl`，再执行 `tblgen check projects/P/data/tables/dwd/result.tbl`。

1. 运行 `tblgen author resolve <作者文件> --model-path <最终路径>` 查看 sources 各角色的上游逻辑名与类型。作者文件顶层使用 authorVersion:1、sources、from、steps、output，可写 properties。sources 是角色名到引用路径的对象，例如 `{"orders":"../ods/orders.tbl"}`。相对源路径以最终模型所在目录为起点。from 是起始角色的字符串，例如 `"orders"`。
2. 复制包内 examples/orders.author.json 的结构。仅写增量步骤，按业务要求选择 filter、derive、rename、select、exclude、aggregate。列引用使用完整逻辑名或 {role,name}。COUNT 明确计哪列，SUM 明确求和哪列。typed NULL 用 {"literal":null,"dataType":"N"}。
3. output 数组逐项声明 name/dbfield/dataType/isDimension，N 指定 length/decimal、C 指定 length。source 映射到可见列，同名可省。N→I 的 cast 需要 policy:"exact-i32-or-null"，小数和越界置 NULL；须确认与业务约定一致。
4. `author schema` 查询完整语法，`author explain` 核对阶段、ID 和依赖，`author spec` 可导出中间规格。以上命令（除 schema）用 --model-path 指向最终目标。执行 `author gen 作者文件 -o 最终.tbl` 和 `check 项目`。遇到 author.precision 或 author.conversion 应核对源类型和业务转换策略；author.field.missing 应核对来源、改名和当前投影。行结果通过独立数据或引擎验证。

多表请参考包内 examples/trading.author.json 与 examples/trading.relations.json。catalog 的每条关系写明 name/from/to/joinType 以及所有 keys；同一 catalog 可供多个作者文件引用，外部路径相对作者文件。步骤用 {"op":"relate","path":["buyer","region"]} 展开，字段用 {role:"buyer.region",name:"name"}。涉及未匹配行时明确 LeftJoin。ON 条件用 left/right 角色；后置 filter 在 Join 后执行。用 explain 核对键数、每端 ID 和声明来源，再用数据检查基数、NULL 与重复行。

### 开工的五项信息

先从现有模型、源字段声明、仓库约定和用户要求读取；已有依据时不重复提问。

- 输入资源、源库/schema/表、引用路径：可从已有文件推导；不存在的资源名不能猜。
- 输出字段、类型、物理名与计算口径：可继承已声明字段；业务口径和未知字段不能猜。
- 提取还是查询：可沿用明确的原模型配置；新任务没有依据时需确认。
- 最终项目与输出路径：可沿用用户指定目录和既有分层；相对引用以最终 `.tbl` 目录为基准。
- 验证条件：读取已有环境信息；没有引擎/依赖/凭证时记录未验证范围，不把离线结果扩写成运行成功。

## 调用与结果

`run.py` 与本文件同目录。用其绝对路径并加引号；Windows 把 `python3` 换成 `py -3`。下文 `$RUN` 指该绝对路径。

```bash
python3 "$RUN" <命令> [参数]
```

| 命令 | 作用 |
| --- | --- |
| `schema` | 输出 `{"schema":...,"examples":...}`，不接受参数 |
| `new script\|dsl\|ods ...` | 生成常见模型；脚本型同时生成未完成骨架 |
| `check <文件或目录>... [--exclude <路径>]... [--jobs N]` | 输出 `{"files":[{file,scope,errors,warnings}]}` |
| `gen <spec.json> [-o out.tbl]` | 从规格生成；未给 `-o` 时输出 JSON |
| `decompile <in.tbl> [-o out.json]` | 反解规格；stderr JSON 解释 rawNode/archive 回退 |
| `help` / `new --help` | 完整参数写 stderr |
| `update` | **run.py 启动器命令**，强制检查更新；二进制没有该命令 |

- 输出文件必须不存在；命令不会覆盖已有文件。先生成到新路径，再按任务要求替换已审阅的文件。
- `check` 不写文件，保存报告时捕获 stdout。Rust 命令的 JSON 结果与 stderr 诊断分开读；启动器 `update` 输出状态文字。
- 退出码 `0` 可能仍有 warnings；`1` 是无效 JSON/规格/模型；`2` 是用法、I/O 或启动器错误，结合 stderr 判断。
- `check` 默认最多 4 个 worker；`--jobs 1` 便于排查，显式 N 可超过 4。并行不改变报告内容或顺序。

## 新建入口

### Script

```bash
python3 "$RUN" new script --table ods_demo --schema ods --extract true \
  --fields '统计年月=stat_month:C:7,金额=amount:N:18.2:m' \
  -o <项目>/data/tables/ods/ods_demo.tbl --spec-out /tmp/ods_demo.spec.json
```

字段串为 `name[=dbfield]:TYPE[:length[.decimal]][:m]`，TYPE 为 `C/N/I/D/P`，`m` 表示度量。物理列必须是 ASCII 标识符；中文逻辑名显式给 `dbfield`。`--cn/--note` 只填脚本注释；模型显示名按仓库 `.meta` 约定维护。

默认脚本在最终输出所属项目的 `data/script/`；没有项目布局时必须给 `--script-out` 或 `--no-script`。路径根据 `-o` 定位，不要求 cwd 就在项目内。

`placeholder` 和 `--template transform` 都是未完成骨架，产生 `warn.script.placeholder`。transform 需补齐映射和 `output.writeRow`，完成后移除未完成标记与 guard，再验证真实逻辑。仅删除标记不构成转正；没有告警也不证明脚本可运行。

### 声明式引用与 Join

```bash
python3 "$RUN" new dsl --table dwd_demo --schema dwd --extract true \
  --input 'daily=../ods/daily.tbl' --input 'snap=../ods/snapshot.tbl' \
  --input 'store=../dim/store.tbl' \
  --join-on 'daily.version_id=snap.version_id' \
  --join-on 'daily.store_id=snap.store_id' \
  --join-on 'daily.store_id=store.store_id' \
  --fields 'daily.store_id,daily.amount,snap.cost,store.store_name' \
  -o <项目>/data/tables/dwd/dwd_demo.tbl --spec-out /tmp/dwd_demo.spec.json
```

- `--input [alias=]ref` 按最终模型位置解析，支持相对路径和 `$DATA:`。无显式 alias 时采用输入文件名；文件名本身含 `=` 时写成 `./hotel=2026.tbl`。字段名或别名含点号造成多种有效解析时会报歧义，改用不冲突的显式别名。
- 多次 `--join-on` 中，同一有向表对组成 AND 复合键；后续表对的左表必须已连接、右表必须为新输入。双表仍支持 `--join-on 公共键`。
- `--fields alias.字段[=dbfield]` 明确来源；裸同名字段报歧义。`name=dbfield` 只覆盖输出物理列，不改上游。DSL 根据输入声明识别逻辑名中的 `=`，如 `daily.业务日期(营业日=上报日前一天)=DATA_DATE`；完整字段名与物理列覆盖都成立时会报歧义，改用不冲突的别名或完整 spec。Join 同样只接受能唯一定位两侧字段的条件。
- `--join-type` 默认为 `LeftJoin`，对本命令所有关联生效。不同边使用不同 Join 类型、同时输出两个来源的同名列并重命名时，写完整 spec。
- `new` 是起点；后续过滤、改名、计算、宽转长在保存的 spec 中补齐。复杂 Join 也可直接写 spec。
- `new dsl --fields` 只接受 `[alias.]name[=dbfield]`，类型继承上游。带 `:TYPE:` 的字段声明用于 Script/Ods。需要运行时转换时先用 `--spec-out` 保存规格，再在 Select 增加 Refactor 步骤并显式给出节点 `fields` 的目标 `dataType/length/decimal`：

```json
{"type":"Refactor","fields":["间夜数"],"refactor":{"dataType":"N"}}
```

仅写节点 `fields[].dataType="N"` 不会生成 SQL cast；`Refactor` 不搭配显式字段时生成器无法推导长度和小数位，会报 `field.required`。也可以用 `AddField` 的 `tonum([间夜数])` 明确生成计算列。最终 Output 的类型转换与中间 Select 不是同一层语义，不要互相替代。

### Ods 贴源

```bash
python3 "$RUN" new ods --table ods_daily --schema ods --datasource defdw \
  --source-table daily --source-schema public --source-datasource source_db \
  --fields '主键=id:C:40,备注=note:C:-1,金额=amount:N:18.2:m' \
  --extract true -o <项目>/data/tables/ods/ods_daily.tbl \
  --spec-out /tmp/ods_daily.spec.json
```

`--table/--schema/--datasource` 是目标，`--source-*` 是 DbTable 源。源、目标数据源可以相同；不要混用。生成 `modelDataType: "Ods"`、目标 `extractTableName`、布尔 `modifyDbTableEnabled`，Output 可省略字段数组而在顶层保留字段结构。

默认版本沿用生成器保存版本；读存量保留原 `version`，需要旧版时显式 `--version 4.0.0`。`length: -1` 是可接受的源声明，不应默认用于所有字段。不能把一个 Ods 样本的值当作全部 Ods 的固定要求。

## SQL 意图怎样落到节点

| SQL 意图 | 节点或步骤 | 关键约束 |
| --- | --- | --- |
| FROM 已有模型/物理表 | ModelTable / DbTable | 引用已有声明；源库与目标库分开 |
| WHERE | Select 的 Filter 步骤 | `fields` 非空；表达式不带 WHERE |
| SELECT / AS | 节点 `fields`、Refactor | 使用上游逻辑名；同名来源用 `inputNode` 消歧 |
| 计算列 | AddField / TransformToCalculatedField | AddField 显式给 `isDimension` |
| JOIN | Join | 每条条件写清左右表和全部键 |
| GROUP BY / 聚合 | Agg | 明确维度、度量与聚合函数 |
| UNION | Union | 明确映射，不按字段位置猜 |
| 宽转长 | ColToRow | `valuesArray` 可用 null 表示缺失值 |
| 原生查询 | Sql | `config.sql`、显式返回字段；引擎单独验证 |

### 配方一：单表过滤

SQL 意图：`SELECT * FROM orders WHERE amount > 0`。完整可生成示例为 `examples/filter.spec.json`；核心步骤：

```json
{"key":"filtered","type":"Select","alias":"filtered","inputs":["orders"],"steps":[{"type":"Filter","fields":["金额"],"filter":"[金额] > 0"}]}
```

检查预期：typed spec 和生成 `.tbl` 无错误；源库/表是否存在未作联网验证。

### 配方二：双表 Join

SQL 意图：`orders LEFT JOIN stores ON orders.store_id = stores.id`。完整示例为 `examples/join.spec.json`；核心配置：

```json
{"joinConditions":[{"leftTable":"orders","rightTable":"stores","joinType":"LeftJoin","clauses":[{"leftExp":"[orders].[门店键]","operator":"=","rightExp":"[stores].[门店键]"}]}]}
```

比较子句使用 `clauseType: 0` 与 `leftExp/operator/rightExp`；自由表达式使用 `clauseType: 5` 与 `exp`。不要给出互相冲突的两套条件（`join.clause.conflict`）。同名列用来源限定或显式改名；如平台保存的物理列有 `hotel_name_id1` 之类后缀，沿用已确认的映射，不据后缀猜来源。

检查预期：离线检查无错误。适用且环境可用时运行 `succsync preview ... --check` 与 `--sql`，核对 Join 类型、完整条件和投影；SQL 生成成功不证明连接基数或业务结果正确。

### 配方三：原生 Sql

SQL 意图：保留 `SELECT order_id, amount FROM orders WHERE amount > 0`。完整示例为 `examples/sql.spec.json`；核心节点：

```json
{"key":"query","type":"Sql","alias":"query","config":{"datasource":"defdw","sql":"SELECT order_id, amount FROM orders WHERE amount > 0"},"fields":[{"name":"订单号","dbfield":"order_id","dataType":"C","isDimension":true},{"name":"金额","dbfield":"amount","dataType":"N","isDimension":false}]}
```

检查预期：返回字段声明可离线校验，SQL 本身不被执行或解析。`succsync preview` 不支持原生 Sql/Script；不能据这一入口验证它们。默认只读查询；写入语句按用户已授权的任务范围处理。

## 规格规则与按需示例

- 顶层 `format: 1`、`properties`、`nodes`；节点 `key` 唯一，`inputs` 写上游 key。首个未指定 id 的 typed Output 自动绑定 `default`。
- 外部输入显式声明 `name/dataType/isDimension`，其余类型、长度、物理名按源字段补齐。下游字段可继承，Join/Union/行列转换需明确投影或映射。
- `properties.raw` 承载未类型化属性；与 typed 属性同名同值可兼容，不同值报 `structure.properties.raw.conflict`。不要把整个 properties 塞进顶层 raw。
- Filter 用 `[字段]`、字符串用单引号；词法检查只检查括号、引号与注释闭合，不验证函数、类型、空值语义或 SQL 方言。未知字段引用在 spec 是 `err.exp.ref.notfound`，在 wire 是保守的 `warn.exp.ref.notfound`。
- 新建规格不手工维护 `fields/dimensions/measures` 的重复副本。反解产生的 `wire` 提示只保留受支持的保存表示；它不覆盖字段计算，也不能用来掩盖错误血缘。

运行 `schema` 后按 type/label 选示例，不把整个 schema 输出传给 `gen`：

```python
import json, subprocess, sys
from pathlib import Path
RUN = "/abs/path/to/tblgen/run.py"
doc = json.loads(subprocess.check_output([sys.executable, RUN, "schema"]))
spec = next(e["spec"] for e in doc["examples"]["nodeExamples"]
            if e["type"] == "ColToRow" and e["label"] == "typed")
Path("model.spec.json").write_text(json.dumps(spec, ensure_ascii=False, indent=2), encoding="utf-8")
```

`nodeExamples`/`stepExamples` 同时包含 typed 与 rawOnly，示例总数不是 typed 支持数。RowToCol 是 typed 节点，其部分配置通过 raw 承载。`label: typed` 也不代表所有字段都能推导。业务完整例子另有 `examples/budget.spec.json`、`examples/property-model-long.spec.json`。

## 存量模型的编辑边界

有对应的 `.author.json` 时，直接在作者稿中调整加工步骤或输出合同，再用 `author gen` 生成模型。编译器会生成字段的本地编辑记录。

`decompile` 用于读取已有模型，也可在只有 `.tbl` 时取得可编辑的规格。

```bash
python3 "$RUN" decompile existing.tbl -o existing.spec.json
```

同时读取 spec 和 stderr。按实际结果选择路径：

| 形态 | 可以做什么 | 必须保留的边界 |
| --- | --- | --- |
| typed nodes | 编辑已表达的语义、重新推导字段 | 检查未知 raw 配置和下游契约；仍需生成后核对 |
| nodes 中含 rawNode/rawStep | 保留不透明部分，编辑可证明的部分 | raw 部分不具备完整推导能力 |
| archive | 读取、保真往返、受控原文级修改 | 不重推导字段/血缘；修改后生成 `.tbl` 再 check |
| rawTable | 保留无 dataFlow 的原始模型 | 不据原样往返宣称加工逻辑已验证 |

工具只对有依据的保存表示生成有限提示；字段冲突或未知结构仍会回退。不要为提高 typed 比例删除原数据、忽略回退诊断，或重写一份缺少原模型属性的 spec。需要字段传播却遇到不透明部分时，获取源声明并重建可验证部分，或使用设计器。

`wire` 保留的是字段数组省略、空数组、冗余计数等保存形式；`fieldOmissions` 只有在新推导值仍等于记录的 guard 时才省略对应属性。不要手工复制旧字段数组覆盖新推导。修改计算步骤后，显式 `fields` 投影也要同步；需要自动重新推导时移除该节点不再适用的显式投影，再检查生成结果。

手工编辑 typed 投影时，检查同一字段的 `modifiedInfo`。设计器刷新会重放其中已有的设置。例如要把 Output 字段改名为 `订单数`，若 `modifiedInfo.name` 仍指定旧名，把该项也改为 `订单数`，保留其他局部设置。只改 `name` 也可能通过 `gen` 和 `check`。生成后在设计器中刷新并保存，核对该字段及其下游输出。无法执行时，在交付中注明保存结果待验证。

部分设计器模型把计算列、宽转长列的出生节点写为 `originalNode`。反解可为 Output 推导出 `originPolicy: "creation"`，仅从直接 typed 前驱的 Select/AddField 或 ColToRow headers 证明出生位置，不把表达式的依赖误写成物理源血缘。节点别名或创建字段改名后重新推导；无法证明的来源仍回退。普通规格的默认血缘规则不变，不要为压过冲突随意开启此策略。

## 校验与失败处理

```bash
python3 "$RUN" check model.spec.json
python3 "$RUN" gen model.spec.json -o model.tbl
python3 "$RUN" check model.tbl
python3 "$RUN" check <项目目录>
```

引用路径相对最终 `.tbl` 目录；在项目位置才会校验外部引用。项目检查包含脚本规则、字段沿袭与 `fieldsInfo` 名称对应。脚本名和字段名变化要同步引用；模型显示名按 `.meta` 管理。

`scope=spec` 说明检查了规格；archive/rawTable 规格只检查归档结构，不能替代产物检查。`scope=dataflow` 包括带 dataFlow 的 Ods；`script` 是脚本检查；没有 dataFlow 且未声明 DataFlow 的模型才是 `skipped`，不计为已校验。

| rule / 信号 | 回到哪里处理 |
| --- | --- |
| `field.inputField.missing` | 下游 inputField 与上游逻辑名/改名步骤 |
| `structure.properties.raw.conflict` | 同一模型属性的 typed/raw 双写 |
| `join.clause.conflict` | 同一 Join 子句的比较式与自由表达式 |
| `err.exp.ref.notfound` / `warn.exp.ref.notfound` | 当前步骤之前的字段及参数；注意 spec/wire 强度差异 |
| `err.exp.syntax` / `warn.exp.syntax` | 诊断指向的表达式闭合；不要顺便改变业务空值规则 |
| `warn.extract.dbfield` | 提取输出的真实物理列名 |
| `warn.script.placeholder` / `warn.ref.script.placeholder` | 脚本自身/模型依赖仍未完成；转正任务不能交付为完成 |
| `warn.decompile.*` | 读取回退原因与路径，判断表示差异还是语义/能力边界 |
| 退出码 2 | 先分辨命令参数、路径/I/O、启动器网络/哈希问题；不盲改 spec |

同一诊断无新证据、修改未产生有效变化时停止重复尝试，收集最小复现并换处理路径。发现明确能力边界就直接说明。修复持续消除已定位问题时继续，不设整个任务的固定三轮上限。

目录报告可同时包含脚本自身占位告警与依赖它的模型告警，这是两个影响位置。无警告不证明已连接或可执行。

## 禁止事项

- 不猜数据源、物理列和业务口径：错误名称可能仍通过离线检查。
- 不把 raw/archive 往返当字段推导：它们保留内容，不补齐业务语义。
- 不为消除报告而删除检查、占位标记或未知属性：告警消失不能证明逻辑完成。
- 不将离线通过、生成 SQL、预览零行写成“已验证可执行”：每层证据范围不同。
- 不随意重生成仅需改逻辑的 Script 模型：输出契约不变时直接维护脚本。

## 交付四项

1. **离线结果**：产物与 spec 路径、检查命令、scope、errors/warnings 数量及诊断原文。
2. **引擎证据**：执行过的检查与结果；适用的 Join 附 `--sql` 核对结论。未执行时写具体原因。原生 Sql/Script 不套用声明式 preview 能力。
3. **字段与口径依据**：分列用户已确认、源文件已声明、仍属推断的内容；推断不能冒充确认。
4. **未验证项**：外部依赖、真实执行、数据结果或设计器保存等剩余事项。转正目标仍有占位时明确未完成。

编写作者文件时查阅技能包中的 `author.md`、`unpivot.md` 和 examples 下的作者示例。宽转长步骤的 keep 为透传列，columns 为新列元数据，rows 为多行类型化表达式，emptyGroups 显式选择保留或剔除空组。

## 启动器排障

`run.py` 默认每小时最多查询一次 latest，下载并按发布元数据校验技能包，再使用该包 `release.json` 固定的二进制 SHA-256。`update` 强制查询；`TBLGEN_AUTO_UPDATE=0` 关闭自动跟踪，`TBLGEN_UPDATE_TTL_SECS` 改间隔。

`TBLGEN_BIN` 是本地覆盖，会停止远端更新查询；`update` 将明确报告未检查远端。覆盖的发布二进制仍须匹配当前包的哈希。源码中的 run.py 模板没有 release.json，开发构建直接运行 cargo 生成的二进制，不伪造已发布版本。

`TBLGEN_MIRROR` 可指定兼容的 Release 镜像，保留索引与产物布局；`TBLGEN_CACHE_DIR` 改缓存目录。哈希错误不能绕过。自动查询失败可回退已安装版本并提示；显式 update 失败退出 2。`tblgen launcher:` 前缀指向启动器问题。
