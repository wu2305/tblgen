# 酒店合同独立只读预览

`scripts/preview_hotel_contracts.py` 为 ISS-01／ISS-02 提供独立入口，固定检查
`original/daily`、`original/channel`、`dev-aligned/daily`、`dev-aligned/channel`
四项。日经营原合同固定 42 列，渠道原合同固定 5 列；原合同与 DEV 对齐后的变体分别保存输入、预览和结果。
入口只调用 Succsync `preview --sql`、`preview --rows N`，不传 `--columns`，不执行 extract，不替换源节点，不重写模型。

## 当前证据与未完成项

[现有检查点记录](author-checkpoint-validation.md) 声明十九个通用合成场景已实机通过；同一记录中，
酒店原合同返回日经营 39/42 列、渠道 2/5 列，六个输出 dbfield 对齐 DEV 后返回 42/42、5/5 列。
酒店这次对照限一行，只证明记录中的逻辑列名和顺序，没有证明六个替代字段业务等价。
[作者进度记录](author-progress.md) 列出的缺失逻辑列是日经营的出租间夜、营业收入、房费收入，
以及渠道的客源渠道、间夜数、平均房价。本入口不推测它们实际对应的六对物理字段。

`preview_author_foundation.py` 注册的十九项是通用合成场景，并会用固定种子替换 ModelTable。
它不读取这四份酒店输入，其通过不能关闭酒店验收。酒店入口的离线回归也不能增加新的实机证据。
本次交付没有可用的 DEV 服务，没有执行真实酒店预览，没有读取或确认 DEV 字典，也没有确认合同变更。

## 私有 manifest

从 [纯合成配置示例](../examples/hotel-preview-manifest.example.json) 建立自己的私有 JSON。
示例的列名、物理字段、文件路径及哈希全是占位数据；`example_only: true` 禁止它进入 live 模式。
示例不包含真实作者文件、实际酒店数据或六对私有映射。

| 配置 | 约束与含义 |
| --- | --- |
| `schema_version` | 固定为整数 `1`。 |
| `example_only` | 必须显式声明。真实私有配置为 `false`；合成示例为 `true`。 |
| `compiler_binary`、`preview_launcher` | 每项都给出 `path` 和完整小写 `sha256`。launcher 是由当前 Python 调用的 Succsync `run.py`。 |
| `models.daily`、`models.channel` | 必须同时存在，不能为空或换成十九个通用 case。 |
| `models.<model>.target` | 原合同实际目标的 `datasource`、`dbSchema`、`dbTableName`，两种变体共用该声明。与每份 `.tbl` 的 properties 精确核对。 |
| `models.<model>.fields` | 原合同的完整有序字段数组，分别 42、5 项。每项必须有 `name`、`dbfield`、`dataType`；已声明的 `length`、`decimal`、`isDimension` 一并填写。不能按本次返回结果删减原合同。 |
| `mapping_diff` | 六项显式差异，daily/channel 各三项。每项填写 `model`、`name`、`original_dbfield`、`dev_aligned_dbfield`。原物理字段必须等于原合同；不得重复或给出相同的新旧值。 |
| `mapping_diff[].evidence` | 尚无证据时为 `null`。已有字典、SQL／来源核对或业务签收资料时，提供该私有文件的 `path`、`sha256`。入口记录其身份，不将“文件存在”推定为业务等价。 |
| `cases` | 固定四项，每项分别声明 `variant`（`original`／`dev-aligned`）、`model`（`daily`／`channel`）。空、缺失、重复或额外 case 均失败。 |
| `cases[].compiled` | 对应的 `.tbl` 路径、SHA-256。四个实际路径必须不同，每个模型的原合同与 DEV 变体哈希必须不同。 |
| `cases[].author` | 若保留作者输入，填写其路径、SHA-256。只有既有编译产物时可以省略；这不意味着其编译来源已证明。 |
| `cases[].sources` | 非空的源声明文件 pin 数组。为每组输入列出真实依赖的声明及哈希；重复清单失败。不复制、不修改源文件。 |
| `cases[].expected_rows` | 可选的独立样本 oracle 文件 pin。未提供时，业务样本值明确为 `unverified`。 |

路径相对于 manifest 所在目录解析，也可以用绝对路径。所有 pin 都会核验文件字节，预览结束后再次核验，
包括 manifest、工作区配置、模型、作者、源声明、可选 oracle、编译器、launcher 及映射证据。
运行脚本及其 `author_test_support.py` 的 SHA、可取得的 checkout 身份、实际 Python 二进制 SHA 也进入报告。

DEV 变体的期望字段从原合同复制，只应用 `mapping_diff` 中明示的六个 dbfield 变化。
逻辑列名、列序、类型、精度与其他字段保持原合同声明。因此不能用 DEV 的返回字段重新定义原合同，
也不能把 DEV 编译文件换名后当原合同输入：入口还会核对每份编译文件唯一 Output 的原始 `fields`。

