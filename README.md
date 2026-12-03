# Flint · 燧

一划即燃的跨平台启动器。macOS + Windows，Rust 内核，能力靠插件扩展。

> 技术方案见 [docs/Flint-项目技术方案.md](docs/Flint-项目技术方案.md)
> 进度与未解决问题见 [docs/进度与问题.md](docs/进度与问题.md)
> 实测结论与踩坑记录见 [docs/技术验证报告.md](docs/技术验证报告.md)

## 现在是什么状态

**v0.3 — macOS 端可用，Windows 端未验证。**

内核、插件宿主、GPUI 窗口、配置系统、打包流水线都已落地。macOS 上可以当日常启动器用；Windows 能编译、CI 通过，但**一次都没在真机上运行过**。

| 能力 | 状态 |
| --- | --- |
| 全盘索引（59.7 万条目 / 13.7 秒 / 81 MB） | ✅ |
| 前缀索引 + SIMD 子串预筛，查询 p95 0.28 ms | ✅ |
| 模糊排序 + 应用优先 + 位置惩罚 | ✅ |
| 应用真实图标（直接解析 `.icns`） | ✅ |
| 右侧详情面板（插件驱动） | ✅ |
| 关键词作用域（`f chrome`） | ✅ |
| 多插件结果分组 | ✅ |
| 全局热键 `⌘⇧Space`（**无需辅助功能权限**） | ✅ 已验证 |
| 失焦隐藏 / `Esc` 分层退出 / 热键唤回 | ✅ 已验证 |
| 单实例（重复启动唤起已有窗口） | ✅ macOS |
| 三档玻璃：纯色 / 毛玻璃 / 液态玻璃 | ✅ |
| 明暗主题 | ✅ |
| 配置系统，所有快捷键可改 | ✅ |
| 插件宿主：能力网关、安全模式、审计 | ✅ 骨架 |
| CI：macOS + Windows 双平台 | ✅ 全绿 |
| 打包：DMG / zip / NSIS 安装器 | ✅ |
| Windows 实机运行 | ⬜ **未验证** |
| sidecar 插件运行时 | ⬜ 下一步 |
| 托盘图标 / 开机启动 | ⬜ 未开始 |
| 签名与公证 | ⬜ 只有 ad-hoc |

## 快速开始

```bash
cargo build --release --features flint-app/gui

./target/release/flint index        # 建索引（全盘，约 14 秒）
./target/release/flint search chro  # 命令行搜索
./target/release/flint stats        # 索引状态
./target/release/flint bench 15     # 延迟分位

./target/release/flint              # 无参数 = 打开图形界面
```

或者打包成 .app：

```bash
./scripts/package-macos.sh 0.3.0 target/release dist
open dist/Flint.app
```

## 用法

| 操作 | 键 |
| --- | --- |
| 唤起 / 隐藏 | `⌘⇧Space` 全局热键 |
| 搜索 | 直接打字 |
| 选择 | `↑` `↓` |
| 打开目标 | `⏎` |
| 打开详情面板 | `⌘⏎` |
| 在访达中显示 | `⌥⏎` |
| 复制路径 | `⌘⇧C` |
| 切换明暗 | `Tab` |
| 切换玻璃档位 | `⌘G` |
| 返回上一层 / 隐藏 | `Esc`（详情 → 查询 → 窗口） |
| 退出 | `⌘Q` |

**关键词作用域**：`f chrome` 只在「文件与应用」插件里搜。关键词后必须有空格——否则打 `finder` 时会在中途闪进文件作用域。

**单实例**：再次启动不会开第二个窗口，而是把已有窗口叫出来。两个实例会抢同一个热键、各持一份索引，所以这是硬约束。

## 实测数据

Apple Silicon / macOS 27，`flint bench` 测得：

```text
index     1,503,042 entries in 28.8 s, 184 MB 内存 / 125 MB 磁盘   (不剪枝)
index       597,332 entries in 13.7 s,  81 MB 内存 /  48 MB 磁盘   (默认)
raw scan   18.4 ms      单线程全表字节匹配
query      p50 0.22 ms  p95 0.28 ms  max 0.52 ms
```

查询走两条路：**1–2 个 ASCII 字符走前缀索引**（二分查找）；**其余走 SIMD 子串预筛 + 模糊打分**。两条路都在单帧（16ms）之内。

热键到窗口可见：应用内 **3.4 ms**（不含系统合成）。

## 仓库结构

```text
crates/
  flint-protocol/   Spark Protocol：Item / Action / Detail / Capability / Risk
  flint-core/       纯逻辑：slab 索引、前缀视图、模糊排序、frecency
  flint-platform/   平台边界：扫描、数据目录、单实例锁、原生窗口
  flint-host/       Provider 注册表、查询引擎、能力网关、审计
  flint-config/     TOML 配置、快捷键解析与匹配
  flint-ui/         主题、视图状态机、GPUI 窗口、图标、热键
  flint-app/        flint 命令行
plugins/
  flint-plugin-files/  内置文件搜索插件（Provider 参考实现）
packaging/          Info.plist、NSIS 脚本
scripts/            打包脚本
spikes/             一次性可行性验证（独立 crate，不参与主构建）
```

