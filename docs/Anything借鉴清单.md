# 借鉴 Anything 的取舍清单

> 状态：P0-2（过滤在截断之前）已完成 2026-12-29；P0-1（多词 + 目录词 + 同现短语 + 新近度）已完成 2026-12-30；P0-3（拼写容错）已完成 2026-12-30；P2 查询语法补缺（否定 + `in:` + `|`/`OR` + `regex:` + 通配 + `content:`）已完成 2026-12-30。落地在 `flint-core`（`SlabIndex::search_where` / `search_terms` / `search_groups` / `scan_all`、`typo`、`query_syntax`）、`flint-plugin-files`、`flint-plugin-content` 与 `flint-host`（`Provider::wants`）。

### P2 查询语法补缺（三）：通配 + `content:` 落地记录（2026-12-30）

- **通配 `*`/`?`**：含 `*`/`?` 的词进 `filters.globs`（`-*.rs` / `NOT *.rs` 进 `negated_globs`）；`query_syntax::glob_matches(pattern, name)` 纯函数，匹配整名 / 去扩展名整名 / 单个完整词（`*` 任意长、`?` 一个字符，大小写折叠），即 Anything 的"whole name 或 whole word"语义。文件插件在 `accept` 里逐条检查（与 `regex:` 同位置），只有 glob 没有词时走 `scan_all` 全名扫描。
- **`content:`**：`query_syntax` 新增 `filters.content`；文件插件见到 content 词直接返回空（只有名字，没有内容索引）；内容插件 `search_scoped` 用 `count_ci` 只查 `doc.text`（不查名字），plain 词仍按"名字或内容"匹配，`-`/`!`/`NOT` 词两者都不匹配，glob 也按名字收窄。
- **路由**：`Provider` trait 新增 `wants(&self, query)`（默认 `unscoped()`）；内容插件覆盖为"查询文本含 `content:` 时响应"，引擎的无 keyword 分支用 `wants` 过滤 provider。于是全局输入 `content:invoice` 会路由到内容插件。
- 门禁：626 测试通过（新增 13 个：query_syntax glob 解析 1 + glob_matches 1 + content 解析 1、files 2、content 4）；fmt / clippy 干净；真实索引 `f *.pdf` 277ms、`f rep?rt` 348ms（scan_all）、`f showcase *.pdf` 6.8ms、`content:report` 6.97ms。

### P2 查询语法补缺（二） 落地记录（2026-12-30）

- **`|` / 大写 `OR`**：`a | b c` 解析为 `groups = [[a, b], [c]]`——组间 AND、组内 OR（Anything 语义）；小写 `or` 是普通词。`SlabIndex::search_groups(&[&[&str]], ...)` 实现组语义（组内任一词命中名或目录，至少一组命中名），`search_terms` 是单元素组的特例。`filters.text` 不含 `|`（高亮不受影响）。
- **`regex:`**（别名 `re:`）：模式按原样存进 `filters.regexes`（core 不依赖 regex），插件里用 `RegexBuilder` 编译（case-insensitive、size_limit 8MB）；无效模式记 warn 并返回空，不把窄查询变成全盘。`regex:` 可与词同用（accept 里检查，收窄词的结果）；单独用（无词）走 `SlabIndex::scan_all` 全名扫描（73 万条 ~25ms），不是按键路径。
- 插件 `accept` 闭包统一走 `filters.matches` + regexes 检查；typo 纠错保持 groups 结构（组内词逐一修正）。
- 门禁：617 测试通过（新增 8 个：OR 分组 2、小写 or 1、`regex:` 解析 1、search_groups 2、插件 2）；fmt / clippy / bench 与基线持平（`a` 3.2ms、`chrome` 10.8ms）。

### P2 查询语法补缺 落地记录（2026-12-30）

