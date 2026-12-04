# Flint · 燧

一划即燃的跨平台启动器。macOS + Windows，Rust 内核，能力靠插件扩展。

按下热键，面板出现；输入即搜索，回车即打开。没有 Dock 图标，没有启动动画，没有"正在加载"。

> 技术方案见 [docs/Flint-项目技术方案.md](docs/Flint-项目技术方案.md)

## 功能

### 搜索

- **全盘索引**：字符串池 + 定长记录表，每条约 54 字节；建库一次，之后查询全在内存里完成。
- **两条查询路径**：1–2 个 ASCII 字符走前缀索引（二分查找），其余走 SIMD 子串预筛 + 模糊打分。p95 0.28 ms，远在单帧之内。
- **应用优先 + 位置惩罚**：按所在目录扣分，`~/.cache/puppeteer/chrome` 不会挤掉 `Google Chrome.app`。
- **关键词作用域**：`f chrome` 只在「文件与应用」插件里搜。关键词后必须有空格。
- **多来源合并**：多个插件的结果按分数合并；来源超过一个时自动加分组标题。

### 面板

- 无边框浮层，失焦即隐藏，`Esc` 分层退出（详情 → 查询 → 窗口）。
- 明暗主题 `Tab` 切换；三档玻璃：纯色 / 毛玻璃 / 液态玻璃。
- 右侧详情面板由插件驱动：类型、大小、修改时间、路径、可用动作。
- 应用显示真实图标：直接解析 `.icns` / 可执行文件，不走系统图标服务。

### 唤出

- **全局热键**：macOS `⌘⇧Space`，Windows `Ctrl+Shift+Space`。被别的软件占用时自动回退到备选组合，并在日志里写明实际生效的键。
- **双击 `Shift` 呼出**（Windows）：不占任何快捷键。
- **单实例**：重复启动不会开第二个窗口，而是把已有窗口叫出来。
- **托盘图标**：菜单栏常驻「燧」，右键菜单可显示窗口或退出。热键被别的软件抢走时，至少还有地方能点。
- 两个平台都用原生显示/隐藏，不最小化、不进 Dock / 任务栏。

### 插件

- **sidecar 进程**：插件是独立进程，JSON-RPC over stdio（4 字节大端长度前缀），单次调用 400 ms 超时。崩溃或卡死只影响它自己。
- **热插拔**：插件目录轮询（2 秒）。拖进去就加载，删掉就卸载，不重启。
- **能力按插件隔离**：`CapabilityGate` 按插件 id 分桶；卸载或禁用时授权一起清掉。
- 内置文件搜索和第三方插件走**同一个注册表**，没有两套加载路径。

### 高危操作框架

设计文档里那条红线已经落成代码：**插件只能提案，宿主负责执行**。

```text
插件提交意图 → Plan（路径检查、生成步骤） → 预览 → 用户确认 → 执行 → 撤销
```

- `safety.rs`：系统目录和用户文档目录**硬编码**保护，符号链接解析后再判断，`..` 一律拒绝。
- `quarantine.rs`：删除不是 unlink，是先移进隔离区，保留 14 天，记录原始路径。
- `executor.rs`：唯一动磁盘的模块，执行前**再查一遍**路径防护——计划是之前建的，不能假设它还有效。
- `Journal`：撤销日志持久化，重启后仍可撤销。

目前只接了 `fs.trash` 一个操作。命令行可以直接体验：

```bash
flint trash a.txt b.txt          # 只预览，不动文件
flint trash a.txt b.txt --yes    # 执行，打印撤销 id
flint undo                       # 列出可撤销的
flint undo undo-1796348705       # 撤销
```

能力名用点号（`fs.read`、`process.set_priority`），因为它是给人看的——插件清单、审计日志、权限弹窗里都是它。

### 配置

- 所有按键可改，界面里没有硬编码的键。
- 缺项自动补默认值，升级后新功能不会因为老配置失效。
- 绑定写错只报告并跳过——启动器是你用来修配置的工具，它不能因为配置错了就打不开。

## 快速开始

```bash
cargo build --release --features flint-app/gui

./target/release/flint index          # 建索引
./target/release/flint search chrome  # 命令行搜索
./target/release/flint stats          # 索引状态
./target/release/flint bench          # 延迟分位

./target/release/flint                # 无参数 = 打开图形界面
```

