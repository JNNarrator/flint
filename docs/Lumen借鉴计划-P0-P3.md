# 借鉴 Lumen 的分阶段计划（P0–P3）

> 状态：P0 / P1 / P2 已完成（2026-12-24 ~ 12-25）；P3 已用真实索引基准评估，**未触发，搁置**（见 `docs/技术验证报告.md` A13）。完成记录见 `docs/进度与问题.md`。
> 来源：<https://github.com/Surfire/Lumen>，本地克隆 commit `c364195`，版本 `v0.14.1`。
> 已读源码：`docs/ARCHITECTURE.md`、`docs/BENCHMARK.md`、`src/name_soa.rs`、`src/name_fast.rs`、`src/query.rs`、`src/ffi.rs`、`src/content.rs`、`src/filter_policy.rs`、`src/scope_paths.rs`、`src/watch/resume.rs`、`src/platform.rs`、`crates/lumen-domain/src/{search_fusion,frecency,window_layout,update_envelope}.rs`、`app/{LauncherEngine,PanelGeometryController,LumenApp}.swift`。

## 0. 一句话结论

Lumen 的性能来自机制组合，不是单点优化：**名称 SoA 热索引 + 双通道可中断查询 + FTS5 内容索引 + generation 失效 + 可复验基准**。Flint 的 slab 名称索引已经够紧凑，**先借「查询管线 + 可复验性能」，索引重写放最后**。

## 1. 现状对照

| 能力 | Lumen 做法 | Flint 现状 | 判断 |
| --- | --- | --- | --- |
| 名称索引 | `NameSoA` 列式 + mmap + `item_delta` 增量 | `SlabIndex` 列式平铺，约 50 B/条，`candidate_cap` 固定 40k | 结构够用，缺 generation |
| 查询执行 | name lane / text lane 双队列 + `InterruptHandle` | `run_query` 在 UI 线程同步调 `Engine::search` | **先搬出 UI 线程** |
| provider 调度 | — | 顺序遍历，每个 sidecar 400 ms 超时 | **改并行** |
| 结果代次 | `query_gen` / `results_gen` / `expected_id` | `Query.generation` 字段存在但恒为 0，回包不带代次 | **字段已有，机制没接** |
| 排序融合 | 强名称 > 正文 > 弱路径，RRF | 所有 provider 的 `score: f32` 混排后截断 | 做内容搜索时再借 |
| frecency | SHA-256 键 + 双半衰 + LRU + query affinity | 明文路径 JSON，无上限，`bonus()` 未接入排序 | P1 可低成本补齐 |
| 查询语法 | `kind:` `path:` `modified:` `size:` `"phrase"` | 只有 `f ` 这类 keyword scope | P1 |
| 监听游标 | boot session / volume UUID / roots `(dev,ino)` / scope hash | fsevents 只有 `event_id`；usn 只有 `journal_id + next_usn` | P1 |
| 窗口几何 | 按屏幕记忆 + clamp + 鼠标所在屏幕 | 启动器 `Bounds::centered`；工作台只有单一 `workspace.json` bounds | P1 |
| 内容搜索 | FTS5 + CJK bigram + PDF/Office/OCR | 无 | P2 |
| 更新校验 | ECDSA P-256 + `seq` 防回滚 | `SHA256SUMS` | P2 |
| 基准 | 分层计时 + p50/p95/p99 + RSS + 正确性校验 | 只有单测，无性能基线 | **P0** |
| 云盘守卫 | `SF_DATALESS` / `RECALL_ON_DATA_ACCESS` | 无（目前只索引文件名） | P2 前置 |
| 数据目录权限 | 0700 / 0600 | 未显式收紧 | P1 |

## 2. P0：直接改善延迟与正确性

### P0-1 基准与门禁（已完成）

> 落地：`crates/flint-core/benches/index_bench.rs`（`cargo bench -p flint-core`），数字见 `docs/技术验证报告.md` A12。

**现状**：`crates/flint-core` 没有任何 bench；`SlabIndex` 的 `memory_bytes()`、`save` / `load`、`search` 都只在单测里跑过，没有数字。

**做法**

