# 变更日志

## 1.3.18 · 2026-12-24

**插件窗口统一进共享工作台：不再有附着页，也不再开独立 OS 窗口。**

- **所有插件窗口都是一个工作台标签**：JSON 格式化器、剪贴板、依赖体检、端口与进程等不再各自开窗口，而是和之前的「多标签」模式一样进入同一个共享窗口。标签条显示图标与标题，`⌘1..9` 切换、`⌘W` 关闭当前标签；关掉最后一个标签，工作台窗口才关闭。
- **移除附着模式**：`PageBody::Plugin`、插件页输入区、附着页预览、`attached_*` 队列与旧 controller worker 全部删除；插件窗口只剩一种形态，不再有 `embedded` / `standalone` 分支。
- **旧字段只兼容不生效**：插件清单的 `window = "attached" | "detached"`、`standalone = true`，registry 条目的 `standalone`，以及配置里的 `plugin_windows` / `plugin_window_layout` 仍能解析，但宿主一律忽略。新清单不要再写这些字段。
- **旧数据容错**：旧 `pages.json` 里的插件页、旧 `recents.json` 里的插件条目会被逐条跳过，不会让整份文件失效；宿主页面和最近记录照常恢复。
- **`ui.pin` 作用于共享工作台**：插件声明 `ui.pin` 时，标签条右侧出现图钉；置顶 / 取消置顶的是整个共享工作台窗口，并仍通过插件的 `pin` / `unpin` action 完成。插件不再获得自己的程序坞 / 任务栏条目，窗口标题栏也由工作台统一提供。
- **设置页精简**：「插件窗口样式（多标签 / 独立窗口）」一行随独立窗口一起移除；快捷键行上移一位。
- **路由统一**：热键、托盘「打开的窗口」、窗口条和 `⌘⇧P` 切换器都经 `plugin_windows` 注册表聚焦 / 关闭工作台标签；唤起启动器时已打开的工作台留在桌面，不自动收起。

## 1.3.17 · 2026-12-24

- **插件窗口的模式独立一行**：`ListFilter` 新增可选 `group` 字段。带 `group: "mode"` 的 chip 不再和普通筛选 chip 挤在同一行，而是画成上方单独的分段控件；这样「依赖体检」切换可升级 / 缓存时，工具栏不会一会儿四个 chip、一会儿一个都不剩。字段是新增的，旧宿主收到它只是照旧画在同一行，插件不需要探测宿主版本。
- **依赖体检 0.3.1**：模式 chip 带上 `group: "mode"`，配合上面的宿主改动。
- **依赖体检 0.3.2**：brew 缓存清理改用 `brew cleanup --prune=all`（普通 `cleanup` 保留已装 formula 当前版本的下载缓存，满缓存时几乎不删东西），npm 改为测量 `_cacache`，清理成功后立刻重新测量并在行上显示 `820 MB → 43 MB（已清理）`。

## 1.3.16 · 2026-12-23

