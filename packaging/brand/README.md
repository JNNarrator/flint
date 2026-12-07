# 润恶臭shellexecworks--燧 · flint — 品牌与图标资产

Rust 桌面启动器「燧 / flint」的应用图标与标志资产。深色、浅色两套，均提供矢量源文件与可直接打包的图标文件。

## 1. 品牌语义

**燧**是取火之器，**燧石**即英文的 flint——两块石头相击，火星落下，火就起来了。
图标取的正是一击之后的**双火舌**：

- **主焰**高、向左侧收尖，带一点被风带动的倾斜，是"点燃"的动势；
- **副焰**矮、贴在右侧，与主焰共用同一底边——这是插件化的一层隐喻：一个内核，加一枚可拼装的模块；
- **配色**自下而上由深炽红过渡到熔岩橙、再到焰尖的暖黄，是火焰真实的温度梯度；
- 深色版带一圈暖光晕，像暗处的火；浅色版压深渐变、去掉光晕，像印在纸上的火。

一句话：**一点即燃，即刻启动。**

## 2. 色彩

| Token      | 色值                     | 用途        |
| ---------- | ---------------------- | --------- |
| Molten 熔岩橙 | `#FF8E20`              | 主色，火焰中段   |
| Ember 炽红   | `#F2500A`              | 渐变深端、强调   |
| Flame 焰尖黄  | `#FFD98A`              | 深色版高光     |
| Ink 炭黑     | `#16181D`              | 深色底、浅色版文字 |
| Paper 纸白   | `#F7F4EE`              | 浅色底       |
| Deep 深底    | `#08090C` \~ `#20252E` | 深色图标底渐变   |

深色图标底为 `#20252E → #08090C` 对角渐变 + 中心 `#FF6A00` 8%\~30% 的径向暖光。
浅色图标底为 `#FEFDFB → #E9E2D5`。

## 3. 文件清单

```
flint-brand/
├─ AppIcon/                      ← 直接打包用
│  ├─ flint-icon-dark.icns       macOS 深色（16–1024 全尺寸）
│  ├─ flint-icon-light.icns      macOS 浅色
│  ├─ flint-icon-dark.ico        Windows 深色（16/24/32/48/64/128/256）
│  ├─ flint-icon-light.ico       Windows 浅色
│  ├─ icon.icns / icon.ico       ← 深色版的副本，Tauri 默认文件名
├─ PNG/
│  ├─ Icon-Dark/  Icon-Light/    16 32 48 64 128 256 512 1024
│  ├─ Mark-Dark/  Mark-Light/    128 256 512 1024（透明背景）
│  └─ Logo/                      横向 + 堆叠组合标（深/浅）
├─ SVG/
│  ├─ flint-icon-dark.svg        应用图标（1024 画板，满版圆角方形）
│  ├─ flint-icon-light.svg
│  ├─ flint-mark-dark.svg        透明标志
│  ├─ flint-mark-light.svg
│  ├─ flint-logo-dark.svg        横向组合标（图形 + 燧 + flint）
│  ├─ flint-logo-light.svg
│  ├─ flint-logo-stacked-dark.svg
│  └─ flint-logo-stacked-light.svg
└─ Preview/flint-brand-sheet.png 一页看全（色板 / 尺寸梯度 / 用法对照）
```

## 4. 使用规则

- **谁用在哪**：深色版用于深色主题、黑色壁纸、深色 Dock；浅色版用于浅色主题、白色文档、浅色网页。中性灰背景两者皆可，优先深色版。
- **最小尺寸** 16 px；16/32 px 时火苗的两瓣会简化成一整块橙色剪影，属正常现象，不要为此另行改图。
- **安全留白**：标志四周留白不小于标志高度的 0.4 倍；组合标四周不小于"燧"字高度的 0.6 倍。
- **不要**：拉伸变形、旋转、加描边或投影、改渐变方向、把浅色版放到深色底上。
- 图标母版是满版圆角方形（圆角半径 ≈ 22%），macOS/Windows 会按各自规范呈现；若要做成严格直角方形，用 SVG 去掉外框圆角路径即可。

## 5. 集成

**Tauri（推荐）**

```bash
# 直接用 1024 母版生成全套图标（含 Windows .ico / macOS .icns / Linux png）
cargo tauri icon PNG/Icon-Dark/flint-icon-dark-1024.png
```

或把 `AppIcon/icon.icns`、`AppIcon/icon.ico` 以及 `PNG/Icon-Dark/flint-icon-dark-*.png` 放到 `src-tauri/icons/`，`tauri.conf.json` 中 `bundle.icon` 列出即可。
需要跟随系统主题切换的，把浅色一套另存命名（如 `icon-light.*`），按主题选择。

**其他平台**：macOS 用 `.icns`；Windows 用 `.ico`（已含 16–256）；Linux 桌面用 256/512 PNG 或 SVG；网页 favicon 用 SVG + 32 PNG。

## 6. 字体与再编辑

- 中文「燧」：PingFang SC Semibold（macOS 自带），跨平台请换 思源黑体 SemiBold。
- 英文「flint」：Helvetica Neue Medium，可换 Inter Medium，字距 +6（横向）/ +12（堆叠）。
- 组合标 SVG 中的文字是**可编辑文字对象**（非路径），换字体后需重新导出 PNG，否则与现有 PNG 不一致。

## 7. 重新生成

所有图形由脚本按几何参数渲染，改色、改比例都可复现：

- 火焰外轮廓：两条带曲率的三次贝塞尔中心线按宽度渐变偏移生成，底部以水平线切平；
- 图标底：超椭圆（n=5）路径，接近 macOS 连续圆角观感；
- 渐变坐标与光晕参数集中在生成脚本常量里，改一处即可全局生效。

> AI生成