1. 新增 `crates/flint-core/benches/index_bench.rs`，`harness = false`，**不引入 criterion**，自己打点报 p50/p95/p99。
2. 用 `intern_dir` / `push` / `finalize` 在内存里造 100k 与 1M 条合成路径，不落盘；另测一次 `save` → `load` 的冷启动耗时。
3. 固定查询集：短前缀 `a`、词边界 `chr`、中文 `微信`、拼音 `wx`、多词 `vis studio`、大小写混合、无命中。
4. 正确性：对 1 万条子集用线性扫描做对照，断言 Top-10 集合一致、漏召回为 0。
5. 指标：查询 p50/p95/p99、`memory_bytes()`、构建耗时、`load` 耗时；输出一行 JSON，便于贴进文档。
6. GUI 层单独测：summon → 首帧、keystroke → 列表更新；**不与引擎数字混报**（Lumen 的 `BENCHMARK.md` 明确禁止把引擎毫秒当首帧）。
7. 回归策略：`cargo bench -p flint-core` 手动跑，发布前记录到 `docs/技术验证报告.md`；阈值设 ±20% 提醒，不做 CI 硬门禁（机器噪声）。

**验收**：一条命令出报告；100k / 1M 的构建、RSS、查询基线入库；文档写清机器型号、语料生成规则。

**风险**：合成路径分布不真实。先固定生成规则（目录深度、扩展名比例、中英文比例），后续可换脱敏真实语料，不追求一次到位。

### P0-2 查询离开 UI 线程 + generation 校验（已完成）

> 落地：`flint-host::QueryWorker` + `LauncherState::{begin_query,apply_for,invalidate,can_activate}` + 控制器循环 `drain_query`。代次由 worker 随结果回传，`QueryResult` 协议没有改。

**现状**

- `LauncherState::query()` 用 `Query::new(self.input.clone())`，`generation` 恒为 0（`crates/flint-ui/src/state.rs`）。
- 每次输入变化，`search_input_changed` 直接调 `run_query`，`run_query` 在 UI 线程同步执行 `engine.search`（`crates/flint-ui/src/gpui_window.rs`）。
- `SidecarProvider::query` 默认 400 ms 超时，顺序执行；插件慢时整帧卡住。
- `QueryResult` 只有 `items` / `took_us` / `truncated`，不带代次。

**做法**

1. `LauncherState` 维护 `generation: u64`，每次输入变化 +1；`query()` 返回带代次的 `Query`。
2. 代次随结果回传。**实现时没有改 `QueryResult`**：`QueryWorker` 用 `QueryOutcome { generation, result }` 单独携带，协议与 CLI 输出保持原样。
3. `run_query` 改为提交到后台：GPUI 用 `cx.background_executor()`（或专用线程 + mpsc），UI 立即返回，结果回主线程后 `apply`。
4. 回包时 `if result.generation != state.generation { 丢弃 }`；`state.results_generation` 记录当前列表来自哪一代。
5. Enter 激活前校验 `results_generation == generation`，否则忽略这次 Enter（Lumen Windows 的 `expected_id` 语义），避免「新输入 + 旧列表」误开。
6. 空输入、IME 组合态：直接递增 generation 并清空列表，让在途回包自然作废。

**验收**

- 单测：旧 generation 回包被丢弃；连打 5 个字符只有最后一次生效；Enter 在途时不激活旧行。
- 手测：临时把某插件 query 改成 sleep 2 s，输入不卡顿、列表不乱跳。

**风险**：GPUI 的 `Entity` 只能在主线程碰。后台只做 `engine.search` 并把纯数据 `QueryResult` 发回，**不要在后台线程里更新 view**。

### P0-3 provider 并行 fan-out（已完成）

> 落地：`Engine::search` 用 `std::thread::scope` 并行、按注册顺序回收、稳定排序；provider panic 只贡献空结果。

**现状**：`Engine::search` 是 `for provider in providers { provider.query(...) }`，顺序执行。5 个 sidecar 插件最坏 2 s。

**做法**

1. 用 `std::thread::scope` 并行查询同一次 snapshot，结果按 provider 在 snapshot 里的下标收集，保证合并顺序确定。
2. 每个 provider 仍按 `per_provider` 截断，语义不变。
3. 同分排序加稳定键（provider id + item id），避免并行完成顺序影响结果。
4. 超时保持每插件 400 ms；「整体 soft deadline（如 250 ms 先出已有结果）」列为可选项，先不做，避免列表跳动。

**验收**

- 单测：3 个各 sleep 100 ms 的 stub provider，总耗时 < 200 ms；一个超时 provider 不影响其他结果。
- 单测：并行结果与串行结果逐项一致（同分时也一致）。

**风险**：`Sidecar::call` 内部对进程写锁，天然串行化**同一插件**的调用；并行只跨 provider，符合预期，不要对同一插件并发发 query。

## 3. P1：体验与隐私

### P1-1 frecency 哈希化 + 上限 + 数据目录权限（已完成）

