<div align="center">

<img src="src-tauri/icons/brand/flashdir-mark.svg" alt="FlashDir" width="88" height="88" />

# FlashDir

**看得见变化的 Windows 磁盘可观测平台**

扫描 · 归因 · 追踪 —— 把「磁盘又满了」变成一条可以回查的时间线。

[![Version](https://img.shields.io/badge/version-3.5.6-d3fb58.svg)](src-tauri/Cargo.toml)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-1f6feb.svg)](#快速开始)
[![Rust](https://img.shields.io/badge/rust-2021%2B-orange.svg)](https://www.rust-lang.org)
[![Tauri](https://img.shields.io/badge/tauri-2.0-blue.svg)](https://tauri.app)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

[下载最新版](https://github.com/BlkSword/FlashDir/releases/latest) · [使用方式](#工作方式) · [更新日志](RELEASE_NOTES.md) · [MCP 设计](docs/mcp-design.md)

</div>

![FlashDir 文件视图（深色）](docs/design/shots/after/01-files-dark.png)

<p align="center"><sub>界面截图使用合成示例数据，不含任何真实主机信息。</sub></p>

---

## 为什么是 FlashDir

磁盘分析工具大多只回答一个问题：**现在谁最大**。但真实使用中的困惑往往不是这个——
而是「上周还够用的盘，这周怎么满了」。尺寸快照只能告诉你结果，回答不了过程。

FlashDir 在扫描之外多做了一层：**给目录留历史**。每次扫描落一份目录级快照，
于是你可以把两个时间点放在一起对比，看到每个目录在这段时间里净增/净减了多少，
再顺着实时变更流水追到具体文件。

| 你真正想问的 | FlashDir 的回答 |
|---|---|
| 空间被什么占用了？ | NTFS `$MFT` 直读，百万级文件秒级出结果 |
| 这段时间里哪些目录变大了？ | 7 / 30 / 90 天目录级历史对比，按净变化排序，可逐层下钻 |
| 刚刚发生了什么？ | USN 增量监听，把新增 / 删除 / 修改 / 移动落到具体文件 |
| 某个文件到底在哪？ | 跨盘全局索引，毫秒级检索，支持条件组合 |
| 哪些是可以安全清理的？ | 重复文件检测 + 18 类开发者缓存识别，只统计、不替你做决定 |
| 能不能让 AI 帮我看？ | 内置 MCP 服务，13 个只读工具直接连到本机磁盘 |

## 核心能力

| 能力 | 说明 |
|---|---|
| **MFT 直读扫描** | 直接解析 NTFS `$MFT`，绕过目录遍历；百万级条目秒级完成，非管理员自动回退目录遍历 |
| **目录级历史与增长归因** | 每次扫描留存目录快照，按时间轴对比；榜单支持「仅顶层 / 全部层级」，同名目录补父路径区分 |
| **实时变更监听** | USN 增量驱动，按增 / 删 / 改 / 移分类成流水；索引增量失效时自动重建，不会静默陈旧 |
| **跨盘全局搜索** | 内存索引 + 查询语言（`ext:` `size:>` `dir:` `type:` `mtime:` `!`），百万条首屏毫秒级，翻页走缓存 |
| **可回收空间分析** | 重复文件分组、开发缓存 18 类识别（node_modules / target / .cargo / .gradle …），支持自定义匹配与排除 |
| **可观测的工程实现** | 扫描分级缓存、索引代次失效、SQLite WAL 持久化、诊断面板与性能监控，全部有实测数据支撑 |

## 界面

<table>
<tr>
<td width="50%"><img src="docs/design/shots/after/02-files-light.png" alt="文件视图（浅色）" /><br /><sub><b>文件视图</b> — 按体积排序，右侧检查器给出目录构成与 Top 5 大文件</sub></td>
<td width="50%"><img src="docs/design/shots/after/04-growth-dark.png" alt="增长归因" /><br /><sub><b>增长归因</b> — 两个时间点之间的净变化，按目录排序，可把任意一行设为新的对比根</sub></td>
</tr>
<tr>
<td width="50%"><img src="docs/design/shots/after/06-reclaim-dark.png" alt="可回收空间" /><br /><sub><b>可回收空间</b> — 重复文件与开发缓存分类汇总，展开看具体条目</sub></td>
<td width="50%"><img src="docs/design/shots/after/10-search-dark.png" alt="全局搜索" /><br /><sub><b>全局搜索</b> — 条件可组合，结果可右键打开、复制、继续过滤</sub></td>
</tr>
</table>

<table>
<tr>
<td width="50%"><img src="docs/design/shots/after/24-growth-top-only.png" alt="仅顶层" /><br /><sub><b>仅顶层</b> — 父目录上榜后不再重复列子目录</sub></td>
<td width="50%"><img src="docs/design/shots/after/25-growth-all-levels.png" alt="全部层级" /><br /><sub><b>全部层级</b> — 同名目录自动补一行父路径小字</sub></td>
</tr>
</table>

<details>
<summary>更多界面截图</summary>

| | |
|---|---|
| ![文件热图](docs/design/shots/after/03-map-dark.png)<br /><sub>目录热图</sub> | ![命令面板](docs/design/shots/after/08-palette-dark.png)<br /><sub>命令面板（Ctrl K）</sub> |
| ![设置](docs/design/shots/after/16-settings-dark.png)<br /><sub>设置：7 组 24 项</sub> | ![关闭行为](docs/design/shots/after/22-close-dialog.png)<br /><sub>关闭行为：退出 / 最小化到托盘 / 每次询问</sub> |

</details>

## 快速开始

**系统要求**：Windows 10 / 11 x64 · NTFS 卷 · 建议以管理员身份运行（启用 MFT 直读与 USN 增量）

1. 从 [Releases](https://github.com/BlkSword/FlashDir/releases/latest) 下载 `FlashDir-3.5.6-win64.zip`；
2. 解压到任意目录，双击 `flashdir.exe`（免安装，约 11 MB，不写注册表、不依赖运行时）；
3. 在命令栏输入路径回车开始扫描，或点「扫描」选择目录；
4. 想用全局搜索与 MCP，先在设置里建立一次全盘索引（百万条约 3–4 秒）。

> 二进制未做代码签名，首次运行可能触发 SmartScreen 提示，选择「更多信息 → 仍要运行」即可。

## 工作方式

### 扫描：四级流水线

```
$MFT 直读  →  USN 增量  →  目录遍历回退  →  磁盘缓存复用
   最快          最省            兜底             冷启动
```

同一路径重复扫描时优先命中缓存与增量；只有条件不满足才退回全量。
扫描结果按目录落盘（bincode blob，含路径校验），因此冷启动也能直接复用上次结果。

### 目录级历史

每次扫描为每个目录留一条快照记录（体积、文件数、时间）。对比任意两天即可得到
「谁涨了 / 谁跌了」，并支持把任一行设为新的对比根，逐层收敛到具体项目目录。

### 全局索引

跨盘索引常驻内存，每条约 **242 B**（100 万条约 250 MB），路径以 128 位哈希去重、
首字符分桶加速前缀查询。查询语言可组合，排序按相关度与体积，结果按索引代次缓存，翻页直接切片。

**索引新鲜度**：USN 增量窗口失效时（系统盘 Journal 被回收很常见），不再静默停在旧快照——
该盘会被标记为陈旧，后台自动重建一次（6 小时内不重复），界面同时显示「上次构建 N 天前」。

### 实时监听

USN 增量按类型归类成流水；无法使用 USN 时回退目录指纹轮询。监听状态会在托盘图标上同步体现。

## 技术栈

| 层 | 选型 | 说明 |
|---|---|---|
| 界面 | Vue 3.5 + Vite 7 | 单页应用，自建设计系统（深 / 浅 / 跟随系统），无 UI 框架依赖 |
| 外壳 | Tauri 2 | 约 11 MB 免安装可执行文件，不依赖 WebView2 之外的外部运行时 |
| 核心 | Rust 2021 | MFT / USN 走 Win32，索引与缓存常驻内存，SQLite（WAL）持久化 |
| 集成 | MCP（JSON-RPC 2.0） | stdio 与 HTTP 双形态，13 个只读工具 |

## 项目结构

```
FlashDir/
├─ src-tauri/
│  ├─ src/
│  │  ├─ main.rs           桌面入口：窗口、托盘、MCP 形态分流
│  │  ├─ commands.rs       Tauri 命令（分页扫描、快照、历史、监听…）
│  │  ├─ scan.rs           四级扫描流水线 + USN 增量应用
│  │  ├─ global_search.rs  跨盘索引、查询语言、增量同步与自动重建
│  │  ├─ disk_cache.rs     SQLite 缓存、blob、快照、目录级历史
│  │  ├─ watch.rs          实时监听（USN 增量 / 目录指纹）
│  │  ├─ mcp.rs            MCP 服务（stdio / HTTP / bridge）
│  │  └─ fs/               MFT 解析、USN Journal、卷信息
│  └─ app/                 前端（Vue 3 单页）
├─ docs/                   设计文档、性能记录、MCP 设计
└─ release/                发布说明
```
## 与同类工具

不声称取代谁，差异是清楚的：

| 能力 | Everything | WizTree | TreeSize | **FlashDir** |
|---|---|---|---|---|
| MFT 直读扫描 | ✅ | ✅ | 部分 | ✅ |
| USN 增量刷新 | ✅ | ❌ | ❌ | ✅ |
| 目录级历史 / 增长归因 | ❌ | ❌ | 部分 | ✅ |
| 实时变更流水（到文件） | 部分 | ❌ | ❌ | ✅ |
| 开发者缓存识别（18 类） | ❌ | ❌ | ❌ | ✅ |
| 重复文件检测 | 插件 | ❌ | ❌ | ✅ |
| MCP（给 AI 客户端用） | ❌ | ❌ | ❌ | ✅ |

只需文件名搜索，用 Everything；只需一次性看谁大，用 WizTree；
**需要回答「变化从哪来」时，用 FlashDir。**

## MCP：把磁盘交给 AI 客户端

内置 MCP 服务（stdio / HTTP 双形态），13 个**只读**工具，可接入 Claude Desktop、Cursor 等客户端：

| 工具 | 用途 |
|---|---|
| `search_files` | 跨盘全局检索，支持条件语法 |
| `scan_directory` / `list_directory` | 精确体积与目录构成（缓存优先） |
| `find_large_files` / `find_duplicates` | 大文件与重复文件 |
| `analyze_dev_cache` | 开发者缓存识别与可回收估算 |
| `list_snapshots` / `save_snapshot` / `compare_snapshots` | 快照对比 |
| `disk_usage_trend` / `cache_stats` / `diagnostics` / `list_volumes` | 趋势、缓存、诊断与卷信息 |

桌面端运行时会暴露本机端点（可关闭 / 改端口）：

```json
{
  "mcpServers": {
    "flashdir": {
      "url": "http://127.0.0.1:47821/mcp?token=<你的 token>"
    }
  }
}
```

端点只监听 `127.0.0.1`，token 由应用生成；不带 CLI 依赖也可用 `flashdir.exe --mcp` 走 stdio 形态。

## 设置与自定义

7 组 24 项，全部即时生效：外观（主题 / 密度 / 强调色）、文件列表（默认排序 / 页大小 / 是否含目录）、
搜索（结果上限 / 排序 / 是否含目录）、可回收（自定义匹配、排除项、保留天数）、增长（默认窗口 / 层级模式）、
监听（间隔 / 显示）、启动与窗口（开机自启 / 关闭行为 / 托盘状态指示）。

自定义匹配支持精确名与 `*` 通配（如 `*.log`、`__pycache__`），用于把「你机器上特有的缓存目录」纳入统计。

## 性能

数据来自本机实测，条件见 [docs/perf.md](docs/perf.md)：

| 场景 | 耗时 |
|---|---|
| 100 万条索引构建 | 3–4 s |
| 100 万条索引载入（热 / 冷） | 1.0 s / 13 s |
| 310 万条全量扫描地板 | 7.8–8.3 ms |
| 搜索首屏（缓存未命中） | 20–24 ms |
| 搜索翻页（缓存命中） | 0.6–1.2 ms |
| 本地目录过滤（100 万条，并行） | 9 ms |

被实测否决的优化（如 `dir:` 段倒排、路径表压缩）也记录在案，避免重复试错。

## 数据与隐私

全部本地存储，**无遥测、无上传**：

```
~/.flashdir/
├─ cache_v2.db           目录缓存 / 全局索引 / 快照
├─ blobs/                目录扫描结果（bincode）
├─ history.json          扫描历史
├─ usn_checkpoint_*.json USN 检查点
├─ diag.log              崩溃与诊断日志（1 MB 轮转）
└─ mcp-token / mcp-settings.json
```

扫描与索引全程**只读**，不会修改或删除任何用户文件；「可回收」只是统计，删除动作始终由你完成。
唯一的网络请求是版本更新检查（`api.github.com`，可在设置里关闭）。

## 构建

```bash
# 前置：Rust 2021+ / Node 20+ / Windows 10 以上
cd src-tauri/app && npm ci && npm run build
cd .. && cargo build --release --features custom-protocol --bins

# 测试
cd src-tauri && cargo test --lib     # 后端 166 项
cd app && npm test                   # 前端 10 项
```

发布构建必须带 `--features custom-protocol`，否则 `generate_context!` 会走 dev 分支、只嵌入 devUrl。
前端产物在编译期内嵌，改动前端后需要 `touch src-tauri/build.rs` 才会重新打包进 exe。

## 已知限制

- **仅 Windows x64**：MFT 直读与 USN 依赖 Win32 / NTFS，其它平台不构建。
- **MFT / USN 需要管理员权限**，否则回退目录遍历（慢约 30 倍）。
- **全局索引常驻内存**：低内存机器会按条目数估算后拒载，并给出具体数字；拒载时全局搜索不可用，其余功能不受影响。
- **目录级历史从安装后开始积累**，无法反推更早的数据。
- 非 NTFS 卷（FAT / exFAT / 网络盘）不参与 MFT 扫描与索引。
- 免安装 zip，无安装包；二进制未签名。

## License

[Apache-2.0](LICENSE)
