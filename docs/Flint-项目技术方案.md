# Flint · 燧 —— 跨平台极速启动器 技术方案

| 项目   | 内容                                                |
| ---- | ------------------------------------------------- |
| 作者   | jiangnan                                          |
| 文档版本 | v0.1 草案（立项设计稿，2026-12-21 加现状注记）                       |
| 日期   | 2026-12-03                                        |
| 目标平台 | macOS 13+ / Windows 10 1809+ & 11，x86_64 + arm64 |
| 技术栈  | Rust + GPUI（UI 壳），插件侧原生 sidecar                     |
| 当前阶段 | 已发布 `v1.3.15`（原地自更新 / macOS 27 毛玻璃 / 搜索位置优先级 / 独立插件窗口缩放）；现状见 `README.md` 与 `docs/进度与问题.md` |

---

> **现状注记（2026-12-21）**：本文是立项时的设计草案，保留作决策记录；实现已在多处演进，与下文早期设想不同：
>
> - **索引**：实际自建全盘 slab 索引（字符串池 + 定长记录表）+ 前缀/子串双查询路径，带 FSEvents / USN Journal 增量监听与关闭期间重放，**没有**委托 Spotlight / Everything；索引格式当前为 `FLNTSLB6`，排序含标准安装位置优先与缓存/挂载卷降权。
> - **插件**：落地为原生 sidecar（JSON-RPC over stdio，4 字节大端长度前缀），内置文件搜索也走同一接口；WASM 沙箱与 L1 声明式插件尚未实现。
> - **UI**：GPUI 0.3.0 + gpui-kit 1.1.0（组件优先，主题单向桥接），三档玻璃（纯色 / 毛玻璃 / 液态玻璃）；macOS 27 系统模糊已由 GPUI 0.3.0 修复。
> - **已落地能力**：文件/应用搜索、插件管理/分发（registry + sha256）、插件窗口、Plan/Undo 高危操作框架（已接入 `fs.trash` 与 `app.uninstall`）、剪贴板插件、检查更新与原地自更新。
> - 当前功能、用法、构建与发布以 `README.md`、`CHANGELOG.md`、`docs/进度与问题.md` 为准。

---

## 0. 一页纸摘要

**做什么**：一个常驻后台、热键唤起、输入即得的桌面启动器（Spotlight / Alfred / Raycast 类），macOS 与 Windows 双端原生，**内核极轻，能力靠插件扩展**。

**关键判断**：这个产品真正的护城河不是 UI 框架，而是 **插件能力模型**。因为你明确要的卸载软件、调进程优先级、清垃圾、清内存，都是**高危系统操作**。所以本方案的核心不是"选个 UI 框架"，而是设计一套 **"插件永远不直接拥有系统权限，所有特权操作都由宿主代为执行"** 的架构。UI 框架（GPUI）只是这台机器最外面的一层皮，选错了可以换，架构选错了要重写。

**四条核心决策**：

1. **UI 壳 = GPUI**；但 90% 的逻辑放在与 UI 无关的 <code>flint-core</code> crate 里，UI 只负责画。换框架的成本被压到最低。
2. **插件分四层**：声明式插件（零代码）→ WASM 沙箱插件 → 原生 sidecar 插件 → 内置插件。语言自由，权限统一收口。
3. **所有破坏性操作走同一套引擎**：Plan → Preview → Apply → Undo。插件不能自己写"删文件"的代码，只能调用宿主的 <code>fs.trash()</code>。
4. **诚实优先**：不做"一键释放 8GB 内存"这种伪科学。内存工具的价值在于**找出内存黑洞**，不是骗用户按按钮。

---

## 1. 项目命名

### 1.1 主推：**Flint · 燧**

> 燧人氏取火，一划即燃。

一个启动器要干的事，就是"摩擦出第一颗火星"——在你想要什么之前，结果已经在屏幕上。名字和产品行为同构，这种一致性对长期品牌最重要。

**为什么是 Flint：**

| 维度    | 评价                                            |
| ----- | --------------------------------------------- |
| 可读性   | 单音节，英文母语者和中文用户都不会读错                           |
| 可输入性  | 5 个字母，命令行命名空间短（<code>flint plugin add</code>） |
| 可搜索性  | 搜索"flint launcher"没有强竞品占位                     |
| 视觉    | 打火石 / 火花 / 燧石，logo 有天然符号，容易做出有记忆点的小图标         |
| 无中文违和 | 中文名"燧"，单字，冷僻但有文化重量，比生硬音译好                     |

**品牌体系（建议一次性定死，后面所有文档统一）：**

| 层     | 名称                      | 说明                  |
| ----- | ----------------------- | ------------------- |
| 主程序   | **Flint** / 燧           | 启动器本体               |
| 插件    | **Spark** / 火种          | 一个插件就是一个 Spark      |
| 插件市场  | **Sparkstore** / 燧石集    | 官方 + 社区插件索引         |
| 内核库   | <code>flint-core</code> | Rust crate，与 UI 无关  |
| 插件协议  | **Spark Protocol**      | JSON-RPC over stdio |
| 安装包后缀 | <code>.spark</code>     | zip 容器 + 签名         |

### 1.2 备选（如果 Flint 商标/域名撞车）