> 落地：`flint_core::Frecency`（双半衰、512 条、原子写、0600）+ `flint_host::FrecencyStore`（SHA-256 键、旧文件一次性迁移）+ 文件 provider 加 bonus、打开时记录。

**现状**

- `Frecency` 的 key 是明文路径，JSON 全量重写，无条数上限。
- `bonus()` 目前**没有接入排序**：只有 `flint status` 打印 key 数；`ranking::Proposal` 也是未使用的公开 API。
- `data_dir` / `frecency.json` 没有显式权限设置。

**做法**

1. key 改 `sha256(canonical_path)` 十六进制；保留 `count` / `last_used`。
2. 双半衰（频率 14 天、最近 3 天）+ 全局上限 512 + LRU 淘汰，和 Lumen `frecency.rs` 一致。
3. 接入排序：只对内置文件 / 应用 provider 的结果按稳定 id 查 `bonus()` 并加到 score；插件结果默认不加（插件 id 跨版本不稳定）。
4. `save` 写临时文件再 `rename`；unix 下 `data_dir` 0700、文件 0600。
5. 旧明文 `frecency.json` 一次性迁移：读旧 → 写新 → 删旧；失败保留旧文件。

**验收**：哈希稳定、淘汰顺序、权限位（unix 断言）、旧文件迁移单测；`flint status` 不再输出明文路径。

**风险**：`item.id` 的稳定性。只对 `source` 属于内置 provider 的项启用，插件不参与，避免排序随插件升级漂移。

### P1-2 文件查询语法（部分完成）

> 落地：`flint_core::query_syntax` + 文件 provider 过滤。`kind:` / `path:` / `ext:` / `.ext` / 引号短语可用；**`modified:` / `size:` 未做**——索引不存 mtime/size，需要格式升级 + 扫描加一次 stat，单独评估。

**现状**：只有 `f ` 这类 keyword scope（`Engine::scope_for`），没有文件属性过滤。

**做法**

1. 在 `flint-core` 新增 `query_syntax` 纯函数模块：`kind:app|doc|folder`、`path:prefix`、`modified:today|week|YYYY-MM-DD`、`size:>50kb`、`"phrase"`、`.ext`。
2. 解析出 `Filters`，由文件 provider 在 `slab.search` 之后应用；未知语法当普通文本，不报错。
3. 冲突条件（`size:>1mb size:<1kb`）直接返回空集，不静默放宽。
4. 引号内的词不参与语法解析。

**验收**：单测覆盖冲突、引号、`kind:`、`modified:` 边界、`.ext` 大小写；手测 `f kind:app chrome`、`f modified:today .pdf`。

**风险**：与 keyword scope 叠加顺序要固定为「先 scope，再过滤」；行为写进 `docs/插件开发.md`，避免插件各自解释。

### P1-3 按屏幕记忆窗口几何（已完成）

> 落地：`flint_ui::panel_store`（`launcher.json`，按 display id 记左上角 + clamp）。没有做「跟随鼠标所在屏幕」：GPUI 0.3 没有全局鼠标位置 API。

**现状**：启动器 `Bounds::centered(None, ...)`，固定主屏居中；工作台只有一份 `workspace.json` bounds。

**做法**

1. 借 `PanelGeometryController`：以 display id 为 key，保存每块屏幕上的位置与尺寸。
2. 显示时取**鼠标所在屏幕**，读该屏幕记录并 clamp 到 `visible_bounds`；没有记录就默认上方 1/3 居中。
3. 工作台按窗口 id 存 per-display bounds；现有 600 ms 节流保存保留。
4. 程序化移动不触发保存（用 `is_positioning_programmatically` 同款标记）。

**验收**：双屏手测；拔掉副屏后窗口回到主屏可见区；改分辨率不越界；工作台多窗口各自记住位置。

**风险**：GPUI 0.3 的 display 标识稳定性；拿不到 display 时退回主屏，不能写坏旧 bounds。

### P1-4 监听游标身份绑定（已完成）

> 落地：fsevents 的 `boot_id` + roots 指纹（dev/ino），不匹配按无游标处理并全盘重扫；usn 增加 `volume_serial`。

**现状**

- `flint-platform::fsevents::JournalState { event_id }`。
- `flint-platform::usn::JournalState { journal_id, next_usn }`。

**做法**

1. fsevents state 增加：boot session UUID、volume UUID、roots 的 `(dev, ino)`、`uid/gid/groups`、scope hash。
2. usn state 增加 volume serial + roots hash。
3. 任一项不匹配 → 丢弃游标、全量重扫；状态文件版本号 +1，旧文件按「无游标」处理。
4. 回放保留现有 overlap 去重，不重复应用同一批事件。