## 用法

| 操作 | macOS | Windows |
| --- | --- | --- |
| 唤起 | `⌘⇧Space` 或双击 `Shift` | `Ctrl+Shift+Space` 或双击 `Shift` |
| 搜索 | 直接打字 | 直接打字 |
| 选择 | `↑` `↓` | `↑` `↓` |
| 打开 | `⏎` | `Enter` |
| 详情面板 | `⌘⏎` | `Ctrl+Enter` |
| 在文件管理器中显示 | `⌥⏎` | `Alt+Enter` |
| 复制路径 | `⌘⇧C` | `Ctrl+Shift+C` |
| 明暗 | `Tab` | `Tab` |
| 玻璃档位 | `⌘G` | `Ctrl+G` |
| 返回上一层 / 隐藏 | `Esc` | `Esc` |
| 退出 | `⌘Q` | `Ctrl+Q` |

页脚显示的是你实际绑定的键，不是源码里写死的。

## 配置

首次运行生成 `~/Library/Application Support/Flint/config.toml`（Windows 为 `%APPDATA%\Flint\config.toml`）：

```toml
appearance = "auto"          # auto | light | dark
glass      = "frosted"       # solid | frosted | glass
hotkey     = "cmd+shift+space"   # Windows 默认 "ctrl+shift+space"
roots      = []              # 空 = 平台默认
exclude    = []

[keys]
open              = "enter"
open_secondary    = "cmd+enter"     # Windows: "ctrl+enter"
reveal            = "alt+enter"
copy_path         = "cmd+shift+c"   # Windows: "ctrl+shift+c"
move_up           = "up"
move_down         = "down"
dismiss           = "escape"
quit              = "cmd+q"         # Windows: "ctrl+q"
toggle_appearance = "tab"
cycle_glass       = "cmd+g"         # Windows: "ctrl+g"
```

## 插件开发

Flint 的搜索能力全部来自插件——内置的「文件与应用」也是一个插件，用的是同一套接口。

### 一个插件就是一个 `Provider`

```rust
use flint_host::Provider;
use flint_protocol::{Action, ActionKind, Detail, LauncherItem, Query};

pub struct NotesPlugin;

impl Provider for NotesPlugin {
    fn id(&self) -> &'static str { "dev.flint.notes" }

    fn display_name(&self) -> &'static str { "笔记" }

    /// 前缀 + 空格把搜索收窄到这个插件：`n 周会`
    fn keyword(&self) -> Option<&'static str> { Some("n") }

    fn query(&self, query: &Query, limit: usize) -> Vec<LauncherItem> {
        let needle = query.normalized();
        if needle.is_empty() {
            return Vec::new();
        }
        // 只在内存里找，不要在这里读磁盘
        vec![LauncherItem::new(1, "周会纪要")
            .subtitle("~/Notes/2026-12-03.md")
            .source(self.id())
            .path("/Users/me/Notes/2026-12-03.md")
            .action(Action::primary("open", "打开", ActionKind::Open))]
            .into_iter()
            .take(limit)
            .collect()
    }

    /// 详情面板：用户按 `⌘⏎` 时才调用，可以慢一点
    fn detail(&self, item: &LauncherItem) -> Option<Detail> {
        Some(
            Detail::new(item.title.clone())
                .field("标签", "工作")
                .field("路径", item.path.clone().unwrap_or_default())
                .action(Action::primary("open", "打开", ActionKind::Open)),
        )
    }
}
```

| 方法 | 作用 | 默认实现 |
| --- | --- | --- |
| `id` | 插件唯一标识，也是结果的 `source` | 必须实现 |
| `display_name` | 多来源时分组标题显示的名字 | 回退到 `id` |
| `keyword` | 收窄搜索的前缀，如 `f` | 无 |
| `query` | 产出候选，每次按键都会调用 | 必须实现 |
| `detail` | 详情面板内容 | 返回 `None` |

### 数据模型

`flint-protocol` 是宿主与插件之间唯一的契约：

- `LauncherItem`：`id`、`title`、`subtitle`、`icon`、`actions`、`score`、`source`、`path`
- `Action`：`id`、`title`、`kind`（`Open` / `Reveal` / `CopyPath` / `Copy` / `Custom`）、`primary`（回车绑定的那个，每条至多一个）
- `Icon`：`App` / `File` / `Symbol` / `None`
- `Detail` + `Field`：详情面板的标题、字段与动作
- `Capability` / `Risk`：见下节