| 名称         | 中文 | 优点                                  | 缺点                   |
| ---------- | -- | ----------------------------------- | -------------------- |
| **Nanmu**  | 楠木 | 取自你的名字"楠"，根深、生长、成林——插件生态的隐喻；品牌有个人故事 | 英文读音对老外略拗口           |
| **Summon** | 唤  | 直接描述启动器本质：召唤一切                      | 较长，命令行不好打            |
| **Sift**   | 筛  | 短、硬、强调搜索过滤                          | 语义偏"筛选"不偏"启动"        |
| **Ember**  | 余烬 | 温度感强，火系意象                           | 与 Ember.js 重名，搜索污染严重 |

### 1.3 命名落地清单（越早做越便宜）

- [ ] 占位：GitHub org / crates.io <code>flint-core</code> / npm / 域名
- [ ] 商标初查（中国商标网 + USPTO 粗筛）
- [ ] 应用的 Bundle ID：<code>dev.jiangnan.flint</code>（macOS） / <code>Flint.Launcher</code>（Windows）
- [ ] 文件关联与协议：<code>flint://</code>

> 现在改名成本 ≈ 0，等插件生态起来后改名 ≈ 重启项目。**建议两周内定下来。**

---

## 2. 需求定义

### 2.1 原始需求（你的原话拆解）

| #  | 需求                               | 我的解读                                                      |
| -- | -------------------------------- | --------------------------------------------------------- |
| R1 | 类似 Spotlight / Alfred 的**极速**启动器 | "极速"是**感知延迟**，不是吞吐。指标：热键按下到首帧可见 < 80ms，按键到结果刷新 < 16ms（一帧） |
| R2 | 支持 Windows 和 macOS               | 双端都要**原生体验**，不是"能跑"。Windows 的优先级不低于 macOS                 |
| R3 | 以**插件化**方式扩展                     | 插件不是外挂功能，是**产品本体**。内核要小，能力要全在插件里                          |
| R4 | 用 viva 或 gpui                    | 见第 3 节，结论 GPUI                                            |

### 2.2 扩展需求（这轮新增，也是难度所在）

你提到要做的插件能力：**卸载软件、调整进程 CPU 优先级、清理垃圾、清理内存**。这些共同特征是——**它们都需要系统特权，且都可能造成不可逆损害**。

我把它归纳成一条设计红线：

> **插件永远不直接拥有系统权限。插件只能"申请"操作，宿主"执行"操作。**

这条红线决定了后面所有的架构。理由：一旦允许插件直接调 <code>std::process::Command</code> 或直接 delete 文件，你就等于给每个插件发了 root，一个恶意插件就能毁掉用户的机器，而你没有任何拦截点。安全审计、二次确认、撤销、日志——全部失效。

### 2.3 完整能力清单（插件要能做的事）

**A. 查找与启动**

- 应用 / 文件 / 文件夹 / 书签 / 快捷链接
- 计算器、单位换算、汇率、日期计算
- 剪贴板历史（纯文本、富文本、图片、文件）
- 命令片段（snippet）、文本展开
- 窗口切换（按标题 / 按应用）

**B. 系统工具（你点名要的）**

- 软件卸载 + 残留清理
- 进程管理：查看、结束、**设置 CPU 优先级**、挂起、IO 优先级
- 垃圾清理：临时文件、缓存、日志、旧内核、包管理器缓存
- 内存管理：进程内存排行、释放工作集、识别泄漏
- 启动项管理（Windows 注册表 Run / 计划任务 / 服务；macOS LaunchAgents / 登录项）
- 大文件查找、重复文件（哈希）、磁盘空间可视化
- 网络：端口占用、连接查看、DNS 切换
- 开发者工具：git 仓库速查、环境变量、端口转发

**C. 体验**

- 自定义主题、模糊搜索排序（frecency）、快捷键自定义
- 插件自己的设置页、插件内的多级页面（列表 → 详情 → 表单）

### 2.4 非目标（明确不做，避免范围失控）

- ❌ 移动端 / 平板
- ❌ Web 版（不做浏览器内的启动器）
- ❌ 杀毒 / 防火墙类安全软件（法律与责任风险，只做"发现"，不做"拦截")
- ❌ 云端同步账号体系（v1 不做，本地优先）

---

## 3. 技术选型：为什么是 GPUI

### 3.1 结论

**UI 框架用 GPUI。**

### 3.2 对比

| 维度             | Viva（Go）                                      | GPUI（Rust）                                                  |
| -------------- | --------------------------------------------- | ----------------------------------------------------------- |
| macOS 后端       | ✅ 参考平台，打磨最深（Cocoa/Metal、中文 IME、Accessibility） | ✅ AppKit + Metal + CoreText                                 |
| **Windows 后端** | ⚠️ README 自述 "Experimental Windows shell"     | ✅ Win32 + D3D11 + DirectWrite，**Zed 正式版已上线 Windows**        |
| Linux          | ⚠️ Experimental（XCB/Vulkan）                   | ✅ Wayland / X11（wgpu）                                       |
| 同类产品验证         | 无                                             | **有**：photoncast（macOS 启动器）、zlaunch（Linux 启动器）、look（三平台启动器） |
| 全局热键           | ❌ 系统集成 API 里没有全局快捷键                           | ⚠️ 也需自己做，但生态里有成熟 crate                                      |
| 插件 ABI         | 无任何插件机制，从零设计                                  | Rust 生态天然支持 WASM（wasmtime）+ 子进程                             |
| 语言风险           | Go 的 GC 停顿对 60fps UI 是隐患（虽然可调）                | 无 GC，确定性延迟                                                  |
| 成熟度            | v0.6.9，pre-1.0，小版本 API 会变                     | pre-1.0，版本间有 breaking change                                |