**验收**：序列化往返、mismatch 触发 full rescan 的单测；手测重启、外接卷插拔、索引范围修改。

**风险**：取 boot UUID / volume UUID 需要平台代码，失败时保守全扫（正确性优先）。

## 4. P2：功能扩展

### P2-1 内容搜索 / 预览插件（已完成第一版）

> 落地（2026-12-25）：内置 `plugins/flint-plugin-content`，内存索引，文本/代码/Markdown，`c ` 作用域，云盘占位守卫，命中片段 + 明细预览。
> 2026-12-25 补：索引已落盘（`(size, mtime)` 复用）、PDF 文本层与 DOCX / XLSX / PPTX 已接入；未做 sidecar 形态、OCR、加密 PDF、正文与名称同列表融合（作用域隔离替代了融合）。

- 顺序：文本 / 代码 / Markdown（≤1 MB，UTF-8 探测）→ PDF 文本层 → DOCX / XLSX → OCR。
- 独立索引（FTS5 或自建倒排），与 slab 名称索引**分开**；支持暂停、限定范围、清空。
- **云盘占位符守卫前置**：索引与预览前检查 macOS `SF_DATALESS`、Windows `RECALL_ON_DATA_ACCESS`，命中即跳过并标记「未下载」，绝不被动取回。
- 结果融合借 `search_fusion`：名称命中 > 正文命中 > 父路径命中，父路径只填空位，不按裸分数混排。
- 形态：**sidecar 插件**，不进宿主进程；关闭后零线程零内存。

**验收**：1000 文档语料；dataless 桩不触发下载；插件卸载后无残留进程/索引；名称结果不被正文挤出前 10。

### P2-2 更新签名（已完成，待嵌公钥）

> 落地（2026-12-25）：`update_envelope`（纯 Rust `p256`、严格 base64、`seq` 防回滚）+ `update::check_release` + `sign-release` 例子 + `docs/更新签名.md`。
> **待做**：生成发布密钥并嵌入 `UPDATE_PUBKEY_X963`；在那之前 release 不带 `update.json`，仍走 `SHA256SUMS`。

**现状**：`SHA256SUMS` + 原地替换（`flint-host::self_update`）。

**做法**

1. ECDSA P-256 签名信封（`payload_b64` / `sig_p256_b64`），`seq` 单调防回滚，SemVer + build 校验。
2. 公钥编译进二进制；macOS 用 Security/CryptoKit，Windows 用 CNG；跨平台可评估纯 Rust `p256`（注意体积）。
3. 过渡期双读：没有签名信封时仍接受 `SHA256SUMS`，有信封则必须验签。

**验收**：篡改 payload、篡改签名、降级 `seq` 全部拒绝；旧格式仍可安装；密钥轮换流程写文档。

**风险**：密钥管理与轮换成本高；先做「能验签」，再做「强制验签」，最后配合 Developer ID / 公证。

### P2-3 计算器 / 书签 / 片段（不做）

> 2026-12-25 决定：**不做**。这三类更适合第三方插件，宿主内置只会增加维护面，还和插件生态重复；插件已经能通过 `shell.exec` / `fs.read` 与能力网关实现同样的事。

## 5. P3：确认瓶颈后再做

**mmap SoA / 内存档位 / SIMD 名称扫描**

> **2026-12-25 结论：未触发。** 真实索引 774k 条 / 99 MB，release 下 full query p95 9.2 ms、单字符 `a` 9.2 ms（`docs/技术验证报告.md` A13）。距「1M 条 >300 MB」差一个量级，延迟也在 60fps 预算内。要再压，先调 `candidate_cap`（40k 固定值），不是换数据结构。

- **触发条件**：P0-1 基线显示 `SlabIndex` 的 RSS 或 `load` 已成为瓶颈（例如 1M 条 >300 MB，或冷启动 load >300 ms）。没有数字就不动。
- **做法**：快照 mmap 只读 + 列式存储 + generation 增量；按物理内存分档（≤8 GB 用更小预算）。
- **不做**：用 SQLite FTS5 替换名称热路径；把插件运行时改成 in-process。

## 6. 明确不照搬

