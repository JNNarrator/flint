<p align="center">
  <img src="packaging/icons/icon-dark-256.png" width="104" alt="Flint">
</p>

<h1 align="center">Flint · 燧</h1>

<p align="center">
  一划即燃的跨平台启动器 · macOS + Windows · Rust 内核 · 能力靠插件扩展
</p>

按下热键，面板出现；输入即搜索，回车即打开。没有 Dock 图标，没有启动动画，没有"正在加载"。

<p align="center">
  <img src="docs/images/panel.png" width="720" alt="Flint 面板">
</p>

> 技术方案见 [docs/Flint-项目技术方案.md](docs/Flint-项目技术方案.md)

## 功能

### <img src="packaging/icons/ui-light/search-96.png" width="20" align="center"> 搜索

- **全盘索引**：字符串池 + 定长记录表，每条约 54 字节；建库一次，之后查询全在内存里完成。
- **两条查询路径**：1–2 个 ASCII 字符走前缀索引（二分查找），其余走 SIMD 子串预筛 + 模糊打分。p95 0.28 ms，远在单帧之内。
- **应用优先 + 位置优先**：标准安装位置（`/Applications`、`~/Applications`、Windows 开始菜单 / Program Files）里的应用获得加分，`/Volumes` 挂载卷和 `.cache` / `/Library` 等目录降权——安装盘 DMG 里的同名副本不会挤掉已安装的版本，`~/.cache/puppeteer/chrome` 也不会挤掉 `Google Chrome.app`。
- **中文名与拼音**：应用的中文显示名和它的全拼 / 首字母都进别名——搜「微信」、`wei`、`weixin`、`wx` 都能把 WeChat.app 排第一。
- **关键词作用域**：`f chrome` 只在「文件与应用」插件里搜。关键词后必须有空格。
- **文件查询语法**：`kind:app` / `kind:file` / `kind:folder` 收窄类型，`path:~/Downloads` 限定目录前缀，`ext:pdf` 或 `.pdf` 限定扩展名，`modified:today` / `modified:2026-12-01` / `modified:>2026-12-01` 按修改时间筛，`size:>10mb` / `size:<500kb` 按文件大小筛，`"annual report"` 按短语匹配；可以自由组合（`kind:app chrome`、`report .pdf path:~/Downloads kind:file size:>1mb`）。时间按本地日历日解释。不认识的 `key:value` 当普通文本，不会被吞掉。语法需要一个搜索词，单独的 `kind:app` 不会枚举全盘。`modified:` / `size:` 只对候选结果做一次实时 `stat`（不拖慢全盘索引），因此筛选范围是前若干候选，和 `kind:` / `path:` 一致。
- **查询语法（进阶）**：多词按词合取（每个词可命中文件名或所在目录，至少一个词命中文件名）；否定 `-word` / `!word` / 大写 `NOT` / `ext:!tmp` / `kind:!folder` / `-*.rs`；`in:video` 目录组件、`in:/mnt/video` 绝对路径；`a | b` 或大写 `OR` 组内或；`regex:^IMG_\d+` 正则（无效模式返回空）；`*.pdf` / `rep?rt` 通配（匹配整名、去扩展名的整名或单个完整词）；`content:invoice` 只查正文（路由到内容插件，不匹配文件名）。拼写容错只在零结果时触发：把打错的词换成词表里最近的词再搜一次，结果行标注「你是不是想搜 X」。
- **常用项优先**：打开过的文件和应用获得小幅加分（频率 14 天、最近使用 3 天半衰，最多记 512 条）。它只用来打破同分，压不过更准确的名字匹配；历史只存路径的 SHA-256，不存路径本身。
- **内容搜索**：`c invoice` 在文本、代码、Markdown、PDF（文本层，含 WPS / 福昕导出的中文 CID 编码）和 DOCX / XLSX / PPTX 的正文里找（`~/Documents` / `~/Desktop` / `~/Downloads`，单文件 ≤1 MB、PDF ≤32 MB，总量 ≤64 MB，按最近修改优先装填）。三台目录里可索引的文档约 2,300 份 / 29 MB，实测全部装得下。索引缓存在 `content-index.bin`，重启只重新读 `(大小, 修改时间)` 变过的文件；文件一保存就按事件增量更新（保存后约两秒可搜到），另有 10 分钟一次的全量兜底。结果带命中片段，「明细」里显示文件开头几行。内容搜索只在 `c ` 作用域里回答，不参与全局列表——一次按键不用为整个文档库买单，也永远不会把名字结果挤出前几行。云盘占位文件直接跳过，不会为了搜索触发下载。
- **多来源合并**：多个插件的结果按分数合并；来源超过一个时自动加分组标题。
- **Windows 全盘与系统项**：所有固定盘 + 开始菜单都进索引；控制面板、此电脑、网络、回收站、任务管理器、服务、注册表编辑器等系统自带项按中/英/拼音可搜（按本机实际存在的程序过滤）。
- **Windows 商店应用**：UWP / 微软商店应用没有可执行文件可索引，改为向 shell 枚举 `shell:AppsFolder`，按开始菜单里显示的名字（含中/英/拼音）搜到，回车交给系统按 AppUserModelId 启动。
- **名称完全匹配优先**：查询正好是文件名（不含扩展名）时排在仅包含查询的名字之前——搜 `zcode` 时 `Zcode.exe` 在 `zcode-python.exe` 前；同名 `.exe` 优先于 `.lnk`。

