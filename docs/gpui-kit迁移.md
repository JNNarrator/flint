# gpui-kit 迁移进度

> 最后更新：2026-12-18（波次 5、6 已落地；编辑器真机手测完成）
>
> 动机：自绘 UI 的平台交互细节（全局热键管理器冲突、TouchBar churn 崩溃、页签对齐）bug 多且难排查；以后要写的界面多，全面引入 gpui-kit（longbridge/gpui-component 1.0.0，Apache-2.0，GPUI 钉死 `=0.3.0` 与 Flint 对齐）替换自绘层。

## 架构决策（已拍板）

- **保留宿主层**：窗口管理（独立插件窗、title bar、焦点、拖动）、热键服务（Carbon manager 共享）、插件引擎（sidecar 协议、能力分发、审计）、剪贴板监听、blob 存储。
- **协议不变**：`flint_protocol::View` 继续当插件→宿主的数据契约，gpui-kit 只当渲染端，中间一层 adapter。
- **主题方案 A**：Flint 深/浅主题保留为唯一来源，桥接层把色板映射成 kit 的 `ThemeColor`，单向映射；玻璃模式（frosted/glass 是窗口级 NSVisualEffectView）组件不管。
- **编辑器方案 A**：`EditorState` 接管文本所有权，`EditorModel` 降级为高亮提供者（波次 4，见下）。
- **GPUI 升级节奏**听 gpui-kit 的。

## 波次执行情况

| 波次 | 内容 | 状态 |
|---|---|---|
| 1 | 主题桥接 + 原子组件（Button/Icon） | ✅ 已提交 `30de572` |
| 2a | `View::List` → kit `List` + ListDelegate | ✅ 已提交 `30de572` |
| 2b | 设置页表单组件 | ✅ 已落地（`908433c`）：SettingsDelegate + kit List，ListItem on_click 触发 activate_setting；选中高亮来自 kit，键盘导航保留 on_settings_key |
| 3 | 插件管理列表 / modal | ✅ 已落地（`908433c`）：PluginManagerDelegate + kit List，两 section（已安装/可安装）+ section header，虚拟滚动与选中高亮来自 kit；行渲染通过 view 调用现有 plugin_row/available_plugin_row |
| 4 | 编辑器（方案 A） | ✅ spike + 增量 1（`9aff06c`）+ 增量 2/3（`70adf2b`）落地：kit `Editor` 接管面板（-790 行）、closer 反缩进补齐（`InputEditsEvent` 后处理 + 纯函数单测）、双栏滚动跟随恢复（kit 滚动 API）、`Cmd+F`/`Esc` 走 kit action 分发。真机手测见波次 6（已修重入崩溃） |
| 5 | `Root` / `Notification` / 插件窗 `Input` / `AlertDialog` / Lucide 图标 | ✅ 已随 v1.3.12 落地（2026-12-18） |
| 6 | 启动器搜索框 → kit `Input`（`Tab` / `Delete` / 焦点 / 页面切换适配） | ✅ 已落地（2026-12-18，见下） |

## 波次 1+2 落地内容（`30de572`）

