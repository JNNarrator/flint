# Zed/gpui 开发经验

> 这份文档是 Flint 从 gpui 0.2.2 升级到 Zed 同版 git rev（72729192…）全过程中
> 踩过的坑与沉淀的方法。按主题整理，供以后升级 gpui 或换框架时复用。
> 逐日流水账见 `gpui-upgrade-plan.md`（保留原状，不再更新）。

## 一句话总纲

这个 gpui 构建的规则是：**任务调度不可信，几何事实必须测量，事件坐标是窗口坐标**。
三件事决定一切架构选择，其余都是修补。

## 1. 任务调度：spawn 的任务什么时机会跑

这是最大的坑，直接决定 Flint 的控制器架构。

| spawn 时机 | 会跑吗 | 结论 |
| --- | --- | --- |
| 启动闭包（run 之前/之中） | ✅ | 开窗的 awaiter 必须在启动闭包里 spawn |
| 事件回调（on_key / on_mouse_down） | ❌ 永不执行 | 回调里想做的异步一律不能 spawn |
| 帧回调（on_next_frame / paint） | ✅ | 一切周期逻辑的归宿 |

由此推出的架构结论：

- **控制器骑帧回调**：`window.on_next_frame` 每帧一 tick、自重新注册，是唯一可靠的
  心跳。托盘轮询、点击隐藏、光标闪烁、延迟开窗全部在 tick 里做。
- **回调→tick 的延迟队列模式**：事件回调里只入队（`pending_plugin_open`、
  `pending_show/hide`），下一帧 tick 排水执行。插件开窗就是这么修的。
- **帧回调只在窗口可见时跑**：启动器一隐藏 tick 就停。热键、托盘、二次启动召唤
  必须交给**专用 watcher 线程**（16ms 轮询 crate-global 事件通道），线程侧只置
  原子标志 + 原生 dispatch 显示，tick 恢复后再补 UI 半场（聚焦输入框）。
- **窗口最小化/隐藏后**：spawn 的一切都停，只有独立线程和帧 tick 还活着。

## 2. 隐藏与失焦：非激活面板的判定陷阱

Flint 启动器是 `NSPanel + NonactivatingPanel`（Spotlight 型窗口）。这意味着：

- `isKeyWindow` 在**别的 app 拿焦点时仍为 true**（per-app key），不能当失焦信号。
- `NSApp.isActive`、`frontmostApplication` 同样不可用作"用户点走了"的信号。
- `observe_window_activation` / `observe_window_visibility` 的投递走 spawn 任务
  = 在这个构建里永不送达。

**唯一可靠的"点击离开"信号是全局 NSEvent 监视器**（Spotlight 同款）：
`addGlobalMonitorForEventsMatchingMask_handler` + block2 的 RcBlock。
它只收到**别的 app** 的鼠标/键盘事件，点启动器自身走常规路径——天然区分两者。
tick 里 `take_click_away()` 消费标志 + `is_visible` 判断，避免隐藏期间的陈旧点击误杀。

配套要点：
- **HotkeyManager / TrayIcon 必须被长生命周期对象持有**：它们的 Drop 会反注册
  全局热键/销毁图标。放进 ControllerState 持有整个 App 生命周期。
- 托盘/热键对象本身 `!Send`，但**事件通道是 crate-global 的**——watcher 线程
  只需要拷贝出来的 id（`hotkey_id()`、`action_ids()`），不需要对象本体。

## 3. dispatch_on_main：GCD 的三个坑

从非主线程把回调派回主队列：

1. **`_dispatch_main_q` 是队列对象本体，不是指针**。必须
   `std::ptr::addr_of!(_dispatch_main_q)` 传地址；传读出来的值会把 block 派到
   垃圾队列上，线程直接 EXC_BAD_INSTRUCTION 崩（崩溃报告符号化才定位得到）。
2. **`Box<dyn FnOnce>` 转 `*mut c_void` 会丢 vtable**。context 要双层装箱：
   `Box::new(Box::new(closure))`，回调侧再 `Box::from_raw` 还原。
3. **`dispatch_async_f` 在 Apple 上要链 `System`**（libdispatch 在 libSystem 内），链
   `libdispatch` 是不存在的。

## 4. 窗口层级：后台 app 的 Normal 窗口会开在所有窗口后面

插件窗口是 Normal 级。若启动器在开窗前立即隐藏自己（app 失活），插件窗口就会
垫底。正确时序：