### <img src="packaging/icons/ui-light/window-96.png" width="20" align="center"> 面板

- 无边框浮层，失焦即隐藏，`Esc` 分层退出（详情 → 查询 → 窗口）。
- **位置记忆**：拖动过的面板按屏幕记住位置（`launcher.json`），换屏、拔掉显示器或改分辨率后自动收回到可见区，不会开在屏幕外。召唤时若鼠标在另一块屏，面板会跟到那块屏打开（macOS）。
- **搜索框**：gpui-kit `Input` 接管选区、撤销/重做、剪贴板与 IME 候选定位；首页 / 插件管理页自动聚焦，点结果行或空白处回焦，`Tab` 明暗、`↑↓`、`Enter`、`Esc` 在输入框内继续生效。
- **输入光标**：搜索框与插件页输入统一由 kit 绘制并闪烁。
- **窗口条**：搜索框下方一行，列出所有打开的窗口，可点击切换、`⌘1..9` 切换、`⌘W` 关闭。已打开的插件会在搜索结果里标「已打开」，回车直接切过去。
- **结果行**：标题、副标题之外，插件可以给 `caption` 一个独立固定列（来源、状态），行与行对齐；选中行按 `⌘K` 打开动作面板，`↑↓` 选择、`Enter` 执行、`Esc` 关闭，也可以直接用鼠标点。
- **窗口切换器** `⌘⇧P`：一个列表看全所有窗口（宿主页面与插件工作台标签），`⌘⌫` 关闭选中、`⌘⇧⌫` 关闭其他。
- **跨桌面**：插件窗口和工作台在被创建或聚焦时会跟随到当前桌面，不会被留在别的 Space 里找不到。
- **最近打开**：空输入时列出最近用过的窗口，回车直接回去。
- **空格 Quick Look 预览（macOS）**：列表里选中带路径的行按 `Space` 打开系统原生预览，`Esc` 或再按 `Space` 关闭。只在空输入时触发，`foo bar` 里的空格仍是空格；中文输入法把空格交给 IME 时会被拦下。
- **最近搜索记忆**：打开过某条结果的查询会记下来，空输入时并入最近列表，回车直接重搜。
- 明暗主题 `Tab` 切换；三档玻璃：纯色 / 毛玻璃 / 液态玻璃。macOS 上后两档使用系统 `NSVisualEffectView` 模糊（GPUI 0.3.0 已适配 macOS 27，图层树确认有 `CABackdropLayer`），叠加层只负责液态玻璃的光影线索。
- 右侧详情面板由插件驱动：类型、大小、修改时间、路径、可用动作；图片文件显示缩略图，文本文件显示前几行。
- 应用显示真实图标：macOS 直接解析 `.icns`；Windows 向 shell 要**每一个**文件、文件夹和程序的图标（后台线程提取并缓存，`.exe` / `.lnk` / 应用包按文件缓存，其余按扩展名缓存），取到之前先显示 Lucide 字形。

### <img src="packaging/icons/ui-light/keyboard-96.png" width="20" align="center"> 唤出