源清单是验收人提供的声明清单。脚本不声称它已审计整个依赖闭包，不把文件哈希当成实时数据库字典或数据快照，
也不声称一个给定二进制哈希就证明现有 `.tbl` 由该二进制生成。应另保留实际生成命令和构建来源记录。

## 准备实际模型与只读复跑

在已配置且 `package.json` 当前项目明确为 `DEV` 的 BI 工作区准备四份模型。
编译产物必须位于这个工作区的 `projects/DEV/data/tables` 中，以满足现有 Succsync 的项目路径解析。
可在不同子目录保留原合同与 DEV 变体；模型的目标物理表名以合同为准，不能为凑列数更换目标表。

如果输入是 `.author.json`，先独立使用固定编译器生成四份 `.tbl`。以下路径只是本地布局示例；
作者中的相对 source 引用必须相对于实际 model-path 正确解析，原 source 声明应已在对应位置：

```sh
HOTEL_MODELS="$BI_WORKSPACE/projects/DEV/data/tables/hotel_acceptance"
mkdir -p "$HOTEL_MODELS"
"$TBLGEN" author gen "$HOTEL_PRIVATE/original-daily.author.json" \
  --model-path "$HOTEL_MODELS/original-daily.tbl" -o "$HOTEL_MODELS/original-daily.tbl"
"$TBLGEN" author gen "$HOTEL_PRIVATE/original-channel.author.json" \
  --model-path "$HOTEL_MODELS/original-channel.tbl" -o "$HOTEL_MODELS/original-channel.tbl"
"$TBLGEN" author gen "$HOTEL_PRIVATE/dev-aligned-daily.author.json" \
  --model-path "$HOTEL_MODELS/dev-aligned-daily.tbl" -o "$HOTEL_MODELS/dev-aligned-daily.tbl"
"$TBLGEN" author gen "$HOTEL_PRIVATE/dev-aligned-channel.author.json" \
  --model-path "$HOTEL_MODELS/dev-aligned-channel.tbl" -o "$HOTEL_MODELS/dev-aligned-channel.tbl"
```

已有 `.tbl` 时直接固定原文件字节，不要求重新编译。填入完整原合同、真实目标、六项经实证整理的差异，以及
全部文件 SHA-256。可以用 `sha256sum` 取得字节哈希；不使用示例中的假哈希，也不把实际私有配置提交到工具仓库。

先检查配置结构，再执行只读预览。每次使用新的报告目录：

```sh
python3 "$TBLGEN_REPO/scripts/preview_hotel_contracts.py" \
  --manifest "$HOTEL_PRIVATE/hotel-manifest.json" \
  --report-dir "$HOTEL_PRIVATE/manifest-check" --check-manifest

python3 "$TBLGEN_REPO/scripts/preview_hotel_contracts.py" \
  --manifest "$HOTEL_PRIVATE/hotel-manifest.json" \
  --workspace "$BI_WORKSPACE" --rows 1 \
  --report-dir "$HOTEL_PRIVATE/preview-run"
```

`--check-manifest` 只校验 JSON 配置的固定范围与合同形状，不读取 pin 指向的文件，不验证其哈希，不请求服务。
live 运行前会检查全部文件、哈希和 DEV 配置；未通过时保留失败报告，并且不发出预览请求。
脚本沿用工作区所选服务器，设置 `SUCCSYNC_AUTO_UPDATE=0`，使用既有凭据；不额外执行服务端写操作。
每次预览默认超时 60 秒，可用 `--timeout` 指定 1–600 秒；行数范围为 1–10000，默认一行。

脚本不会自动将输入复制到临时模型、替换成合成数据、改物理列或调整返回列序。
即使某项 SQL 或行预览失败，也会继续保存其他固定项的结果，不以最后成功项覆盖前面的失败。

## 报告、比较规则与退出码

报告目录必须不存在或为空，已有报告不会被覆盖。目录使用 `0700`，写入文件使用 `0600`。
结果与原始 stdout/stderr 可能包含私有 SQL、业务值或服务诊断，应保留在指定的私有证据目录。
终端只输出报告位置、退出码、checkpoint 状态和 `closed`，不打印原始业务返回。

每项子目录都保留 `sql.stdout`、`sql.stderr`、`rows.stdout`、`rows.stderr` 的原始字节。
成功 SQL 另存 `query.sql`。`report.json` 保存每次实际 argv、cwd、时间、退出码、原始文件 SHA，
完整 SQL、原始 `columns`、原始 `rows`、逐位置的结构检查和所有输入身份。无效 JSON 和超时的部分字节也保留。