### 3.3 GPUI 适配启动器的三个硬理由

1. **这个 UI 结构就是 Zed 的 Command Palette。** 无边框浮层、输入即过滤、下方长列表虚拟滚动、键盘全程导航——GPUI 是被这个场景反复打磨出来的，不是通用框架硬凑。
2. **Windows 后端有生产验证。** Zed 自己跑在 Windows 上，这是最硬的证据。Viva 的 Windows 后端还在 experimental，而你恰恰不能在这里妥协。
3. **性能模型匹配。** hybrid immediate/retained + GPU 加速 + 事件驱动重绘，跟"常驻后台、按需唤出、绝不空转"的启动器需求是同一套价值观。

### 3.4 必须提前知道的风险

| 风险                          | 影响              | 缓解                                                                               |
| --------------------------- | --------------- | -------------------------------------------------------------------------------- |
| GPUI pre-1.0，API 会 breaking | 升级痛苦            | 锁版本 + 把 UI 层写薄（渲染层 < 8000 行），核心逻辑在 <code>flint-core</code>                       |
| 文档少、示例少                     | 学习成本            | 以 Zed 源码为唯一权威文档；参考三个开源启动器的实现                                                     |
| 中文输入法候选框定位                  | 致命（用户第一件事就是打中文） | Spike 阶段第一优先验证：macOS 与 Windows 各测一遍                                              |
| 生态组件少（无现成表格/树/右键菜单）         | 开发量增加           | 启动器 UI 简单，自己写控件成本可控；复杂表单走"插件返回 schema、宿主渲染"                                      |
| 许可                          | 法务              | 依赖 crates.io 的 <code>gpui</code>（Apache-2.0），**严禁从 Zed 仓库拷贝源码**（Zed 主体是 GPL-3.0） |

### 3.5 Plan B（框架万一卡住）

因为核心逻辑与 UI 解耦，Plan B 成本可控：

- **B1**：Tauri 2 + Rust 内核（Web 前端画 UI，内核完全复用）
- **B2**：egui / iced（纯 Rust，跨平台成熟）
- **B3**：macOS 用 GPUI、Windows 用 WinUI（分平台外壳，共享 core）

> 这也是为什么第 4 节的架构把 UI 层压得那么薄。

---

## 4. 总体架构

### 4.1 核心原则

> **UI 只负责"画"，内核只负责"算"，插件只负责"说"。**

### 4.2 进程模型

```text
┌──────────────────────────────────────────────────────────┐
│  Flint 主进程（常驻，托盘/菜单栏图标）                      │
│                                                          │
│  ┌────────────┐   ┌──────────────┐   ┌────────────────┐  │
│  │ flint-ui   │   │ flint-core   │   │ flint-host     │  │
│  │ (GPUI)     │◄─►│ 索引/搜索/排序│◄─►│ 能力网关+权限  │  │
│  │ 窗口/渲染   │   │ 状态机/配置   │   │ 审计/执行引擎  │  │
│  └────────────┘   └──────────────┘   └───────┬────────┘  │
│         ▲                                    │            │
└─────────┼────────────────────────────────────┼────────────┘
          │ IPC (长度前缀 JSON-RPC)             │
   ┌──────┴───────┐  ┌───────────────┐  ┌──────▼─────────┐
   │ Spark 进程 1 │  │ Spark 进程 2  │  │ 内置插件（同进程）│
   │ (WASM 实例)  │  │ (原生 sidecar)│  │ 应用/文件/剪贴板 │
   └──────────────┘  └───────────────┘  └────────────────┘
```

**为什么不做 daemon + UI 两进程？** 启动器要求"按下即出"，IPC 往返多一次就多一份抖动。常驻单进程 + 插件天然独立进程，已经兼顾了隔离与延迟。但 crate 边界严格，将来要拆 daemon 只需换一层传输。

### 4.3 分层与 crate 划分

```text
flint/
├── crates/
│   ├── flint-core/       # 纯逻辑：索引、搜索、frecency、配置、事件总线。零 UI 依赖，可单测
│   ├── flint-platform/   # 平台适配 trait：热键、窗口、进程、服务、注册表
│   │   ├── flint-macos/  #   Cocoa / FSEvents / launchd / NSWorkspace
│   │   └── flint-windows/#   Win32 / USN Journal / Registry / WMI
│   ├── flint-host/       # 插件宿主：加载、能力网关、权限、审计、Plan 引擎
│   ├── flint-protocol/   # Spark Protocol 数据结构（serde），宿主与插件共用
│   ├── flint-ui/         # GPUI 视图层，越薄越好
│   └── flint-sdk-rust/   # 给插件作者用的 Rust SDK
├── plugins/              # 内置插件（第一方）
├── examples/
└── docs/
```

### 4.4 关键不变量

1. <code>flint-core</code> 不认识 GPUI，也不认识 Windows API。它只依赖 <code>flint-platform</code> 的 trait。
2. <code>flint-host</code> 是**唯一**能执行特权操作的模块。UI 不能，插件更不能。
3. 插件与宿主之间只有一种交互形态：**请求 → 响应** 或 **宿主推送事件**。没有共享内存，没有函数调用。