- **全局热键**：macOS `⌘⇧Space`，Windows `Ctrl+Shift+Space`。被别的软件占用时自动回退到备选组合，并在日志里写明实际生效的键。
- **双击 `Shift` 呼出**（Windows）：不占任何快捷键。
- **单实例**：重复启动不会开第二个窗口，而是把已有窗口叫出来。
- **托盘图标**：菜单栏常驻火焰标志，右键菜单可显示窗口、打开插件管理、从「打开的窗口」里前置任意插件窗口、全部收起 / 全部关闭或退出。窗口列表在标签打开 / 关闭时主动刷新，启动器隐藏时也不会过期。热键被别的软件抢走时，至少还有地方能点。唤起启动器不会自动收起已打开的插件窗口。
- 启动器主窗口和插件工作台都用原生显示/隐藏，不最小化，也不占 Dock / 任务栏。

### <img src="packaging/icons/ui-light/plugin-96.png" width="20" align="center"> 插件

- **sidecar 进程**：插件是独立进程，JSON-RPC over stdio（4 字节大端长度前缀）。`query` 单次 400 ms 超时；打开窗口 3 s、窗口事件 40 s——权限确认要等用户读完提示。**任何语言都能写**。
- **热插拔**：插件目录轮询（2 秒）。拖进去就加载，删掉就卸载，不重启。
- **崩溃自动重启**：退避 1s→30s；连续失败 5 次才放弃。一个插件崩溃不影响启动器，也不影响别的插件。
- **能力按插件隔离**：`CapabilityGate` 按插件 id 分桶；卸载或禁用时授权一起清掉。
- 内置文件搜索和第三方插件走**同一个注册表**，没有两套加载路径。
- **插件管理页**（搜「插件」）：打开时后台刷新 registry 清单，分「已安装 / 可安装」两组，搜索框过滤；`Enter` 安装 / 更新 / 启停，安装前先列权限确认；`⌘⌫` 或「移除」按钮删除。

#### 插件目录

索引在 [registry/](registry/)，`flint plugin search <关键词>` 可查。目前维护中的插件：

| 插件 | 版本 | 做什么 |
| --- | --- | --- |
| **剪贴板** `dev.flint.clipboard` | 0.3.2 | 文字 / 图片历史，按来源筛选，可置顶工作台与独立全局快捷键 |
| **JSON 格式化器** `dev.flint.jsonfmt` | 0.3.0 | 输入或打开 JSON，实时格式化成可折叠的树 |
| **端口与进程** `dev.flint.ports` | 0.2.2 | 谁占用了端口；按 CPU 看进程；停止 / 重启 launchd 与 `brew services` 服务 |
| **依赖体检** `dev.flint.deps` | 0.3.2 | 检查可升级包与缓存占用，复制命令；二次确认后卸载单个包或清理缓存 |

```bash
flint plugin install dev.flint.ports
flint plugin install dev.flint.deps
```

完整接口说明见 [docs/插件开发.md](docs/插件开发.md)。

### <img src="packaging/icons/ui-light/window-96.png" width="20" align="center"> 插件窗口

插件不能画像素，只能返回结构化内容（文本 / 列表 / 树 / 提示），由宿主渲染——**第三方插件破坏不了启动器的视觉语言**。

- **统一工作台**：所有插件窗口都在同一个共享窗口里以标签页打开——标签条显示图标与标题，`⌘1..9` 切换、`⌘W` 关闭当前标签；关掉最后一个标签，窗口才关闭。标签可拖拽重排、拖到标签条下方拆成新的工作台窗口、拖到另一个工作台的标签条合并；窗口位置和尺寸会记住，下次从原来的屏幕位置打开。不再有附着页或独立 OS 窗口，旧清单里的 `window` / `standalone` 仍能解析，但会被忽略。
- **窗口有自己的输入区**（gpui-kit `Input`：IME、选区、撤销、粘贴），和搜索框互不影响；点列表行/筛选/空白处后焦点自动回到输入框。
- **置顶**：插件声明 `ui.pin` 时，标签条右侧出现图钉（Lucide `pin` / `pin-off`）；置顶的是整个共享工作台窗口，所有标签一起置顶。
- **自绘窗口**：工作台不用系统标题栏，跟着明暗主题走；窗口边缘可拖动缩放，标签条统一提供最小化与关闭。
- 输入事件 80 ms 防抖后发给插件，传**全量文本**；插件慢或超时不闪屏，保留上一次结果。
- 列表行统一 48px 高、图片条目 40px 块状缩略图；行内动作（如「删除」）可点击且不触发整行确认。
- 插件状态提示（如「已复制到剪贴板」）以 gpui-kit `Notification` toast 浮在窗口右下角，不再占用工具栏。
- 权限确认、安装确认与更新提示都是 gpui-kit `AlertDialog` 对话框（`Enter` 确认、`Esc` 取消）。

