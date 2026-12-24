# gpui-kit 迁移进度

> 最后更新：2026-12-24（跟到 gpui-kit / gpui-component 1.1.0，GPUI 仍为 0.3.0；上游 main 的未发布 0.4 改动见文末「上游版本跟踪」）
>
> 动机：自绘 UI 的平台交互细节（全局热键管理器冲突、TouchBar churn 崩溃、页签对齐）bug 多且难排查；以后要写的界面多，全面引入 gpui-kit（longbridge/gpui-component 1.1.0，Apache-2.0，GPUI 钉死 `=0.3.0` 与 Flint 对齐）替换自绘层。

## 架构决策（已拍板）

- **保留宿主层**：窗口管理（独立插件窗、title bar、焦点、拖动）、热键服务（Carbon manager 共享）、插件引擎（sidecar 协议、能力分发、审计）、剪贴板监听、blob 存储。
- **协议不变**：`flint_protocol::View` 继续当插件→宿主的数据契约，gpui-kit 只当渲染端，中间一层 adapter。
- **主题方案 A**：Flint 深/浅主题保留为唯一来源，桥接层把色板映射成 kit 的 `ThemeColor`，单向映射；玻璃模式（frosted/glass 是窗口级 NSVisualEffectView）组件不管。
- **编辑器方案 A**：`EditorState` 接管文本所有权，`EditorModel` 降级为高亮提供者（波次 4，见下）。
- **GPUI 升级节奏**听 gpui-kit 的。

## 持续约定：UI 优先使用 gpui-kit（2026-12-19 起）

- **默认用 kit**：新增或改动的界面优先用 gpui-kit 组件，不再手写可替代控件：
  - 按钮 / 图标按钮 / chip → `Button`（`ghost`、`primary` 等，颜色在调用点用 Flint 主题色覆写）
  - 单行输入 → `InputState` + `Input`（`InputEvent::Change` 同步回业务状态；`set_value` 避开 IME 组合）
  - 代码 / JSON 编辑器 → `EditorState` + `Editor`
  - 列表 / 设置 / 插件管理 / 结果列表 → `List` + `ListDelegate` + `ListItem`（分节用 `sections_count` / `render_section_header`）
  - 树 → `Tree` + `TreeState` + `TreeItem`
  - 页签 / 页面条 → `TabBar` + `Tab`；快捷键提示 → `Kbd`；徽章 / 状态标签 → `Tag`
  - 确认 / 选择弹窗 → `AlertDialog`（或 `Dialog`）；通知 / toast → `Notification`
  - 图标 → Lucide（`ui_icons` / `kit_assets`）
  - 主题 → `theme_bridge::sync_if_changed` 单向映射，不用 kit 默认配色覆盖 Flint 主题
- **什么时候允许自绘**：宿主窗口层（透明窗 / 拖动、Liquid Glass、系统应用图标、托盘与热键服务）；kit 没有对应组件，或组件与窗口级交互 / 按键捕获 / 焦点模型冲突；以及 kit 容器内的纯展示内容（行内容、详情字段、文本与提示文案）。自绘时保持 Flint 主题 token、键盘可达，并与相邻 kit 组件同一视觉密度，同时在代码注释或本文档里注明原因。
- **实现约束（避免重复踩坑）**：
  1. kit `List` 行必须等高；`ListItem` 已内建 hover / selected，不要再叠 `.hover`；delegate 内不读 state 实体，`confirm` 用 `cx.defer` / `window.defer` 回到视图。
  2. `List` 根节点是 `size_full()`：放进定高页面列时必须外套 `flex_1 + min_h(0)`，否则会挤压头部、页签条和页脚（波次 7 设置页曾因此变矮并裁掉 TabBar 下划线）。
  3. `TreeState::set_items` 会 `notify`，只能在 render 之外调用；`ListState::scroll_to_item` 也放进 `window.defer`。
  4. `InputState::set_value` 不发 `Change`，且绝不在 `is_composing()` 时写值。
  5. 不主动升级 gpui / gpui-component；升级跟随 gpui-kit，GPUI 固定 `=0.3.0`。构建/测试用 `RUSTUP_TOOLCHAIN=1.100.0`。
  6. **不要重复造轮子**：新增组件或通用能力前，先查 [docs/gpui生态库选型.md](gpui生态库选型.md)（awesome-gpui Libraries 全量评估）和 awesome-gpui；有兼容实现就优先引入，或按许可移植单个组件源码并接 Flint 主题。不引入第二套完整组件库，也不引入 `gpui-pre` / 自建 gpui fork / 旧 gpui 0.2.x 依赖。