---

## 5. 插件系统

### 5.1 设计原则

| 原则         | 含义                                                  |
| ---------- | --------------------------------------------------- |
| **能力收口**   | 插件不能直接触碰 OS，只能调用宿主暴露的 capability                    |
| **UI 即数据** | 插件返回结构化的 Item / Form / Detail 描述，宿主负责渲染。插件与 UI 框架解耦 |
| **分层信任**   | 零代码 < WASM < 原生，权限与信任等级递增                           |
| **默认最小**   | 不声明就没有权限；声明的权限安装时明示                                 |
| **可撤销**    | 所有破坏性操作必须能回滚或至少留证据                                  |
| **可审计**    | 每次特权调用写日志，用户可查                                      |

### 5.2 四类插件

| 层                 | 形态                 | 语言                             | 能做什么                   | 适合            |
| ----------------- | ------------------ | ------------------------------ | ---------------------- | ------------- |
| **L1 声明式**        | JSON/TOML 清单       | 无代码                            | 快捷链接、书签、文本片段、固定命令      | 90% 的轻量需求，零风险 |
| **L2 WASM**       | <code>.wasm</code> | Rust / Go / C / AssemblyScript | 完整逻辑、自定义搜索算法、计算        | 主力形态，安全且跨语言   |
| **L3 原生 sidecar** | 独立进程               | 任意                             | 长任务、需要本地库、需要高权限（仍须经宿主） | 系统工具类         |
| **L4 内置**         | 编译进主程序             | Rust                           | 全部                     | 树哥自己维护的核心功能   |

**为什么 L2 用 WASM 而不是 JS 引擎？** 不引入 V8（省 30MB 体积和启动开销），WASM 天然沙箱，内存和指令可计量，能设 CPU/内存上限。代价是插件作者要写 Rust/Go，但**真正需要写代码的插件是少数**，L1 能覆盖大量场景。

### 5.3 插件清单（manifest）

```json
{
  "schema": "spark/1",
  "id": "dev.jiangnan.uninstaller",
  "name": "卸载大师",
  "version": "1.2.0",
  "author": "姜楠",
  "description": "深度卸载应用并清理残留",
  "platforms": ["macos", "windows"],
  "entry": { "kind": "sidecar", "bin": "bin/uninstaller" },
  "capabilities": [
    "app.list", "app.uninstall",
    "fs.read", "fs.trash", "fs.scan",
    "registry.read", "shell.exec.confirmed",
    "ui.detail", "ui.form", "storage.kv"
  ],
  "permissions": {
    "shell.exec.confirmed": {
      "reason": "调用应用自带的卸载程序",
      "allowlist": ["*\\Uninstall*.exe", "*\\uninstall*.app/Contents/MacOS/*"]
    }
  },
  "activation": { "mode": "keyword", "keyword": "un" }
}
```

### 5.4 Capability API（能力清单）

这是整套架构的心脏。每一条都是宿主实现的函数，插件只能调用它，不能绕过它。

| 分组     | Capability                                                                                   | 说明                                           | 风险级    | Win | Mac |
| ------ | -------------------------------------------------------------------------------------------- | -------------------------------------------- | ------ | --- | --- |
| **进程** | <code>process.list</code>                                                                    | 枚举进程（PID、CPU、内存、路径、签名）                       | 低      | ✅   | ✅   |
|        | <code>process.kill</code>                                                                    | 结束进程（含强杀）                                    | 中      | ✅   | ✅   |
|        | <code>process.setPriority</code>                                                             | **设置 CPU 优先级**（Idle/Below/Normal/Above/High） | 中      | ✅   | ✅   |
|        | <code>process.setEcoQos</code>                                                               | 能效模式（Win11 EcoQoS / macOS QoS）               | 中      | ✅   | ✅   |
|        | <code>process.suspend</code>                                                                 | 挂起 / 恢复                                      | 中      | ✅   | ✅   |
|        | <code>process.ioPriority</code>                                                              | IO 优先级                                       | 中      | ✅   | ⚠️  |
| **应用** | <code>app.list</code>                                                                        | 已安装应用（含包大小、版本、安装路径）                          | 低      | ✅   | ✅   |
|        | <code>app.launch</code>                                                                      | 启动 / 激活窗口                                    | 低      | ✅   | ✅   |
|        | <code>app.uninstall</code>                                                                   | **触发卸载流程**（走官方卸载器）                           | **高**  | ✅   | ✅   |
|        | <code>app.leftovers</code>                                                                   | 扫描残留（配置、缓存、服务、注册表）                           | 中      | ✅   | ✅   |
| **文件** | <code>fs.read</code> / <code>fs.list</code>                                                  | 只读访问（受根目录白名单约束）                              | 低      | ✅   | ✅   |
|        | <code>fs.scan</code>                                                                         | 遍历统计（大小、类型、时间）                               | 低      | ✅   | ✅   |
|        | <code>fs.trash</code>                                                                        | **移入回收站/隔离区**（不是直接删除）                        | **高**  | ✅   | ✅   |
|        | <code>fs.quarantine</code>                                                                   | 移入 Flint 隔离区（可恢复，保留 N 天）                     | 中      | ✅   | ✅   |
|        | <code>fs.hash</code>                                                                         | 计算哈希（重复文件检测）                                 | 低      | ✅   | ✅   |
| **系统** | <code>registry.read</code> / <code>registry.write</code>                                     | 注册表（写=高危，自动备份 .reg）                          | **高**  | ✅   | —   |
|        | <code>plist.read</code> / <code>plist.write</code>                                           | macOS 属性列表                                   | **高**  | —   | ✅   |
|        | <code>service.list</code> / <code>service.control</code>                                     | 服务 / LaunchAgent / 计划任务                      | **高**  | ✅   | ✅   |
|        | <code>startup.list</code> / <code>startup.toggle</code>                                      | 开机启动项                                        | 中      | ✅   | ✅   |
|        | <code>shell.exec</code>                                                                      | 执行命令（**永远需要用户确认**）                           | **极高** | ✅   | ✅   |
|        | <code>shell.elevate</code>                                                                   | 提权执行（UAC / 授权）                               | **极高** | ✅   | ✅   |
| **环境** | <code>clipboard.read</code> / <code>clipboard.write</code> / <code>clipboard.watch</code>    | 剪贴板                                          | 中      | ✅   | ✅   |
|        | <code>window.enumerate</code> / <code>window.manage</code>                                   | 窗口枚举、移动、置顶                                   | 中      | ✅   | ✅   |
|        | <code>net.http</code>                                                                        | HTTP 请求（域名白名单）                               | 高      | ✅   | ✅   |
|        | <code>notify</code>                                                                          | 系统通知                                         | 低      | ✅   | ✅   |
|        | <code>storage.kv</code> / <code>storage.sqlite</code>                                        | 插件私有存储                                       | 低      | ✅   | ✅   |
| **UI** | <code>ui.list</code> / <code>ui.detail</code> / <code>ui.form</code> / <code>ui.toast</code> | 结构化 UI（宿主渲染）                                 | 低      | ✅   | ✅   |
|        | <code>ui.progress</code>                                                                     | 长任务进度                                        | 低      | ✅   | ✅   |

