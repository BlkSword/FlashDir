<div align="center">

<img src="src-tauri/icons/brand/flashdir-mark.svg" alt="FlashDir" width="88" height="88" />

# FlashDir

**Windows 磁盘可观测性工具 —— 不只是"谁占了我的磁盘"，而是"我的磁盘在这段时间里发生了什么变化"**

[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-2021%2B-orange.svg)](https://www.rust-lang.org)
[![Tauri](https://img.shields.io/badge/tauri-2.0-blue.svg)](https://tauri.app)
[![Version](https://img.shields.io/badge/version-3.5.5-green.svg)](src-tauri/Cargo.toml)

</div>

---

## 它回答三个问题

1. **磁盘空间被什么占用了？** —— NTFS `$MFT` 直读，百万级文件秒级出结果。
2. **这段时间里哪些文件夹变大了 / 变小了？** —— 目录级历史快照 + 时间轴对比（7 / 30 / 90 天）。
3. **刚刚发生了什么？** —— USN 增量监听，把新增 / 删除 / 修改 / 移动落到**具体文件**。

除此之外还有：Everything 式跨盘搜索、文件级快照对比、重复文件检测、开发缓存识别，以及一个把上面这些能力暴露给 AI 客户端的 MCP 服务。

## 和其它工具的关系

不声称取代谁，差异是清楚的：

| 能力 | Everything | WizTree | TreeSize | **FlashDir** |
|---|---|---|---|---|
| MFT 直读扫描 | ✅ | ✅ | 部分 | ✅ |
| USN 增量刷新 | ✅ | ❌ | ❌ | ✅ |
| **目录级历史 / 增长归因** | ❌ | ❌ | 部分 | ✅ |
| 实时变更流水（到文件） | 部分 | ❌ | ❌ | ✅ |
| 开发者缓存识别（18 类） | ❌ | ❌ | ❌ | ✅ |
| 重复文件检测 | 插件 | ❌ | ❌ | ✅ |
| MCP（给 AI 客户端用） | ❌ | ❌ | ❌ | ✅ |

如果只需要"文件名搜索"，用 Everything；只需要"一次性看谁大"，用 WizTree。
FlashDir 的目标是**时间维度**：变化发生在哪、发生在什么时候。

## 三个主视图

左侧图标栏切换，`Ctrl+1 / 2 / 3`：

- **文件** —— 目录内容列表 / 热图（DOM 实现的 squarified treemap），支持排序、分页、过滤、导出 CSV。
- **增长** —— 选 7 / 30 / 90 天或自定义区间，取区间内最早与最新的两份目录级快照做差：净变化、目录数变化、**变大 / 变小目录榜**（可下钻）、新增 / 消失目录。文件级明细降级为可展开的次要信息。
- **可回收** —— "合计可回收"大数字 = 开发缓存 + 重复副本，可展开到每一类的 Top 项，直接告诉你这台机器能腾出多少空间。

## 扫描引擎：四级流水线

`scan_directory_view` 按顺序尝试，命中即返回：

```
USN 增量校验 ──失效──▶ 跳过全部缓存
   │ 无变化 → 直接返回（毫秒级）
   │ 有变化 → 只重写受影响的条目
   ▼
内存缓存（LRU，30 个目录 / 200 MB）
   ▼
上层目录缓存推导（父目录结果按前缀切分）
   ▼
磁盘缓存（SQLite + 外置 blob，blob 文件头带路径校验）
   ▼
NTFS $MFT 直读（管理员 + NTFS）—— 百万项量级秒级
   ▼
FindFirstFileExW 目录遍历（非管理员回退）
```

两条必须守住的不变量（都有回归测试钉住）：

- **"能否升级到 MFT"要判四条分支**（直接命中 / 内存推导 / 磁盘推导 / 磁盘命中），漏一条就会出现"给了管理员权限仍在走目录遍历"。
- **USN 检查点必须在读盘之前取**，否则扫描期间的变更会落在"快照时间 < 检查点"的缝里被永久跳过。

## 目录级历史（时间轴）

文件级快照在一个月这个跨度上不可行（百万条 × 数百 MB）。所以另外维护一份**目录级快照**：

- 每次扫描后，若距上次超过 **6 小时**，自动记录一份"每个目录的聚合大小"（相对路径 + 体积 + 文件数），整盘一份约 13 MB。
- 保留策略：最近 7 天全留 / 7–30 天每天一份 / 30–365 天每月一份 / 更早删除；另加 **60 份**与 **128 MB** 双兜底。
- 对比按相对路径做并集，新增 / 消失的目录**按最上层收敛**——删掉一个 `node_modules` 只出一条，不会刷屏几千个后代。
- 数据**从现在开始积累**：装好之后照常扫描，一个月后自然就有 30 天基线。USN Journal 只能补回最近几天到几周。

## 实时监听

对当前目录按 **5 秒**轮询（`FLASHDIR_WATCH_SECS` 可调，最小 2 秒）：

- 管理员 + NTFS 走 USN 增量，把记录解析成路径后分类成 **新增 / 删除 / 修改 / 移动**。
- 同一路径在一轮内的多条记录会合并（`CREATE + DATA_EXTEND + CLOSE` 不会算成三次修改）；`RENAME_OLD/NEW` 成对合并成"移动"，移出监听根也能报出旧路径。
- 非管理员退化为目录指纹（mtime + 子项数 + 体积和），只提示"可能有变更"。
- 变更流水有界（500 条），可展开、可筛选、可直接打开位置；**不会自动重扫**，点"刷新"才重读目录。

## 全局搜索

跨盘索引常驻内存（每条约 **242 B**，100 万条约 250 MB），首屏毫秒级：

| 语法 | 示例 | 效果 |
|---|---|---|
| 通配 | `*.pdf` / `report*` / `*2024` / `*mid*` | 扩展名 / 前缀 / 后缀 / 包含 |
| 键值 | `ext:zip` `name:report` `dir:Downloads` | 扩展名 / 名称 / 路径 |
| 体积 | `size:>1GB` `size:<10MB` | 默认算子为 `>=` |
| 时间 | `mtime:>7d` `mtime:<1h` | 按"距今天数"比较 |
| 类型 | `type:file` `type:dir` | |
| 否定 / 组合 | `NOT *.tmp` `report *.pdf size:>1MB` | 多条件同时满足 |

粘贴完整路径（含 `\` 或 `/`）也能搜到——路径类查询按"整条路径包含"匹配，并支持 `*` 通配。

## 文件级快照与差异

- 保存当前目录快照，之后与任意两份快照对比：新增 / 删除 / 大小变化（含 delta）、净变化与增长率。
- 每目录最多 50 份、30 天；快照与目录缓存共用容量预算。

## 重复文件与开发缓存

- **重复文件**：先按体积分组，再对候选做内容哈希，最后逐字节复核；硬链接会被识别并排除在"可回收"之外。
- **开发缓存**：18 类（node_modules、target、.cargo/.rustup、.gradle、.m2、.nuget、__pycache__、venv、go/pkg/mod、Docker、WSL、Android SDK、Electron、npm、pip、Git、VS Code 等），按类别聚合并给出每一类的 Top 项。
- **自定义匹配**：设置里可追加「额外视为开发缓存」的名称/通配（每行一条：不含 `*` 时按名称精确匹配，含 `*` 时按整名通配），命中项以「自定义匹配」类别并入开发缓存合计；另有「忽略名称」，可从自定义匹配、开发缓存 Top 项、以及整组都命中的重复文件组里排除。匹配对象是**当前目录的直接子项**，与后端分析口径一致。

## MCP：让 AI 客户端读这台机器

同一个可执行文件提供三种形态，13 个工具：

| 参数 | 形态 | 说明 |
|---|---|---|
| （无） | 桌面应用 | 附带本机 HTTP 端点 `http://127.0.0.1:47821/mcp`（可关闭 / 改端口） |
| `--mcp` | stdio | 由 Host 当子进程拉起，私有索引 |
| `--bridge` | 桥接 | 连到桌面端，共享热索引与管理员权限 |

配置示例（支持 HTTP 的 Host，如 Cursor）：

```json
{
  "mcpServers": {
    "flashdir": {
      "url": "http://127.0.0.1:47821/mcp?token=<你的 token>"
    }
  }
}
```

token 在 `~/.flashdir/mcp-token`，也可在应用内"设置"查看。
工具：`list_volumes` `search_files` `scan_directory` `list_directory` `find_large_files` `find_duplicates` `analyze_dev_cache` `cache_stats` `diagnostics` `list_snapshots` `save_snapshot` `compare_snapshots` `disk_usage_trend`。

## 界面与快捷键

设计系统（令牌、组件规范、对比度校验、落地路线）见 [docs/design/README.md](docs/design/README.md)。

```
┌──────────────────────────────────────────────────────────────────┐
│ 命令栏 44px：字标 · ← → ↑ · 面包屑（双击可编辑）·                  │
│              统一输入框（过滤 / Enter 搜全盘）· 列表/热图 · 扫描 · ⋯ │
├────┬──────────┬────────────────────────────────┬─────────────────┤
│图标│ 目录树    │  文件 / 增长 / 可回收           │ 检查器           │
│栏  │ 卷容量    │  文件表 4 列：名称 / 大小 /      │ 检查 | 目录      │
│60px│ 232px    │  30 天变化 / 修改时间            │ 312px           │
├────┴──────────┴────────────────────────────────┴─────────────────┤
│ 状态栏 28px：MFT · USN · 来源/耗时 │ 索引 · MCP │ 选中 · 总计      │
└──────────────────────────────────────────────────────────────────┘
```

| 快捷键 | 作用 |
|---|---|
| `Ctrl+1/2/3` | 文件 / 增长 / 可回收 |
| `Ctrl+Shift+1` / `2` | 检查器：检查 / 目录 |
| `Ctrl+Shift+3..6` | 可回收视图（重复 / 开发缓存），以及快照（打开检查器·目录） |
| `Ctrl+I` | 跳到「检查」 |
| `Ctrl+K` | 命令面板与全盘搜索 |
| `Ctrl+F` | 聚焦命令栏的统一输入框 |
| `F5` | 增量刷新（USN 快路径） |
| `Ctrl+Shift+R` | 强制全量重扫 |
| `Ctrl+B` / `Ctrl+J` | 检查器 / 目录树 |
| `Backspace` / `Esc` | 上一级 / 关闭浮层 |

设置（命令面板「设置」或图标栏底部齿轮）可配置：主题、图标颜色（默认绿色，可切中性）、行密度（舒适 30px / 紧凑 26px）、每页条数与默认排序、「30 天变化」列、搜索结果上限 / 排序 / 是否含目录 / 输入防抖、重复文件最小体积、开发缓存与重复组的最小展示体积、**开发缓存的自定义匹配项与忽略名称**（每行一条，支持 `*` 通配）、增长默认范围、监听轮询间隔，以及 MCP 端点。界面设置存于 `localStorage` 的 `flashdir.settings.v1`。

## 界面预览

以下截图使用**合成演示数据**（虚构工作区 C:/Users/lin/code/nebula，29 个条目），不含任何真实主机路径或用户信息；完整截图（深/浅色、文件/增长/可回收/热图/命令面板/搜索/设置，共 21 张）见 [docs/design/shots](docs/design/shots)。

| 文件视图 | 增长视图 |
|---|---|
| ![文件视图](docs/design/shots/after/01-files-dark.png) | ![增长视图](docs/design/shots/after/04-growth-dark.png) |
| **可回收视图** | **设置面板** |
| ![可回收视图](docs/design/shots/after/06-reclaim-dark.png) | ![设置面板](docs/design/shots/after/16-settings-dark.png) |

浅色主题与更多状态：[文件（浅色）](docs/design/shots/after/02-files-light.png) · [增长（浅色）](docs/design/shots/after/05-growth-light.png) · [可回收（浅色）](docs/design/shots/after/07-reclaim-light.png) · [热图](docs/design/shots/after/03-map-dark.png) · [命令面板](docs/design/shots/after/08-palette-dark.png) · [自定义匹配示例](docs/design/shots/after/19-reclaim-custom.png)。

## 安装与运行

从 [Releases](https://github.com/BlkSword/FlashDir/releases) 下载免安装 zip，解压后运行 `flashdir.exe`。
**建议以管理员身份运行**：启用 `$MFT` 直读与 USN 增量（快约 30 倍）；不满足条件会静默回退到目录遍历。

## 命令行

```bash
cli.exe C:\Users\Downloads            # 快速扫描
cli.exe C:\ --top 50                  # 全盘 Top 50
cli.exe C:\Users --no-mft             # 禁用 MFT，强制目录遍历
cli.exe C:\ --no-cache --json         # 忽略缓存 + JSON 输出
```

## 数据与隐私

全部本地存储，无遥测、无上传：

```
~/.flashdir/
├─ cache_v2.db           目录缓存 / 全局索引 / 文件快照 / 目录级快照
├─ blobs/                目录扫描结果（bincode，文件头含路径校验）
├─ history.json          扫描历史（最近 20 条）
├─ usn_checkpoint_*.json USN 检查点（按盘）
├─ diag.log              崩溃与分配失败日志（1 MB 轮转）
└─ mcp-token / mcp-endpoint.json / mcp-settings.json
```

扫描与索引全程**只读**，不会修改或删除任何用户文件；"可回收"只是统计，删除动作始终由你自己完成。

## 项目结构

```
FlashDir/
├─ src-tauri/
│  ├─ src/
│  │  ├─ main.rs            桌面入口：窗口、托盘（15 项菜单）、MCP 形态分流
│  │  ├─ commands.rs        Tauri 命令（扫描分页、快照、目录历史、监听…）
│  │  ├─ scan.rs            四级扫描流水线 + USN 增量应用
│  │  ├─ global_search.rs   跨盘索引、查询语言、USN 同步
│  │  ├─ disk_cache.rs      SQLite 缓存、blob、快照、目录级历史与保留策略
│  │  ├─ watch.rs           实时监听（USN 增量 / 目录指纹）
│  │  ├─ mcp.rs             MCP 服务（stdio / HTTP / 桥接）
│  │  ├─ fs/                mft_scanner · usn_journal · windows_walker
│  │  ├─ dev_analyzer.rs    18 类开发缓存识别
│  │  ├─ diff_engine.rs     快照差异
│  │  ├─ duplicate_finder.rs
│  │  ├─ diag.rs            崩溃日志（分配失败路径零堆分配）
│  │  └─ tests_regression.rs  随机变异对拍测试
│  └─ app/src/               Vue 3 前端
│     ├─ App.vue             状态与编排
│     ├─ style.css            设计系统：令牌 + 基础组件 + 布局 + 视图样式
│     ├─ composables/        useSettings（设置持久化）· useTheme · useToasts · useGlobalSearch
│     ├─ utils/              format · hints · pattern（自定义匹配）· globalSearchApi
│     └─ components/         CommandBar · IconRail · DirTree · FileTable · GrowthView ·
│                            ReclaimView · SettingsPanel · RightPanel · Inspector · DirOverview · Sparkline …
├─ docs/perf.md             性能实测与**被证伪的尝试**
└─ docs/mcp-design.md       MCP 设计说明
```

## 性能（本机实测，条件注明）

| 场景 | 结果 | 条件 |
|---|---|---|
| C: 全盘 MFT 扫描 | **1,000,000 项 / 2.96 s** | 管理员，NTFS，流式读取 |
| 索引载入（75.7 万条） | 1.74 s | 热页缓存 |
| 索引常驻内存 | 约 **242 B/条**（100 万条 ≈ 250 MB） | 含 path / name_lower / 哈希索引 |
| 全局搜索首屏 | 约 20 ms | 310 万条索引（见 docs/perf.md） |
| USN 增量应用 | 约 1.67 ms/条 | 同上 |

测量口径、以及**已经试过并被实测否决**的优化（例如 `path` 改 `(dir_id,name)` 能省 49% 内存但让 `dir:` 慢 19–28%），都记在 [docs/perf.md](docs/perf.md)。

## 已知限制

- **仅 Windows x64**：MFT 直读与 USN 依赖 Win32 / NTFS；非 Windows 目标直接编译失败（有意保留这条约束）。
- **MFT / USN 需要管理员权限**，否则回退到目录遍历（慢约 30 倍）。
- **全局索引常驻内存**：低内存机器按"条目数 × 242 B × 110%"估算后拒载，并给出具体数字；拒载时全局搜索不可用，其余功能不受影响。
- **目录级历史从安装后开始积累**，无法反推更早的数据。
- 非 NTFS 卷（FAT / exFAT / 网络盘）不参与 MFT 扫描与索引。
- 免安装 zip，无安装包；二进制未签名，首次运行可能触发 SmartScreen。

## 开发与测试

```bash
cd src-tauri && cargo test --lib        # 后端单测（161 个用例）
cd src-tauri/app && npm ci
npm run build                           # 前端产物 → app/dist
npm test                                # 前端 node --test（3 个用例）
cd src-tauri && cargo build --release --features custom-protocol --bins
```

发布构建必须带 `--features custom-protocol`，否则 `generate_context!` 会走 dev 分支、只嵌入 devUrl。

**只改前端后重新打包 exe**：前端是在编译期由 `generate_context!` 嵌入二进制的，cargo 不跟踪 `app/dist` 的变化。
若 `cargo build` 直接输出 `Finished`、而 `flashdir.exe` 的修改时间没变，先 `touch src-tauri/build.rs`（或 `cargo clean -p flashdir`）再构建——否则 exe 里还是旧界面。

## License

[Apache-2.0](LICENSE)