### <img src="packaging/icons/ui-light/shield-96.png" width="20" align="center"> 插件能做事了

插件不能直接动系统，只能请求宿主，由宿主检查后执行：

```text
插件 → {"capability":"storage.kv","args":{"op":"set","key":"last","value":"x"}}
宿主 → {"ok":true}
```

- 身份由**宿主指定**，插件不能在请求里自称是谁。
- 未声明即拒绝；未接线也拒绝——**忘记接线不会变成默认允许**。
- 每一次请求都进审计日志，**包括被拒绝的**。
- 高风险能力（删除、执行命令、联网）默认每次都要用户确认，也可以对某个插件选「始终允许」——权限确认以 gpui-kit 对话框弹出，列出具体操作、后果说明与三条回答（允许一次 / 始终允许 / 拒绝）。
- 已接线能力：`storage.kv`、`storage.blob`、`ui.window`、`ui.pin`、`hotkey`、`fs.read`、`fs.list`、`fs.hash`、`fs.scan`、`app.list`、`app.launch`、`notify`、`net.http`、`fs.trash`、`app.uninstall`、`process.list`、`process.kill`、`process.set_priority`、`shell.exec`、`clipboard.read`、`clipboard.write`、`clipboard.watch`。完整参数、风险等级与未实现能力见 [docs/插件开发.md](docs/插件开发.md)。

### <img src="packaging/icons/ui-light/shield-96.png" width="20" align="center"> 高危操作框架

设计文档里那条红线已经落成代码：**插件只能提案，宿主负责执行**。

```text
插件提交意图 → Plan（路径检查、生成步骤） → 预览 → 用户确认 → 执行 → 撤销
```

- `safety.rs`：系统目录和用户文档目录**硬编码**保护，符号链接解析后再判断，`..` 一律拒绝。
- `quarantine.rs`：删除不是 unlink，是先移进隔离区，保留 14 天，记录原始路径。
- **隔离区页面**：设置页入口（「隔离区（N 项）」），子页列出隔离的文件/应用（原名、原路径、大小、隔离时间、剩余保留天数），可恢复、彻底删除（二次确认），页脚清空已过期项。
- `executor.rs`：唯一动磁盘的模块，执行前**再查一遍**路径防护——计划是之前建的，不能假设它还有效。
- `Journal`：撤销日志持久化，重启后仍可撤销。

能力侧已接入 `fs.trash` 与 `app.uninstall`（都走同一套 Plan → 隔离区 → 撤销日志）。命令行提供 `flint trash` / `flint undo` 体验：

```bash
flint trash a.txt b.txt          # 只预览，不动文件
flint trash a.txt b.txt --yes    # 执行，打印撤销 id
flint undo                       # 列出可撤销的
flint undo undo-1796348705       # 撤销
```

能力名用点号（`fs.read`、`process.set_priority`），因为它是给人看的——插件清单、审计日志、权限弹窗里都是它。

### <img src="packaging/icons/ui-light/config-96.png" width="20" align="center"> 配置

- **设置页可搜索**：输入「设置」或 settings，回车打开。里面有开机启动（Windows 读取 `StartupApproved`，被任务管理器禁用时显示「被系统禁用」）、明暗主题、玻璃效果、检查更新开关、编辑器字号与树形字号（`−`/`+` 按钮、方向键或直接输入数字）、插件快捷键（录制/清除覆盖），以及 `OCR 扫描件` 开关、`内容搜索目录` 和 `索引目录`（按 `,` 分隔填目录，回车保存，目录改动重启后生效）。
- **改动会写回 `config.toml`**，且**不重写整个文件**——注释、空行、顺序都保留。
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
| 唤起 | `⌘⇧Space` | `Ctrl+Shift+Space` 或双击 `Shift` |
| 搜索 | 直接打字 | 直接打字 |
| 选择 | `↑` `↓` | `↑` `↓` |
| 打开 | `⏎` | `Enter` |
| 详情面板 | `⌘⏎` | `Ctrl+Enter` |
| 在文件管理器中显示 | `⌥⏎` | `Alt+Enter` |
| 复制路径 | `⌘⇧C` | `Ctrl+Shift+C` |
| 明暗 | `Tab` | `Tab` |
| 玻璃档位 | `⌘G` | `Ctrl+G` |
| 窗口切换器 | `⌘⇧P` | `Ctrl+Shift+P` |
| 打开设置 | `⌘,` | `Ctrl+,` |
| 关闭当前页面 | `⌘W` | `Ctrl+W` |
| 返回上一层 / 隐藏 | `Esc` | `Esc` |
| 退出 | `⌘Q` | `Ctrl+Q` |