### 能力与安全

插件**不直接操作系统**，只能向宿主申请能力：

```rust
use flint_protocol::{Capability, Risk};

Capability::FsRead.risk();            // Risk::Low
Capability::FsTrash.needs_confirmation(); // true，每次执行都要用户确认
```

- 20 项能力分四档风险：读取类为 `Low`；进程、网络、写剪贴板为 `Medium`；删除与执行命令为 `High`；提权为 `Critical`。
- `CapabilityGate::check(capability, confirmed)` 是唯一入口，返回 `Undeclared` / `NeedsConfirmation` / `SafeMode` 三种拒绝理由。
- 未声明即拒绝；`High` 及以上不接受"一次性授权"，每次都要确认。
- **安全模式**一个开关挂起所有 `Medium` 及以上操作，搜索照常可用。
- 每次决策都会进审计日志（`AuditLog`），效果与判定分开记录。

### 注册插件

目前是编译期注册，两处都要加（命令行与图形界面共用同一个引擎）：

```rust
// crates/flint-app/src/main.rs 和 crates/flint-ui/src/gpui_window.rs
let mut registry = ProviderRegistry::new();
registry.register(Arc::new(FilesPlugin::new(index)));
registry.register(Arc::new(NotesPlugin));
let engine = Engine::new(registry);
```

插件作为 workspace 成员放在 `plugins/` 下，依赖 `flint-protocol`、`flint-host`（需要索引时再加 `flint-core`）：

```toml
[dependencies]
flint-protocol.workspace = true
flint-host.workspace = true
```

### 写插件时的约定

1. **`query` 在每次按键时调用**，只做内存计算；索引、缓存、网络预热都放到启动阶段。
2. 最多返回 `limit` 条（引擎对每个插件最多取 32 条，合并后最多 100 条），超出的部分会被截断。
3. `id` 在插件内要稳定：选中项、frecency 都靠它，重新索引后不能变。
4. 设置 `source(self.id())`，宿主靠它把详情请求路由回插件。
5. `detail` 是懒加载的，可以读文件、查数据库；它不在查询热路径上。
6. 插件不碰 OS、不碰 UI，只返回数据——这条是硬约束，也是插件能被替换成 sidecar 进程的前提。

## 仓库结构

```text
crates/
  flint-protocol/   Spark Protocol：Item / Action / Detail / Capability / Risk
  flint-core/       纯逻辑：slab 索引、前缀视图、模糊排序、frecency
  flint-platform/   平台边界：扫描、数据目录、单实例锁、原生窗口
  flint-host/       Provider 注册表、查询引擎、能力网关、审计
  flint-config/     TOML 配置、快捷键解析与匹配
  flint-ui/         主题、视图状态机、GPUI 窗口、图标、热键、双击 Shift
  flint-app/        flint 命令行
plugins/
  flint-plugin-files/  内置文件搜索插件（Provider 参考实现）
packaging/          Info.plist、NSIS 脚本
scripts/            打包脚本
spikes/             一次性可行性验证（独立 crate，不参与主构建）
```

## 设计原则

1. `flint-core` 不认识 GPUI，也不认识 Win32/Cocoa，只依赖 `flint-protocol`。
2. 插件永远不直接操作 OS，只能通过 `Provider` 返回数据、向宿主申请能力。
3. `CapabilityGate` 是高危操作的唯一入口；`FsTrash`、`ShellExec` 每次执行都要逐次确认，安全模式下全部挂起。

## 构建与发布

```bash
# CI 在 macOS + Windows 上跑构建 / 测试 / clippy（-D warnings）
cargo test --workspace
cargo clippy --workspace --all-targets --features flint-app/gui -- -D warnings

# 本地打包
./scripts/package-macos.sh 1.0.0 target/release dist   # .app + .dmg
pwsh ./scripts/package-windows.ps1 -Version 1.0.0      # zip + NSIS 安装器

# 发布：打 tag 触发 release workflow
git tag v1.0.0 && git push --tags
```

release workflow 产出 macOS universal 二进制（arm64 + x86_64 用 `lipo` 合并）、DMG、Windows 便携 zip 与 NSIS 安装器。

## 许可

MIT。见 [LICENSE](LICENSE)。