- **2026-12-19 现状盘点**：启动器首页 / 设置 / 插件管理 / 附着插件页 / 页签条 / footer，插件管理里的插件快捷键子页与窗口切换器，以及插件窗口的工具栏、chip、徽章、列表、编辑器、JSON 树、通知、对话框和图标都已使用 gpui-kit。仍保留自绘的是有意为之的宿主 / 定制层：透明窗口 chrome 与玻璃遮罩、系统图标与托盘；插件窗自绘标题栏与双栏分隔条（窗口级拖动 + 双栏滚动联动）；详情面板与通用文本 / 提示内容是布局而非控件（详情字段现已用 `DescriptionList`；附着页列表/树预览已用 kit `List`/`Tree`）。新功能按上面的默认规则走；这些例外在改动时按需补迁，不为了“清零自绘”而强行替换。

### P1 补迁：快捷键子页 + 窗口切换器（2026-12-19）

- 设置页的插件快捷键子页改用 `HotkeyListDelegate` + kit `List`：删除 `hotkey_row`、`hotkey_window`、`HotkeyPanel::scroll` 与手绘行循环；快捷键录制/捕获的键位仍留在 `on_hotkey_panel_key`，方向键通过 `set_selected_index` + `scroll_to_item(Nearest)` 同步，点击行经 `window.defer` 回写选中。
- 窗口切换器改用 `SwitcherDelegate` + kit `List`：删除手绘 `switcher` 行循环，自动获得 kit 的 hover/选中样式；模态的 ↑↓/Enter/保存关闭逻辑仍在 `on_key`，行点击经 `window.defer` 执行页面切换。
- 两个列表都包在 `flex_1 + min_h(0)` 容器内，保持定高面板头部/页脚不被 `size_full()` 的 `List` 挤压。

### P2 补迁：设置页 Switch + 图标按钮 Tooltip（2026-12-19）

- 设置页的布尔项（开机启动、检查更新）改用 kit `Switch`（controlled，`small`）：点击开关走 `on_change` 并 `stop_propagation`，整行点击仍走 `activate_setting`，两者不会重复触发；开机启动的非二态状态（需要授权/被系统禁用/不支持）在开关旁显示简短说明。
- 主题桥把 `switch`（未选中轨道）改映射到 `item_selected_bg`、`switch_thumb` 保持 `panel`，选中轨道继续走 `primary`（accent），开关开/关可区分。
- 只有图标的按钮补 kit `Tooltip`：设置页字号 `−`/`+`，插件窗标题栏的置顶/取消置顶、最小化、关闭。
- 顺带修复：经页签条或窗口切换器进入设置页时也会刷新缓存的 autostart 状态（此前只有从搜索/最近记录打开才刷新，恢复的“设置”页签会显示陈旧的开关）。

### P3 补迁：详情面板 + 附着页只读预览（2026-12-19）

- 搜索结果详情面板的字段改用 kit `DescriptionList::vertical().columns(1).bordered(false)`；标签和值通过 `DescriptionText::AnyElement` 保留 Flint 主题的字号与颜色。
- 附着插件页的 `View::List` 预览改用 kit `List` + `AttachedListDelegate`（`selectable(false)` 只读，虚拟滚动，隐藏滚动条；替换原来只画前 6 项的手绘循环）。
- 附着插件页的 `View::Tree` 预览改用 kit `Tree` + `TreeState`/`TreeItem`（全部展开，空 key 根跳过，单行显示 `key: value`，可点击折叠/展开）；删除 `tree_outline` 手绘递归。
- 预览状态在 `controller_tick` 的 `sync_attached_preview` 中同步：页面切换或 `apply_page_view` 置 dirty 后重建，避免在 render 中调用会 notify 的 `TreeState::set_items`。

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
| 7 | 插件窗按钮/chip/徽章、页签条/页脚、附着页输入、结果列表、JSON 树 | ✅ 已落地（2026-12-19，见下）；手测回归与后续修复见 `docs/进度与问题.md`（v1.3.13 / v1.3.14） |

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

