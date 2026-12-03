# Flint · 燧

一划即燃的跨平台启动器。macOS + Windows，Rust 内核，能力靠插件扩展。

> 技术方案见 [docs/Flint-项目技术方案.md](docs/Flint-项目技术方案.md)。
> 进度与未解决问题见 [docs/进度与问题.md](docs/进度与问题.md)，实测结论见 [docs/技术验证报告.md](docs/技术验证报告.md)。

## 现在是什么状态

**v0.2 — 全盘索引跑通，UI 壳可运行。** 当前仓库包含与 UI 无关的内核、插件宿主骨架，以及一个能用的 GPUI 启动器窗口。

| 能力 | 状态 |
| --- | --- |
| 全盘索引（59.7 万条目，13.7 秒，81 MB） | ✅ |
| 前缀索引 + SIMD 子串预筛 | ✅ |
| 模糊排序 + 应用优先 + 位置惩罚 | ✅ |
| 多 Provider 合并排序 | ✅ |
| 插件宿主：能力网关、安全模式、审计日志 | ✅ |
| 内置文件搜索插件（L4 参考实现） | ✅ |
| GPUI 窗口：无边框、实时搜索、键盘导航、明暗主题 | ✅ |
| 全局热键 Cmd+Shift+Space（无需辅助功能权限） | ✅ 已验证 |
| 关键词作用域（`f chrome`） | ✅ |
| 单实例（重复启动会唤起已有窗口） | ✅ |
| 右侧详情面板（`⌘⏎`） | ✅ 插件驱动 |
| 失焦隐藏 / Esc 隐藏 / 热键唤回 | ✅ 已验证（objc `orderOut`） |
| 托盘图标 | ⬜ 未开始 |
| Windows 端 | ⬜ 未验证 |
| sidecar 插件运行时（JSON-RPC over stdio） | ⬜ 下一步 |

技术验证的实测结论与踩坑记录见 [docs/技术验证报告.md](docs/技术验证报告.md)。

## 实测数据

在 Apple Silicon / macOS 27、150 万条目的索引上测得（`flint bench`）：

```text
index     1,503,042 entries in 28.8 s, 184 MB 内存 / 125 MB 磁盘   (含受限目录)
index     597,332 entries in 13.7 s,  81 MB 内存 /  48 MB 磁盘   (剪枝后默认)
raw scan  18.4 ms      单线程全表字节匹配
query     p50 0.22 ms  p95 0.28 ms  max 0.52 ms
```

查询走两条路：**1–2 个 ASCII 字符走前缀索引**（二分查找，0.2ms）；**其余走 SIMD 子串预筛 + 模糊打分**。两条路都实测在单帧之内。

## 快速开始

```bash
cargo build --release

./target/release/flint index        # 建索引（全盘，约 14 秒）
./target/release/flint search chro  # 命令行搜索
./target/release/flint stats        # 索引状态
./target/release/flint bench 15     # 延迟分位

# 图形界面
cargo run -p flint-app --release --features gui -- gui
```

窗口里直接打字搜索，↑↓ 选择，Tab 切换明暗主题，Esc 退出。

程序启动后按 **Cmd+Shift+Space** 可随时唤起窗口——不需要在系统设置里给任何辅助功能权限。

索引在 `~/Library/Application Support/Flint/`（Windows 为 `%APPDATA%\Flint`）。

## 仓库结构

```text
crates/
  flint-protocol/   Spark Protocol：Item / Action / Capability / Risk
  flint-core/       纯逻辑：slab 索引、前缀视图、模糊排序、frecency
  flint-platform/   平台边界：扫描根目录、遍历剪枝、数据目录
  flint-host/       Provider 注册表、查询引擎、能力网关、审计
  flint-ui/         主题 token、视图状态机、GPUI 窗口
  flint-app/        flint 命令行
plugins/
  flint-plugin-files/  内置文件搜索插件（Provider 参考实现）
```

三条不变量，写在代码里也写在文档里：

