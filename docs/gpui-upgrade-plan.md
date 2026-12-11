# gpui 升级重构规划（跟 Zed 走）

## 为什么
- Flint 的 gpui 0.2.2 文本渲染/hit-test 能力不足：窗口点击定位靠硬编码像素数学，一直不准
- Zed 用 git 版 gpui（rev 72729192…），有正经的文本布局/字体度量原语
- 直接抄 Zed 的 editor crate 编译不过（依赖 30+ Flint 没有的 crate），但升级框架后编辑器能从根上重做

## 修改点盘点（flint-ui 实际用到的 gpui 面）
- 24 个 gpui 符号：Div/Pixels/MouseButton/MouseDown/Move/UpEvent/Keystroke/Render/Styled/img/Window/Application/AnyWindowHandle…
- 15 个 window 方法：open_window/resize/remove_window/start_window_move/focus/activate_window/text_system/on_mouse_event/viewport_size/handle_input…
- 163 处 div() 链式构建
- 事件面：on_mouse_down/move/up、on_key_down、track_focus
- Trait 面：Render、EntityInputHandler、Focusable
- 不受影响：tray-icon、global-hotkey、objc2 独立

## 阶段

### 阶段 0 · 准备
- 切分支（保留当前工作）
- Cargo.toml：gpui 指向 git rev（跟 Zed 同 rev 72729192…）
- 关掉 runtime_shaders feature（编译时确认）

### 阶段 1 · 编译修复循环（工作量主体）
- 切版本后编译，逐个修 API 变更点：window API、div 链、事件类型签名、Render trait 签名
- 24 个符号 + 15 个 window 方法逐个过
- 这是试了才知道大小的循环

### 阶段 2 · 编辑器架构落地
- 架构：每行自己处理点击（gpui 路由事件给命中的行，行按自己文本起点算列）——不再有全局 y→行号数学
- 光标滑行动画、选区（拖选/Shift+方向键）保留
- 字体度量做 hit-test（text_system 的 em_width）

### 阶段 3 · 全 UI 回归
- 启动器、设置页、插件页、托盘、热键全部重验

### 阶段 4 · 打包验证
- release 构建 + 打包 + 真机过一遍

## 风险
- API 漂移未知（git rev 比 0.2.2 新非常多，变更面试了才知道）
- feature 漂移（runtime_shaders 可能不存在）
- 回归面大（整个 UI 都要重验）

## 进展（2026-12-11）

- 阶段 0-4 全部完成：编译修复、SharedString→String（71 处）、observe_window_visibility、
  Application::with_platform、open_window async、编辑器每行自处理点击 + 字体度量，
  应用以 flint 1.3.4 跑起来。
- **关键坑：font-kit feature**。gpui 以 `default-features = false` 引入时，
  `font-kit` 不在默认集里，而 gpui 自己的 manifest 只在 `[dev-dependencies]` 里启用它——
  正常构建没人启用，gpui_macos 就**静默禁用整条文字管线**：
  图标和背景照常绘制，文字一个字都不显示（gpui_macos::platform 只在 WARN 日志里说了一句）。
  排查方法：给最小复现程序加 env_logger，日志里那句
  "gpui_macos was compiled without the `font-kit` feature, so no text will be rendered"
  就是答案。修法：flint-ui 的 gpui/gpui_platform 依赖都加 `features = ["font-kit"]`。
  **任何"升级后文字消失"的问题，先查这个。**
- 验证方法沉淀：`.temp/` 下放最小 gpui 探针 crate（与主仓同 rev），
  文字/图片/背景各渲染一行，加 env_logger 跑，截图对比——
  能在几分钟内区分"我们的代码问题"和"gpui 环境问题"。
- 遗留：编辑器点击定位待真机验证；全 UI 回归未做；
  `instance::tests::second_acquire_fails_while_the_first_holds_the_lock`
  在全量并行跑时偶发失败（单跑必过，与 font-kit 改动无关，时序 flaky）。

> AI生成

- **控制器重构（帧回调驱动）**：这个 gpui 构建里，启动期 spawn 的任务永远不执行（探针从 run 闭包、窗口构建回调多处验证；git rev 与 crates.io 0.3.0 均如此）。控制器循环、托盘轮询、点击隐藏、光标闪烁全部死亡——这就是托盘图标消失、点空白不隐藏、独立插件窗口被面板挡住的真因。
  修法：控制器改骑 `window.on_next_frame`——每帧一 tick、自重新注册，用窗口自己的 frame source（gpui 动画同款机制）。托盘与热键管理器放进控制器 state，托盘随 App 生命周期存活；打开独立插件窗口时启动器 pending_hide 让位，插件窗口立即可见。
  教训：**这个 gpui 里"启动期 spawn 的任务不跑"**，一切周期逻辑走帧回调或显式线程，别赌 spawn。