- **否定**：`-word` / `!word` / 大写 `NOT word`（小写 `not` 是普通词）、`ext:!tmp` / `kind:!folder`、`NOT ext:pdf` / `NOT kind:folder`。被否定的词从 `filters.text` 移除，不参与搜索，只在 `matches()` 里拒绝命中。引号短语不做否定（`NOT "..."` 是搜索短语）。
- **`in:`**：相对文件夹名 `in:video` 按目录组件匹配（`/Movies/video/2026` 命中、`/myvideos` 也命中——组件含词即算，等同文件夹名匹配）；绝对路径 `in:/mnt/video`、`in:~/x` 走 `path:` 前缀语义。filter-only 查询（无搜索词）仍按设计返回空。
- 插件 `accept` 闭包已统一走 `filters.matches`，新过滤字段自动接入扫描，零额外接线。
- 未做：`|` / 通配 / `regex:` / `content:` / 矛盾检测——按需再说。
- 门禁：609 测试通过（新增 6 个 query_syntax 测试：否定三符号、小写 not、`ext:!`、`kind:!`、`NOT ext:`、`in:`）；fmt / clippy 全绿。

### P0-3 落地记录（2026-12-30）

- `flint-core::typo`：Damerau-Levenshtein 距离（含相邻换位），`Dictionary`（名字→词频，`all_names()` 全扫构建），`correct_query(&[String], &Dictionary) -> Vec<Correction>`。规则照 Anything 的边界：只纠正未命中的词；≥4 字符 1 编辑、≥8 字符 2 编辑，短词不猜；先前缀匹配（`reciev`→`receive`），再词内匹配（`inside`，`accountbalance`→`fetchAccountBalance`），再 near 拼写（按距离、词频降序，丢弃词频低于最佳 1/4 的候选）；非 ASCII（CJK）跳过；查询词数超 8 不查（`MAX_TERMS`）。
- `flint-plugin-files`：只在 `hits.is_empty()` 时跑纠错（正常搜索零开销），带引号短语不纠错；词典在后台线程构建（全名扫描 ~458ms / 25 万词，keyed by `SlabIndex::revision`，构造时预热一次），查询永不阻塞——词典未就绪时该次返回空，下次查询用上；纠错命中的结果在 `caption` 列标注「你是不是想搜 X」。真实索引：`f recieve` → Receive.java（首查后台建词典，次查生效）。
- 门禁：603 测试通过（新增 10 个：typo 8 个 + 插件 2 个）；fmt / clippy / bench 与基线持平。

### P0-1 落地记录（2026-12-30）

- `SlabIndex::search_terms(&[&str], limit, accept)`：一词走 `search_where` 原路径；多词为合取——每个词命中文件名**或**所在目录路径（大小写不敏感，per-dir 记忆化），且至少一词命中文件名。打分 = 名内最佳词的 `fuzzy_score_ci`，多一词 +10；全部词按输入顺序连在一起（`Bits and Bobs`/`bits_and_bobs`/`BitsAndBobs` 对 `bits and bobs`）再 +30（约半步，`prefix` 加成 60）。词名距离过远被 `fuzzy_score` 拒绝时按命中位置改打（见 `word_score`），目录判定用 `contains_folded`。别名（应用本地化名）按同样规则参与。
- 候选 = 各词名扫描的并集（每词受 `candidate_cap` 约束，去重后再截到 40k，防两个单字母词把查询拖慢）。
- 新近度加成在 `flint-plugin-files`（`recency_bonus`）：<1 天 +24、<7 天 +18、<30 天 +12、<1 年 +6，按返回结果逐个 `stat`（约 30 次/查询，~0.2ms），索引内不含 mtime。
- 真实索引（73 万条）：`visual studio` 7–13ms、`google chrome` 6–12ms、`flint 项目` 12–19ms；极端两单字母词 `a b` 33–54ms（已加并集上限约束）。
- 门禁：593 测试通过（新增 7 个：多词目录词 4 个核心层、phrase 排序、单词等价、插件层 2 个 + recency 1 个）；fmt / clippy / bench 与基线持平。