- **插件窗口工作台**：`detached` 插件默认在同一个共享窗口里以标签页打开，标签条显示图标与标题，`⌘1..9` 切换、`⌘W` 关闭，关掉最后一个标签才关窗口。声明 `standalone = true` 或 `ui.pin` 的插件（JSON 格式化器、剪贴板）仍保留独立 OS 窗口。设置页新增「插件窗口样式：多标签 / 独立窗口」，写入 `plugin_window_layout = "tabs" | "windows"`；旧 `plugin_windows` 仍能解析以兼容旧配置，但不再生效。
- **插件窗口跨桌面**：创建或聚焦插件窗口时设置 `NSWindowCollectionBehaviorMoveToActiveSpace`，并在激活后补 `orderFrontRegardless`；之前插件窗口留在别的 Space 时看起来像「打不开」。启动器自己的面板仍保持 `CanJoinAllSpaces`，避免 AppKit 因两种行为冲突抛异常。
- **集中管理已打开的窗口**：搜索结果对已打开的插件窗口标「已打开」，回车直接切到已有窗口；`⌘⇧P` 切换器改用完整的窗口条（宿主页面 + 工作台标签 + 独立窗口）并修复了打开时搜索框仍持有焦点、方向键/回车被吞的问题；托盘新增「打开的窗口」子菜单（点击前置）与「全部收起 / 全部关闭」。唤起启动器不自动收起插件窗口。
- **修复 `DetachedWindow.handle` 从不回填**：以前点击窗口条 / 切换器里已打开的独立窗口没有反应；现在统一通过 `plugin_windows` 注册表按窗口 id 聚焦/关闭，工作台标签走同一套队列。
- **插件筛选 chip 不再“看起来选错”**：筛选 chip 改为宿主自绘，选中为实心强调色，未选中 hover 保持中性；之前 kit Button 的 hover 与选中都用强调色，鼠标停在「监听端口」上时会让列表看起来和筛选标签对不上。
- **插件列表列对齐**：动作列按当前视图里最多的动作数预留固定宽度，服务行多出的「停止 / 重启」不会再挤压 PID / CPU 列；端口与进程 0.2.2 同时把「服务」标记移到副标题，PID 始终留在固定列。
- **插件动作的等待提示**：插件窗口里的动作（检查依赖、刷新端口）可能耗时数秒，期间窗口原本毫无变化。动作发出后工具栏显示「处理中…」，回答到达即消失。
- **插件权限提示可见**：插件自己的窗口请求高权限（如 `shell.exec`）时，确认框画在启动器上；启动器隐藏时帧循环停摆，提示要等下一次 summon 才出现，插件只能等到 30 秒超时被拒。现在确认请求会唤醒 watcher 线程，先把启动器带上前台，再弹框。
- **`shell.exec` 大输出不再误报失败**：输出超过 64 KB 上限时，旧实现提前关闭管道，命令被 SIGPIPE 杀掉，宿主报告 `exit code -1`（`ps -Ao ...` 在进程多的机器上必现）。现在把剩余输出读完丢弃，命令正常退出，前 64 KB 保留。
- **插件窗口标题栏**：插件窗口自绘标题栏，但 AppKit 的红绿灯按钮仍会叠在标题文字上（绿色缩放按钮压住首字）。创建插件窗口时隐藏系统按钮，最小化/关闭继续用自绘按钮。

## 1.3.15 · 2026-12-21

**原地自更新、macOS 27 毛玻璃可见、搜索优先标准安装位置；修复独立插件窗口无法缩放。**

- **搜索结果优先级**：同名的多个应用（例如挂载在 `/Volumes/...` 的安装盘 DMG 副本和 `/Applications` 里的安装版）分数相同，以前由索引顺序决定先后。现在挂载卷降权，`/Applications`、`~/Applications` 以及 Windows 开始菜单 / Program Files 等标准安装位置里的应用获得小幅加分；索引格式升到 `FLNTSLB6`，旧索引自动重建。
- **原地自更新**：新增 `flint-host::self_update`。`flint update --install` 与 GUI 更新提示（「下载并重启」）会下载并校验更新包（macOS DMG / Windows 便携 zip），暂存到安装位置同目录并核对版本；退出后由更新助手等待旧进程结束，备份旧版本、换入新版本并启动，观察启动失败则自动回滚并重启旧版本。macOS 用 `ditto` 复制 `.app`（不在 `.app` 内或目录不可写时报错且不动原文件），Windows 直接替换 `flint.exe`（NSIS 安装版与便携版通用）；`--download` 保留原行为，启动时清理 `updates/` 残留。
- **macOS 27 毛玻璃**：确认 GPUI 0.3.0 的 `Blurred` 在 macOS 27 已生成带 `gaussianBlur` 的 `CABackdropLayer`（旧 0.2.2 的 `Selection` 材质才是失效根因）；调低 Frosted / Glass 面板染色 alpha（深色 0xD2 / 0xBC，浅色 0xE2 / 0xCE），让系统模糊可见并保持文字可读。
- **独立插件窗口可缩放（macOS）**：GPUI 0.3.0 在 `titlebar: None` 时没有给窗口加 `NSWindowStyleMask::Resizable`，剪贴板、jsonfmt 等自绘标题栏的窗口无法拖动边缘调整大小。新增 `mac_window::ensure_resizable` 补回该样式位（Windows 由 GPUI 正常处理）。

## 1.3.14 · 2026-12-19

**gpui-kit 波次 7 与 P1/P2/P3 补迁；设置页布局与毛玻璃、圆角窗口视觉修复**