1. 开窗 awaiter 里 `window.activate_window()` + `cx.activate(true)`。
2. 启动器**不立即隐藏**——等 tick 检测到「detached 窗口存在且面板失去 key」
   才隐藏（此时插件窗口已经拿了前台）。

## 5. 文字渲染：font-kit feature 静默断流

gpui 以 `default-features = false` 引入时，`font-kit` 不在默认 feature 集，
而 gpui 自己的 manifest 只在 `[dev-dependencies]` 启用它——正常构建没人启用。
后果：**gpui_macos 静默禁用整条文字管线**，图标和背景照常绘制，文字一个字都不
显示，只在 WARN 日志里说一句（而 app 不初始化 logger 时这句也看不到）。

- 症状：升级后"UI 图标都在，文字全无"。
- 修法：依赖方显式 `features = ["font-kit"]`（gpui 与 gpui_platform 都要）。
- 排查法：`.temp/` 下放最小 gpui 探针 crate（同 rev、加空 `[workspace]` 表隔离、
  加 env_logger），文字/图片/背景各渲染一行，截图对比——几分钟内区分
  "我们的代码问题"还是"gpui 环境问题"。这个探针法对一切"升级后诡异不渲染"
  都适用。

## 6. 文本 hit-test：抄 Zed，不要算平均

**Zed 编辑器点击定位的实现**（editor crate 的思路）：

```
text_system().layout_line(行文本, 字号, runs, None)   // 真实字形布局（有缓存）
    .closest_index_for_x(px)                          // 最近字符边界
```

不是「平均字符宽 × 列号」。Menlo 等宽 ASCII 下平均宽勉强能用，**一遇中文
（双宽字形、字体 fallback）立刻漂移**——JSON 字符串里带中文是常态。

Flint 的落地（`click_column`）：

- 点击/拖选时 `layout_line` 布局被点击的那一行，`closest_index_for_x` 取最近边界。
- **布局说的是 UTF-8 字节索引，光标数的是字符**：用 `char_indices().take_while().count()`
  换算，中文字符会占 3 字节，直接当列号必错。
- 点击/拖选时光标**直接落位**（`caret_display = caret`），滑行动画只留给方向键。
  用户对"点了半天光标慢慢挪过来"的观感是灾难。

真机 A/B 验证：中文行点击 x=340 → 光标落在「器|引号」边界（341px）；
左移 20px 再点 → 落在「动|器」边界，恰好一个中文字宽。

## 7. 鼠标事件坐标：窗口坐标 vs 元素局部坐标

`MouseDownEvent.position` / `MouseMoveEvent.position` 是**窗口全局坐标**，
div 的监听器拿不到元素自身 bounds。两种拿真实原点的办法：

- **canvas 测量**（Flint 现用）：编辑列顶部放 0 高 `canvas`，paint 回调给
  `bounds`，每帧把列的真实左边缘存进 view（`entity.update`），点击时
  `event.position.x - 原点` 换算。
- Zed 的做法：自定义 Element 在 layout/paint 阶段就有 bounds，把 hitbox 存下来。

反例（我们踩过）：用猜的常量做行内原点（"6px + 缩进×14px"——那其实是树形
面板的行内布局，不是编辑器的），缩进越深偏得越多。**原点必须测量，窗口、
分栏、内边距任何一处变化都会让它漂移。**

顺带：`cx.listener` 的第三个参数就是 `&mut Window`，handler 里直接
`window.text_system()` 可用，不需要额外传。

## 8. API 漂移清单（0.2.2 → Zed git rev）

升级时逐个撞上的：

- `SharedString` 不再实现 `IntoElement`（仅 `String` / `Cow<str>` 实现）——
  71 处 `.child(SharedString::from(...))` 全改 `.child(...to_string())`。
  症状是编译器在几百处泛型推断上集体报错，别被数量吓到，就是这一个原因。
- `Application::with_platform` 新签名；`open_window` 变 async（需要 spawn
  awaiter 等窗口落地，否则窗口不出现）；`focus` 加 `cx` 参数。
- `observe_window_activation` 没了，换 `observe_window_visibility`——但其投递
  走 spawn 任务（见 §1），最终弃用，改轮询。
- rustc 需 1.100.0（DropGuard 未稳定）；Metal shader 编译需要完整 Metal Toolchain
  （838MB）+ `DEVELOPER_DIR` 指向。
- GitHub 拉 git 依赖超时走本地代理；`.cargo/config` 代理对 git 协议生效。

## 9. 自动化验证方法（IME 陷阱在内）

