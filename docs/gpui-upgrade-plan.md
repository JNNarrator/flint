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