| 检查 | 通过条件及证据边界 |
| --- | --- |
| 编译产物合同 | 唯一 Output 的 `fields` 按原序精确满足配置的名称及全部已声明元数据，目标 properties 相同。此项证明本地声明。 |
| SQL 预览 | 进程退出 0、JSON `ok` 严格为 `true`、存在非空 SQL。保存 SQL 供人工核对；不声称自动证明 Join、日期或 NULL 语义。 |
| 原始列序 | 直接比较 `result.columns` 中每个对象的 `name` 与合同顺序。缺列、重复列、额外列、颠倒顺序均失败。没有客户端名称重排。 |
| 返回元数据 | 直接比较 `dataType`、`dbfield` 及合同已声明的 `length`、`decimal`、`isDimension`。已返回但不等则失败；缺失或为 NULL 则 `unverified`。不把未知 `type` 等别名猜成 `dataType`，不推测精度。 |
| 行形状 | rows 必须为数组，每行宽度等于原始返回列数，不能超过请求 limit；空结果仍需正确列合同。 |
| 样本业务值 | 默认 `unverified`。提供独立 oracle 后，按原始列序比较有类型的行多重集，保留重复行、NULL 和数值边界。此项仍限该样本范围。 |
| 业务粒度 | 始终 `unverified`；有限行预览不证明业务键唯一性、Join 基数、源记录完整性或永久粒度。 |
| 六字段业务等价 | 始终 `unverified`；配置与证据文件 pin 只记录资料身份，须逐项业务签收。 |

返回元数据不同于编译文件的声明元数据；不能用本地 Output 的类型或 dbfield 补充服务器没返回的值。
完整返回结构的 `structure.status` 只有在所有已声明属性都有返回且一致时才为 `passed`。

默认退出码对应**预览检查点**：四项都必须完成 SQL 和 rows 预览，本地合同完整通过，原始名称／列序通过，
没有已观察到的元数据、行形状或已配置样本值错误，才退出 0。没有返回的元数据和没有提供的 oracle
仍是 `unverified`，不会被算成已验证。任何原合同失败都使整次运行退出 1，即使两个 DEV 变体通过。
空清单、缺项、重复项、哈希不匹配、运行中输入变化和服务失败也退出非零，并保留报告。

**退出 0 不等于酒店合同验收闭环。`closed` 始终为 `false`。**
本入口不会自动关闭 N7／issue #50。实际签收还需要原合同本身通过，或正式确认合同变更；完整类型／精度／物理字段证据；
六处映射的业务解释与确认；以及有范围的独立值、基数和粒度验证。十九项通用预览、DEV 变体通过、
本地声明通过、合成 mock 通过都不能替代这些条件。

### 可选样本 oracle

`expected_rows` pin 指向这样的私有 JSON：

```json
{"scope": "明确的受控数据快照、过滤范围和预览样本", "rows": [[1, 2, 3, 4, 5]]}
```

行宽必须与该模型的真实合同相等；上例仅说明 JSON 形状。`scope` 不能省略或留空。
I/N 只接受有限 JSON 数值或 NULL，布尔值、数值字符串和容器不能混成数字；I 必须为整数值。
JSON 小数直接按十进制 `Decimal` 解析，报告也按原精确数值写出，不经过二进制 float。
1 与 1.0 按精确数值相等，未应用容差或四舍五入；大整数附近的小数不能舍入后冒充 I。
C/D 接受字符串或 NULL；D 只作精确文本比较，
不证明时区或日期转换。未知 dataType 的样本比较为 `unverified`。行按多重集比较，不丢弃重复值。
原始列序检查独立存在，样本比较不会对返回列按名称排序。

无确定排序的有限预览可能返回不同样本，应先定义可复现的数据范围；不能把任意第一行当成稳定 oracle。
本入口不推定服务器返回了某个源快照的全部行。

## 离线回归

```sh
python3 scripts/test_hotel_preview_results.py
```

回归只创建临时合成 .tbl、source、author、launcher/二进制身份占位文件和响应；不会编译或执行这些占位文件，
不会调用真实服务。覆盖固定 42/5 和四项清单、三加三映射、缺失原合同、重复 case、原合同 39/2 而 DEV 42/5、
原始列序、已返回元数据错误／缺失、DEV 文件冒充原合同、样本类型和重复行、输入哈希变化、无效 JSON、
超时部分输出、原始证据保留及独立关闭状态。

也可以用 `--offline-responses DIR` 重放合成响应。目录下固定四个子目录：
`original-daily`、`original-channel`、`dev-aligned-daily`、`dev-aligned-channel`，各含 `sql.stdout`、`rows.stdout`。
文件是与当前 Succsync 相同的 `{"ok":true,"result":...}` JSON 信封；行响应内含 `columns` 与 `rows`。
此模式仍核对 manifest、输入字节、合同和工作区，但完全不运行 launcher；argv 只是计划命令，`executed:false`。
报告 `evidence_kind` 固定为 `offline-mock`，保留 fixture SHA，`closed:false`。它只能验收脚本行为，不能作为实机结果。
