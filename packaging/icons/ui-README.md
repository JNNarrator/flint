# Flint · 内部图标（UI Icons）

配套「燧 · flint」应用图标的一套界面图标，深色 / 浅色各一套，统一 24×24 网格。
共 49 枚，覆盖启动器里会出现的功能入口、文件对象与常见文件格式。

## 1. 图纸规格

| 项 | 规格 |
| --- | --- |
| 画板 | 24×24，内容安全区 2–22 |
| 描边 | 1.6 px（24 画板下），圆头端点、圆角连接 |
| 网格 | 8 分格对齐：3 / 6 / 9 / 12 / 15 / 18 / 21 |
| 填充 | 仅在必要时使用：品牌色 10–12% 透明度的色块、实心状态点 |
| 矢量 | 全部为路径，无位图、无滤镜、无渐变；任意尺寸重渲染都清晰 |

图标只提供 `24 / 48 / 96` 三档 PNG（1x / 2x / 4x），SVG 是母版：要别的尺寸直接从 SVG 出，不要放大位图。

## 2. 颜色

| Token | 深色 | 浅色 | 用途 |
| --- | --- | --- | --- |
| ink | `#E8E8ED` | `#1C1C1E` | 主线，等于界面 `item_text` |
| mute | `#8E8E94` | `#6E6E73` | 次要笔画、分隔线、表头底纹 |
| accent | `#FF8E20` | `#D9490A` | 品牌橙，只点一个关键元素 |
| tint | 12% accent | 10% accent | 文件夹、安装包等面性底 |
| ok | `#57B98C` | `#2F7D5C` | 成功 |
| warn | `#F0A93A` | `#B9761B` | 警告 |
| err | `#E4695A` | `#B03A28` | 错误 |

> 深色 accent 取品牌 Molten `#FF8E20`，浅色取更深一档以免在纸白上发飘。
> 现有 `theme.rs` 里 `accent` 是 `#E8743B` / `#C2410C`，偏灰一档；若要图标签名与品牌一致，可把这两个值改成上表的值，改完不需要动图标。

语义色只出现在 `check / warning / error` 三枚，其余图标保持"墨色 + 一点橙"，避免整屏花掉。

## 3. 图例