- **启动器搜索框**（`crates/flint-ui/src/gpui_window.rs`）：首页与插件管理页的搜索行换 kit `Input`；`InputState` 懒创建，`state.input` 仍是唯一事实来源（页面缓冲经它切换）。`InputEvent::Change` 镜像回 `state.input`；`set_value` 只在程序改动（清空、切页）与输入框值不一致且 `!is_composing()` 时调用，不打断 IME 组合，也不在键入时重置光标/撤销栈。设置页保持静态标题行，附着插件页的输入在波次 7 也迁到 kit `Input`。
- **配色**：沿用主题桥接的 `foreground` / `muted_foreground` / `caret` / `selection`，搜索行几何（火焰标 + 结果耗时）不变。
- **坑与对策**：
  1. **`Tab` 被 kit `Root` 吞掉**：`Root` 上下文绑定 `tab -> root::Tab`（焦点遍历），Input 上下文的 `tab -> IndentInline` 在单行下无人处理而冒泡，最终 `Root` 的监听消费事件。对策：所有启动器面板根节点挂 `.key_context("Launcher")`，并在 `gpui_component::init` 之后注册更晚的 `KeyBinding::new("tab", ToggleLauncherTheme, Some("Launcher"))`，同深度后注册者优先。
  2. **插件管理页 `Delete` / `⌘⌫` 被 Input 吃掉**：Input 自带 `delete` / `ctrl-backspace` / `cmd-backspace` 的编辑动作。对策：插件管理根节点用 `"Launcher LauncherPlugins"` 上下文，后置注册 `LauncherPlugins > Input` 谓词的 `RemoveSelectedPlugin`，由根节点 `.on_action` 处理「移除选中插件」。
  3. **焦点切换不能在 `render` 里做**：改为 `controller_tick` 的 `take_focus_change`，只在目标 surface（Search / Root）变化时 `window.focus`；唤起路径显式聚焦 `active_focus_handle`；点击行/空白处回焦搜索框。
  4. **`InputState::set_value` 不发 `Change`**：程序性同步单向写值；绝不在 `is_composing()` 时写值，否则会抹掉预编辑文本。
  5. **`ListItem` 自带 `.hover`**：设置行 `ListItem` 外层再 `.hover` 会触发 GPUI debug_assert（`hover style already set`），debug 构建打开设置页直接 abort（基线已有，真机测试时发现并修复）。
  6. **`InputEditsEvent` 回调里不能同步更新自己**：`maybe_outdent_closer` 在订阅回调内同步 `handle.update` + `view.update` 触发 `cannot update PluginWindowView while it is already being updated` → panic 穿过 WndProc → abort。改为 `cx.defer` 后再改选区/删除；真机验证 `{` 回车 `}` 的 `}` shed 到第 0 列。
  7. **真机测试路径**：Windows 下 GPUI 顶层窗口是无 `WS_EX_APPWINDOW` 的 tool window，辅助工具需按 `window_id` 绑定；插件独立窗口的 `Ctrl+F` 打开 kit 编辑器查找栏，`Esc` 先收查找栏再关窗。

## 波次 7 落地（2026-12-19）

