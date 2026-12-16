# 插件索引

这是「燧」的插件索引。**这里不放插件代码，只放指针。**

一个插件 = 一个 TOML 文件，放在 `plugins/` 下，文件名就是它的 id。

## 提交一个插件

1. 按 [分发规范](../docs/插件分发规范.md) 打包并发布到你自己仓库的 GitHub Release。
2. 复制 [模板](plugins/TEMPLATE.toml)，填好字段。
3. 提交 PR。合并后 CI 会重新生成 `index.json`，用户输入插件名即可安装。

## 插件仓库约定

每个插件一个独立仓库（jsonfmt 的实例：
[JNNarrator/flint-plugin-jsonfmt](https://github.com/JNNarrator/flint-plugin-jsonfmt)），
宿主仓库只当宿主和索引。仓库内保持统一结构，降低第三方接入成本：

- `README.md` 三段式：安装（`flint plugin install <id>`）、开发（指向
  `docs/插件开发.md`，只依赖 Spark Protocol 不链接宿主代码）、发布（打 tag →
  上传 `.flintplugin` → 回宿主仓库登记条目）
- `plugin.toml` 清单：id 全局唯一，capabilities 少报比多报危险。
  新增字段：`standalone`（是否在任务栏/程序坞单独占一项）、`icon`（插件图标路径）。
- release 产物：`<id>-<版本>-<平台>.flintplugin`，随 `SHA256SUMS` 一起上传

## 为什么只存指针

- **只有一种更新方式。** 插件在谁的仓库，更新就在谁的仓库；索引永远只是指向。
- **审核针对具体提交。** 条目里钉的是 commit 和每个平台的 sha256，作者 force-push 也换不掉已经审核过的代码。
- **许可清晰。** 别人的代码不进这个仓库，MIT 不会被别家的代码稀释。

## 字段速查

| 字段 | 说明 |
| --- | --- |
| `schema` | 固定 `flint-plugin/1` |
| `id` | 反向域名，必须和插件清单里的一致 |
| `name` / `summary` | 名字，和一句话说明它做什么 |
| `repo` | GitHub 仓库地址（release 必须在它下面） |
| `version` | 版本号，和 release tag 对应（`v` 加上它） |
| `commit` | **被审核的那个提交**，至少 7 位 |
| `protocol` | 固定 `1`，宿主协议版本 |
| `license` / `maintainer` | 许可证、维护者 |
| `capabilities` | 插件会申请的能力，安装前展示给用户 |
| `standalone` | 可选。`true` 表示这个插件窗口要独立的程序坞 / 任务栏条目，省略即 `false` |
| `[[assets]]` | 每个平台一条：`platform` / `file` / `sha256` |

平台名格式：`macos-aarch64`、`macos-x86_64`、`windows-x86_64`。

## 审核时看什么

- 声明的能力是否和代码实际用法一致——**声明少了比声明多了危险**。
- `sha256` 是否等于 release 里那个文件。
- 有没有混淆过的二进制、有没有联网行为没声明成 `net.http`。