- `crates/flint-ui/src/theme_bridge.rs`（新）：`sync_if_changed(cx, &Theme)` 在启动器与插件窗口 render 每帧调用（指纹去重），映射 Flint 语义色到 kit `ThemeColor`。**坑**：`Theme::update` 设 `theme.mode` 会加载该模式注册主题并覆盖颜色，「先设模式、再改调色板」必须分两次 `update`。**审计补全**（v1.3.11）：kit 70 个 `ThemeColor` 字段中 24 个已映射，审计后补 4 个列表专属（`list_even`/`list_head`/`list_highlight_foreground`/`list_active_border`）；变体按钮（danger/info/primary 等）与 charts/accordion/link 不映射——Flint 无此概念或用基础 button 样式。
- 插件窗口标题栏「–/✕」换 kit `Button::ghost().icon(IconName::Minus/Close)`；元素 id 按窗口号区分（同进程多窗口会撞）。**坑**：不注册 `gpui_kit_assets::Assets`（`Application::with_assets`）时 kit 图标静默不画、无日志。
- `crates/flint-ui/src/list_adapter.rs`（新）：`PluginListDelegate` 快照 rows/theme，渲染走 kit `List`（虚拟滚动、选中、键盘导航、Enter 确认白得）；chips bar 保留自绘（kit 无 chip 组件）。**坑**：① render 里 `notify` 会递归 panic（改静默快照，tick 循环自己 notify）；② kit `on_action_confirm` 先调 `set_selected_index` 再调 `confirm`，confirm 里读 state 实体会重入 RefCell 借用 panic——选中索引存 delegate 字段；③ confirm 里 `update` view 要 `cx.defer` + 静默 send。
- 插件窗 async open awaiter 也是 TouchBar churn 点（`activate_window` + `cx.activate`），补 `disable_touch_bar()`。

## 波次 4 spike（编辑器等价性）——已出结论

spike 代码收进 `spikes/editor-kit/`（workspace 排除，独立依赖图；跑法
`RUSTUP_TOOLCHAIN=1.100.0 cargo test`，默认工具链 1.98 编不过 gpui-macros
的 `trim_prefix`）。10 项断言对照 `flint-core::EditorModel` 的真实契约：

| 行为 | 结果 | 备注 |
|---|---|---|
| 自动缩进：继承 + opener/冒号加一级 | ✅ | 需显式配 `IndentationRules` 正则；`default()` 两个 pattern 都是 `None`（等于没配） |
| Enter 在配对中间拆三行 | ✅ | 依赖自动配对开启（kit 默认开） |
| 配对删除（空对 backspace） | ✅ | 与 Flint 一致，仅限光标紧贴 pair |
| `{ }` + backspace 只删空格 | ✅ | 早期"连删空格和 `}`"是假象——当时按键根本没进编辑器 |
| twin closer 跨过不重复 | ✅ | |
| undo 分组（连续 typing 一步） | ✅ | 注意 gpui 按键语法是 `cmd-z`，`cmd+z` 会被当字面文本 |
| 目标列（↑↓ 保持列） | ✅ | |
| JSON 高亮（tree-sitter） | ✅ | spike 验证到"画出来不崩"；更深的语法上下文断言被 kit 私有 API 挡住 |
| **行首输入 closer 自动反缩进** | ❌ | **唯一缺口**：`{\n  ⎮` + `}` → Flint 得 `{\n}`，kit 得 `{\n  }`。kit 的 decrease pattern 只作用于 Enter，不作用于打字 |

**判定**：五项核心行为资产全部有等价实现 → 方案 A（`EditorState` 接管文本、
`EditorModel` 降级为高亮提供者）成立，属**纯渲染替换 + 一条例外**。反缩进
缺口两个选项：(a) 接受差异（typed `}` 停在缩进列，与 Flint/Zed 手感不同）；
(b) 在 adapter 层拦一个键（`}` 输入前检查行首缩进并调用 kit 的手动
`outdent`），工程量一天以内。倾向 (b)。

### spike 过程中的三个环境坑

1. **编辑器元素必须在树上**：kit 的按键经由获得焦点的 `Editor` 元素分发，
   只建 `EditorState` 不渲染 `Editor` 元素，所有按键静默丢失（无日志）——
   第一轮 spike 因此全部假阴性/假阳性。
2. **gpui 测试闭包签名**：`Entity::update` 两参数（`|s, cx|`），window 从
   外层 `VisualTestContext::update(|window, cx|)` 捕获；三参数闭包编译不过。
3. **trait 方法要显式导入**：gpui 0.3.0 的 `size_full` 在 `Styled`、
   `child` 在 `ParentElement`，不用 `as _` 导入就 E0599。

## 波次 6 落地与真机手测（2026-12-18）