> 来源：<https://github.com/prash-p/anything>，本地克隆 commit `eaca216`（2026-12-28），版本 `0.13.1`，MIT 许可。
> 规模：100 个 `.rs` / 75,298 行（core 51 个文件 42.5k、gui 43 个 28.2k、cli 6 个 4.5k），`Cargo.lock` 686 个包。
> 已读：`docs/ARCHITECTURE.md`（81 KB）、`crates/anything-core/src/{table,matcher,query,search,fuzzy,usage,search}.rs` 模块注释与关键函数、`anything-gui/src/recall.rs`、`anything-cli` 命令表，以及 `flint-core`/`flint-plugin-files`/`flint-plugin-content`/`flint-platform/index_watch` 现状。

## 0. 一句话结论

Anything 和 Flint 是同一类东西的两个形态（独立的"Everything+内容搜索"应用 vs 插件化启动器）。它是单体的、覆盖广的、深度打磨的； Flint 是插件化的、轻量的、范围收着做的。**只借"匹配/容错/查询语义"这几个算法层，以及两三个引擎正确性的小机制；它的架构、依赖和功能面不要借。**

## 1. 现状对照

| 能力 | Anything | Flint 现状 | 判断 |
| --- | --- | --- | --- |
| 名称索引 | SoA 文件表 + 原样/折叠双字节 arena + SIMD memmem，行带稳定 id、墓碑+压实 | `SlabIndex` 列式平铺 + `memmem` 分块扫描 + 前缀排序视图；已有 path_penalty | 结构都够，不重写 |
| 名称打分 | `match_quality` 五档 100/95/80/60/40 + 长度惩罚 + 同现短语 +10 + 时间近 +8/6/4/2 + 内容加成 ≤10 | `ranking.rs` 子序列 fuzzy + 边界/连续加成 + 路径惩罚 | **借五档阶梯的"含义"，但不动现有打分函数** |
| 多词查询 | 词间 AND；一个词可命中父目录（须至少一个命中文件名）；目录词预编译一次 | 单 needle 整串子串；`filters.text` 是拼好的一串 | **缺口，最值得补** |
| 过滤时机 | matcher 内逐行判定，扫描时排除，截断前定稿 | **先 search 拿 `limit*8`（≤512）再过滤** → 选择性过滤（如 `ext:pdf`）会漏结果 | **这是正确性 bug，补掉** |
| 查询语法 | 永不报错只给 warnings；AND/OR/NOT（大写才当算符）、`a\|b`、通配、`regex:`、`in:`、`content:`、`ext:!tmp`、矛盾检测提示 | `kind:` `path:` `ext:!` `modified:` `size:` `"phrase"` `in:` `regex:` `a\|b`/大写 `OR` 通配 `*`/`?` `content:`；否定 `-word`/`!word`/大写 `NOT`/`ext:!`/`kind:!`/`\-*.rs` | **除矛盾检测外全部已补**（2026-12-30） |
| 拼写容错 | 仅"零结果"时触发：Damerau-Levenshtein 自动机、`inside` 词内 KMP 回退、 doubted-word 二次修正、建议只在新拼法结果更多时给 | 无 | **借，零命中才付代价** |
| frecency | 单权重 30 天半衰，bonus=20·log2(1+w) 上限 60；行 id 提示须路径校验 | 双半衰（频次 14 天 / 新近 3 天）+ LRU + 上限 512 | 等价，不换 |
| 增量与扫描 | (size,mtime) 判变更；`checked.json` 记录每个目录"扫完过"，写完表才写记录；删目录例外两条 | 内容插件 (size,mtime)+10 分钟兜底；文件索引 启动全扫 + fsevents 游标/USN 重放 | 借 `checked.json` 思路用于未完成扫描 |
| 云盘占位 | `SF_DATALESS` 跳过读取 + 可选 `cloud_read` 第三车道：拷→Evict→解析副本→删副本，失败退避 | `SF_DATALESS` 跳过内容读取（已对齐前半） | 后半是升级路径，P1 可选 |
| OCR | Vision，页图渲染 + **内容哈希缓存**；worker 子进程隔离，被系统杀 → 重试一次 | Vision 逐页，结果混在文档文本缓存里（按 path+size+mtime） | 哈希缓存 + 进程隔离值得考虑 |
| 搜索历史 | `searches.json` 最近 50 + 收藏，"暂定/确认"两态记录 | 无 | 小而好的 UX，可选 |
| 工程形态 | 单体，core 直接含 FFI/Windows/NTFS；文档 81KB×2；无 TODO | 插件化 8+2 crate，平台代码独立在 flint-platform | 不学形态 |