- **插件窗按钮 / chip / 徽章**（`plugin_window.rs`、`list_adapter.rs`）：toolbar、筛选 chip、列表行内 action chip 换 kit `Button`（ghost/primary，调用点覆写颜色），状态徽章换 `Tag`；`PluginListDelegate` 的 confirm 改为 `cx.defer` + 静默 send，行内 chip 点击不触发 primary 动作。
- **页面条 / 页脚**（`gpui_window.rs`、`theme_bridge.rs`）：`page_strip` 换 `TabBar::new("page-strip").underline().xsmall()`，`selected_index` 用 `active_slot.filter(< entries.len()).unwrap_or(entries.len())` 表示无选中；footer 按 `(key, 说明)` 用 `Kbd::label` 渲染，保留原分组与版本号尾部。主题桥补 `item_subtitle`、`secondary*`、`tab*`、`switch*` 映射。
- **附着插件页输入**：迁到 kit `InputState` / `Input`（`page_input` 懒创建 + `InputEvent::Change` 订阅）；`set_value` 仅在值不同且 `!is_composing()` 时调用；删除 `EntityInputHandler` 与手写编辑路径；`FocusSurface` 增 `Page`，点击空白回焦页面 Input。
- **启动器结果列表**：新增 `LauncherListDelegate` + kit `List`，按来源连续分组分节（单来源无 header，recents 只画「最近」），删除 `section_header_offsets`、手写逐行渲染与 `state.scroll`/`visible()` 滚动数学；`move_selection` 只 clamp，selected 同步到 `ListState` 并以 `ScrollStrategy::Nearest` 滚动；`list_body_height` 用 `launcher_header_count` 按顶部窗口分组预留 header；`refresh_icons` 改为解析全量结果图标。
- **JSON 树**（`plugin_window.rs`）：换 kit `TreeState` / `TreeItem` / `Tree`；`TreeEvent` 把展开状态镜像回 `tree_expanded`；`build_tree_items` 处理空 key 根、搜索过滤（保留祖先并在搜索时展开）；行渲染保留缩进引导线、展开箭头、key/value 类型色与点击复制（`stop_propagation` 避免触发树行 toggle）；展开全部/折叠全部重建 items；双栏滚动跟随改读 kit `UniformListScrollHandle` 的 base handle 偏移。

**波次 7 的坑**：

1. kit `List` 的 delegate `confirm` 跑在列表事件处理中，点击要回写 `state.selected` 并触发 `activate_selected` 必须 `window.defer`；delegate 内不要读 state 实体（RefCell 重入）。
2. `ListItem` 已内建 hover/selected 样式，外层再 `.hover` 会 debug_assert；`List` 行必须全部等高。
3. `TreeState::set_items` 会 `cx.notify`，不能在 `render` 里调用（会重入绘制）；改在构造、timer tick、搜索按键与展开/折叠按钮回调里用 `refresh_tree_state` 重建，并用 `tree_dirty` / `tree_built_query` 避免每帧重建。
4. 点击树节点由 kit Tree 自己切换展开并发出 `TreeEvent`，此时不要置 `tree_dirty`；否则每帧重建会重置选中并重新克隆文档。
5. 结果列表的滚动复位（新查询/返回空闲）用 `window.defer` 调 `ListState::scroll_to_item`，避免在 `render` 中 notify；列表选中同步用 `set_selected_index`（不 notify）+ `scroll_to_item(..., Nearest)`。
6. 定高页面列里的 kit `List` 必须包在 `flex_1 + min_h(0)` 容器内，否则 `size_full()` 的列表会挤压输入行、页签条和 footer；设置页曾因此比插件页矮、`TabBar` 下划线被裁掉（已修复）。

**波次 7 真机手测清单（已纳入 2026-12-18/19 多轮回归，保留作后续复查清单）**：

- 启动器首页：鼠标悬停/点击行、↑↓ 跨页滚动、多来源分组 header、空闲「最近」header、空态「输入以开始搜索 / 没有匹配项」、结果很多时窗口高度不裁切。
- 附着插件页：输入、IME 组合、撤销/选区、切页保留缓冲、点击空白回焦。
- 插件管理页：toolbar/筛选 chip 样式与点击、状态徽章颜色、`Delete`/`⌘⌫` 移除仍工作。
- 设置页与页签条：`TabBar` 页签切换/无选中状态、footer `Kbd` 显示与版本号尾部。
- 独立 JSON 插件窗：编辑器输入与格式化刷新树、展开/折叠全部、节点点击展开、搜索过滤与清空、key/value 点击复制（不误折叠）、双栏滚动跟随。