- **启动器搜索框**（`crates/flint-ui/src/gpui_window.rs`）：首页与插件管理页的搜索行换 kit `Input`；`InputState` 懒创建，`state.input` 仍是唯一事实来源（页面缓冲经它切换）。`InputEvent::Change` 镜像回 `state.input`；`set_value` 只在程序改动（清空、切页）与输入框值不一致且 `!is_composing()` 时调用，不打断 IME 组合，也不在键入时重置光标/撤销栈。设置页与附着插件页保持原来的静态标题行（附着插件页补注册 `EntityInputHandler` canvas）。
- **配色**：沿用主题桥接的 `foreground` / `muted_foreground` / `caret` / `selection`，搜索行几何（火焰标 + 结果耗时）不变。
- **坑与对策**：
  1. **`Tab` 被 kit `Root` 吞掉**：`Root` 上下文绑定 `tab -> root::Tab`（焦点遍历），Input 上下文的 `tab -> IndentInline` 在单行下无人处理而冒泡，最终 `Root` 的监听消费事件。对策：所有启动器面板根节点挂 `.key_context("Launcher")`，并在 `gpui_component::init` 之后注册更晚的 `KeyBinding::new("tab", ToggleLauncherTheme, Some("Launcher"))`，同深度后注册者优先。
  2. **插件管理页 `Delete` / `⌘⌫` 被 Input 吃掉**：Input 自带 `delete` / `ctrl-backspace` / `cmd-backspace` 的编辑动作。对策：插件管理根节点用 `"Launcher LauncherPlugins"` 上下文，后置注册 `LauncherPlugins > Input` 谓词的 `RemoveSelectedPlugin`，由根节点 `.on_action` 处理「移除选中插件」。
  3. **焦点切换不能在 `render` 里做**：改为 `controller_tick` 的 `take_focus_change`，只在目标 surface（Search / Root）变化时 `window.focus`；唤起路径显式聚焦 `active_focus_handle`；点击行/空白处回焦搜索框。
  4. **`InputState::set_value` 不发 `Change`**：程序性同步单向写值；绝不在 `is_composing()` 时写值，否则会抹掉预编辑文本。
  5. **`ListItem` 自带 `.hover`**：设置行 `ListItem` 外层再 `.hover` 会触发 GPUI debug_assert（`hover style already set`），debug 构建打开设置页直接 abort（基线已有，真机测试时发现并修复）。
  6. **`InputEditsEvent` 回调里不能同步更新自己**：`maybe_outdent_closer` 在订阅回调内同步 `handle.update` + `view.update` 触发 `cannot update PluginWindowView while it is already being updated` → panic 穿过 WndProc → abort。改为 `cx.defer` 后再改选区/删除；真机验证 `{` 回车 `}` 的 `}` shed 到第 0 列。
  7. **真机测试路径**：Windows 下 GPUI 顶层窗口是无 `WS_EX_APPWINDOW` 的 tool window，辅助工具需按 `window_id` 绑定；插件独立窗口的 `Ctrl+F` 打开 kit 编辑器查找栏，`Esc` 先收查找栏再关窗。

## 已知坑（迁移相关）

- gpui-component 的 `LanguageConfig`/`BracketPair`/`IndentationRules` 在 gpui-component 里是私有导入，要走 `gpui_base::input::language_config`。
- kit 测试 harness：`add_window_view` 返回 `(Entity, &mut VisualTestContext)`；`VisualTestContext::update(&self, |app|)` 是 App 级（2 参数闭包），`update(&mut self, |window, app|)` 是 Window 级（3 参数闭包）。
- 排查崩溃时临时把 `Cargo.toml` `strip = false` 重建（`strip = "symbols"` 丢崩溃栈符号），查完恢复。

## 相关文档

- 构建/实测/发版流程：见 `AGENTS.md` 记忆与 `docs/进度与问题.md`
- 剪贴板插件与通用能力设计：`docs/剪贴板插件与通用能力设计.md`