风险级定义：

- **低**：只读或纯展示，静默允许
- **中**：改动系统状态但可撤销/影响面小，安装时授权
- **高**：可能不可逆，**每次操作都要二次确认 + 记录审计**
- **极高**：任意代码执行，默认关闭，需用户逐次显式同意

### 5.5 权限模型

```text
安装时           → 展示"权力清单"（像 App Store 权限页），一次授权
首次调用某能力   → 若未授权则再次询问
高危能力         → 每次都问（可勾选"本次会话内不再询问"）
内置/签名插件    → 可预授权，但仍记审计日志
```

**审计日志**：每次高/极高风险调用记录 <code>时间 / 插件 id / 操作 / 参数 / 结果</code>，保留 30 天，UI 里可查、可导出。这是安全产品的信任基础。

**全局开关**：设置里一个"暂停所有插件"的开关（出问题时救命）。

### 5.6 通信协议（Spark Protocol）

- 传输：子进程 stdio，**4 字节大端长度前缀 + JSON 体**（避免 JSON 内嵌换行的问题）
- 模式：请求-响应 + 宿主主动推送（事件）
- 版本：manifest 里 <code>schema</code> 字段，宿主持久支持 N-1

```text
插件 → 宿主：{"id":1,"method":"cap.fs.trash","params":{"paths":["..."]}}
宿主 → 插件：{"id":1,"result":{"trashed":12,"saved_bytes":104857600}}
宿主 → 插件：{"event":"query.changed","text":"chr"}
```

WASM 插件走同一套消息，只是传输换成 in-memory buffer，API 完全相同——这样**插件作者可以在 WASM 和原生之间迁移而不改业务代码**。

### 5.7 打包、签名与分发

- 容器：<code>.spark</code> = zip（manifest + 资源 + 可选 wasm/bin）
- 签名：ed25519，公钥进信任链；未签名插件安装时红字警告
- 市场：官方索引校验签名 + 人工审核高危能力
- 本地开发：<code>flint plugin dev</code> 直接加载目录，热重载

### 5.8 插件 UI 能力（重要约束）

**插件不能绘制 UI。** 它只能返回描述：

```json
{
  "type": "list",
  "items": [
    { "title": "WeChat", "subtitle": "1.2 GB · 最后使用 3 个月前",
      "icon": {"kind":"app","id":"com.tencent.xinWeChat"},
      "actions": [{"id":"uninstall","title":"卸载"},{"id":"reveal","title":"查看残留"}] }
  ]
}
```

宿主用 GPUI 把它渲染成漂亮的列表。好处：

1. 视觉一致性由宿主保证，插件不会做出丑陋界面
2. 插件与 UI 框架解耦 —— **这是 Plan B 的保险**
3. 插件可以在 L1/L2/L3 之间自由迁移

需要复杂交互（多步向导、表格、树）时，扩展 schema 的组件类型（<code>detail</code> / <code>form</code> / <code>progress</code> / <code>table</code>），仍然由宿主渲染。

---

## 6. 高危能力的设计

这一节是整个项目最难、也最能体现专业度的地方。**做不好会毁用户数据，会被杀毒软件拉黑，会背法律风险。**

### 6.1 统一执行模型：Plan → Preview → Apply → Undo

任何破坏性操作，**都不允许一步到位**：

