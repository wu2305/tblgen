# N7 通用 N3／N4 只读引擎验证

集成版本 `6db58aca6dfe3b5f4030d57a4290171159007e64`，聚合修复 `0edabf8cad6dbe1f18b28a436cc2986600d94e57`。2026-12-03 在两个版本分别构建并实跑。集成版本 12 个模型各执行一次 SuccBI `preview --sql` 和 `preview --rows 10`，全部成功。两个版本对应的 12 份 SQL 文本逐一相同。

## 合成输入与实际结果

只读三个固定的 PostgreSQL 系统模式名。CASE 把它们映射为行号 1、2、3；金额 40、40、NULL；均价 100、200、NULL；权重 1、9、0。作者 spec 的 ModelTable 叶子在本地替换为固定种子，其余作者生成的算子原样通过现有 gen 和 check。脚本将实际行与手写预期按多重集比较，保留 NULL 和重复行。表中以行号排序展示。

| 场景 | 独立预期与引擎实测（相同） |
|---|---|
| 非空金额过滤 | (1,40)、(2,40) |
| 全局 SUM、COUNT(金额)、COUNT(行号) | (80,2,3) |
| 按金额分组，再对同一列求 SUM 和 COUNT | 40 组 (80,2,2)；NULL 组 (NULL,0,1) |
| 空输入 | 全局一行 (NULL,0,0)；分组零行 |
| 加权均价 | (100×1 + 200×9) ÷ (1+9) = 190；返回 (1900,10,190) |
| 双键 LEFT JOIN | (1,10)、(2,20)、(3,NULL)。前两行第一键相同、版本不同 |
| 维侧重复键 | 4 行，行号 1 分别匹配 10 和 30。many-to-one 声明没有证明数据唯一 |
| 两条左键为 NULL 的记录、另一条无匹配 | 3 行全部保留，三个结果均为 NULL |
| 同一路径两次和独立带条件别名 | 2 个 LEFT JOIN；两个角色的值依次为 (10,10)、(20,NULL)、(NULL,NULL) |
| 右侧 rate=10 | 放入 ON 得 (1,10)、(2,NULL)、(3,NULL)；后置 WHERE 仅得 (1,10) |

旧实现全局 Agg 返回明细，同一字段的 SUM 和 COUNT 还会折叠。修复后每个指标读取独立操作数。全局 Agg 声明一个不投影的标记，实测 SQL 有 SUM 和 COUNT，且无 GROUP BY；显式分组才有 GROUP BY。

## 复跑

解压 ZIP，将 `N7_BUNDLE`、`TBLGEN_REPO`、`BI_WORKSPACE` 和 `SUCCSYNC_RUN` 分别设为解压目录、固定集成版本的源码目录、已配置的 DEV 工作区、succsync v0.1.5 的 run.py 绝对路径。工作区需有可读取的 defdw PostgreSQL 系统目录、package.json 和 projects/DEV/data/tables。使用现有的预览凭据。

```sh
test "$(git -C "$TBLGEN_REPO" rev-parse HEAD)" = 6db58aca6dfe3b5f4030d57a4290171159007e64
cargo build --locked --manifest-path "$TBLGEN_REPO/Cargo.toml" --target-dir "$TBLGEN_REPO/target"
(
  cd "$BI_WORKSPACE" || exit 1
  TBLGEN="$TBLGEN_REPO/target/debug/tblgen" SUCCSYNC_RUN="$SUCCSYNC_RUN" \
    N7_REPORT="$N7_BUNDLE/replay.json" python3 "$N7_BUNDLE/preview_author_foundation.py"
)
```

脚本从当前 DEV 配置向子进程传入 SUCCSYNC_SERVER，每个场景在临时目录使用独立目标名。ZIP 中的 preview-results.json 保存集成版本返回的 SQL、列名、实际行、预期与比对结果。验证范围为这组固定数据的逻辑查询。未写入服务端模型，未运行物理抽取，未读取酒店数据。实际行已由服务器返回，无需本地 PostgreSQL 替代执行。