| 名称 | 中文 | 用途 / 覆盖范围 |
| --- | --- | --- |
| `search` | 搜索 | 搜索框、结果列表前缀、关键词作用域 |
| `settings` | 设置 | 设置页、设置入口 |
| `plugin` | 插件 | 插件管理页、侧车插件条目 |
| `window` | 窗口 | 窗口条、窗口切换器 |
| `terminal` | 终端 | 命令行结果、执行输出 |
| `clipboard` | 剪贴板 | 剪贴板历史、粘贴动作 |
| `history` | 最近 | 最近打开、历史记录 |
| `keyboard` | 快捷键 | 热键设置、按键提示 |
| `sun` | 浅色主题 | 主题切换（浅色） |
| `moon` | 深色主题 | 主题切换（深色） |
| `layers` | 玻璃效果 | 毛玻璃 / 液态玻璃档位 |
| `power` | 开机启动 | 开机自启开关 |
| `shield` | 权限 | 插件能力、授权与审计 |
| `trash` | 回收站 | 隔离区、删除动作 |
| `undo` | 撤销 | 撤销记录、恢复操作 |
| `copy` | 复制 | 复制路径 / 复制内容 |
| `reveal` | 在访达中显示 | 定位文件、打开所在目录 |
| `external` | 外部打开 | 用默认程序 / 浏览器打开 |
| `star` | 收藏 | 置顶、常用项 |
| `check` | 成功 | 状态：已启用 / 成功 |
| `warning` | 警告 | 状态：需要注意 / 部分失败 |
| `error` | 错误 | 状态：失败 / 崩溃 |
| `info` | 提示 | 说明、帮助文案前缀 |
| `add` | 新增 | 安装插件、添加项目 |
| `remove` | 移除 | 移除插件、清除项 |
| `refresh` | 重载 | 重启插件、重建索引 |
| `more` | 更多 | 更多操作、上下文菜单 |
| `folder` | 文件夹 | 目录结果、路径面包屑 |
| `folder-open` | 打开的文件夹 | 当前目录、展开状态 |
| `app` | 应用程序 | App 包、可启动应用 |
| `executable` | 可执行程序 | ELF / .exe / 二进制、运行命令 |
| `alias` | 快捷方式 | 替身 / 符号链接 / .lnk |
| `disk` | 磁盘 | 卷、挂载点、磁盘结果 |
| `package` | 安装包 | dmg / pkg / msi / 安装镜像 |
| `file` | 通用文件 | 未识别格式的兜底图标 |
| `doc` | 文档 | doc / docx / rtf / pages |
| `txt` | 文本 | txt / md / log / 纯文本 |
| `pdf` | PDF | pdf |
| `sheet` | 表格 | xls / xlsx / numbers / csv / tsv |
| `slides` | 演示文稿 | ppt / pptx / key |
| `image` | 图片 | png / jpg / gif / webp / svg |
| `video` | 视频 | mp4 / mov / mkv / avi |
| `audio` | 音频 | mp3 / wav / flac / m4a |
| `archive` | 压缩包 | zip / rar / 7z / tar / gz |
| `code` | 源码 | rs / ts / js / py / go / java 等 |
| `config` | 配置 | json / toml / yaml / ini / xml |
| `font` | 字体 | ttf / otf / woff / woff2 |
| `link` | 链接 | 网页书签、url / webloc |
| `db` | 数据库 | sqlite / db / sql |

## 4. 与代码的对应

`Icon::Symbol { name }` 直接传文件名（不含扩展名）：

| 代码里现在的名字 | 用本套的 |
| --- | --- |
| `settings` | `settings` |
| `puzzlepiece` | `plugin` |
| `braces` | `config` |

按明暗主题取 `PNG/{dark,light}/{name}-48.png`（24 pt @2x）即可；16 pt 位置用 48 px 缩，或直接用 24 px 版本。

## 5. 文件结构

```
flint-ui-icons/
├─ SVG/dark/  SVG/light/         49 枚，24×24 矢量母版
├─ PNG/dark/  PNG/light/         name-24 / -48 / -96.png
├─ Preview/flint-ui-icons-dark.png
├─ Preview/flint-ui-icons-light.png
└─ README.md
```

## 6. 放进项目

```bash
# 拷进仓库，供 packaging 或 build 时嵌入
cp -R flint-ui-icons/PNG/dark  /Users/jiangnan/Documents/workspace/Flint/packaging/icons/ui-dark
cp -R flint-ui-icons/PNG/light /Users/jiangnan/Documents/workspace/Flint/packaging/icons/ui-light
```

若想像 `brand.rs` 那样编译期内嵌，把 48 px 的 PNG 用 `include_bytes!` 引进去即可（当前 `Flint` 是 `Artwork::Dark / Light` 两套，正好对应）。

## 7. 设计约束（后续加图标时照这个来）

- **一个图标只干一件事**：不叠两个物件去凑语义（"访达中显示"是文件夹 + 箭头，已经是上限）。
- **橙只点一处**：每枚最多一处 accent，通常是"这个图标最想让你看见的那个动作或状态"。
- **端点统一圆头**：和界面圆角、玻璃质感一致；不要混入直角风格。
- **不加文字**：不在图标里写字（包括 PDF 三个字母），文字交给副标题。
- **不缩放不描边**：需要更大就重出，不要 `stroke-width` 跟着放大。

## 8. 重新生成

`SVG` 由脚本按统一网格与参数生成（齿轮、五角星为参数化路径，避免手抖）。
改颜色只需替换上表的 token；改线宽改一处 `stroke-width`。

> AI生成