```text
1. PLAN     插件提交意图（我想删这些）
2. PREVIEW  宿主生成执行计划：将删除多少文件、释放多少空间、
            触碰哪些敏感路径（命中黑名单直接拒绝）
3. CONFIRM  UI 展示计划，用户勾选确认（可逐项取消）
4. APPLY    宿主执行（事务化、可中断、可回滚）
5. UNDO     写恢复清单，支持一键撤销（有限时间内）
```

**关键点：Plan 由插件生成，但校验、执行、回滚全部在宿主。** 插件只能"提议"，不能"动手"。

### 6.2 卸载引擎

**Windows**

- 数据源：注册表 <code>HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall</code>（含 WOW6432Node 视图）、<code>HKCU</code> 同名路径、MSI 产品表、Appx（Store 应用）
- 执行优先级：<code>QuietUninstallString</code> → <code>UninstallString</code> → <code>msiexec /x {GUID}</code> → <code>Remove-AppxPackage</code>
- 残留检测：安装路径、<code>%APPDATA%</code>/<code>%LOCALAPPDATA%</code>/<code>%PROGRAMDATA%</code> 下按厂商名与产品名匹配、服务、计划任务、注册表键、开始菜单快捷方式

**macOS**

- 数据源：<code>/Applications</code>、<code>/System/Applications</code>、<code>~/Applications</code>、Homebrew（<code>brew list --formula</code>）、<code>pkgutil --pkgs</code>
- 执行：优先应用自带卸载器，其次 Homebrew，最后删除 .app（**永远进废纸篓**）
- 残留检测：读 <code>Contents/Info.plist</code> 的 <code>CFBundleIdentifier</code>，在 <code>~/Library/{Application Support, Caches, Preferences, Logs, Saved Application State, Containers, LaunchAgents}</code>、<code>/Library/...</code> 下按 bundle id 与哈希匹配

**安全红线**

- 禁止对 <code>/System</code>、<code>/usr</code>、<code>/bin</code>、<code>C:\Windows</code> 下任何路径提出删除计划（宿主硬编码拒绝，不靠插件自律）
- 用户家目录下的"文档/桌面/图片"默认加入保护名单
- 卸载前自动导出该应用的注册表子树（Windows）/ 打 tar 快照（macOS）

### 6.3 垃圾清理引擎

**先定义什么叫"垃圾"**——这是与 CCleaner 类产品的最大区别：**每一条都必须说得出为什么可安全删除**。

| 类别     | Windows                                                             | macOS                                                    |
| ------ | ------------------------------------------------------------------- | -------------------------------------------------------- |
| 临时文件   | <code>%TEMP%</code>、<code>Windows\Temp</code>                       | <code>/tmp</code>、<code>$TMPDIR</code>                   |
| 系统更新残留 | <code>Windows.old</code>、<code>SoftwareDistribution\Download</code> | —                                                        |
| 组件存储   | DISM <code>/StartComponentCleanup</code>（WinSxS）                    | —                                                        |
| 浏览器缓存  | Chrome/Edge/Firefox 缓存目录                                            | 同左 + Safari                                              |
| 包管理器缓存 | npm / pnpm / pip / cargo / NuGet / Chocolatey                       | Homebrew / npm / pnpm / pip / cargo / CocoaPods          |
| 崩溃与日志  | <code>%LOCALAPPDATA%\CrashDumps</code>、事件日志                         | <code>~/Library/Logs</code>、<code>/Library/Logs</code>   |
| 开发缓存   | Visual Studio、JetBrains 索引                                          | Xcode DerivedData、iOS DeviceSupport、Simulator、Docker.raw |
| 休眠文件   | <code>hiberfil.sys</code>（关闭休眠）                                     | 本地时间机器快照（<code>tmutil listlocalsnapshots</code>）         |
| 旧下载    | 下载目录中 N 天未访问的大文件（**只提示不删**）                                         | 同左                                                       |

**实现要点**

- 每一项给出「路径 + 大小 + 最近访问时间 + 为什么安全」四要素
- 扫描与删除分离：扫描只读，删除必须走 Plan → Confirm
- 白名单：用户可标记"永不清理"
- 绝不清理正在被占用的文件（先检测句柄，失败就跳过并报告）

### 6.4 内存与进程管理（含"内存清理"的真相）

> **这一节我要说实话，因为它决定产品的口碑。**

**"一键释放内存"绝大多数是安慰剂。** 现代 OS 的内存管理里，空闲内存 = 浪费的内存；把缓存清掉反而让系统变慢（下次读文件要重新从磁盘加载）。市面上那些"释放了 8GB"的数字，基本是把 Standby/Cached 当"占用"来算的。

**Flint 应该做什么：**

| 功能            | 做法                                                                | 价值                 |
| ------------- | ----------------------------------------------------------------- | ------------------ |
| **内存排行**      | 按 Private Working Set 排序，显示"谁在吃内存"                                | ⭐⭐⭐⭐⭐ 真正有用         |
| **进程优先级调整**   | <code>SetPriorityClass</code> / <code>setpriority</code>          | ⭐⭐⭐⭐ 编译、渲染、游戏场景刚需  |
| **EcoQoS 降频** | Win11 <code>ProcessPowerThrottling</code>；macOS QoS               | ⭐⭐⭐⭐ 笔记本省电         |
| **结束闲置进程**    | 识别"启动后从未交互"的进程                                                    | ⭐⭐⭐⭐ 比清缓存实在        |
| **释放工作集**     | <code>EmptyWorkingSet</code>（Windows）；<code>purge</code>（macOS）   | ⭐⭐ 有效但短暂，标注清楚      |
| **识别内存泄漏**    | 采样某进程 RSS 随时间的斜率                                                  | ⭐⭐⭐⭐⭐ 开发者刚需        |
| ~~"清空待机内存"~~  | 技术上可行（需要 <code>SeProfileSingleProcessPrivilege</code>），**但对性能有害** | 默认关闭，放在"高级"里并写明副作用 |