- **gpui-kit 波次 7**：附着插件页输入改 kit `Input`；插件窗口按钮/chip/徽章迁 kit `Button`/`Tag`；页面条/页脚改 kit `TabBar`/`Kbd`；启动器结果列表改用 kit `List` + `LauncherListDelegate`，多来源分组、滚动与选中由组件接管；JSON 树改 kit `Tree`，展开状态回写并支持搜索过滤保留祖先。
- **P1 补迁**：插件快捷键子页与窗口切换器改用 kit `List` + Delegate，删掉手绘行与滚动数学；模态键位与快捷键捕获保持不变。
- **P2 补迁**：设置页布尔项改用 kit `Switch`（阻止与行点击重复触发，主题桥区分开关轨道色）；字号加减与插件窗图标按钮补 kit `Tooltip`；经页签或切换器进入设置页时刷新 autostart 状态。
- **P3 补迁**：详情面板字段改用 kit `DescriptionList`；附着插件页只读 `View::List`/`View::Tree` 预览改用 kit `List`/`Tree`，预览状态在 controller tick 同步。
- **布局修复**：设置页的 kit `List` 放入 `flex_1 + min_h(0)` 容器，避免压缩输入行、页签条与 footer，并修复 `TabBar` 下划线被裁的问题。
- **视觉修复**：Windows 上窗口根面板圆角改为 6pt，填满 DWM 圆角裁剪区，消除左上/右上角短白亮条；仅液态玻璃保留强边框，毛玻璃与纯色共用细边，毛玻璃根面板跳过顶边，消除窗口顶部白灰条；补 `only_glass_gets_the_strong_border` 单测。
- **界面约定**：项目 UI 优先使用 gpui-kit，适用范围与自绘例外记录在 `docs/gpui-kit迁移.md`，`README.md` 同步。
- **插件**：registry 中的剪贴板 v0.3.2（「剪切板」搜索别名）已是最新；jsonfmt v0.3.0 之后只有发布流程调整、没有插件功能改动，因此本次不新发插件版本，保持现有双平台包。

## 1.3.13 · 2026-12-19

**Windows 手测回归修复：全盘应用搜索与系统自带项、开机启动、字号设置、窗口拖动、原生剪贴板与实时刷新的剪贴板窗口、Windows 应用图标、丢输入修复。**