页脚显示的是你实际绑定的键，不是源码里写死的。双击 `Shift` 仅在 Windows 提供；macOS 需要辅助功能权限，Flint 不申请，因此不启用。

## 配置

首次运行生成 `~/Library/Application Support/Flint/config.toml`（Windows 为 `%APPDATA%\Flint\config.toml`）：

```toml
appearance = "auto"          # auto | light | dark（auto 目前等同 dark）
glass      = "frosted"       # solid | frosted | glass
hotkey     = "cmd+shift+space"   # Windows 默认 "ctrl+shift+space"
roots      = []              # 空 = 平台默认
exclude    = []
content_roots = []           # `c ` 内容搜索额外索引的目录，空 = 只用 Documents/Desktop/Downloads
ocr_scanned_pdf = false      # 实验特性：对无文本层的扫描版 PDF 做 OCR（目前仅 macOS）
check_updates = true         # 每日最多检查一次更新
editor_font_size = 13
tree_font_size   = 12

[keys]
open              = "enter"
open_secondary    = "cmd+enter"     # Windows: "ctrl+enter"
reveal            = "alt+enter"
copy_path         = "cmd+shift+c"   # Windows: "ctrl+shift+c"
move_up           = "up"
move_down         = "down"
dismiss           = "escape"
quit              = "cmd+q"         # Windows: "ctrl+q"
open_settings     = "cmd+,"         # Windows: "ctrl+,"
close_page        = "cmd+w"         # Windows: "ctrl+w"
switch_window     = "cmd+shift+p"   # Windows: "ctrl+shift+p"
toggle_appearance = "tab"
cycle_glass       = "cmd+g"         # Windows: "ctrl+g"

[plugin_keys]
# 插件全局快捷键覆盖：键为 "<插件 id>.<action>"
# "dev.flint.clipboard.toggle" = "cmd+alt+v"   # Windows: "ctrl+alt+v"；"" 或 "none" 禁用
```

（节选；其余缺项自动补默认值。）

## 插件开发

完整接口说明见 **[docs/插件开发.md](docs/插件开发.md)**。这里是摘要。

### 一个插件是一个目录

```text
~/Library/Application Support/Flint/plugins/
└── example/
    ├── plugin.toml
    └── flint-plugin-example
```

```toml
schema = "spark/1"
id = "dev.flint.example"
name = "示例插件"
entry = "flint-plugin-example"
keyword = "hello"
capabilities = ["ui.window", "storage.kv"]
```

### 宿主调插件

| 方法 | 何时 |
| --- | --- |
| `query` | 每次按键 |
| `detail` | 用户按 `⌘⏎` |
| `open_window` | 用户激活窗口条目 |
| `window_event` | 窗口输入变化（80ms 防抖）、列表/筛选/工具条动作、刷新与关闭 |
| `close_window` | 窗口关闭 |
| `clipboard_event` | 插件订阅 `clipboard.watch` 后，剪贴板变化时由宿主推送 |
| `hotkey_event` | 插件注册的全局快捷键被按下 |

### 插件调宿主

插件不能直接动系统，只能请求：

```json
{"id":1,"method":"host","params":{"capability":"storage.kv","args":{"op":"set","key":"k","value":"v"}}}
```

宿主按「解析能力名 → 查网关 → 执行 → 写审计」四步处理，每一步的拒绝都会进审计日志。

### 三条硬约束

1. **插件不能碰像素**：只返回 `Text` / `List` / `Tree` / `Notice`，宿主渲染。
2. **插件不能直接动系统**：只能请求能力，宿主决定执不执行。
3. **`query` 在每次按键时调用**：只做内存计算。

## 品牌与图标

「燧」是取火之器，燧石即 flint。图标是两块石头相击之后的一对火舌：主焰高、向左侧收尖，副焰矮、贴右侧——一个内核，加一枚可拼装的模块，正好是插件化的隐喻。

矢量源在 [`packaging/brand/`](packaging/brand/)，生成物在 [`packaging/icons/`](packaging/icons/)。**改图标改 SVG，不要改 PNG。**