**产品立场**：宁可少一个"看起来很爽"的按钮，也不做欺骗性指标。这一条会在用户口碑里换来长期收益。

### 6.5 安全护栏汇总

1. **路径黑名单**：系统目录、用户文档目录，硬编码拒绝
2. **执行前快照**：注册表导出 / 目录 tar / 恢复清单 JSON
3. **隔离区**：删除的文件先进 <code>~/.flint/quarantine</code>，保留 14 天，UI 里可恢复
4. **操作不可并行**：同一时刻只允许一个破坏性计划执行
5. **中断安全**：执行过程中断电/崩溃，重启后能识别未完成计划并提示
6. **审计日志**：全部留痕
7. **不做静默更新**：插件的危险能力变更必须重新授权

---

## 7. 启动器内核技术要点

### 7.1 全局热键

| 平台      | 方案                                      | 注意                                                                           |
| ------- | --------------------------------------- | ---------------------------------------------------------------------------- |
| Windows | <code>RegisterHotKey</code>（首选）         | 会被其他软件占用（冲突检测 + 引导用户改键）；若需"任意组合"则用 <code>WH_KEYBOARD_LL</code> 低级钩子（有杀软误报风险） |
| macOS   | Carbon <code>RegisterEventHotKey</code> | 无需辅助功能权限；若需监听全局按键才用 <code>CGEventTap</code>（需授权）                             |

Rust 生态可用 <code>global-hotkey</code> crate 起步，但建议自己包一层以支持冲突检测与动态重绑。

### 7.2 窗口行为（决定"极速"观感）

- 无边框 + 透明背景 + 圆角 + 阴影（Windows 用 DWM 的 Mica/Acrylic 可选）
- 置顶（<code>always on top</code>）、不在任务栏/Dock 显示
- **失焦即隐藏**（注意：弹出文件夹选择框时不能误判为失焦）
- 跟随鼠标所在显示器 / 或固定主屏（可配置）
- **预热**：常驻进程持有窗口句柄，唤出只做 show + focus，实测目标 < 80ms
- macOS 上需要 <code>NSApplicationActivationPolicy::Accessory</code>（无 Dock 图标）+ 正确的激活策略，否则输入框拿不到焦点（这是 Alfred 类产品最经典的坑）

### 7.3 输入法与焦点

- 中文 IME 候选框必须跟随输入框位置（GPUI 在 macOS 走 NSTextInputClient，Windows 走 IMM/TSF，要各测一遍）
- 首帧即聚焦输入框，无"点一下才能打字"
- 输入法组合态（composing）时不要触发搜索（等 commit），否则拼音输入会疯狂抖动
- 长按 Esc 清空 / 再按退出，符合肌肉记忆

### 7.4 索引与搜索

| 目标   | Windows                                | macOS                                             |
| ---- | -------------------------------------- | ------------------------------------------------- |
| 应用清单 | 开始菜单 <code>.lnk</code> + Appx + 注册表卸载项 | <code>/Applications</code> 等目录的 <code>.app</code> |
| 文件索引 | USN Journal 增量（需管理员）或 USN + 定向扫描       | FSEvents 监听 + <code>mdfind</code> 元数据查询           |
| 兜底   | 只索引常用目录（桌面/下载/文档/项目）                   | 同左                                                |

**策略：应用与常用目录用自建索引（毫秒级），全盘文件搜索委托系统（Spotlight / Everything 若存在）。** 不要自己啃全盘索引，那是无底洞。

搜索评分：<code>frecency</code>（频率 × 时间衰减）× 字段权重（名称 > 别名 > 路径）× 模糊匹配得分（subsequence + 边界加分）。

### 7.5 渲染性能

- 结果列表必须虚拟化（GPUI 的 <code>uniform_list</code> 这类等高列表组件）；1000 条结果只渲染可视区
- 图标异步加载 + LRU 缓存（<code>.icns</code> / <code>.ico</code> 解析有成本）
- 输入防抖 **不适用**——启动器要的是零延迟，靠"增量过滤 + 每帧最多一次重算"
- 目标：按键到列表更新 < 16ms

---

## 8. 工程与发布

### 8.1 构建矩阵

| 平台      | 架构                           | 产物                                    |
| ------- | ---------------------------- | ------------------------------------- |
| macOS   | arm64 + x86\_64（Universal 2） | <code>.app</code> + <code>.dmg</code> |
| Windows | x86\_64 + arm64              | <code>.exe</code>（NSIS 安装包）+ 便携版 zip  |

CI：GitHub Actions，macOS runner + windows runner 分别构建。

### 8.2 签名与公证（别省这笔钱）