- **应用搜索（Windows）**：`full_disk_roots()` 之前只扫 `/`（当前盘的根），C 盘整个没进索引，`AppData` 被剪枝也把用户级开始菜单挡在外面。改为全部固定盘 + 用户开始菜单；watcher 与扫描共用同一套剪枝/分类规则（按相对根的路径判断）；新增 Windows 系统目录剪枝（`WinSxS`/`Prefetch`/`SoftwareDistribution` 等）；`path_penalty` 认盘根下的 `Windows`/`$Recycle.Bin`/`ProgramData`。索引格式升到 `FLNTSLB5`（旧索引自动重建）。
- **Windows 自带项**：新 `flint_platform::system`（系统位置 + 工具表，按本机实际存在的程序过滤，标题随系统 UI 语言，别名含中/英/拼音）+ `flint_ui::system_provider`：控制面板、此电脑、网络、回收站、任务管理器、设备管理器、服务、注册表编辑器、计算器等可搜可开。
- **排序**：`SlabIndex::score_match`（前缀视图与子串扫描共用）给「文件名词干与查询完全相等」+60 分、`.exe` 比同名 `.lnk` +10 分——搜 `zcode` 现在 `Zcode.exe` 排第一（`zcode-python.exe` 之后）。
- **Windows 应用图标**：新 `flint_platform::icon_win` 用 `SHGetFileInfoW` + GDI 取 `.exe`/`.lnk`/`.appref-ms` 的图标转 PNG；`IconCache` 线程安全化，后台线程提取、tick 唤醒刷新，未就绪先显示通用应用字形。
- **路径前缀**：`platform::plain_path` 去掉 watcher 根被 `canonicalize()` 带来的 `\\?\`；索引与结果路径显示为普通路径。
- **开机启动（Windows）**：读 `StartupApproved\Run`，被任务管理器关掉时显示「被系统禁用」，重新开启一并恢复；登录项为 `"flint.exe" gui --autostart`（隐藏启动等热键）；GUI 独占控制台时释放它；设置页切换后标签即时刷新。
- **字号设置**：`←`/`→`（或 `-`/`=`）沿 11–20 档位步进，行内 `−`/`+` 按钮（数字居中），也可直接输入数字回车；提示改为 2.5 秒自动消失，换页/隐藏时清除。
- **窗口拖动（Windows）**：搜索行与插件窗标题栏补 `window_control_area(Drag)`。
- **丢输入修复**：每帧回调持着 GPUI `App` 借用时调用原生窗口函数（`ShowWindow`/`SetForegroundWindow`）或起进程（`cmd /C start`、`clip`、PowerShell）会泵 Win32 消息队列，把排队的输入重入分发后丢弃（手测日志 20 次 `RefCell already borrowed`）。原生 show/hide 改到 `foreground_executor`，打开/定位路径放独立线程。
- **剪贴板（宿主，Windows）**：新 `clipboard_win` 直接走 Win32 `CF_UNICODETEXT`/`CF_DIB`/`PNG` 读写（取代 PowerShell `GetText` / `clip.exe`，修中文乱码与回读字节漂移）；`clipboard.write` 返回写后的剪贴板序号 `sequence`。
- **剪贴板插件 0.3.x**：按 `sequence` 识别自身回声（点历史复制不再多出一条）；`LauncherItem` 新增 `caption` 字段，「来自 xxx」占固定列并与时间列一起固定列宽对齐；新复制到达时清掉旧「已复制到剪贴板」提示。插件 v0.3.1（双平台包）。
- **剪贴板窗口实时刷新**：协议 `WindowEventKind::Refresh`；宿主在 `clipboard_event` 送达后置 refresh 标志，分离插件窗口的 worker 轮询到后发 `Refresh` 事件并应用新视图（保留当前搜索/筛选）。
- **界面细节**：页面条目标签下移 2px 并定高（选中下划线不再顶字）；混合来源结果高度计入分组标题；`recents.json` 文件名恢复（自动迁移被误改的 `·ents.json`）；检查更新：本平台无资产时不弹窗、下载失败清理半截文件、安装包下载超时 900s。
- **插件**：jsonfmt v0.3.0 补 Windows x86_64 包（双平台发布流程）；剪贴板 v0.3.1。

## 1.3.12 · 2026-12-18

**gpui-kit 波次 5：Root / 通知 / 输入框 / 对话框与 Lucide 图标；插件窗口与剪贴板体验修复；macOS 27 TouchBar 崩溃兜底。**

- **窗口根挂 kit `Root` + 通知**：启动器与插件窗口都包进 `gpui_component::Root`（透明表面，原手绘面板/圆角/毛玻璃不变）；插件状态提示（已复制到剪贴板、复制失败等）改为 kit `Notification` toast（右下角，按文案分 success/error），输入/筛选会清旧状态避免误弹。
- **插件窗口搜索行换 kit `Input`**：IME、选区、撤销、粘贴由 kit 引擎接管；点列表行、操作 chip、筛选 chip 或空白处后焦点自动回到输入框；`Esc` 走 kit Escape action 关窗。
- **图标统一到 Lucide**：`ui_icons` 改为 Flint 名称 → Lucide 映射（49 个名称 + 旧协议名 `puzzlepiece`/`braces`/`gearshape`/`magnifyingglass`）；`kit_assets.rs` 用 `icon_assets!` 显式内嵌默认 101 个组件图标之外的 Lucide 图标并与默认 `Assets` 组合成 `AppAssets`；标题栏图钉 emoji 换 Lucide `Pin`/`PinOff`；设置页、页签条、通知、权限提示、安装警告全部 Lucide。
- **权限确认 / 安装确认 / 更新提示 → kit `AlertDialog`**：控制器 tick 把提示状态镜像为 Root 对话框；权限确认用自定义 footer（拒绝 / 始终允许 / 允许一次），更新与安装用默认 footer（本地化按钮文案）；Enter/Esc 由对话框 Confirm/Cancel 绑定处理，launcher 在提示期间忽略按键；对话框仅在窗口可见时打开，重新唤起时重开以把焦点落在对话框上；窗口在提示期间预留 440px。
- **设置页与插件管理列表**：设置行与插件管理列表改用 gpui-kit `List`（虚拟滚动、选中高亮、键盘导航来自组件）；修复 kit `List` 把子元素竖排的问题与插件管理 List 高度塌陷空白。
- **主题桥接修复**：`theme_bridge::unpack` 按 Flint 的 `0xRRGGBBAA` 读取（此前误按 ARGB，选中行背景渲染成不透明亮黄）；选中背景调淡为白色 4% alpha。
- **插件列表**：行统一 48px 高（kit List 统一测量，混合高度会重叠），图片条目 40px 块状缩略图，标题/副标题/操作单行排列；行内动作 chip（删除）可点击并发送带 item id 的 action，按压时间戳抑制行 confirm 误触发复制。
- **插件窗口控件**：标题栏新增图钉按钮（仅 view 声明 pin/unpin 时显示，发送正确 action），激活状态用 accent 背景；拖拽区收窄到标题左侧，点击窗口控件不再触发窗口移动。
- **剪贴板插件**（配套提交）：点击历史行复制不再改变顺序；复制成功 toast 提示；输入/筛选清状态；默认窗口 560×360；热键改为聚焦已有窗口。
- **macOS 27 TouchBar finder 崩溃兜底**：`touchbar_guard.m` + `build.rs` 用 `@try/@catch` 包裹 `_NSTouchBarFinderObservation invalidate`（关闭插件窗口时系统会移除未注册的 KVO 观察者抛 NSRangeException 导致进程 abort）；窗口创建处补 `disable_touch_bar_for_window`；Windows 补 stub。

## 1.3.11 · 2026-12-18

**gpui-kit 迁移四波全部落地，编辑器错误提示修复。**

- **gpui-kit 波次 4（编辑器方案 A）**：kit `Editor` 接管 jsonfmt 编辑面板——
  `EditorState` 拥有文本/光标/选区/滚动/行号/高亮，手绘渲染器退役（plugin_window.rs
  -790 行）；`InputEvent::Change` 订阅接管防抖→插件重解析→持久化管线；closer
  反缩进补齐（`InputEditsEvent` 后处理 + 纯函数 `outdent_range` 带 6 契约单测）；
  双栏滚动跟随恢复（kit 滚动 API）；`Cmd+F`/`Esc` 走 kit action 分发
- **编辑器错误提示修复**：协议 `WindowRequest` 新增 `editor` 标记；非法 JSON 时
  Notice 内联渲染在树侧，编辑器保持可编辑（此前整个窗口被替换成居中错误提示）
- **主题桥接审计**：补 4 个列表专属颜色映射（`list_even`/`list_head`/
  `list_highlight_foreground`/`list_active_border`）
- jsonfmt v0.3.0 发布（`editor: true`），registry 对齐

## 1.3.10 · 2026-12-16

**本体更新有了界面提示和互动，插件窗口与插件管理继续打磨，CI 恢复全绿。**

- **本体更新提示**：启动后台检查发现新版本时弹出「发现新版本」面板（版本跳转 + release notes 摘要），`⏎` 下载安装包到「下载」目录并校验 `SHA256SUMS`，完成后打开所在文件夹；`Esc` 稍后（每日检查节奏）。仍不自动替换自身。
- **插件更新 semver 比较**：只提示 registry 中版本更高的插件，本地开发版高于 registry 时不会提示降级；非 semver 退回不等比较。
- **JSON 插件窗口编辑器**：支持撤销/重做（`⌘Z` / `⇧⌘Z`，Windows `Ctrl+Z` / `Ctrl+Y`）；连续输入、连续删除合并为一步；撤销恢复选区与光标；快照有步数和字节上限。
- **插件窗口工具栏**：修复「复制」按钮（此前是空操作）；`⌘↩` 触发格式化，和「执行 ⌘↩」按钮一致。
- **插件管理页**：打开自动后台拉 registry（30 秒节流、缓存兜底、失败持久错误行按 U 重试）；「已安装 / 可安装」双分组 + 搜索过滤 + 9 行滚动；安装/更新权限确认面板；后台下载校验；行内「更新」/「安装中…」；`⌘⌫` 移除；加载失败显示原因；搜索框占位符「搜索插件…」。
- **修复**：光标闪烁（改墙钟时间并放在 show/hide 提前返回之前）；点击外部不隐藏（可见即置 `has_been_active`）；页面标签选中时上浮 2px。
- **拼音搜索**：中文应用名索引全拼和首字母别名（`微信` → `weixin` / `wx`），`wei` / `weixin` / `wx` 都把 WeChat.app 排第一；索引格式 `FLNTSLB4`；多别名命中按节点去重。
- **配置**：修复布尔设置写回为 `check_updates = ""` 导致下次启动解析失败。
- **jsonfmt 0.2.0**：发布 GitHub release（universal 二进制），registry sha256 同步。
- **CI**：修复 macOS `cargo fmt --check` 与 Windows clippy `-D warnings` 失败（格式化、clippy 警告、manifest 继承字段、1.90 MSRV 兼容）。

## 1.3.9 · 2026-12-16

**插件管理页能从 GitHub 直接装插件了。**

- 打开插件页时后台拉取最新 registry 清单（30 秒节流，先用本地缓存秒开）；
  失败保留缓存并给提示。
- 列表分「已安装」「可安装」两组：未安装条目显示摘要和「安装」按钮；
  搜索框输入即过滤两组；超过 9 行滚动，选中项自动滚到可见。
- 安装与更新先弹权限确认（每条权限的人话说明 + 高风险警告），确认后
  后台下载、校验 sha256、装完立即加载；安装中行内显示「安装中…」。
- 已安装且有新版本的行加「更新」按钮（Enter 同样优先更新）；⌘⌫ 移除
  （Mac 的 Delete 键是 backspace，会去编辑过滤框）。
- 修复：搜索框光标不闪烁——闪烁代码在 show/hide 的提前 return 之后永远
  走不到，且按帧计数而不是按时间（改为按墙钟时间、在提前 return 之前）。
- 修复：点击外部不隐藏——启动即显示的窗口从不经过 summon 路径，
  `has_been_active` 一直是 false。
- 拼音搜索：中文应用名索引全拼和首字母（`微信` → `weixin` / `wx`），
  `wei` / `weixin` / `wx` 都能把 WeChat.app 排第一；索引格式升到
  `FLNTSLB4`；同一应用多个别名命中时按节点去重。
- jsonfmt 0.2.0 发布 GitHub release（universal 二进制），registry 的
  sha256 同步更新，安装不再 404。

## 1.3.8 · 2026-12-16

**示例插件不再随 release 打包。**

- `example-*.flintplugin` 产物从 CI 移除：示例插件只留代码作参考实现
 （docs/插件开发.md 构建对着它），不分发。真插件都在自己的仓库发版。
- registry 移除 example 条目，只剩 jsonfmt 一个真实插件。
- 分发规范第 7 节重写：发版收尾流程改为针对插件自己的仓库。

## 1.3.7 · 2026-12-16

**插件独立任务栏条目，以及插件自己的图标。**

- `plugin.toml` 新增 `standalone`（bool）和 `icon`（路径）两个字段。
- `icon` 现在是**画的**：插件窗口的标题栏显示它，Dock 图标也是它。PNG 和
  `.icns` 都收（Mac 作者手上现成的就是 icns），读一次缓存住，不是每帧解码。
- 声明 `standalone = true` 的插件窗口在 Windows 任务栏单独占一项。
- macOS 上没有「单个窗口在程序坞占一项」这回事——程序坞列的是应用，不是窗口。
  能做的是：**打开独立插件窗口期间**进程切到 Regular 并把 Dock 图标换成插件的，
  最后一个这类窗口关掉后切回 Accessory（回菜单栏、Dock 里消失）。代价是这段时间
  启动器自己也在 Dock 里；这是实现这个功能的成本，所以策略不是一直 Regular。
- 计数而不是布尔值：两个独立窗口开着时关掉一个，Dock 条目不该跟着没。
- `icon` 路径必须是插件目录内的相对路径，`../` 和绝对路径在加载清单时就被拒——
  否则插件能借启动器的手读它没声明 `fs.read` 的文件。
- 宿主退出时插件窗口随之退出（宿主仍是父进程）。
- jsonfmt 插件应声明 `standalone = true` 以获得独立任务栏条目。

## 1.3.6 · 2026-12-15

**插件独立建仓，宿主只做索引。**

- jsonfmt 从宿主仓库剥离，独立仓库
  [JNNarrator/flint-plugin-jsonfmt](https://github.com/JNNarrator/flint-plugin-jsonfmt)，
  自己的 release（v0.1.0）和版本号；registry 条目改为指向插件仓库。
- registry/README.md 写明插件仓库约定（三段式 README / plugin.toml /
  release 产物），第三方开发者照做即可接入。
- 编辑器 caret 线收尾：调试探针清除，文档补齐（虚拟化滚动、左右栏同步、
  JSON 窗口搜索、caret 修复系列）。

## 1.3.5 · 2026-12-14

**L3 液态玻璃。** 顶部光源渐变、底部阴影渐变、内侧辉光、加粗高光——
在 GPUI 的 div 管线内模拟玻璃视觉线索（macOS 系统毛玻璃失效的弥补）。

## 1.3.4 · 2026-12-09

**插件可按显示名搜索，且能被移除。**

- 搜索：示例插件之前只在 query 含 "hello" 时返回结果、标题还是英文，
  搜「示例」根本命中不了。现在它同时匹配自己的显示名「示例」，结果标题
  也带中文——搜「示例」能找到示例插件。（插件应匹配 plugin.toml 里的
  显示名，就像应用匹配其中文名一样。）
- 移除：新增 `flint plugin uninstall <id>`，删插件目录并卸载，重启后不再
  回来（区别于「禁用」只是关掉）。实测目录删除、列表清空。

## 1.3.3 · 2026-12-09

**用中文名搜应用。**

应用之前只按 bundle 名索引（WeChat.app），知道它叫「微信」的用户根本搜不到——
中文名在 `zh-Hans.lproj/InfoPlist.strings` 里，不在 Info.plist 中。

- 索引加了别名表：应用的每个本地化显示名（各语言）都建一条搜索别名，
  命中后指向同一个节点，搜「微信」找到 WeChat.app，且不会出现两行。
- 存档格式升到 v3（`FLNTSLB3`）：旧索引加载失败即重建，不会静默丢新名字。
- 实测：`flint search 微信` → WeChat.app 排第一。

## 1.3.2 · 2026-12-09

**列表重建时图标表没有跟着重建。**

`refresh_icons` 只在提交查询时运行，而列表还有别的重建路径：

- 返回首页（`refresh_idle`）重建了最近列表，却留着上一次搜索的图标——
  「设置」项会顶着刚搜过的那个应用的图标；
- `recent_items` 本身不设图标，所以首页列表要么空白、要么蹭到旧图标；
- ↑/↓ 翻页时不解析新进入视口的行，长结果集只有第一屏有图标。

现在每条路径重建列表后都刷新图标表，最近项按页面类型带图标
（设置→齿轮、插件→插件、插件页→窗口）。

## 1.3.1 · 2026-12-08

**修一个让搜索完全失效的回归。**

1.3.0 里把输入改成走系统文本输入处理器时，只接上了「显示字符」，忘了触发查询：

```rust
self.state.commit_text(text);
self.refresh_idle();      // 只刷新最近列表
// 少了 self.run_query(cx)
```

结果是打字时文字正常出现，但列表永远显示「没有匹配项」——任何输入都搜不到东西。

### 同时新增

**检查更新**

```bash
flint update              # 报告新版本、改动说明、下载地址
flint update --download   # 下到 ~/Downloads 并校验 sha256
```

- 以 GitHub Release 为源头，**只提示不自动安装**：应用是 ad-hoc 签名，自己替换 bundle 风险太大。
- 每天最多查一次；设置页可关。
- release 现在附 `SHA256SUMS`，下载后校验，不匹配即删除。

### 一条教训

那个搜索回归能溜进 1.3.0，是因为我验证的是「字母能打出来」，而不是「结果能出来」。输入出现了不等于输入起作用了。

## 1.3.0 · 2026-12-08

插件从「能装」变成「能分发」，权限从「弹窗」变成「说人话」。

### 新增

**插件分发**

```bash
flint plugin search 截图
flint plugin install dev.you.flint-shots
flint plugin update
```

- 索引在 [registry/](registry/)，**只存指针**：插件代码留在各自作者的仓库。
- 条目钉住 `commit` 和每个平台产物的 `sha256`——作者事后 force-push 换不掉已审核的代码。
- 按平台列资产：插件是原生二进制，一个包不可能同时给 Mac 和 PC 用。
- `flint plugin registry` 用宿主自己的解析器生成索引，读和写不会漂移；CI 防止索引过期。
- 规范见 [docs/插件分发规范.md](docs/插件分发规范.md)。

**权限说明**

- 22 项能力每一项都有一句人话说明，例如 `shell.exec`：「在你电脑上运行任意命令。它可以删除文件、安装软件、把数据发到网上——确认框只能告诉你它要跑什么，拦不住命令本身的破坏力。」
- 这句话在**安装前**和**每次运行时**都会出现。
- 安装时先列权限、再下载：会拒绝的人不该先等一次下载。
- 有测试盯着：不许出现用户看不懂的术语，解释太短会被判失败。

**其他**

- 自实现 SHA-256（FIPS 向量验证），不依赖系统工具的输出格式。
- 下载走 `curl`，不加 HTTP 依赖。
- `FLINT_DATA_DIR` 与 `scripts/run-isolated.sh`：测试可以跑在沙箱里，不会碰真实索引和已装插件。

### 修复

- `flint plugin install <目录>` 现在会在**安装时**检查清单指定的入口是否存在。之前装完才在加载时报错，看起来像启动器坏了而不是包坏了。

## 1.2.1 · 2026-12-07

修三个会让新用户直接放弃的问题。

- **没有索引时，启动器自己建一个**。之前打印 `run 'flint index' first` 后直接退出——从 Finder 启动时那行字谁也看不见，用户看到的只是"双击了，什么都没发生"。现在面板立刻打开，索引在后台建好（这台机器上约 13 秒、59.7 万条）。
- **中文输入法可用了**。之前根本没装系统的文本输入处理器：输入的字符被静默丢弃。现在按平台约定接管输入，组合中的拼音实时显示、但不参与搜索，选中的词才提交。
- **候选框回到输入框下方**。修好输入之后还有一层：GPUI 把面板开在窗口层级 101，而系统的候选窗在 20——候选被面板盖住了。把面板降到 8（模态面板级），候选窗正常显示。
- 应用包不带图标时回退到通用应用图标，不留空白。

### 升级提示

1.2.0 的 dmg 装好后如果打不开，先执行一次 `/Applications/Flint.app/Contents/MacOS/flint index`，再打开即可。1.2.1 起不再需要这一步。

## 1.2.0 · 2026-12-07

插件从"能跑"变成"能交付"：有了权限确认、能力面、打包分发和完整图标。

### 新增

**权限**

- 高危能力的确认提示：`⏎` 允许一次、`⌘⏎` 始终允许、`Esc` 拒绝。
- "始终允许"按**插件 + 能力**记住，写进 `permissions.json`，跨重启有效；插件管理页标出哪些已经不再询问。
- 提示里显示的是**对象**而不是载荷：具体路径、解析后的可执行文件绝对路径、风险等级。
- 参数在弹提示**之前**校验——不能让人确认一件注定失败的事。

**插件能力**

| 能力 | 风险 | 需要确认 |
| --- | --- | --- |
| `storage.kv` `ui.window` `fs.read` `clipboard.read` `process.list` | 低 | 否 |
| `clipboard.write` `process.kill` | 中 | 否 |
| `fs.trash` `app.uninstall` `shell.exec` | 高 | 是 |

- `fs.read` 走和删除同一套路径防护，上限 1 MB。
- `shell.exec` **不经过 shell**：参数是 argv 数组，没有字符串可注入，提示里显示的就是实际执行的 argv。
- `fs.trash` 和 `app.uninstall` 走 Plan → 隔离区 → 撤销日志，插件拿不到捷径。

**插件管理**

- 新增插件管理页（搜索「插件」或托盘菜单进入）：列表、启停、权限与风险、永久授权标记。
- 打包分发：`flint plugin pack <dir>` → `.flintplugin`，`flint plugin install <file>` 安装。压缩包按不可信输入处理（拒绝 `../`、绝对路径、缺清单）。

**索引**

- 关闭期间的变化不再丢：macOS 用 FSEvents 日志重放，Windows 用 USN Journal 重放。
- 首次启动（还没有位置记录）在后台重扫一次，不阻塞界面。

**界面**

- 应用图标、菜单栏火焰标志（模板图，自动适配明暗）、界面左上角标志。
- 49 枚界面图标，明暗两套：结果行按文件类型取图，设置页、页面标签、通知、权限提示各有其图。应用包保留系统图标。
- **鼠标支持**：结果行、设置行、窗口切换、插件行、权限提示按钮全部可点，悬停预览选中。
- 底部提示跟随选中项：选中文件时显示 `⌥⏎ 显示`、`⌘⇧C 复制路径`。

### 修复

- **打开一个文件不再退出整个应用**——改成隐藏。之前打开后热键就失效了，得重新启动。
- `open_window` 的超时从 400 ms 放宽到 3 秒：那是给查询热路径设的，窗口请求不该被它误杀。
- 窗口事件超时改为 40 秒，因为插件可能正在等用户确认权限。
- Windows 上 `which()` 按 `PATHEXT` 解析裸名，`git` 不再被误判为"找不到"。
- 安装插件时显式补可执行位——zip 不保证携带，之前装出来的插件会因权限不足而静默加载失败。
- 插件崩溃重启、反向 RPC、审计日志等此前的若干修复。

### 文档

- README 重做：应用图标、真实截图、图标章节、按主题分组的图标说明。
- [docs/插件开发.md](docs/插件开发.md)：插件接口的权威说明。

---

## 1.1.1 · 2026-12-07

- Windows 路径归一化：`\\?\` 前缀导致监听事件永远匹配不上索引。
- 计划 ID 加自增序号，避免同一时钟滴答内碰撞。
- 测试去平台化，Windows CI 转绿。

## 1.1.0 · 2026-12-04

- 插件窗口、反向 RPC、能力网关、审计日志。
- 页面系统与窗口管理器。

## 1.0.0 · 2026-12-03

第一个可用版本：全盘索引、面板、插件协议。