- **合成点击**：swift CGEvent post 到 `cgSessionEventTap`（`cghidEventTap` 无效）。
- **键盘注入**：osascript keystroke。**陷阱：拼音输入法下合成按键会进候选态，
  Enter 被输入法吞去上屏候选词，到不了应用层**——表现为 Enter"时灵时不灵"，
  极易误判成代码 bug。自动化一律用剪贴板粘贴（pbcopy + ⌘V）绕过 IME；
  文字上屏可用候选词数字直选。
- **非激活面板收不到合成键盘事件**：面板的 key 状态 ≠ 前台 app。合成事件发给
  前台 app；测试启动器输入前先 `activate`。
- 多步验证固定套路：唤出 → 输入 → 截图（image understanding 逐轮核对）→ 按键 →
  再截图。截图核对光标像素位置与点击像素的差值，是 hit-test 精度的客观度量。
- **修饰键时灵时不灵**：`keystroke "a" using command down` 在拼音 IME 下会把 ⌘A
  当成裸字母 a 打进输入框。可靠做法：先用 TIS API 把系统输入源切到英文
  （`TISSelectInputSource`，ABC id `com.apple.keylayout.ABC`），再用 `key code N
  using command down`（比 keystroke 稳）；键码：33=`[`，30=`]`（34 是 `i`，
  shift+34 会打出大写 I——踩过）。测完记得把输入源切回 ITABC。
- **字节级验证**：不确定的文本状态（缩进空格、不可见字符）不要靠截图读，
  ⌘A+⌘C 复制全文后 `pbpaste | od -c` 看字节。空格缩进这种视觉上
  “看不见”的东西，剪贴板里一目了然。
- 已知 flaky：`flint-platform` 的单实例锁测试在全量并行跑时偶发失败
  （单跑必过，时序问题，与改动无关）。stash 对照 + 带改动连跑两次可确认。

## 10. 事件回调里阻塞 = 死锁

回调里 `foreground_executor().block_on()` 等异步开窗（曾用于 plugin_window::open）
会冻结事件循环，而开窗任务恰恰要事件循环推进——**自锁，应用卡死**。
修法是即发即弃：回调只提交，spawn 的 awaiter 自己消化，失败只记日志。

## 11. 编辑语法放宿主：flint_core::EditorModel

编辑器行为（Zed 那套：Enter 自动缩进/空对展开、括号引号自动配对、孪生闭合符
跳过、闭合符反缩进，加上选区统一模型、goal column、词/行/文档 motion、
cut/copy/paste、中文安全偏移）最初长在 `PluginWindowView` 里——这意味着每个
未来插件的文本面都要重写一遍。

正确形态是**纯逻辑模型**：`flint_core::EditorModel` 不依赖 gpui/平台，只持有
text + caret + anchor + select_all + goal_column，方法就是编辑语法本身；
21 个单测直接在模型层跑。视图只保留三件事：渲染、测量后的点击/拖选、
粘贴管道。任何插件的文本输入面 `EditorModel` 一接就有整套编辑体验。

- **click 留下的 anchor==caret 空范围不算选区**，否则吞掉点击后的所有编辑。
- 选区是统一事实：⌘A/拖选/Shift 方向键都走同一条 delete-first 折叠路径。
- 粘贴故意绕过配对规则（Zed 也如此）；配对/跳过/反缩进只对逐键输入生效。
- 真机验证不靠截图读缩进，用剪贴板字节对账（§9）。

---

## 迁移检查清单（下次再动 gpui 时照着走）

1. 升级前先跑 `.temp/` 探针 crate：同 rev 渲染文字/图片/背景，确认环境层 OK。
2. `features = ["font-kit"]` 写进依赖，防静默断流（§5）。
3. 编译错误集中在泛型推断 → 先查 `SharedString` → `IntoElement`（§8）。
4. 一切周期逻辑放帧 tick；事件回调只入队（§1）。
5. 隐藏后要活的东西放 watcher 线程 + 原子标志（§1、§2）。
6. 坐标一律测量（canvas bounds），禁止常量假设（§7）。
7. 文本命中一律 layout + closest boundary（§6）。
8. 回调里禁止 block_on（§10）。
9. 验证用剪贴板粘贴绕 IME，点击用 CGEvent session tap（§9）。
10. 改完跑全量测试 + 重打包装机，真机过一遍再提交。
11. 新插件需要文本输入面时，直接接 `flint_core::EditorModel`（§11）。
12. 键盘自动化先切英文输入源，修饰键才可靠；文本状态用 `pbpaste | od -c` 字节对账（§9）。

> AI生成
