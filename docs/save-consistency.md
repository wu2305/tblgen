# 保存与执行一致性：Issue #54 首批交付与源码核验

基线为 `main@87f627e604caadee4196416975b04c41ceb025f4`，对应 [Issue #54](https://cnb.cool/wu2305/tblgen/-/issues/54) 的 M0 和 M1。源码核验及全局聚合修复已随 [PR #55](https://cnb.cool/wu2305/tblgen/-/pulls/55) 合入。公开夹具全部是合成数据。它们没有经历真实设计器保存，不是酒店失败模型的原始快照。

## 当前交付和未完成条件

| 范围 | 本批交付 | 仍需取得的证据 |
| --- | --- | --- |
| M0：坏／好离线回放 | 固定六份模型、七组输入与独立结果、十二项坏响应；共享 CI 入口；保存快照与返回类型比较器 | 真实环境捕获工具不在本批内 |
| CF-01：字符键 COUNT | 整数合同、空值/空串/空表/左连接负控；固定源码的类型转换复现；分组 Agg 和全局 Agg→Select→Output 两轮字段方法刷新；原生全局聚合与输出合同修复 | 实际界面/服务端保存的 W0→W1→W2；同版本完整引擎、实际驱动返回类型与物理提取 |
| CF-02：同源 MAX/SUM | 有序消费诊断；固定源码实际丢列与独立 QueryField 对照；`2,3 → 最大值3、合计5` 独立数学合同 | 完整引擎查询和驱动返回三列；实际保存后独立操作数没有重新合并 |
| CF-08：阶段隔离 | 服务端源码版本已由使用方确认；源码方法执行与离线、保存、执行、物理结果分别记录 | 实际前端构建和保存入口；隔离提取后 catalog 和回读 |
| CF-04：Union 字符宽度 | 有显式映射、各参与列均为已知正长度字符列时，省略的输出长度取最大值。显式收窄产生 `warn.union.length.narrow`，规格和 wire 均指向输出字段的 `length` | 交换输入后的真实长值返回、两次保存后的有效宽度、隔离提取的 catalog 与回读 |
| CF-03：Union 大小写映射 | 已在固定版本的设计器方法上复现首次刷新增加映射、再次刷新保留重复项 | 保留合法分支映射的修复、实际保存和下游取数 |
| M3～M6 | 沿用问题单 | 整图消费者回溯、保真修复、业务复算和内部平台 CI |

## 一条命令回放

先按仓库固定工具链构建，再使用同一二进制运行全部门禁：

```sh
cargo +1.100.1 build --locked
TBLGEN="$PWD/target/debug/tblgen" python3 scripts/check_author.py
```

只跑保存合同和全局聚合相关门禁：

```sh
TBLGEN="$PWD/target/debug/tblgen" python3 scripts/test_save_consistency.py
TBLGEN="$PWD/target/debug/tblgen" python3 scripts/test_author_global_aggregate.py
python3 scripts/test_save_evidence.py
```

前两组实际调用 `gen`／`author gen` 和 `check`，输出被测二进制 SHA-256。坏模型需要成功编译，并命中特定规则和路径；编译失败不能当作正确检出。全局门禁还验证空输入、后续消费者、LEFT JOIN 行多重性、输出别名和内部名称碰撞，显式拒绝 oracle 未覆盖的刷新路径。第三组攻击差分、返回合同和阶段证据：错误类型即使返回正确数字也必须失败，缺类型即使零行也不能通过，错误版本不能由后续阶段重新标绿。全部门禁不发起平台写入或提取；共享入口保留原十一组并加入全局门禁，共十二组。

固定夹具及每一正反例的目的见 [fixtures/save_consistency](../tests/fixtures/save_consistency/README.md)。作者接口只支持 SUM/COUNT，CF-02 因此使用常规 spec 的 MAX/SUM，没有改换待验收的聚合函数。

## 固定源码核验与修复

使用方已确认以 `wu2305/bi` 的 `4.20.116@0b09a0845e3e4b63febefedfecd5c657037c5729` 为服务端逻辑基线。此项不再列为未知版本。核验同时使用该提交中的设计器源码；这不等于已确认运行中前端构建或实际执行了保存请求。

私有源码按文件 SHA-256 固定，只在本地抽取并执行原方法。公开仓库保留独立编写的回归与机制说明，不包含私有生产方法正文。源码探针区分原方法、依赖替身和未执行的阶段；未知表达式、尚未覆盖的嵌套查询和不支持的入口报错，不以空结果代替成功。

### COUNT：完整字段意图与完整前序投影

仅在生成 wire 中填写 `dataType: I` 不足以保留 COUNT。设计器 Agg 候选字段来自前序字段，然后字段 builder 重放 `modifiedInfo` 中的显式修改：

- 字符操作数会重新带来字符类型、维度角色和默认隐藏状态。
- 数值操作数会重新带来原精度和默认 SUM。
- 只固定类型、长度、小数位和角色，仍然可能丢失结果名、可见性和 COUNT 函数。
- Agg 未声明的上游数值列仍会被加入候选，成为额外的可见 SUM；未选中的字符列也会新增隐藏元数据。

作者生成器据此做三项确定性修改：先 AddField 生成独立操作数，再 RemoveField 删除非分组原字段；直接 `groupFields` 标识符转大写，字段本身的拼写保持不变；每个聚合结果同时写入主元数据与七项局部编辑意图。例如：

```json
{
  "modifiedInfo": {
    "name": "key_count",
    "aggType": "COUNT",
    "hidden": false,
    "dataType": "I",
    "length": 19,
    "decimal": 0,
    "isDimension": false
  }
}
```

typed spec 的节点字段只接受这七个可选键及各自标量类型，名称和类型非空，聚合函数须为受支持的大写枚举；不允许递归对象、表达式或输入绑定。AddField 步骤的标量入参契约保持原状，不接受这份节点局部编辑表。下游投影不会继承上游的局部修改；下游显式声明的修改继续保留。包含其他设计器修改的存量节点优先局部保留为 rawNode，完整 wire 无法可逆表示时仍回退 archive，不会删掉未知内容来取得 typed 结果。

源码回放使用未手改的实际作者产物：有分组的字符 COUNT、数值 COUNT、数值 COUNT＋SUM。每例在普通属性和携带字段修改权限属性两组输入下，经过两轮完整单 Agg 的候选生成、合并、重命名、排序、字段及镜像序列化。两轮均保留全部字段合同和分组配置，没有新增、缺失或可见列顺序变化。这里传入权限属性只测试相同字段方法接收该属性的结果，没有执行真正的权限保存流程；没有模拟或宣称整图刷新、数据库执行或提取。

服务端原方法还确认：有分组时，COUNT/DISTINCTCOUNT 的结果声明为 `C` 会添加转字符串操作；`N` 会添加数值转换；`I` 保留计数表达式。因此类型漂移可能改变实际计算表达式，并非只影响显示标签。

### 同源聚合：先消费输入，后同步元数据

执行顺序为输入字段转换、聚合表达式包装、字段同步、类型转换，随后才清理隐藏非分组列。输入转换按声明顺序取走原 QueryField 并改名，不为后续同源声明自动复制。真实方法执行得到：MAX 在前时保留 MAX，SUM 在前时保留 SUM；隐藏字段在前时也会先消费输入，最终可能只留下分组列。主 `fieldsInfo` 仍可保留三个声明，所以不能用声明数量作为执行列数的证据。

独立 QueryField 对照保留三个输出表达式。物理名 fallback 若能取得另一个尚未被消费的输入，也能避免丢列。这是共享输入仍用风险告警的原因；“同一 inputField 字符串”不能直接证明每种形状都会丢列。源码方法核验记录了 24 项正反例，包含隐藏顺序、空分组、独立 fallback、COUNT 类型转换以及大小写输入失败。它们没有执行数据库；`2,3 → 3,5` 仍由独立逻辑/SQLite 对照证明，不能写成实际驱动返回值。

### 全局聚合：局部计算控制字段和显式清理

旧方案通过上游常量 marker 进入聚合分支，却未把它列入 Agg 投影。源码刷新会重新加入这个可见分组列。该失败形状及 `warn.agg.groupby.unprojected` 负控保留；不能靠减少比较字段或让 oracle 丢掉 marker 来取得通过。

新方案保持 `aggregate`、`groupBy: []` 和原有 metrics 写法，自动生成以下结构：

1. 为每项指标复制独立操作数，删除无关原列。
2. 在 Agg 中声明真实、可见的局部计算字段 `exp: "MAX(1)"`、`isAggFun: true`，不设置输入绑定或原始血缘；其名字作为内部 `groupFields` 项。
3. 保留每项 SUM／COUNT 的完整局部编辑意图。控制字段使后端进入聚合分支，聚合标记使它不成为实际 SQL 的 GROUP BY 项。
4. 紧随 Agg 生成 Select／RemoveField 删除控制字段，然后继续作者的 filter、aggregate 或输出步骤。控制值在非空输入为 1、空输入为 NULL；业务列仍是一行 COUNT=0、SUM=NULL。

源码对抗检查排除了两个近似写法：给控制字段同时绑定上游常量会留下裸查询列，不能用 SQLite 宽松接受裸列来证明 SQL 合法；把 COUNT／SUM 放进普通 Select 会走去聚合改写，不能代替全局聚合。生成器没有优先使用 Sql 节点，也没有增加作者参数、表达式或连线要求。typed 节点字段支持布尔 `isAggFun`，下游直接投影清除它和上游 `exp`；AddField 步骤不接受这份节点局部标记。

实际作者产物的字符 COUNT、数值 COUNT、数值 COUNT＋SUM，分别执行普通属性和携带字段修改权限属性两条源码轨迹，各连续两轮。重放覆盖 Agg 的候选生成、字段刷新、排序、计算字段验证控制流、序列化，以及全部后续清理、输出物化 Select 和 Output。修复后列数、列序及显式比较的字段、镜像与公共输出合同均保持；此前输出别名漂移的产物另存为失败证据。

字段合同包括名称、绑定、类型、长度、精度、角色、可见性、聚合函数、表达式、聚合标记、有效状态和局部编辑；其中布尔属性缺失与 false 按同一语义比较。另用未放宽的全文比较器检查原始源码快照：第一轮仍会增加血缘标签、空维度数组和 `invalid:false`，因此生成值到第一轮的完整文档比较为 failed；第一轮到第二轮比较通过。原始快照和全部差异均保留，字段合同通过不能表述成全文零差异。

这次还修正了两项直接投影规则：Select／Output 保留已存在的 `aggType`，新 AddField 不凭来源补上它；Output 自己记录名称、显式类型／长度／小数位、角色和可见性的局部意图，防止内部复制列名覆盖最终名称。旧产物省略的透传 `aggType` 由受限、带原值 guard 的保存提示保真往返；上游值改变时重新输出。该提示只允许 Select、Output 和顶层镜像，不能用来删除 Agg 的计算声明。

前端探针对 `MAX(1)` 的无引用结果和已知直接引用提供了明确的解析依赖替身，没有执行完整表达式解析器、真实权限保存、模型级生命周期或运行中的前端构建。Output 的物理模型引用分支可能强制同步类型和长度；本轮未提取、无物理引用的夹具不证明该分支。

服务端探针以这些实际 wire 和两轮源码快照为输入，执行原聚合和受支持 Select／Output 方法、嵌套判断及 SQL 生成，并检查中间和最终投影；独立小值 SQL／SQLite 用于核对 NULL、空输入和行值。输入独立操作数以已物化查询边界提供，SQL 对象仍有受限依赖替身，没有执行完整转换链、真实数据源或数据库驱动。源码方法证据因此不能填充实际平台 W1／W2 或查询执行栏，M1 平台验收继续保持未完成。

### 离线 oracle 的独立性

全局行值 oracle 必须先验证真实控制字段及其输入绑定边界，再计算其值，并实际执行 RemoveField。旧未投影 marker 仅保留数学负控，不再被刷新 oracle 接受。COUNT(*)、NULL 变零、控制字段丢失和省略清理均有反例；不支持的表达式或刷新路径明确报错。

Decimal 求和使用独立、足够精度与指数范围的上下文，防止默认 28 位精度或调用方设置截断结果。大整数、超过 28 位的小数、极端数量级和消去结果独立检查，不以 SQLite 浮点作为精度证据。输出局部编辑意图的合同断言与数学行值 oracle 分开；行值或名称映射通过不等于真实设计器刷新通过。

## 聚合诊断及边界

| 规则 | 证据来源和范围 | 正确对照 |
| --- | --- | --- |
| `warn.agg.count.type` | 有效分组分支内，主 `fields` 中可见、未过滤、无表达式、非分组的 COUNT/DISTINCTCOUNT 声明非数值结果 | 字符输入合法；结果 `I` 或数值 `N` 不报此告警；真实表达式留给独立类型验证；直接字段的 stale `isAggFun` 不构成豁免 |
| `warn.agg.inputField.shared` | 已知单前序中按 qualified 输入、普通输入、物理名 fallback 顺序分析来源消费；后续可见或分组结果已无独立输入 | 隐藏、表达式、分组和默认聚合字段都能先消费输入；后置隐藏非分组结果或能独立产生结果的表达式不直接断言丢列；独立 fallback 不报警 |
| `warn.agg.groupby.empty` | 所有 group 项都为 Java blank，但仍有有效显式聚合声明 | 此分支执行透传及类型转换，不能当全局聚合；无显式聚合的普通透传不报警 |
| `warn.agg.groupby.unprojected` | 已知前序存在直接分组引用，但 Agg 未投影对应字段 | 提醒设计器可能新增分组列；复杂映射与未知来源不猜测 |
| `agg.groupby.missing` | 有分组时，可见的直接维度投影缺少对应分组键。后端对 `[来源].[字段]` 取末段，以原始大小写查 `groupFieldsMap`，再以大写名称匹配投影 | 直接分组键跳过映射。限定键可使用映射目标，也可直接匹配末段字段名。设计器新增列的风险仍只按直接引用提示 |
| `agg.groupfields.invalid` | wire 中显式提供的 `groupFields` 需要是数组，非空项需要是字符串。容器错误指向该属性，条目类型错误指向数组下标 | 缺省、空数组、数组中的 null 和 Java 空白字符串均按 loader 的空分组处理。混合数组保留其他非空分组项 |
| `agg.groupfieldmap.invalid` | wire 中的 `groupFieldsMap` 容器无法作为映射读取、值无法转换为字符串，或限定分组命中 null 目标 | 读取 wire 时未被引用的 null 映射值可保留。typed spec 的映射值由已有 schema 限定为字符串 |
| `agg.aggtype.invalid` | loader 保留主字段的非 blank aggType 不是精确的大写枚举 | 镜像不作为 loader 输入；不把任意大小写归一为合法函数 |
| `agg.count.inputField` | 有分组 COUNT/DISTINCTCOUNT 的有效输入，在已知非空前序主字段中没有精确匹配 | 源码的原类型 map 大小写敏感且不接受物理名 fallback；隐藏、分组、表达式不豁免该访问；空分组或未知前序不作此断言 |

`warn.*` 是风险告警，`check` 仍可退出 0；精确的 loader 枚举和 COUNT 输入错误是硬错误。检查器只分析已知字段，不重建完整后端查询，也不把主元数据列表当作已证明的实际投影。无告警不代表复杂表达式、保存或执行安全。

对比基线，字符 COUNT 声明为 C、共享输入的 MAX/SUM 都曾获得空诊断。修订后分别定位至主字段的 `dataType` 和后续消费字段的实际来源属性；typed spec 诊断映射回原节点。合法有分组 COUNT 和独立输入对照保持零诊断。未投影全局 marker 现在有明确风险告警，不能继续把其空诊断当作稳定性证据。

## Union 字符列的生成与检查

`UnionAll` 和 `Union` 的显式映射逐列绑定各输入。以同一映射行的 `C(8)` 和 `C(40)` 为例，省略输出长度时两种输入顺序均生成 `C(40)`。输入别名和原始字段仍按首个非空映射格确定。显式输出 `C(8)` 会保留，并在字段长度处报告较宽输入。此提示表示声明的容量差异，物理截断需要隔离提取与回读来验证。

空映射格不贡献长度。有歧义的字段名、隐藏字段、混合类型、缺少正整数长度及旧式无映射 Union 沿用原有推导路径。反解保存模型时，显式长度、已有局部编辑与受支持的省略表示仍参与完整文档往返校验。

同版本设计器的 Union 方法在两个上游都显示 `RevPAR` 时，首次刷新会把单行 `[RevPAR, RevPAR]` 扩成两行，新增 `[REVPAR, REVPAR]`，输出名出现 `RevPAR(1)`。第二次刷新保留两行。仅将映射格写作 `[REVPAR, REVPAR]` 的对照连续两轮均只有一个输出，显示名仍为 `RevPAR`。`[REVPAR, null]` 与 `[null, REVPAR]` 则各有独立的输入绑定，必须保留。这些观察来自固定源码的方法回放；实际保存与下游取数仍待验证。

## 完整保存快照差分

```sh
python3 scripts/save_consistency.py diff W0.tbl W1.tbl
python3 scripts/save_consistency.py diff W1.tbl W2.tbl
```

返回 JSON 指出首个及其余差异的 JSON pointer。比较整个文档，包括主字段和镜像、字段顺序、可见性、输入绑定、聚合函数、Union 映射、原始血缘、`modifiedInfo`、物理字段和用户配置；不删除未知内容，不重建字段列表。

默认只忽略 `/dataFlow/nodes/<节点>/lastModifyTime` 的非负整数变化、增加或移除。其他位置的同名键、字符或布尔值不会被忽略。平台补入其他元数据时先报告差异，不能把这些补入内容自动视为安全。

阶段审阅支持一项精确、主动声明的属性动作：`/properties/modifyDbTableEnabled`。值必须是布尔值或不重复的 `field/index/constraint` 权限数组；不能放宽整个 properties 或字段对象。`modify-schema/W1` 必须从未开启字段修改到开启字段修改，声明的旧值、新值必须与快照一致。普通保存和第二次保存都不允许借此隐去变化。

## 原始返回合同

```sh
python3 scripts/save_consistency.py result expected.json rows.stdout
```

`rows.stdout` 使用已有预览入口的原始 JSON 形状：`{"ok":true,"result":{"columns":[...],"rows":[...]}}`。不根据名称重排，不补缺列，不合并重复列，不从返回值猜测字段类型。`expected.json` 由独立预期编写，例如：

```json
{
  "scope": "合成输入：同组两条非空字符键",
  "fields": [
    {"name": "groupkey", "dataType": "C", "driverType": "text"},
    {"name": "key_count", "dataType": "I", "driverType": "int8"}
  ],
  "rows": [["g", 2]]
}
```

此处 driverType 是示例驱动标识，必须按固定数据库／驱动的实际捕获值填写，不能从 tblgen 的 `I` 推断成 `int8`。捕获接口未返回驱动类型时保留未验证，不补造元数据。单独 `result` 可比较较窄的显式字段合同；阶段 `audit` 只有完整声明并返回驱动类型时，才允许执行比较达到 passed。

原始列名、个数、顺序必须完全一致。声明的 `dataType`、`driverType`、长度、精度、物理名、角色和可空属性分别比较。缺元数据为 `unverified`，不一致为 `failed`，即使没有返回行也照样检查。

行无排序承诺时比较带重复计数的多重集。NULL、零、布尔、字符串相互区分；I 必须是 JSON 整数，N 可用整数或精确 Decimal，但整数与小数 token 不互换。预期和实际均用精确 JSON 解码，不经过 float，不四舍五入；不同驱动编码需要另立明确合同。`nullable:false` 与预期 NULL 自相矛盾时拒绝输入。

## W0/W1/W2 证据审阅

```sh
python3 scripts/save_consistency.py audit manifest.json
```

manifest 的字段如下：

| 字段 | 内容 |
| --- | --- |
| `schema_version` | 整数 1 |
| `case_id` | 当前合成或平台用例的稳定名称 |
| `provenance` | `synthetic` 或 `platform`；合成来源始终保留此标签 |
| `expected` | 上一节的独立返回合同 |
| `baseline` | W0 的 `{path, sha256}`；SHA 必须对应原始文件字节 |
| `versions` | `tblgen_commit`（40 位）、`tblgen_binary_sha256`（64 位）、`frontend_build`、`backend_build`、`database_dialect`、`database_version`、`model_version` |
| `saves` | 可供审阅的 `ordinary/W1`、`ordinary/W2`、`modify-schema/W1`、`modify-schema/W2` 记录 |
| `executions` | 可供审阅的 `W0` 及上述四个阶段的原始执行响应记录 |

每份保存记录包含 `case_id`、`stage`、`parent_sha256`、`wire:{path,sha256}`、`versions`；只有 `modify-schema/W1` 可有 `intentional_changes:[{path,before,after}]`。每份执行记录包含 `case_id`、`stage`、`wire_sha256`、`response:{path,sha256}`、`versions`。路径相对于 manifest。未提供阶段不填假的 passed，留空后报告会列为 `not_run`。

每个保存步骤检查前一快照 SHA；执行响应必须绑定对应 wire SHA。实际 wire 的根 `version` 还必须等于声明的 `model_version`，仅复制相同版本声明不能通过。前驱版本未核实时，同一路径后续阶段继承 `unverified`。响应哈希不符、case/stage 不匹配、读不到文件或缺失版本，都不能变为比较通过。不同版本取得的结果应分开建 manifest。

当前工具只审阅本地提供的证据，不能独立证明提供者实际执行了保存或查询。它还没有物理提取捕获适配器，物理各阶段固定为 `not_run`，`platform_verified` 固定为 false；不会接受一段成功的查询响应代替 catalog 与提取回读。因此本版本 `audit` 整体返回 failed 或 unverified，不产生“平台全部通过”。

三个命令统一：0 表示该比较合同通过，1 表示观察到不一致或仍有未验证项，2 表示输入／文件／合同格式错误。`audit` 因物理轨尚未实现总是非零，这是明确的覆盖边界；离线 CI 使用上面的两组回放测试，而非要求平台验收绿灯。

## 首次平台验证的执行顺序

1. 沿用已确认的服务端源码基线，记录实际前端构建、工具二进制、数据库及模型版本；若环境升级，再核对版本对应关系。
2. 用合成数据分别建立普通保存和开启字段修改权限两条轨迹；每条保存后重新读取服务端 wire，重开后再次保存。
3. 对每一份 W0/W1/W2 取得同版本编译和查询响应，保留原始列序、驱动类型及行值；COUNT 不得换成 COUNT(*)，MAX/SUM 必须各占一列。
4. 在隔离项目和一次性 schema 增加提取适配器后，再核对 catalog、回读和第二次提取。现有查询预览不能补填这一步。

通过以上实测才可关闭对应 M1 平台路径。M2 的 Union 与 M3 的消费者回溯继续按问题单推进，本批不自动修改存量业务模型。

## M2 显式 Union 的关系运算与设计器候选字段

`TBLGEN=$PWD/target/debug/tblgen python3 scripts/test_union_semantics.py` 属于常规离线门禁。测试用手写的位置元组和多重集核验真实 gen 与 typed 反解再生成的 wire，覆盖两分支交换、同名字段分列、不同输入列序、长字符、缺列补 NULL、实际 NULL、整数与精确小数、Union 去重、UnionAll 保留重复和后继 Select。检查器接受的三种变异会改变行或列。独立返回比较和整份 wire 差分分别定位这些变化。

在 BI 4.20.116 的固定提交下，`nodeimpl.ts:3026–3199` 先刷新映射，再按首个非空分支稳定排序，以首个来源创建字段、提升类型及长度、分配重名后缀。缺少 visible 时 Java 查询装载默认为可见，而设计器 getFields 跳过该行。新告警 `warn.union.refresh.visibility` 定位缺失属性。需要保留的行显式写 true。设计器以大写名称构建集合，却用映射格原拼写删除元素；`warn.union.refresh.mapcase` 指出可唯一解析到可见字段的 ASCII 混合或小写格。修复格值时保持来源分支、空格位和显示字段名。两个同名来源可以合法产生两个独立列。

查询端 `DwDataFlowNodeContributor_union.java:56–193` 用首个非空来源别名与字段名建立映射键，按输出字段序分别整理各分支，缺列通过目标类型的 NULL 表达式补齐，最后以第一分支的查询列绑定结果。`DwDataFlowFieldHelper.java:80–109,142–145` 在来源类型不同且能找到目标查询字段时设置转换表达式。查不到字段会跳过转换，所以行 oracle 的精确数值合同不能证明某一数据库发出了 CAST。

有私有仓库时运行下面的两次刷新回放。Node 24 执行从固定 git blob 抽取的三个设计器原方法。替身仅提供上游字段视图、别名、就绪状态和克隆。11 组对照检查两轮候选字段，再用真实 gen 的数值 Union 输入原方法，将候选合同重新生成 wire，验证完整差分、typed 往返和 Output 行值。亦可将 BI_SOURCE_ROOT 设为对应 nodeimpl.ts 的本地路径，探针会验证 Git blob 身份。

```sh
cargo build --locked
export TBLGEN="$PWD/target/debug/tblgen"
BI_SOURCE_ROOT=/path/to/bi python3 scripts/test_union_designer.py
```

候选刷新与服务端 W1/W2 保存分别取证。当前没有真实保存响应、数据库驱动返回或物理提取证据；普通及字段修改两条平台路径继续使用 audit manifest 登记。

### new dsl：Join 输出和定点 Union

`new dsl` 以第一条 ON 的左表为主表。省略 `--fields` 时只输出主表字段；显式列按指定顺序输出。Join 保留匹配输入与原有行粒度，Select 才执行列裁剪。多对一、多对多、复合键不会因右表没有输出列而变成存在性判断。Semi/Anti 的右表只用于匹配。FullJoin 右侧独有记录的左键为 NULL，按统一键汇总须另外显式计算。这里的列裁剪以生成时读取的源模型为准；源表增列后重新生成。

定点 Union 只在全部已绑定的操作数都给出了 N 类型和有效精度、小数位时推断：整数位、小数位各取最大，再相加得到总精度。缺少元数据或混合类型时不猜精度；`check` 提示 `warn.union.precision.unknown`。显式合同不被改写，容量不足报 `warn.union.precision.narrow`。未指定具体物理目标时不假定数据库的最大精度；计算在可表示范围外则终止。推断值同时写入本字段的 `modifiedInfo`，不依赖设计器沿用缓存。

`scripts/test_new_join_refresh.py` 以真实生成的 wire 进行两轮有界刷新模拟，用 SQLite 核对重复匹配与 FullJoin 不匹配行；`test_union_semantics.py` 用 Decimal 比较行值与重复次数。前者不是运行中的 BI 设计器，后者不等同于物理库抽取或完整的 Union 设计器保存。