## 2. 值得拿的

### P0-1 名称匹配：多词 + 阶梯语义（改 `flint-plugin-files` + `flint-core`）

现状：`plugins/flint-plugin-files/src/lib.rs` 把 `filters.text` 整串交 `index.search`，空格分开的两个词只有在名字里**连续**时才命中。Anything 的做法：

1. 拆词，词间 AND；两个以上词时，允许某个词只命中某个父目录名（`taxes 2023` → `…/Taxes/return-2023.pdf`），但**至少一个词必须命中文件名本身**——防止纯靠目录名把所有内容都翻出来。
2. 排序按"最匹配的那个词"的五档：100 整名 / 95 去扩展名整名 / 80 前缀 / 60 词首 / 40 任意位置；再减 `min(len,80)*0.15` 的长度惩罚。别照抄绝对值，只要能保证 95 > 80 > 60 > 40 的档间距足够大、不互窜。
3. 多词按原顺序连在一起出现（`bits and bobs` 命中 `Bits and Bobs` / `BitsAndBobs`）时整体当一词评、另加一档（Anything 取 10）。
4. 新近度小加成：<1d +8、<7d +6、<30d +4、<1y +2（`matcher.rs:1214`）。注意别盖过档间距（8 < 档距 20）。
5. 内容加成封顶 10：只在"名称匹配几乎并列"时起作用，**不能**把差一档的名字顶下去；纯内容命中永远排在所有名称命中之后（Anything 的 `content_bonus` 注释给了反例：不封顶时"名字含词 + 目录含词"会压过精确同名的目录）。

验收：加 10 组多词/目录词/顺序变体的表格测试；`vis studio` 能命中 `…/Visual Studio/…`；词多且只靠目录命名的查询被拒。

### P0-2 过滤必须在截断之前

`flint-plugin-files` 现在是 `search(text, wanted=limit*8 ≤ 512)` → 再 `filters.matches` → `truncate(limit)`。`ext:pdf` + 热门词时前 512 条名称命中里可能只有 3 个 pdf，但实际远多于 3 个。

改法二选一（倾向 A，成本低）：
- A. 把 `filters`（kind / ext / path / phrase）传进扫描回调，命中即判，per-row 成本是一次字符串/数组判断；扫描本来就每条都要评分，多这一步可忽略。`modified:`/`size:` 仍只在候选上 `stat`，但**查得早了**，就不会被截断漏掉。
- B. 过滤存在时放大候选上限（不设 512 硬帽），但仍有漏风险。

同时把 `is_filtered` 时 `wanted` 的注释与行为改掉——这是文档里写明的取舍，需要一起更新。

验收：构造 1000 条命中 + 5 条 `ext:pdf`，`limit=10` 下 `ext:pdf` 返回 5 条而不是 0~2 条。

### P0-3 拼写容错（新模块 `flint-core/src/typo.rs`，仅在零结果时跑）

Anything `fuzzy.rs` 的关键约束都写得很细，直接按它的边界抄：