```bash
./scripts/build-icons.sh    # SVG → PNG 梯度 / .icns / .ico / 托盘模板
```

### 落在哪里

| 位置 | 用哪张 | 说明 |
| --- | --- | --- |
| macOS 应用包 | `icon-dark.icns` | Finder、DMG、启动台 |
| Windows exe | `icon-dark.ico` | 任务栏、资源管理器（16–256 全尺寸） |
| 菜单栏 | `tray-template.png` | **模板图**：系统按明暗自动反色，一张顶两张 |
| 界面左上角 | `mark-{dark,light}-256.png` | 跟随主题切换，编译进二进制 |

明暗两套不是备选，是**必须**：浅色版把渐变压深，深色版带暖光晕。把浅色版放到深色底上，是品牌手册明确列为错误的做法。

### 界面图标

界面功能图标统一使用 **Lucide**（经 gpui-kit 的 `Icon` 组件与 `gpui-kit-assets` 资产渲染，跟随主题文字色着色）。Flint 的历史图标名（`settings`、`folder`、`doc`、`warning`…）在 `ui_icons::lucide` 中映射到 Lucide 图标，插件通过 `Icon::Symbol` 指名的旧协议名（`puzzlepiece` / `braces` / `gearshape` / `magnifyingglass`）继续有效。

gpui-kit 默认资产只带 101 个组件图标；Flint 额外用到的 Lucide 图标在 `crates/flint-ui/src/kit_assets.rs` 中用 `icon_assets!` 显式内嵌，并与默认 `Assets` 组合成 `AppAssets` 作为应用资产源。

落在这些地方：

| 位置 | 图标 |
| --- | --- |
| 结果行 | 按类型取 `folder` / `file` / `doc` / `txt` / `pdf` / `sheet` / `slides` / `image` / `video` / `audio` / `archive` / `code` / `config` / `font` / `link` / `db` / `package` / `executable`；macOS 的应用包与 Windows 的所有路径改用系统图标，字形只在系统图标到达前顶上 |
| 设置页 | `power`、`sun` / `moon`、`layers`、`refresh`、`font`、`keyboard` |
| 页面标签 | `search`、`window` |
| 通知 | `info`、`check`、`warning`、`error` |
| 权限提示 | `shield` |
| 窗口控件 | `pin` / `pin-off`、最小化 / 关闭（kit 组件图标） |

品牌图形（火焰标志、应用图标、托盘模板图）仍是自绘矢量，生成物在 `packaging/icons/`，**改图标改 SVG，不要改 PNG**。

### 一个教训

品牌包里附带的 PNG **右下角烧了「AI 生成」水印**，而 SVG 是干净的。所以品牌图标不是直接拷贝，而是从矢量重新渲染——见 [`scripts/build-icons.sh`](scripts/build-icons.sh)。

GPUI 的图片是 **BGRA** 不是 RGBA。忘了换通道不会报错，只会把橙色火焰渲染成蓝色。

## 检查更新

```bash
flint update              # 报告新版本、改动说明、下载地址
flint update --download   # 下到 ~/Downloads 并校验 sha256
flint update --install    # 下载、校验、替换当前安装并重启
```

界面里发现新版本时也会提示「下载并重启」：下载到数据目录的 `updates/`、按 `SHA256SUMS` 校验，然后由更新助手在当前进程退出后替换安装（macOS 替换整个 `.app`，Windows 从便携 zip 取 `flint.exe`），启动新版本并短暂确认它没有崩溃；失败则恢复备份并重新启动旧版本。macOS 需要安装位置可写（通常在「应用程序」），不在 `.app` 里运行或目录无写权限时会给出提示，不会动原文件。启动时会清理 `updates/` 里的旧下载与助手。`--install` 需要带 GUI 的构建（正式发布的包都带）；没有 GUI 的构建会提示改用 `--download`。

每天最多查一次（GitHub 未认证 API 限 60 次/小时，而且每次启动都弹更新会让人直接关掉这个功能）。设置页可以关；`flint update` 是主动命令，任何时候都能用。

release 可以额外发布一个 `update.json`：用 ECDSA P-256 签名的版本号 + 安装包哈希 + 单调递增的 `seq`。App 里编译了公钥时会先验签再提示，下载也按签名里的哈希校验，回滚的旧版本会被拒绝；没有信封的 release 继续走 `SHA256SUMS`。生成密钥、签名与生效步骤见 [docs/更新签名.md](docs/更新签名.md)。