三条不变量，写在代码里也写在文档里：

1. `flint-core` 不认识 GPUI，也不认识 Win32/Cocoa，只依赖 `flint-protocol`。
2. 插件永远不直接操作 OS，只能通过 `Provider` 返回数据、向宿主申请能力。
3. `CapabilityGate` 是高危操作的唯一入口；`FsTrash`、`ShellExec` 每次执行都要逐次确认，安全模式下全部挂起。

## 配置

首次运行生成 `~/Library/Application Support/Flint/config.toml`（Windows 为 `%APPDATA%\Flint\config.toml`）：

```toml
appearance = "auto"          # auto | light | dark
glass      = "frosted"       # solid | frosted | glass
hotkey     = "cmd+shift+space"
roots      = []              # 空 = 平台默认
exclude    = []

[keys]
open              = "enter"
open_secondary    = "cmd+enter"
reveal            = "alt+enter"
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

配置文件里**缺失的项会自动补默认值**，所以升级后新加的功能不会因为老配置而失效。

## 设计取舍（都是量过才定的）

**索引布局：字符串池 + 定长记录表，不用 `PathBuf`。** 每个 `PathBuf` 是 24 字节加一次堆分配，150 万条就是几百 MB。现在名字全在一个连续缓冲区里、目录去重存储，**每条约 54 字节**（含名字），这才让"全盘索引"成为可接受的默认值而不是内存炸弹。

**为什么不做倒排索引。** 倒排要处理增量更新、内存翻倍、中文分词；在当前规模上，前缀索引 + 子串预筛已经把 p95 压到 0.28ms。等条目过 500 万再谈。

**为什么短查询走前缀而不是子串。** 一是 `a`、`re` 这类查询会命中几十万条，逐条打分要 150ms；二是**前缀本来就是更对的产品行为**——打 "ch" 该出 Chrome，不该出 "hardware-config"。

**为什么位置影响排序。** 全盘索引意味着 `~/.cache/puppeteer/chrome` 和 `Google Chrome.app` 会竞争同一个查询。不删这些目录（会丢真实结果），而是按所在目录扣分——`.cache` 扣 90，`/Library` 扣 40。规则在 `slab::path_penalty`。

**为什么图标不用 `NSWorkspace`。** 它主线程调用会重入 GPUI 报 `RefCell already borrowed`，后台线程调用会死锁（同步回主线程）。改成直接解析 `.app/Contents/Resources/*.icns`——纯文件 IO，无重入风险。

**为什么原生窗口调用要"延后"。** `orderOut:` / `makeKeyAndOrderFront:` 会同步触发 NSWindow delegate 回调，GPUI 的回调里再次借用 app state。所以缓存 NSWindow 指针（`NativeWindow`），把所有原生调用移到**任何 GPUI 借用之外**，由控制器循环执行。

**已经踩过的坑（都写进代码注释和验证报告了）：**
- 前缀上界必须用**字符串后继**（"car" → "cas"），用"最后一个匹配字节"不是单调函数，会静默返回空区间
- 多字节查询不能走字节序前缀索引，中文两个字是 6 字节，落在错误的区间
- 分块扫描要**先按 node 去重再截断**，否则返回的行数少于请求数
- 热键必须先 `orderFront` 再 `activate`；反过来，隐藏中的窗口会报告自己 inactive，被失焦观察器当成"用户点了别处"
- 双击 .app 不带参数，如果默认跑 `stats`，表现就是"点了没反应"
- `LSUIElement` 会被 GPUI 的 `setActivationPolicy(Regular)` 覆盖，启动器会跑到 Dock 里

## 构建与发布

```bash
# CI 在 macOS + Windows 上跑构建 / 测试 / clippy（-D warnings）
# 带 gui feature —— 不带的话 Windows 的 GUI 代码永远不会被编译

# 本地打包
./scripts/package-macos.sh 0.3.0 target/release dist     # .app + .dmg
pwsh ./scripts/package-windows.ps1 -Version 0.3.0        # zip + NSIS

# 发布：打 tag 触发 release workflow
git tag v0.3.0 && git push --tags
```

release workflow 会产出 **macOS universal 二进制**（arm64 + x86_64 用 `lipo` 合并）、DMG、Windows 便携 zip 和 NSIS 安装器，并创建 draft release。

## 许可

MIT。见 [LICENSE](LICENSE)。

## 下一步

1. **Windows 实机验证** —— 唯一可能推翻选型的风险。IME 候选框、混合 DPI、`RegisterHotKey` 冲突全未知。
2. **sidecar 插件运行时** —— JSON-RPC over stdio + 4 字节长度前缀，复用现有 `Provider` trait，接上真正的能力执行器。
3. **索引增量更新** —— FSEvents / USN Journal；现在是全量重建。
4. **托盘图标与开机启动**。
5. **签名与公证** —— 分发前必须有，否则 Gatekeeper 会拦。