- 只有**整次搜索 0 结果**才启动；正常搜索零开销。
- 只改"单独查也没有任何命中"的词，有命中的词不动（否则因"词不共现"造成的空搜会被乱改）。
- 距离：≥4 字符允许 1 编辑，≥8 允许 2；<4 的词不猜。编辑含"换位"（Damerau）。
- 候选取最小距离那批，按词频降序；比最佳低频 4 倍以上的丢掉（大概率本身是错拼）。
- 先查"词是否是某个词的前缀"；否 → 先看它是否**出现在某词中间**（Anything 的 `inside` KMP，`accountbalance` → `fetchAccountBalance`），没有再找近拼写。
- 替换词最多 3 个，查询词数超 8 不查（`MAX_TERMS`）。
- 二次修正只在"二次仍为空"时做；「你是不是想搜」的建议要**新拼法结果确实更多**才弹，且在结果已上屏后另线程算。
- 第一版面对 Flint 的内容索引是线性 substring：可以先只对文件名做，内容侧只做完全相同的词表扫描，别上 tantivy 自动机。

验收：`reicieve`→`receive` 能出结果且标注是纠错；`reciev`（前缀不完整）也能；一个正常有结果的查询不会启动容错（可用 counter 断言）。

### P1-1 查询语言的小件（增量改 `query_syntax.rs`）

不要一次追平 Anything 的语法。只拿它验证过的三条原则和两个操作符：

1. **解析永不失败**：不认识的语法退化成字面量，问题收集成 warnings 交给 UI；不弹错误。
2. **大小写敏感的算符**：`AND/OR/NOT` 大写才算符，小写和引号内一律当词——避免"我想搜 not others"被当语法。
3. **矛盾给建议**：`kind:folder ext:pdf` 这类自相矛盾的组合，解析器附一句"是不是想搜 `path:`"的提示（对应 Anything 的 `Query::contradiction`）。
4. `-词` / `!词` 排除、`a | b` 任一（含 `ext:!pdf` 这种集合差在解析期折成一个原子）。
5. `in:` 与 `kind:` 分开：`kind:` 说"是什么"，`in:` 说"在哪"。若以后要改旧语法，学它带 format 版本号做读时迁移（`query::folder_paths_to_in`）。

**不学** Anything 把异构备选（`invoice | *.xlsx`）拆多趟重查的 `content_variants`——它自己都要写上限和注释解释，成本高、语义绕；Flint 词法只支持同构备选即可。

### P1-2 引擎正确性三件事

1. **未完成扫描**：把"每个根目录最近一次完整全扫完成的时刻"写进一个小文件（Anything 的 `checked.json`），**在 index save 之后再写**，保证它永远不比磁盘上的索引新；丢了索引就一起丢。启动时没有该记录的根 → 不管用户设置的"不自动重扫"也要扫。用于 `flint-plugin-content` 与 `flint-plugin-files` 崩溃后不自欺。
2. **删除的两条例外**：目录因"权限/IO 错误"列不出来 ≠ 目录被删，不动它下面的索引；根目录在扫描结束时整个不存在 → 本轮一条都不删（拔掉的移动盘/外接盘），保留等待回来。
3. **扫描/监听互不打架**：监听只对"被索引的目录"生效；re-list 后内容无变化就不落盘；索引目录在索引根内时（便携/外置场景）排除程序自己的数据目录（按真实路径，防符号链接绕过）。Flint 的 `index_watch` 已有 debounce 和 FSEvents 游标，这几条可对照补缺。

### P2 可选（先记账，不排期）

