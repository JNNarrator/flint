# gpui-kit 迁移进度

> 最后更新：2026-12-17（main @ 30de572）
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
| 2b | 设置页表单组件 | ⏸ 评估后不做（kit Form/Field 是数据录入组件，与「点击整行切换」的开关行语义不匹配；搜索框是标志性自绘体验不换） |
| 3 | 插件管理列表 / modal | ⏸ 评估后缓做（嵌在 LauncherView 里、选中滚动是手写纯函数，回调要穿回启动器复杂状态，风险高收益低） |
| 4 | 编辑器（方案 A） | 🔬 spike 进行中 |

## 波次 1+2 落地内容（`30de572`）

- `crates/flint-ui/src/theme_bridge.rs`（新）：`sync_if_changed(cx, &Theme)` 在启动器与插件窗口 render 每帧调用（指纹去重），映射 Flint 语义色（约 25 个字段）到 kit `ThemeColor`。**坑**：`Theme::update` 设 `theme.mode` 会加载该模式注册主题并覆盖颜色，「先设模式、再改调色板」必须分两次 `update`。
- 插件窗口标题栏「–/✕」换 kit `Button::ghost().icon(IconName::Minus/Close)`；元素 id 按窗口号区分（同进程多窗口会撞）。**坑**：不注册 `gpui_kit_assets::Assets`（`Application::with_assets`）时 kit 图标静默不画、无日志。
- `crates/flint-ui/src/list_adapter.rs`（新）：`PluginListDelegate` 快照 rows/theme，渲染走 kit `List`（虚拟滚动、选中、键盘导航、Enter 确认白得）；chips bar 保留自绘（kit 无 chip 组件）。**坑**：① render 里 `notify` 会递归 panic（改静默快照，tick 循环自己 notify）；② kit `on_action_confirm` 先调 `set_selected_index` 再调 `confirm`，confirm 里读 state 实体会重入 RefCell 借用 panic——选中索引存 delegate 字段；③ confirm 里 `update` view 要 `cx.defer` + 静默 send。
- 插件窗 async open awaiter 也是 TouchBar churn 点（`activate_window` + `cx.activate`），补 `disable_touch_bar()`。

## 波次 4 spike（编辑器等价性）

spike 在 `/tmp/editor-spike`（独立 scratch crate，不污染 Flint 依赖图），逐项验证 kit 编辑器能否重现 Flint 的 5 项行为资产：

1. 自动缩进（继承 / `{` `[` 后加一级 / `{}` 中间回车拆分 / 冒号后加一级）
2. 配对删除（backspace 删 `{}` `[]` `()` `""` `''`）
3. undo 分组（连续 typing 合并一步，8MB 字节预算）
4. 目标列（↑↓ 保持列）
5. JSON 高亮（tree-sitter，`tree-sitter` feature 默认不开）

**结论待出**：若 5 项都有等价实现 → 方案 A 是纯渲染替换；若有缺口（regex 表达不了上下文规则）→ 方案 A 是行为迁移工程，需单独立项。

## 已知坑（迁移相关）

- gpui-component 的 `LanguageConfig`/`BracketPair`/`IndentationRules` 在 gpui-component 里是私有导入，要走 `gpui_base::input::language_config`。
- kit 测试 harness：`add_window_view` 返回 `(Entity, &mut VisualTestContext)`；`VisualTestContext::update(&self, |app|)` 是 App 级（2 参数闭包），`update(&mut self, |window, app|)` 是 Window 级（3 参数闭包）。
- 排查崩溃时临时把 `Cargo.toml` `strip = false` 重建（`strip = "symbols"` 丢崩溃栈符号），查完恢复。

## 相关文档

- 构建/实测/发版流程：见 `AGENTS.md` 记忆与 `docs/进度与问题.md`
- 剪贴板插件与通用能力设计：`docs/剪贴板插件与通用能力设计.md`
