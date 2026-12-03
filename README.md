# Flint · 燧

一划即燃的跨平台启动器。macOS + Windows，Rust 内核，能力靠插件扩展。

> 技术方案见 [Flint-项目技术方案.md](./docs/Flint-项目技术方案.md)。

## 现在是什么状态

**v0.1 — 地基已落地，UI 壳尚未开始。** 这个仓库当前包含的是"与 UI 无关的那 90%"：
一个能真正跑起来的文件搜索内核，加上插件宿主的权限网关骨架。

| 能力 | 状态 |
| --- | --- |
| 文件/应用索引（磁盘持久化，二进制格式） | ✅ |
| 模糊搜索 + 边界加权 + 应用优先 + frecency 接口 | ✅ |
| 多 Provider 合并排序（为插件准备） | ✅ |
| 插件宿主：能力网关、安全模式、审计日志 | ✅ |
| 内置文件搜索插件（L4 参考实现） | ✅ |
| 命令行：`index` / `search` / `stats` / `bench` | ✅ |
| 明暗主题 token + 启动器视图状态机 | ✅ |
| GPUI 窗口（无边框浮层、实时搜索、键盘导航） | ✅ 可运行 |
| 全局热键 / 失焦隐藏 / 托盘 | ⬜ 未开始 |
| WASM / sidecar 插件运行时 | ⬜ 未开始 |

## 快速开始

```bash
cargo build --release

# 建立索引（默认扫 /Applications、桌面、下载、文档等）
./target/release/flint index

# 搜索
./target/release/flint search chrome

# 看看索引里有什么
./target/release/flint stats

# 测一下查询延迟
./target/release/flint bench 50

# 打开图形界面（需要先建索引）
cargo run -p flint-app --features gui -- gui
```

窗口里：直接打字搜索，↑↓ 选择，Tab 切换明暗主题，Esc 退出。

在本机（Apple Silicon, macOS）实测：

```text
indexed 943 entries (81 apps) from 6 roots in 14.0ms
search "chro"  -> 2 results in 0.04ms
bench          -> mean 0.03ms, worst 0.07ms
```

索引和 frecency 数据放在 `~/Library/Application Support/Flint/`（Windows 为 `%APPDATA%\Flint`）。

## 仓库结构

```text
crates/
  flint-protocol/   Spark Protocol 数据模型：Item / Action / Capability / Risk
  flint-core/       纯逻辑：fuzzy 排序、文件索引、frecency
  flint-platform/   平台边界：扫描根目录、遍历、数据目录
  flint-host/       插件宿主：Provider 注册表、查询引擎、能力网关、审计
  flint-ui/         主题 token + 视图状态机（GPUI 壳待写）
  flint-app/        flint 命令行
plugins/
  flint-plugin-files/  内置文件搜索插件（Provider 的参考实现）
```

三条不变量，写在代码里也写在文档里：

1. `flint-core` 不认识 GPUI，也不认识 Win32/Cocoa，只依赖 `flint-protocol`。
2. 插件永远不直接操作 OS，只能通过 `Provider::query` 返回数据、向宿主申请能力。
3. `CapabilityGate` 是高危操作的唯一入口；`FsTrash`、`ShellExec` 每次执行都要逐次确认，安全模式下全部挂起。

## 设计取舍

**为什么不用 `serde` 序列化索引？** 索引是热数据、结构固定、字段少。手写二进制格式约 60 行，比 CBOR/JSON 快一个量级且体积小一半，格式用 magic header 版本化。

**为什么搜索是线性扫描而不是倒排索引？** 900~20 万条目量级，一次线性扫描 0.03~2ms，远低于一帧（16ms）。倒排索引要处理增量更新、内存翻倍、中文分词，收益在这个规模上是负的。等超过 50 万条目再换。

**为什么插件先只做 `Provider` trait？** 先把"多来源合并 + 排序 + 权限网关"这条主链路跑通，WASM/sidecar 只是给同一个 trait 加适配器，不会推翻任何东西。

**为什么 GPUI 窗口还没写？** 技术方案里 M0 的第一条就是"不写业务代码，只验证五个假设"。现在验证问题的成本是几天，验证完再推倒的成本是几个月。

## 下一步

1. **M0 spike（GPUI）**：无边框 + 置顶 + 失焦隐藏 + 全局热键 + 中文 IME 候选框 + 1000 项虚拟列表，macOS 与 Windows 双端各跑一遍。
2. 把 `flint-ui` 的状态机接到 GPUI 上（它已经和 UI 无关，接的时候只写渲染）。
3. 全局热键与焦点抢占（macOS 的 `Accessory` 激活策略是经典坑）。
4. 索引增量更新（FSEvents / USN Journal）。
5. 插件能力网关接上真正的执行器，跑通第一条 Plan → Preview → Confirm → Apply → Undo。