| 平台      | 要求                                                                       | 费用           |
| ------- | ------------------------------------------------------------------------ | ------------ |
| macOS   | Apple Developer Program + 开发者 ID 签名 + 公证（notarization）+ hardened runtime | \$99/年       |
| Windows | **EV 代码签名证书**（否则 SmartScreen 天天拦你，清理类工具尤其敏感）                             | \$200\~400/年 |

> 清理 + 高权限 + 双击安装 = 杀毒软件的重点照顾对象。**没有签名，产品在用户第一次安装时就已经输了。**

### 8.3 崩溃与可观测

- 崩溃上报（自建或 Sentry），带堆栈符号化
- 性能打点：唤起延迟、首帧时间、索引耗时（本地统计，默认不上传）

---

## 9. 里程碑

| 阶段             | 周期  | 交付物                                      | 验收标准                            |
| -------------- | --- | ---------------------------------------- | ------------------------------- |
| **M0 Spike**   | 2 周 | GPUI 最小窗口：无边框、置顶、热键唤起、中文输入、1000 项虚拟列表    | Windows + macOS 双端跑通，唤起 < 150ms |
| **M1 内核 MVP**  | 6 周 | 应用启动 + 文件搜索 + 计算器 + 剪贴板 + 设置页            | 日常可用，替换掉 Alfred                 |
| **M2 插件系统 v1** | 6 周 | manifest + L1 声明式 + WASM 运行时 + 能力网关 + 审计 | 写出 3 个示例插件，含 1 个高危能力插件          |
| **M3 系统工具包**   | 8 周 | 卸载引擎 + 清理引擎 + 进程管理 + Plan/Undo 框架        | 在真实机器上完成 10 次卸载/清理，0 事故         |
| **M4 生态**      | 持续  | 插件市场、文档、SDK、社区                           | 10+ 第三方插件                       |

**建议：M0 不要写业务代码，只验证 5 个假设**（热键、焦点、IME、渲染延迟、双端打包）。

---

## 10. 风险登记册

| #  | 风险                                    | 概率 | 影响 | 对策                                             |
| -- | ------------------------------------- | -- | -- | ---------------------------------------------- |
| R1 | GPUI 在 Windows 某处卡住（IME / 焦点 / 高 DPI） | 中  | 高  | M0 优先验证；Plan B 备好                              |
| R2 | 杀毒软件误报（清理 + 提权）                       | 高  | 高  | EV 签名、开源核心、白名单申报、避免低级键盘钩子                      |
| R3 | 插件权限被滥用导致数据事故                         | 中  | 极高 | 能力收口 + Plan/Undo + 隔离区 + 审计                    |
| R4 | 破坏性操作引发法律纠纷                           | 低  | 极高 | 用户协议、操作前明示、可撤销、不做"自动清理"                        |
| R5 | GPUI breaking change 拖慢迭代             | 高  | 中  | 锁版本，UI 层写薄                                     |
| R6 | 范围蔓延（想做的太多）                           | 高  | 中  | 严守 M1\~M3，插件交给社区                               |
| R7 | 双端行为差异带来的维护成本                         | 高  | 中  | 平台差异全部收口在 <code>flint-platform</code> trait 后面 |

---

## 11. 参考

**同类产品（抄作业对象）**

- Alfred — Workflow 模型（脚本 + JSON 输出），插件生态最成熟的范本
- Raycast — 扩展的权限声明、进程隔离、组件化 API
- PowerToys Run — Windows 原生实现参考
- Wox / Flow Launcher — 开源，Windows 启动器实现细节

**GPUI 生态**

- photoncast — GPUI 写的 macOS 启动器，含**动态库插件 + 全局热键**实现
- zlaunch — GPUI 写的 Linux 启动器
- look — GPUI 写的三平台启动器（macOS / Windows / Linux）

**技术文档**

- gpui README 与 <code>gpui_platform</code>：跨平台后端选择
- Windows：<code>SetPriorityClass</code>、<code>EmptyWorkingSet</code>、USN Journal、DWM backdrop
- macOS：FSEvents、<code>NSWorkspace</code>、<code>launchctl</code>、<code>pkgutil</code>

---

## 附录 A：给插件作者的 SDK 形态（草案）

```rust
// 宿主提供、插件实现
#[spark::plugin]
impl Uninstaller {
    fn query(&self, ctx: &Ctx, text: &str) -> Vec<Item> {
        ctx.capabilities().app_list()       // 声明过的能力才有这个方法
           .filter(|a| a.name.contains(text))
           .map(|a| Item::new(a.name).subtitle(format!("{} · {}", a.size, a.version)))
           .collect()
    }

    fn action(&self, ctx: &Ctx, item: &Item, action: &str) -> Outcome {
        match action {
            "uninstall" => {
                let plan = ctx.app_uninstall_plan(&item.id)?;  // 只生成计划
                ctx.submit_plan(plan)                          // 交给宿主执行
            }
            _ => Outcome::noop(),
        }
    }
}
```

注意最后两行的味道：**插件永远只是"提案者"**。

---

## 附录 B：三句话总结

1. **名字**：Flint / 燧 —— 一划即燃。
2. **框架**：GPUI，但把 90% 的逻辑放进与 UI 无关的 core，随时可以换皮。
3. **插件**：能力由宿主代持，插件只能提案；所有破坏性操作必须 Preview + Undo。这样你才能既"能力强大"，又不至于哪天把用户的硬盘清空。