- **云占位可选读取车道**（Anything 的 `cloud.rs`）：拷一份到 `fetched/` → 立刻把原文件交还云（macOS `NSFileManager.evictUbiquitousItem(at:)`，launchd 起的进程要先 `setiopolicy_np` 允许物化；Windows `CfDehydratePlaceholder`/`UNPINNED`）→ 解析副本 → 删副本。读前后比 size/mtime（中途被改就不索引也不交还）。失败退避 5s→30s→…→30min，单个坏文件搁 1h；**交还失败则停掉该目录的整条车道**，等用户重试——否则会把盘一个个填满。默认关闭（Flint 现在直接跳 `SF_DATALESS`，等于只做了安全那一半）。风险高、平台差异大，要做就单独开 opt-in。
- **OCR 结果按内容哈希缓存**（sha256 → 文本），与路径解耦，改写/移动/复制同内容不重跑 Vision；OCR 放 worker 子进程，被系统因内存杀掉 → 重试一次，自己崩的文档只试一次（Anything CHANGELOG 里专门修过这条）。
- **搜索历史/收藏**（`recall.rs`）：最近 50 + 收藏，记录含查询模式（大小写/整词/正则/过滤）；"暂定"条目在用户继续打字时被替换，避免 `rep`/`repo`/`report` 全进历史。
- **内容分词语义**（不引入 tantivy）：词按非字母数字切、折叠大小写和重音、CJK 一字一 token、默认前缀匹配、整词匹配开关。Flint 的 `flint-plugin-content` 目前是整串子串：`count_ci(doc.text, "vis studio")` 只找连续出现。若要做多词，至少照"每词在前缀处命中、词间 AND"来改，CJK 用子串即可。

## 3. 不要学的（糟粕）

1. **单体巨文件**：`app.rs` 4794 行、`engine.rs` 4181、`search.rs` 2418、`table.rs` 2380（一半是内联测试）。Flint 的模块边界和插件隔离明显更清楚——别学它的堆法，也别学把测试和实现混在一个 2000 行文件里。
2. **文档体量**：README 81 KB、ARCHITECTURE 81 KB，通篇散文式说明"为什么"，复句嵌套。理念（写清取舍/历史）可以，体量不行。
3. **重依赖**：`Cargo.lock` 686 包；`tantivy` + `pdf_oxide` + `office_oxide` + `egui` 全家桶。Flint 内容玩法限定 20k 文档 / 64 MB 明文，线性扫几百 ms 以内，不需要为全文检索背上 tantivy 的索引写入/commit/崩溃恢复语义。**提取器选型可以借鉴，引擎不要换。**
4. **core 里混 FFI**：`cloud.rs` 25 处 `unsafe`、`ntfs/windows.rs` 19 处，直接写在引擎 crate 里。Flint 的 `flint-platform` 分层是对的，保持。
5. **Windows NTFS MFT 原表解析**（`ntfs/` 共 2700+ 行 + 提权 helper）：macOS 优先的 Flint 用不上，维护风险与收益不成比例。
6. **整窗 GUI 与系统集成**：拖拽导出（Wayland 734 行）、跨三平台剪切粘贴文件、自替换安装器、minisign 自更新——Flint 已有自己的签名更新链路，这些不碰。
7. **功能面**：Everything 式全盘搜索要"删/改/剪贴/撤销移动/分页预览"，是独立应用的完整生命周期。Flint 是插件化启动器，保持边界。
8. **自我约束**：Anything 那些 `MAX_*` 常量 + 注释里"实测/反例"的写法很好，但照抄会带来十几个互相牵制的魔法数；借它的原则（每档差距 > 加成上限、尝试次数有上限、失败有退避），值按 Flint 自己的打分标尺重新定。

## 4. 建议的第一批（按顺序，各自可独立过三件套）

1. **P0-2 过滤时机**（小、明确是 bug、盘上有测试可直接加反例）；
2. **P0-1 多词 + 目录词 + 五档含义**（`flint-core` 新增匹配层，`flint-plugin-files` 接上；有基准可先跑 `index_bench` 看回归）；
3. **P0-3 拼写容错**（独立模块，零结果才跑，不碰热路径）。

这三个做完再评估 P1。全文没有需要引入新依赖的点；全部 MIT，可直接参考实现。

---

备注：Anything 的版本号 0.13.1，本清单中 `matcher.rs:1214` 等行号来自本地克隆 `eaca216`，若后续再看请以当时 HEAD 为准。