1. `flint-core` 不认识 GPUI，也不认识 Win32/Cocoa，只依赖 `flint-protocol`。
2. 插件永远不直接操作 OS，只能通过 `Provider::query` 返回数据、向宿主申请能力。
3. `CapabilityGate` 是高危操作的唯一入口；`FsTrash`、`ShellExec` 每次执行都要逐次确认，安全模式下全部挂起。

## 设计取舍（都是量过才定的）

**索引布局：字符串池 + 定长记录表，不用 `PathBuf`。** 每个 `PathBuf` 是 24 字节加一次堆分配，150 万条就是几百 MB。现在名字全在一个连续缓冲区里、目录去重存储，**每条约 54 字节**（含名字），这才让"全盘索引"成为可接受的默认值而不是内存炸弹。

**为什么不做倒排索引。** 倒排要处理增量更新、内存翻倍、中文分词；在当前规模上，前缀索引 + 子串预筛已经把 p95 压到 0.28ms。等条目过 500 万再谈。

**为什么短查询走前缀而不是子串。** 两个原因：一是 `a`、`re` 这类查询会命中几十万条，逐条打分要 150ms；二是**前缀本来就是更对的产品行为**——打 "ch" 该出 Chrome，不该出 "hardware-config"。

**为什么位置影响排序。** 全盘索引意味着 `~/.cache/puppeteer/chrome` 和 `Google Chrome.app` 会竞争同一个查询。不删这些目录（会丢真实结果），而是按所在目录扣分——`.cache` 扣 90，`/Library` 扣 40。这条规则写在 `slab::path_penalty`。

**已经踩过的坑（都写进代码注释了）：**
- 前缀上界必须用**字符串后继**（"car" → "cas"），用"最后一个匹配字节"不是单调函数，会静默返回空区间
- 多字节查询不能走字节序前缀索引，中文两个字是 6 字节，落在错误的区间
- 分块扫描要**先按 node 去重再截断**，否则返回的行数少于请求数
- 打分函数里"跳过的字符数上限"在有了子串预筛之后只会造成漏检

## 配置

首次运行会生成 `~/Library/Application Support/Flint/config.toml`（Windows 为 `%APPDATA%\Flint\config.toml`）：

```toml
appearance = "auto"          # auto | light | dark
glass      = "frosted"       # solid | frosted | glass
hotkey     = "cmd+shift+space"
roots      = []              # 空 = 平台默认
exclude    = []

[keys]
open              = "enter"
reveal            = "cmd+enter"
copy_path         = "cmd+shift+c"
move_up           = "up"
move_down         = "down"
dismiss           = "escape"
quit              = "cmd+q"
toggle_appearance = "tab"
cycle_glass       = "cmd+g"
```

**所有按键都可改**，UI 里没有任何硬编码的键。页脚显示的是**你实际绑定的键**，不是源码里写死的。

绑定写错不会让程序起不来——错误的绑定会被报告并跳过，其余照常工作。这条是刻意的：启动器是你用来修配置的工具，它不能因为配置错了就打不开。

## 关键词作用域

输入 **关键词 + 空格** 把搜索收窄到某个插件：

```text
f chrome      → 只在「文件与应用」里搜 chrome
```

作用域激活时，搜索栏下方会显示当前插件名和剩余查询，`Esc` 退出作用域。

关键词必须是完整单词（`f` 后面要有空格）——否则打 `finder` 时会在中途闪进文件作用域。

## 许可

MIT。见 [LICENSE](LICENSE)。

## 下一步

1. **M0 spike 剩余部分**：全局热键、失焦隐藏、托盘、Windows 端验证。这是唯一可能推翻选型的风险。
2. **sidecar 插件运行时**：JSON-RPC over stdio + 4 字节长度前缀，复用现有 `Provider` trait。
3. **索引增量更新**：FSEvents 监听 + scene 级增删；现在是全量重建。
4. **开/回车真正执行**：当前 `open` 动作只记日志，还没接 `NSWorkspace` / `ShellExecute`。