- **开窗与隐藏的最终形态**：开窗需要 spawn 任务 await open_task（否则窗口不落地）；点击隐藏不能靠 observe_window_visibility（其投递走 spawn 任务=死），改为控制器每帧轮询 `occlusionState`（is_occluded）；插件 worker 不能在窗口 build 回调里启动（写 page_tx 会破坏开窗），放到第二 tick（第一帧）。托盘图标确认存在（火焰图标在微信图标左侧）。

- **隐藏状态下的召唤与点击离开（最终闭环，2026-12-11 下午）**：
  帧回调只在新窗口可见时跑——启动器一隐藏，tick 跟着消失，热键/托盘/二次启动全部失效。
  修法：**flint-watcher 专用线程**（16ms 轮询）消费三个 crate-global 事件通道
  （global-hotkey、tray 菜单/图标、二次启动 show_rx），召唤时先
  `dispatch_on_main` 原生显示（tick 还不在），再置原子标志让下一 tick 聚焦输入框。
  托盘/热键对象本身 !Send，但事件通道是全局的——线程只需要拷贝的 id。
  **HotkeyManager 必须被 ControllerState 持有**：它的 Drop 会反注册全局热键。
- **点击离开的唯一可靠信号**：PopUp 窗口是 `NSPanel + NonactivatingPanel`，
  `isKeyWindow` 在别的 app 拿焦点时仍为 true，`NSApp.isActive`、frontmostApplication
  都不可判。用全局 NSEvent 监视器（Spotlight 同款，block2 RcBlock）：
  它只收到**别的 app** 的鼠标/键盘事件，点启动器自己的事件走常规路径。
  tick 里 `take_click_away()` 消费标志 + `is_visible` 判断，避免隐藏期间的陈旧点击误杀。
- **dispatch_on_main 三个坑**：
  1) `_dispatch_main_q` 是**队列对象本体**而非指针——必须 `addr_of!(_dispatch_main_q)` 传地址，
     传读出的值会让 block 派到垃圾队列上，watcher 线程 EXC_BAD_INSTRUCTION 直接崩。
  2) `Box<dyn FnOnce>` 转 `*mut c_void` 会丢 vtable——context 必须双层装箱。
  3) `dispatch_async_f` 在 Apple 上链 `System`（libdispatch 在 libSystem 内）。
- **插件窗口时序**：开窗请求从**事件回调**发起时，其 spawn 的 awaiter 不跑（这个构建的调度规律），
  窗口永远不出现；改为 LauncherView 里 `pending_plugin_open` 队列，controller_tick 里统一
  `plugin_window::open`（tick 里的 spawn 会跑）。窗口 awaiter 里 `activate_window()` + `cx.activate(true)`，
  否则后台 app 的 Normal 窗口开在所有窗口后面。启动器**不能**在请求时立即隐藏
  （app 失活→窗口垫底），改为 tick 检测「有 detached 窗口且面板失 key」才隐藏。
- **自动化测试的 IME 陷阱**：osascript keystroke 在拼音输入法下会进候选态，
  Enter 被输入法吞去上屏——表现为 Enter 时灵时不灵、文本乱码。自动化键注入一律用
  剪贴板粘贴（pbcopy + ⌘V）绕过 IME；Enter 在无候选态时才可靠到达 on_key。
- 全链路真机验收通过：热键→json→Enter→OpenWindow→延迟队列→tick 排水→awaiter→
  插件窗口前台打开（编辑区+树形视图）→启动器自动让位；文件夹条目 Enter 正常打开 Finder。

> AI生成

- **div 的鼠标事件坐标是窗口坐标（2026-12-11 傍晚）**：`MouseDownEvent.position`
  是窗口全局坐标，而 div 监听器拿不到元素自身 bounds。编辑器点击定位修法：
  在编辑列顶部放一个 0 高 `canvas`，paint 回调里有 `bounds`，每帧把列的真实左边缘
  存进 view（entity.update），点击时 `event.position.x - 列原点` 换算列号。
  别用猜的常量（6+depth*14 那种），偏移量随窗口/分栏/内边距漂移。
  点击/拖选时光标直接落位（`caret_display = caret`），不要滑行动画——滑行只留给方向键。

- **编辑器点击移植 Zed 的 hit-test（2026-12-11 晚）**：Zed 编辑器点击定位用的是
  `text_system().layout_line()` 拿到真实字形布局，再 `closest_index_for_x(x)`
  取最近字符边界——不是「平均字宽 × 列号」。平均字宽在 Menlo 等宽 ASCII 下勉强对，
  一遇中文（双宽 fallback）立刻漂移。Flint 已照搬：`click_column()` 在点击时
  layout 该行、取最近边界、把 UTF-8 字节索引换算成字符数（布局说的是字节，光标数的是字符）。
  真机 A/B 验证：点击中文行 x=340 → 光标落在「器|引号」边界（341px）；左移 20px 点击
  → 光标落在「动|器」边界，恰好一个中文字宽。编辑器鼠标事件在 `cx.listener`
  的第三个参数就是 `&mut Window`，handler 里直接 `window.text_system()` 可用。
