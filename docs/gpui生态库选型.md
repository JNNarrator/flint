# GPUI 生态库选型

> 最后更新：2026-12-24
>
> 来源：[awesome-gpui · Libraries](https://zed-industries.github.io/awesome-gpui/?category=Libraries)（当日共 43 项）
>
> 当前栈：GPUI `0.3.0`（crates.io 官方包，`=0.3.0`）+ gpui-kit / gpui-component / gpui-base / gpui-kit-assets `1.1.0`，macOS + Windows，`RUSTUP_TOOLCHAIN=1.100.0`。
>
> 核心原则：**用得到的优先复用成熟实现，不自己造轮子**；但 Flint 只保留 gpui-kit 一套组件 / 主题 / 焦点体系，不混用第二套完整组件库。

## 使用规则（写新 UI / 新能力前先看）

1. **先查再写**：新增组件或通用能力前，先查本表 + [awesome-gpui](https://zed-industries.github.io/awesome-gpui/)（Libraries / Applications）。有兼容且维护中的实现，优先引入依赖，或按 MIT/Apache 许可移植单个组件源码；确实没有合适实现再自写，并在代码注释或文档里写明原因。
2. **UI 默认仍走 gpui-kit**：按钮 / 输入 / 列表 / 树 / 页签 / 弹窗 / 通知 / 编辑器等继续用 gpui-kit（见 `docs/gpui-kit迁移.md`）。新组件先看 kit 是否已有；kit 缺的再查本表。
3. **兼容红线**（任一不满足就不引入）：
   - 必须基于官方 crates.io `gpui 0.3.0`（package 名 `gpui`）。
   - 不接受 `gpui-pre 0.3.x`：那是 Zed 周更快照，包名不同、类型不互通，会拉第二份 GPUI。
   - 不接受自建 GPUI fork（如 `adabraka-gpui`、`bezel-gpui`、`parallax-gpui`、`sotf-gpui-toolkit-gpui`、`skathi-gpui` 等）。
   - 不接受 `gpui 0.2.x` / 未锁 rev 的 Zed git 依赖。
   - 不接受依赖旧 `gpui-kit 0.13 / 1.0.0` 且会与当前 `gpui-component 1.1.0` 冲突的库。
4. **不混用多套完整组件库**：HeroGPUI、Ely、adabraka-ui 等即使局部编译通过，也不引入；它们各有主题 / 焦点 / 无障碍 / 尺寸体系，会和 Flint 的 `theme_bridge`、kit 焦点模型打架。
5. **源码拷贝也要接主题**：gpuicn / hyuskui 这类 copy-in 组件只移植需要的单个源码文件，保留原 MIT 许可声明，颜色/字号/圆角全部接 Flint 主题 token 与 `theme_bridge`，不把另一套主题带进来。
6. **引入前验证**（在仓库根执行，确认只有一份 GPUI / kit）：
   ```bash
   cargo tree -p flint-ui -i gpui
   cargo tree -p flint-ui -i gpui-component
   cargo tree -p flint-ui -d | grep -i gpui
   ```
   期望只有 `gpui v0.3.0` 与 `gpui-component v1.1.0`。随后跑：
   ```bash
   RUSTUP_TOOLCHAIN=1.100.0 cargo test --workspace --features flint-app/gui
   RUSTUP_TOOLCHAIN=1.100.0 cargo clippy --workspace --all-targets --features flint-app/gui -- -D warnings
   ```
   macOS 与 Windows 都要构建验证；尽量关闭不需要的 feature / 平台后端。
7. **引入后登记**：在本文件对应条目补上「已引入：用途 / 版本 / 位置」，方便下次升级和排查。

## 决策速览

- **已用**：GPUI Kit（唯一组件体系）。
- **兼容、按需优先评估**：`cx-query`（共享异步查询 / 缓存）、`peko`（图片加载缓存）、`GPUI-RSX`（JSX 宏，兼容已认证）、`gpuicn` / `hyuskui`（仅单组件源码参考）。
- **观望 / 等版本兼容**：`UI SDK for gpui`、`gpui-form`、`gpui-storybook`、`gpui-kit-grid`、`gpui-pdf`、`gpui-whiteboard`、`ratex-gpui`、`gpui-maps`。
- **不用**：其余（旧 GPUI、`gpui-pre`、fork、第二套设计体系或平台不符）。

---

## 一、兼容当前栈 / 可按需评估

| 项目 | 版本与依赖 | 定位 / 许可 | 建议与启用条件 |
|---|---|---|---|
| **GPUI Kit**（gpui-kit / gpui-component / gpui-base / gpui-kit-assets） | `1.1.0`，`gpui =0.3.0` | 完整组件体系，Apache-2.0 | **已用，唯一组件体系**。升级节奏跟 gpui-kit，GPUI 钉死 `=0.3.0` |
| **cx-query** / `cx-query-gpui` | `0.1.1`，`gpui 0.3` | TanStack Query 风格：按类型查询、共享 in-flight、缓存、刷新保留旧结果，Apache-2.0 | **需要时优先评估**。触发：插件页/多视图共享异步请求、刷新失败保留旧值、统一 loading/error 状态。目前 v0.1.x 很新，非必需不急着加 |
| **peko** / `peko-gpui` | `0.1.2`，`gpui 0.3`，明确支持 gpui-kit | 图片按 URL/路径加载，共享内存 + 磁盘缓存，滚出视口取消加载，Apache-2.0 | **需要时优先评估**。触发：插件图标/远程图片/大量缩略图。Flint 现在都是本地内嵌图标，暂不需要 |
| **GPUI-RSX** | `0.18.0`，README 明确验证兼容 `gpui 0.3.0 + gpui-component 1.1.0`，MIT | JSX 风格 `rsx!` 宏，可增量用于单个视图 | **兼容但暂不引入**。现有代码统一用原生 div 链；只有以后想给某个新视图局部用 JSX 写法时再试，不重写旧界面 |
| **gpuicn** | `0.16.3`，基于 `gpui-kit =1.1.0`，`gpui_platform =0.3.0`，MIT | 71 个 shadcn 风格组件，copy-in CLI（`gpuicn add`），**标注 experimental** | **仅作单组件源码库**。kit 缺某个组件（如 Sidebar / Resizable 等）时先看它的源码，拷单个文件并接 Flint 主题；不整包依赖、不整体换风格 |
| **hyuskui** | 基于 `gpui 0.3`，copy-in CLI（`cargo hyuskui add`），MIT，无运行时依赖 | shadcn 风格源码拷贝式组件（含 charts/data table/blocks） | **仅作源码参考**。和 gpuicn 同理：有需要的单个组件就移植；目前 Flint 没有缺口 |
| **UI SDK for gpui** | `gpui 0.3`，未上 crates.io（仅 git tag），beta，只在 macOS 跑过，Apache-2.0 | Vercel UI SDK 的 headless Rust 移植，自带行为/无障碍，样式自己画 | **观望**。等它稳定且 kit 确实缺某个 headless primitive（如日历/表格行为）时再评估；注意不要和 kit 的焦点/无障碍层叠用 |
| **gpui-router** | `0.8.1`，`gpui 0.3`，MIT | React Router 风格路由：嵌套路由、动态参数、Link/NavLink | **不引入**。Flint 的启动器页面 + 共享工作台标签是自管持久化状态，没有 URL/历史需求；以后若做多级设置页导航可再评估 |
| **declarative-gpui** | `0.3.0`，宏只生成代码，crates.io 最后更新 2026-09 | `ui!` 宏 + Tailwind 风格 token | **不引入**。未验证 GPUI 0.3，写法替换收益低 |
| **Zopra** | 依赖 `gpui-kit >=0.7,<2` | 响应式宏框架（React 风格） | **不引入**。框架级写法替换，成本和风险都高 |

## 二、完整组件库：不混用（即使局部可编译）

| 项目 | 兼容性 / 依赖 | 结论 |
|---|---|---|
| **adabraka-ui** | 依赖 `adabraka-gpui` fork `0.5`，与官方 GPUI 类型不互通 | 不兼容，不引入 |
| **Base GPUI** | 依赖旧 `gpui 0.2.2` git rev，headless Base UI 移植 | 不兼容，不引入 |
| **Bezel** | 依赖 `bezel-gpui` fork `0.4.5` | 不兼容，不引入 |
| **Ely GPUI Component** | main 基于 `gpui =0.3.0`，但 README 要求 `[patch.crates-io]` 换到 `ely-gpui-pre` fork；早期阶段，MIT | 不能为它 patch 我们的 gpui；且是另一套设计体系，不引入 |
| **gpui-hero** | 依赖 `gpui 0.2.2` | 不兼容，不引入 |
| **HeroGPUI**（`herogpui`） | `0.17.0`，官方 `gpui =0.3.0`，Apache-2.0，完整 HeroUI v3 + 虚拟列表/树/命令面板/TitleBar | 技术兼容，但是另一套完整主题/焦点/组件体系，**不混用**；除非整体替换 gpui-kit（不计划）才考虑 |
| **guise** | 依赖 `gpui 0.2.2`，Mantine 风格 | 不兼容，不引入 |
| **HIG for GPUI** | 依赖旧 `gpui-kit 0.7.3`，Apple HIG 风格 | 不兼容，不引入 |
| **Liora** | 自带 vendored `gpui 0.2.2` fork，体量大（企业组件 + 图表 + 安装器） | 不兼容，不引入 |
| **gpui-form** | `0.13.0`，依赖 `gpui-kit =1.0.0` + `gpui-storybook 0.12`，Apache-2.0 | 版本与我们 1.1.0 冲突；等作者更新到 1.1 后再看。当前设置页表单简单，不需要 |
| **gpui-storybook** | `0.12.0`，要求 GPUI Kit 1.0.0 + GPUI 0.3.0，Apache-2.0 | 开发工具而非运行时；等更新支持 kit 1.1 后，可考虑用于组件画廊 / 场景回归 |

## 三、专用功能库：目前不适用

| 项目 | 依赖 / 状态 | 用途与结论 |
|---|---|---|
| **ferrum-flow** | `gpui 0.2.2` | 节点编辑器框架；不兼容，不需要 |
| **gpui-flow** | 依赖 Zed git gpui（未锁版本） | React Flow 风格节点编辑器；不兼容，不需要 |
| **gpui-d3rs** | 依赖自定义 git fork `sotf-gpui-toolkit-gpui 0.2.3`（gpui-toolkit 0.12） | d3 风格绘图；不兼容，暂不需要 |
| **gpui-px** | 同 `gpui-d3rs` 的自定义 fork | Plotly Express 风格图表；不兼容，暂不需要 |
| **plotters-gpui** | 旧 Zed git rev（`044eb7b`） | plotters 的 GPUI 后端；不兼容，不需要 |
| **rhythm-gpui** | `gpui 0.2` | 字体基线网格排版；不兼容，不需要 |
| **gpui-symbols** | `gpui 0.2.2`，仅 SF Symbols（macOS） | 不兼容；Flint 跨平台且已统一 Lucide，不用 |
| **gpui-video-player** | `gpui 0.2` 或 `gpui-pre 0.3.9`，GStreamer | 不兼容且依赖重，不需要 |
| **gpui-pdf** | `0.8.3`，`gpui-pre 0.3.x`，纯 Rust hayro | **待上游迁到官方 gpui 后再评估**；以后做 PDF 预览插件时可用 |
| **gpui-whiteboard** | `0.7.1`，`gpui-pre 0.3.16` | 无限画布白板；不兼容，不需要 |
| **ratex-gpui** | `0.4.2`，`gpui-pre 0.3` | LaTeX 公式渲染 / 编辑；不兼容，不需要 |
| **gpui-maps** | `gpui-pre 0.3.16` + 旧 `gpui-component =0.13` | MapLibre 风格矢量地图；不兼容，不需要 |
| **gpui-kit-grid** | `3.0.0`，依赖 `gpui-kit 0.13`（旧快照），要求 Rust 1.100 | **等更新到 gpui-kit 1.1+ 后再评估**；以后需要实时大数据表格/分组树时优先看它 |
| **gpui-hooks** | `0.1.3`，`gpui 0.2.2` | React 风格 hooks；不兼容，不需要 |
| **gpui-nav** | `gpui 0.2.1` | 页面导航；不兼容，不需要 |
| **gpui-tea** | 依赖 Zed git gpui（未锁版本） | Elm 架构运行时；不兼容、依赖不可控，不引入 |
| **Oxyn** | 依赖旧 Zed git rev | AI Agent UI 组件（composer / tool call / diff 等）；当前需求不相关且版本不兼容 |

## 四、平台 / 周边类：与 Flint 无关

| 项目 | 说明 |
|---|---|
| **gpui-mobile** | iOS/Android 平台层（`gpui =0.3.0` + wgpu）；Flint 只做 macOS/Windows 桌面，不需要 |
| **gpui-ohos** | OpenHarmony 平台后端（`gpui =0.3.0`）；不需要 |
| **Parallax** | 基于 `parallax-gpui` fork，面向移动/Web/触屏和 Flutter 风格 widget；不兼容且不需要 |
| **Skathi** | 自带 vendored `skathi-gpui` 0.15 fork，用 Vue/Svelte 渲染；不相关 |
| **GPUIX** | React 绑定（无 Cargo.toml）；不相关 |

## 五、后续复查触发条件

- **gpui-kit 发新 minor / 支持新 GPUI 时**：重查 `gpui-form`、`gpui-storybook`、`gpui-kit-grid`、`UI SDK` 等是否已对齐版本；并同步 `docs/gpui-kit迁移.md` 的上游版本跟踪。
- **需要远程图片 / 插件图标缓存**：优先 `peko`。
- **需要跨页面共享异步数据 / 缓存 / 刷新保留旧值**：优先 `cx-query`。
- **kit 缺某个组件**：先查 gpui-kit 最新版与 `gpuicn` / `hyuskui` 的单组件源码；可移植就移植并接 Flint 主题，不重复造轮子。
- **需要 PDF / 公式 / 白板 / 地图 / 视频 / 图表 / 节点编辑**：先确认对应库已迁到官方 `gpui 0.3.0+`（不能再是 `gpui-pre` 或 fork）；否则先不引入，用最小自实现或等上游。
- **需要大数据表格**：先看 gpui-kit 自带 Table/DataTable 能力，再看 `gpui-kit-grid` 是否已更新到 kit 1.1+。
- **需要组件画廊 / 交互回归工具**：等 `gpui-storybook` 支持 kit 1.1 后评估。
- **想尝试声明式写法**：`GPUI-RSX` 已认证兼容当前版本，可只在新视图局部试用；`declarative-gpui` / `Zopra` 不引入。
- **macOS 专属 SF Symbols 需求**：等 `gpui-symbols` 升级 gpui 后再评估；当前继续 Lucide。