## 已知坑（迁移相关）

- gpui-component 的 `LanguageConfig`/`BracketPair`/`IndentationRules` 在 gpui-component 里是私有导入，要走 `gpui_base::input::language_config`。
- kit 测试 harness：`add_window_view` 返回 `(Entity, &mut VisualTestContext)`；`VisualTestContext::update(&self, |app|)` 是 App 级（2 参数闭包），`update(&mut self, |window, app|)` 是 Window 级（3 参数闭包）。
- 排查崩溃时临时把 `Cargo.toml` `strip = false` 重建（`strip = "symbols"` 丢崩溃栈符号），查完恢复。

## 上游版本跟踪（2026-12-24）

- **当前版本**：crates.io 上 GPUI 最新已发布仍是 **0.3.0**（2026-12-09），Flint 已在用；`gpui` / `gpui_platform` 依赖显式钉死 `=0.3.0`，与 gpui-kit 精确依赖保持一致。构建/测试统一 `RUSTUP_TOOLCHAIN=1.100.0`。
- **gpui-kit 1.1.0**（2026-12-21 发布）：`gpui-component` / `gpui-base` / `gpui-kit-assets` 从 1.0.0 升到 1.1.0，对 1.0 代码无破坏性变更；仍钉 `gpui = =0.3.0`。与 Flint 相关的修复：Input 失焦时提交 IME 组合（见 `docs/进度与问题.md` 已登记问题 #5 的候选改善）、Dialog 回车先给焦点控件、Input 换行/缩进/光标弹层修复、List/Tree/Table 多选、`EditorState::begin_undo_group`。
- **GPUI 下一版（main，尚未发布）**：`main` 的版本号仍写 0.3.0，但 2026-12-14 之后积累了下一版的 breaking changes（迁移目录按 0.4 准备）。**现在不切 main**：gpui-kit 1.1.0 精确依赖 `gpui = =0.3.0`，且上游新增 `links = "gpui"`，Cargo 会拒绝两份 gpui 共存。继续按「升级节奏听 gpui-kit」执行，等 kit 发布支持新版的版本后一起升。
- **升级到 GPUI 下一版时必须处理的 Flint 落点**（先记下，届时一次迁完）：
  1. `ImageFormat` 不再是 `Copy` 枚举，`ImageFormat::Png` → `ImageFormat::PNG`（`crates/flint-ui/src/icons.rs` 两处 `Image::from_bytes`）。
  2. `gpui` 默认 feature 新增 `image`；`flint-ui` 用 `default-features = false`，届时必须补 `features = ["font-kit", "image"]`（否则内置栅格解码器被裁掉，普通图片不显示）。
  3. Windows 上 `Window::bounds` / `window_bounds` 改为可见外框（含标题栏与 1px 边框）；`plugin_window.rs` 用 `win.bounds().size.width` 算行宽，升级后在 Windows 复核列表布局。
  4. 剪贴板 API 改 `ClipboardKind`（Flint 宿主自己读写剪贴板，不直接调 `App` 剪贴板；kit 内部由 kit 升级吸收）。
  5. `Platform`/`PlatformWindow` 方法按 target gate、菜单移入 `App`、测试上下文重构等：Flint 没有自定义 `Platform` impl，也没有 gpui 测试 harness 依赖，主要随 gpui-kit 适配即可。
- 可留意的上游新能力（等可用后再评估）：`Window::set_bounds`（记忆窗口位置）、`BackgroundExecutor::spawn_blocking`、Windows 自定义标题栏 `start_window_resize`、文本缩放回调、文件拖出等。

## 相关文档

- 构建/实测/发版流程：见 `AGENTS.md` 记忆与 `docs/进度与问题.md`
- 剪贴板插件与通用能力设计：`docs/剪贴板插件与通用能力设计.md`
- GPUI 生态库选型（awesome-gpui 评估、复用优先/不造轮子规则）：`docs/gpui生态库选型.md`