1. **单体 Rust 静态库 + 原生壳**：会破坏 Flint 的 sidecar 隔离与插件权限模型。
2. **SQLite FTS5 替换 slab 名称索引**：slab 已经紧凑；内容搜索另建索引即可。
3. **AI / OCR / 图像向量全家桶进核心**：体积与内存不适合启动器核心，按插件、默认关闭。
4. **直接引用 Lumen 的性能数字**：自报、合成语料、引擎层；文档与代码也有对不上的地方（`v0.9-matrix.md` 写 Balanced 512 MiB，`name_soa.rs` 的 `MAX_INDEX_BYTES` 是 256 MiB）。借方法，不借结论。
5. **IM / 微信 / QQ 目录排除**：产品隐私选择，不是通用最佳实践；要改先单独决策。
6. **`LUMEN_RAM_TIER_GIB` 式运行时环境变量**：只允许出现在基准工具里，不进产品路径。

## 7. 顺序、依赖与预估

| 阶段 | 项 | 依赖 | 预估 | 主要产物 |
| --- | --- | --- | --- | --- |
| P0-1 | 基准与门禁 | 无 | 0.5–1 d | `benches/index_bench.rs`、基线记录 |
| P0-2 | 后台查询 + generation | P0-1 基线 | 1–2 d | `QueryResult.generation`、状态代次、单测 |
| P0-3 | provider 并行 | P0-2 | 0.5–1 d | 并行 fan-out + 稳定排序 |
| P1-1 | frecency 哈希化 + 权限 | 无（可与 P0 并行） | 1 d | 哈希存储、上限、排序接入 |
| P1-2 | 文件查询语法 | P0-3 | 1–2 d | `query_syntax` + 过滤 |
| P1-3 | 按屏幕几何 | 无 | 1 d | per-display bounds |
| P1-4 | 游标身份绑定 | 无 | 1 d | fsevents/usn state v2 |
| P2-1 | 内容搜索/预览插件 | P1-1、云盘守卫 | 3–5 d | 独立插件 + 独立索引 |
| P2-2 | 更新签名 | 无 | 2–3 d | 验签信封 + 双读 |
| P2-3 | 计算器/书签/片段 | — | — | 不做，交给第三方插件 |
| P3 | mmap SoA / 内存档位 | P0-1 基线结论 | 3–5 d | 判定为未触发（A13 名字索引 99 MB / p95 9.2 ms；A14 内容索引 28.8 MB / p95 10.6 ms） |

**验收命令**（每阶段收尾都跑）：

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --features flint-app/gui -- -D warnings
cargo test --workspace --features flint-app/gui
cargo bench -p flint-core        # P0-1 之后
```

## 8. 开放问题

1. 整体 soft deadline 要不要做「先出部分结果」？会引入列表跳动，倾向先不做。
2. frecency 对插件结果是否生效？取决于插件 item id 的稳定性，默认不生效。
3. 内容索引放插件还是宿主内置？体积、权限、更新频率都指向插件。
4. 更新签名密钥放哪、怎么轮换、私钥丢失怎么退场？
5. 启动器是否也要「按屏幕记忆」，还是保持居中更符合启动器直觉？（Lumen 是记忆派，Flint 目前居中）

## 附：Lumen 关键文件 → Flint 对应

| Lumen | 机制 | Flint 对应 |
| --- | --- | --- |
| `src/name_soa.rs` | SoA + mmap + 预算 + SIMD | `crates/flint-core/src/slab.rs`（P3 再评估） |
| `src/name_fast.rs` | generation / `item_delta` 触发器 | `slab.rs` 的 `upsert_path` / `remove_path`（缺代次） |
| `app/LauncherEngine.swift` | 双 lane + interrupt + 丢旧回包 | `flint-ui/src/gpui_window.rs::run_query`、`flint-host/src/engine.rs` |
| `crates/lumen-domain/src/search_fusion.rs` | 强/弱层融合 | 待做（P2-1） |
| `crates/lumen-domain/src/frecency.rs` | 哈希 + 半衰 + LRU | `crates/flint-core/src/frecency.rs`（P1-1） |
| `crates/lumen-domain/src/window_layout.rs` | 屏幕 key + clamp | `workspace_store` / 启动器 bounds（P1-3） |
| `src/watch/resume.rs` | 游标身份绑定 | `flint-platform/src/{fsevents,usn}.rs`（P1-4） |
| `src/filter_policy.rs` | 噪声/大小上限 | 文件 provider 的排除表（P2-1） |
| `crates/lumen-domain/src/update_envelope.rs` | ECDSA + seq | `flint-host/src/self_update.rs`（P2-2） |
| `docs/BENCHMARK.md` | 分层计时口径 | 新建 `benches/` + 文档（P0-1） |