## 插件分发

**没有插件商店。** 插件靠一份索引发现：索引是一个文件，指向每位作者自己的仓库。

```bash
flint plugin search 截图
flint plugin install dev.you.flint-shots
flint plugin update
```

安装时**先列权限，再下载**——会拒绝的人不该先等一次下载。高危能力用人话写清后果：

```text
它会申请这些权限：
  ui.window · 低风险：打开属于它自己的窗口，里面可以放任何内容。
  shell.exec · 高风险：在你电脑上运行任意命令。它可以删除文件、安装软件、
              把数据发到网上——确认框只能告诉你它要跑什么，
              拦不住命令本身的破坏力。
```
### 为什么只存指针

- **只有一个更新路径。** 代码在谁的仓库，更新就在谁那儿发版。
- **审核针对具体提交。** 条目钉住 commit 和每个平台产物的 sha256；作者事后 force-push 换不掉已审核的代码。
- **许可干净。** 别人的代码不进本仓库。

详细规范见 [docs/插件分发规范.md](docs/插件分发规范.md)，索引在 [registry/](registry/)。

## 仓库结构

```text
crates/
  flint-protocol/   Spark Protocol：Item / Action / Detail / Capability / Risk
  flint-core/       纯逻辑：slab 索引、前缀视图、模糊排序、frecency
  flint-platform/   平台边界：扫描、数据目录、单实例锁、原生窗口
  flint-host/       Provider 注册表、查询引擎、能力网关、审计、更新与原地自更新
  flint-config/     TOML 配置、快捷键解析与匹配
  flint-ui/         主题、视图状态机、GPUI 窗口、gpui-kit 组件桥接（Root/List/Tree/Input/Editor/TabBar/Kbd/Tag/AlertDialog）、Lucide 图标、热键、双击 Shift
  flint-app/        flint 命令行
plugins/
  flint-plugin-files/  内置文件搜索插件（Provider 参考实现）
  flint-plugin-content/ 内置内容搜索（文本/代码/Markdown，`c ` 作用域）
packaging/          Info.plist、NSIS 脚本
scripts/            打包脚本
spikes/             一次性可行性验证（独立 crate，不参与主构建）
```

## 设计原则

1. `flint-core` 不认识 GPUI，也不认识 Win32/Cocoa，只依赖 `flint-protocol`。
2. 插件永远不直接操作 OS，只能通过 `Provider` 返回数据、向宿主申请能力。
3. `CapabilityGate` 是高危操作的唯一入口；`FsTrash`、`ShellExec` 等默认每次确认，用户可对某个插件选择「始终允许」；安全模式下全部挂起。
4. **UI 优先使用 gpui-kit，不重复造轮子**：新增或改动的界面优先用 gpui-kit 组件（Button / Input / Editor / List / Tree / TabBar / Kbd / Tag / AlertDialog / Notification 等），主题经 `theme_bridge` 单向桥接；只有宿主窗口层、kit 缺失组件或组件与窗口级交互冲突时才自绘，并在代码或文档里注明原因。缺组件/通用能力前先查 [docs/gpui生态库选型.md](docs/gpui生态库选型.md)（awesome-gpui 全量评估）：兼容的优先引入或移植单组件源码，不引入第二套完整组件库 / `gpui-pre` / fork 依赖。详细约定与现状见 [docs/gpui-kit迁移.md](docs/gpui-kit迁移.md)。

## 构建与发布

```bash
# CI 在 macOS + Windows 上跑构建 / 测试 / clippy（-D warnings）
RUSTUP_TOOLCHAIN=1.100.0 cargo test --workspace --features flint-app/gui
RUSTUP_TOOLCHAIN=1.100.0 cargo clippy --workspace --all-targets --features flint-app/gui -- -D warnings

# 本地打包
./scripts/package-macos.sh 1.4.0 target/release dist  # .app + .dmg
pwsh ./scripts/package-windows.ps1 -Version 1.4.0     # zip + NSIS 安装器

# 发布：打 tag 触发 release workflow
git tag v1.4.0 && git push --tags
```

release workflow 产出 macOS universal 二进制（arm64 + x86_64 用 `lipo` 合并）、DMG、Windows 便携 zip 与 NSIS 安装器。

## 许可

MIT。见 [LICENSE](LICENSE)。
