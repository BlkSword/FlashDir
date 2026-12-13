# FlashDir 前端设计提案 ·「Instrument」

> 目标：在**不改动后端、不损失任何现有能力**的前提下，重做前端的视觉语言与信息层级。
> **状态：已落地（2026-12-06）。** 本提案的令牌与组件已全部合入 `src-tauri/app`：`style.css` 重写为新的设计系统，标题栏 + 工具栏合并为 `CommandBar.vue`，文件表改为 4 列并新增「30 天变化」，增长 / 可回收视图重做，检查器收敛为 2 个标签，新增 `Sparkline.vue` / `DirOverview.vue`。`shots/after/` 现在放的是**真实应用**的运行时截图（mock IPC 数据），不再是原型截图；原型保留作为设计参考。

> 结论先行：现状的主要问题不是「不好看」，而是**近半数文本达不到可读性标准、界面没有主次、产品最核心的「时间」维度没有视觉语言**。本提案用一套可验证的令牌 + 一次信息架构瘦身解决这三件事。

---

## 0. 交付物

| 路径 | 内容 |
|---|---|
| [prototype/index.html](prototype/index.html) | 可交互原型。双击即可打开，无构建、无依赖（演示数据为合成数据） |
| [prototype/tokens.css](prototype/tokens.css) | 设计令牌。**落地时只需要先合入这一个文件** |
| [prototype/base.css](prototype/base.css) · [shell.css](prototype/shell.css) · [views.css](prototype/views.css) · [overlays.css](prototype/overlays.css) | 组件与布局样式 |
| [prototype/app.js](prototype/app.js) · [data.js](prototype/data.js) | 原型逻辑与演示数据 |
| [shots/before/](shots/before) · [shots/after/](shots/after) | 同视口对比截图（1440×900，另有 1200×800 / 1024×768） |
| [audit/](audit) | 本次使用的无头浏览器审计脚本（对比度 / 裁切 / 重叠 / 列对齐 / 点击目标） |

原型直达（相对路径 + hash）：

| 场景 | 链接 |
|---|---|
| 文件 · 深色 | [index.html#view=files&theme=dark&sel=0](prototype/index.html#view=files&theme=dark&sel=0) |
| 文件 · 浅色 | [index.html#view=files&theme=light&sel=0](prototype/index.html#view=files&theme=light&sel=0) |
| 热图 | [index.html#view=files&mode=map&theme=dark](prototype/index.html#view=files&mode=map&theme=dark) |
| 增长 | [index.html#view=growth&theme=dark&detail=1](prototype/index.html#view=growth&theme=dark&detail=1) |
| 可回收 | [index.html#view=reclaim&theme=dark](prototype/index.html#view=reclaim&theme=dark) |
| 命令面板 | [index.html#view=files&theme=dark&palette=promo](prototype/index.html#view=files&theme=dark&palette=promo) |
| 检查器 · 目录 | [index.html#view=files&theme=dark&tab=dir](prototype/index.html#view=files&theme=dark&tab=dir) |
| 全盘搜索 | [index.html#view=files&mode=search&q=promo&theme=dark](prototype/index.html#view=files&mode=search&q=promo&theme=dark) |
| 监听提示条 | [index.html#view=files&theme=light&watch=1&sel=0](prototype/index.html#view=files&theme=light&watch=1&sel=0) |

原型内可用的操作：点击行选中、点表头排序、输入框实时过滤（Enter 搜全盘）、Ctrl+1/2/3 切主视图、Ctrl+K 命令面板、Ctrl+B / Ctrl+J 收放检查器与目录树、Ctrl+I 检查、↑↓ 移动选中、F5 刷新、点击「主题」切换深浅色。

---

## 1. 现状诊断

### 1.1 量化（无头 Chrome，DOM 审计，1200×800）

| 指标 | 文件视图 | 增长视图 | 可回收视图 |
|---|---|---|---|
| 文本元素数 | 296 | 169 | 166 |
| **低于 WCAG AA 的文本** | **64（21.6%）** | **81（47.9%）** | **71（42.8%）** |
| 最差对比度 | 1.62:1 | 1.62:1 | 1.62:1 |
| 字号种类 | 6（9–12px） | 7（10–17px） | 6（10–34px） |
| 等宽字体占比 | 65% | 55% | 52% |
| 文字色 / 背景色种类 | 9 / 16 | 8 / 12 | 8 / 12 |
| 1px 边框 | 141 | 110 | 106 |

最差的几处：目录树里的体积数字 10.5px #63686f on #1e1f22（1.62:1）、文件扩展名与卷可用空间（2.63:1）、浅色主题下的目录树体积（2.09:1）。

### 1.2 问题清单（按影响排序）

1. **可读性不达标。** `--tx-3 #63686f` 用了 54 处，压在深色底上只有 2.6:1；体积、扩展名、可用空间、路径提示都靠它。增长 / 可回收视图里近一半文本在 AA 以下。
2. **没有主次。** 所有卡片同权。增长视图 4 张 KPI 卡并列，「净变化」这个唯一该被一眼看到的数字只占四分之一；可回收视图的大数字旁边是两个等权图例。
3. **「时间」没有视觉语言。** 产品卖点是「这段时间发生了什么」，但增长视图只有数字，没有一条趋势线；文件表里也没有任何「变化」列。
4. **数字被等宽字体淹没。** 65% 的文本是 Cascadia Mono：数字、路径、时间同一种字形，扫读时没有轻重。
5. **颜色语义混乱。** 蓝色同时表示选中、进度、链接；热力 5 档是橄榄 / 棕 / 暗红这类浑浊色，既不「热」也不「冷」，和状态色（绿 / 琥珀 / 红）互相干扰。
6. **靠线分区。** 141 条 1px 边框 + 2/3px 圆角，界面像一张表格线框图，而不是一台仪器。
7. **顶栏占三层。** 标题栏 40 + 工具栏 36（+ 扫描条 22）= 76–98px，状态栏另算。
8. **信息架构有冗余。** 右栏 6 个标签挤在 300px（每个约 50px），其中「重复」「开发」与「可回收」主视图回答同一个问题；文件表 7 列里「最近访问」在 Windows 默认设置下常年显示「(未启用)」。
9. **图标栏无文字。** 三个主视图只靠图标区分，需要悬停才知道是什么。

---

## 2. 设计概念

**「Instrument / 仪表」**——把 FlashDir 当成一台精密仪表：机身（界面）安静、退后；读数（数据）清晰、发亮。

| 原则 | 含义 | 落到界面 |
|---|---|---|
| **数据是主角** | 界面用零彩度的中性色 | 画布是全窗口最亮的一层，侧栏低一级，控件再低一级；分区靠明度，不靠线 |
| **一屏一个焦点** | 每个视图只有一个主数字 | 40px 主数字 → 15px 卡片标题 → 13px 正文 → 11px 标签，四层递减 |
| **时间是一等公民** | 凡有体积的地方尽量给出「变化」 | 增长视图有面积趋势图；文件表有「30 天变化」列；检查器有目录走势 |

### 2.1 颜色即语义

| 角色 | 令牌 | 含义 | 约束 |
|---|---|---|---|
| 强调 | `--accent`（电光青柠） | 当前选中、主操作、「正在发生」（监听点、焦点环） | **不表示任何数据量级** |
| 变大 | `--up`（珊瑚） | 体积增长 | |
| 变小 | `--down`（绿） | 体积下降、已校验 / 正常 | |
| 可回收 | `--warn`（琥珀） | 可回收空间、需要注意 | |
| 开发缓存 | `--dev`（紫） | 开发者缓存分类 | |
| 信息 | `--info`（青） | 辅助信息 | |
| 量级 | `--heat-1..5` | 只表达「占多少」（冷 → 热），每档自带可读 ink | 不表达好坏 |

---

## 3. 设计令牌

### 3.1 颜色

深色「Obsidian」与浅色「Paper」两套，数值由 OKLCH 求解器生成并逐一验证对比度。

| 令牌 | 深色 | 浅色 | 用途 |
|---|---|---|---|
| `--bg-0` | `#0b0c0f` | `#f5f6f8` | 图标栏、目录树、检查器、命令栏、状态栏 |
| `--bg-1` | `#121417` | `#ffffff` | 画布（文件表、视图底） |
| `--bg-2` | `#1a1c20` | `#eceef0` | 卡片、按钮、悬停行 |
| `--bg-3` | `#23252a` | `#e3e4e8` | 按下、进度条轨道、选中树节点 |
| `--bg-4` | `#2e3036` | `#d7d9dd` | 滚动条、树内占比条 |
| `--tx-0` | `#eff0f3` | `#14161b` | 主文本、数字 |
| `--tx-1` | `#c1c4c9` | `#444850` | 次要文本 |
| `--tx-2` | `#92959d` | `#595e68` | 标签、轴刻度（**禁止**用在 `--bg-4` 上） |
| `--accent` | `#d3fb58` | `#c9f14c` | 填充色 |
| `--accent-text` | `#d3fb58` | `#576c01` | 强调色文字（浅色下青柠作文字不可读，改深橄榄） |
| `--accent-ink` | `#0e1107` | `#0e1107` | 强调色上的文字 |
| `--up` / `--down` | `#f75d59` / `#4ed589` | `#cc2827` / `#027b45` | |
| `--warn` / `--info` / `--dev` | `#f0b135` / `#59d4cd` / `#b298f9` | `#945d01` / `#047772` / `#703dc6` | |
| `--heat-1..5` | `#39346a` `#6c44a4` `#ab2f80` `#f66d67` `#fcb442` | `#d3d2f6` `#bfaaef` `#d15aa3` `#c83b32` `#8f4802` | |
| `--heat-N-ink` | 亮 / 亮 / 亮 / 暗 / 暗 | 暗 / 暗 / 暗 / 亮 / 亮 | 热力块上的文字 |

验证结果：全部文本 / 背景组合 ≥ 4.5:1，热力块上的标签 ≥ 4.5:1；提案在六个视图状态下实测 **对比度失败 0**。

### 3.2 字体

- UI：Segoe UI Variable Text → Segoe UI → Microsoft YaHei UI → Noto Sans SC。
- 等宽：**只用于路径**（Cascadia Mono）。数字不再用等宽——实测 Segoe UI Variable Text 的数字本身等宽（13px 下每位 7.216px），配合 `font-variant-numeric: tabular-nums` 即可右对齐。
- 7 级字号：11（标签 / 徽标 / 轴）· 12（次要 / 表头）· 13（正文 / 单元格）· 15（强调 / 卡片标题）· 20（统计值）· 28（检查器主数字）· 40（视图主数字）。
- 字重：400 / 500 / 600 三档（现状只有 400 和 600）。

### 3.3 间距 · 圆角 · 尺寸 · 动效

- 间距：4px 栅格（4 / 8 / 12 / 16 / 20 / 24）；组件内边距允许 2 / 5 / 6 / 10 这类光学修正值。
- 圆角：4（标签）· 6（控件）· 8（卡片）· 12（浮层）· 999（胶囊）。UI 圆角不再有 2px / 3px（6px 高的条形仍用 3px 半高圆角）。
- 尺寸：命令栏 44 · 状态栏 28 · 图标栏 60 · 目录树 232 · 检查器 312 · 行高 30 · 表头 34 · 控件高 28。
- 描边：只保留 1px 发丝线 `--line`（文件视图实测 45 处，现状 141 处）。
- 动效：140ms `cubic-bezier(.2,.8,.2,1)`，只用于悬停 / 选中 / 展开；`prefers-reduced-motion` 下关闭。

### 3.4 旧令牌 → 新令牌

| 现状 | 提案 |
|---|---|
| `--bg-0..4` | 同名，新值；含义微调（bg-0 侧栏 / bg-1 画布 / bg-2 卡片 / bg-3 轨道 / bg-4 滚动条） |
| `--tx-0..2` | 同名，新值 |
| `--tx-3` | **删除**，统一用 `--tx-2` |
| `--accent` `--accent-dim` `--accent-tx` `--accent-fg` | `--accent` `--accent-soft` `--accent-text` `--accent-ink` |
| `--sel` `--hover` | `--accent-soft` `--bg-2` |
| `--ok` `--warn` `--bad` | `--down` `--warn` `--up` |
| `--heat-1..5` | 同名，新值 + `--heat-N-ink` |
| `--bd-0` `--bd-1` | `--line` `--line-strong` |
| `--shadow` | `--shadow-pop` |
| `--r`（3px） | `--r-1..4` |
| `--h-row`（23px） | `--row-h`（30px） |
| `--top-h` `--bar2-h` `--status-h` | `--cmd-h`（44px）·（删除）· `--status-h`（28px） |
| `--transition` | `--dur` + `--ease` |

---

## 4. 布局与信息架构

```text
┌──────────────────────────────────────────────────────────────────────────┐
│ 命令栏 44px：字标 · ← → ↑ · 面包屑(可编辑) · 统一输入框 · 列表/热图 · 扫描 │  ← 原来 3 行并成 1 行
├────┬────────────┬────────────────────────────────────┬──────────────────┤
│图标│ 目录树      │  主区域                             │  检查器           │
│栏  │ 232px      │  文件表 / 增长 / 可回收              │  312px           │
│60  │ 卷容量      │                                    │  检查 │ 目录      │
│    │ 目录(占比条)│                                    │                  │
├────┴────────────┴────────────────────────────────────┴──────────────────┤
│ 状态栏 28px：引擎(MFT · USN · 来源 · 耗时) │ 索引 · MCP │ 选中 · 总计      │
└──────────────────────────────────────────────────────────────────────────┘
```

### 4.1 标题栏 + 工具栏 → 命令栏

- 面包屑 + **统一输入框**（输入即过滤当前目录，Enter 搜全盘）+ 主操作「扫描」+ 刷新 + 更多菜单。
- 「强制全量重扫 / 浏览 / 导出 CSV / 保存快照」收进「更多」菜单，路径选择保留在面包屑右端。
- 垂直占用：76–98px → **44px**。

### 4.2 图标栏加文字

文件 / 增长 / 可回收 三个主视图带 11px 文字标签；其下是 监听、目录树、检查器 三个开关；底部是 主题、设置。选中态 = 强调色淡底 + 左侧 3px 强调色竖条。

### 4.3 文件表：7 列 → 4 列

| 列 | 内容 |
|---|---|
| 名称 | 图标 + 文件名 + **行内**提示胶囊（可回收 / 临时缓存 / 冷数据） |
| 大小 | 占比条 + 右对齐数值。**占比条默认中性灰，只有 ≥ 20% 最大项才上热力色**——密集表格里少用颜色 |
| 30 天变化 | 目录级快照差值：`+3.1 GB` 珊瑚 / `−0.6 GB` 绿；文件留空 |
| 修改时间 | `MM-DD HH:mm`，悬停给绝对时间 |

- 删除「占父目录」独立列（并入占比条）、「最近访问」列（Windows 默认不更新，移到检查器）、独立「提示」列（并入名称）。
- **「30 天变化」不需要后端改动**：`dir_history_list(path, days)` + `dir_history_diff(path, fromId, toId, limit)` 已返回带绝对路径的 `grown / shrunk / added / removed`，前端按路径 join 即可。建议在 App.vue 里按 (path, range) 缓存，切目录时复用；无快照时整列留空。
- 行高 23 → 30px，字号 12 → 13px。**代价**：1200×800 下可见行数 28 → 22。若要保留密度，可加「紧凑」档（`--row-h: 26px`），一行 CSS。

### 4.4 检查器：6 标签 → 2 标签

| 现状 | 提案 |
|---|---|
| 检查 | **检查**：主数字 + 路径 / 时间 / 来源 + 4 个动作 + 同目录大文件 |
| 大文件 · 增长 · 快照 | **目录**：目录总量 + 30 天走势 + 最大的文件 + 文件级快照列表与对比 |
| 重复 · 开发 | 移出检查器，只保留在「可回收」主视图——同一个问题不在两处回答 |

快捷键保持不变：`Ctrl+Shift+1` 检查 · `2` 目录 · `3` 可回收视图 · `4` 重复（跳可回收）· `5` 快照（检查器·目录）· `6` 开发（跳可回收）。托盘菜单的「重复文件检测 / 开发缓存分析」同样改为跳到可回收视图。

### 4.5 状态栏：9 段 → 3 组

引擎组（MFT 直读 · USN 已校验 · 来源 · 耗时，点击看诊断）│ 索引 · MCP │ 选中 · 总计。

### 4.6 响应式

| 宽度 | 行为 |
|---|---|
| ≤ 1320 | 目录树 208、检查器 288；增长 / 可回收的 hero 由左右并排改为上下 |
| ≤ 1100 | 检查器改为覆盖式抽屉（带阴影），不挤压文件表 |
| ≤ 860 | 目录树改为覆盖式抽屉；隐藏前进 / 后退 |

原则不变：文件表最后才让出宽度。

---

## 5. 组件规范（节选）

| 组件 | 规范 |
|---|---|
| 按钮 | 28px 高、6px 圆角、无描边；主按钮 = 强调色填充 + 深色字；幽灵按钮悬停才有底色 |
| 分段控件 | 2px 内边距的凹槽，选中项抬起（深色 `--bg-4`；浅色白底 + 微阴影） |
| 输入框 | 内凹（`--bg-0`），聚焦时 1px 强调色描边 + 3px 强调色光晕 |
| 胶囊徽标 | 20px 高；语义色文字 + 12–16% 语义色底 |
| 占比条 | 6px 高、3px 圆角；表格里「平静」档用 `--tx-2` 62% 透明度，「热门」档用热力 4 / 5 |
| 发散条（增长榜） | 中轴线 + 向右珊瑚（变大）/ 向左绿（变小），两段共用同一刻度 |
| 趋势线 | 2px 线 + 30% → 0 渐变面积；起点空心、终点实心；虚线标出「最大单日变化」；颜色随净变化方向 |
| 主数字 | 数值 40px / 600 / 字距 -0.02em，单位 15px `--tx-2` |
| 卡片 | `--bg-2` 底、8px 圆角、无描边；标题 15px |
| 空态 | 图标 + 一句话 + 下一步动作（沿用现状文案，只改排版） |
| 命令面板 | 52px 输入行、分组标题、34px 选项行、底部键位提示；选中项用强调色淡底 |
| 焦点 | `:focus-visible` 2px 强调色环；所有按钮 / 控件 ≥ 24px |

---

## 6. 三个主视图

### 6.1 文件

列表 / 热图是同一视图的两种画法（现状已如此）。热图：2px 间隙、每格自带可读 ink、左下角图例（面积 ∝ 体积 + 色阶）。

### 6.2 增长（改动最大的视图）

- 顶栏：标题 + 路径 + 7 / 30 / 90 天分段 + 记录快照。
- **Hero**：左侧「净变化」主数字 + 起止总量 + 三个次级统计（目录数 / 变大 / 变小）；右侧 30 天面积趋势图，标出最大单日变化。
- 下方：左「目录变化榜」——变大、变小两段在同一张卡里同时可见（现状需要来回切换）；右「新增目录 / 消失目录 / 文件级明细（默认收起）」。
- 删掉：4 张等权 KPI 卡、卡片描边。

### 6.3 可回收

- **Hero**：左侧「可腾出」主数字 + 占当前目录比例；右侧构成条（开发缓存 / 重复副本）+ 两行图例。
- 下方两张卡：开发缓存（类别 + 文件数 + 条 + 大小 + 占比，可展开看说明与 Top 项）、重复文件（文件名 ×N + 条 + 可回收，可展开看每个副本）。
- 「统计只读，不会删除任何文件」从正文段落提升为顶栏的信任徽标。
- **自定义匹配**：设置里追加「额外视为开发缓存」的名称/通配后，命中项会作为「自定义匹配」类别排在开发缓存第一位，并入开发缓存合计；「忽略名称」会把它从自定义匹配、开发缓存 Top 项中移除，并从整组都命中的重复文件组里隐藏。匹配范围与后端一致——**当前目录的直接子项**。
- 实测（演示数据）：追加 `.turbo` / `*.psd` / `dump*` 三个模式后，`*.psd` 命中 3 个文件合成「自定义匹配 1.9 GB」，`.turbo` 因后端已识别而不重复计入，`dump*` 被忽略后重复组从 4 组降到 3 组。


---

## 7. 落地路线

原则：**先令牌，后结构，再细节**。每一步都能独立发布。

| 阶段 | 内容 | 涉及文件 | 风险 |
|---|---|---|---|
| 0 · 令牌 | 用 `tokens.css` 替换 `style.css` 的 `:root` 与两个主题块；`--tx-3` 全部改 `--tx-2`；热力色补 `-ink` | `src/style.css` | 低。纯变量，组件不动即可整体换肤 |
| 1 · 框架 | 标题栏 + 工具栏合并为 `CommandBar.vue`；图标栏加文字；状态栏归并为 3 组 | `App.vue` `TitleBar.vue` `Toolbar.vue` `IconRail.vue` `StatusBar.vue` | 中。需回归全部快捷键与窄窗口断点 |
| 2 · 文件表 | 4 列、30px 行、平静 / 热门占比条、「30 天变化」列、行内提示胶囊 | `FileTable.vue` `App.vue` `Treemap.vue` | 中。新增两次 IPC（目录历史），需缓存与「无快照」降级 |
| 3 · 增长 | 趋势图组件（SVG）、发散条榜、去掉 KPI 卡 | `GrowthView.vue` + 新 `Sparkline.vue` | 中。空态分支多（0 份 / 1 份 / 失败），要逐一保留 |
| 4 · 可回收 + 检查器 | 构成条、信任徽标；检查器 2 标签；重复 / 开发移出右栏 | `ReclaimView.vue` `RightPanel.vue` `Inspector.vue` `GrowthPanel.vue` `DuplicateFinder.vue` `DevAnalyzer.vue` | 中。右栏标签快捷键与托盘命令要同步改 |
| 5 · 打磨 | 命令面板、Toast、空态、动效、焦点环、紧凑密度档 | `CommandPalette.vue` `Toasts.vue` `style.css` | 低 |

**不需要后端改动。** 「30 天变化」列与趋势图都基于现有 `dir_history_list` / `dir_history_diff`。

### 验证方式

```bash
# 现有检查
cd src-tauri/app && npm run build && npm test

# 设计审计（Node 22+，无 npm 依赖；需要本机有 Chrome 或 Edge）
node docs/design/audit/run-audit.mjs \
  "file:///C:/project/FlashDir/docs/design/prototype/index.html#view=files&theme=dark" \
  out.json 1440 900
```

`out.json` 里是每个文本元素的对比度、裁切、重叠、列对齐、点击目标尺寸与像素统计。建议把它接进 CI，对三个主视图断言「对比度失败 0、无裁切、无重叠、列对齐误差 0」。

---

## 8. 验证结果与已知局限

### 8.1 审计结果（1440×900，另有 1200×800 / 1024×768）

| 状态（真实应用，mock IPC） | 文本元素 | 对比度失败 | 裁切 | 重叠 | 越界 | 点击目标 < 24px | JS 报错 |
|---|---|---|---|---|---|---|---|
| 文件 · 深色 | 223 | 0 | 0 | 0 | 0 | 0 / 37 | 0 |
| 文件 · 深色（未选中） | 206 | 0 | 0 | 0 | 0 | 0 / 33 | 0 |
| 文件 · 浅色 | 223 | 0 | 0 | 0 | 0 | 0 / 37 | 0 |
| 增长 · 深色 | 181 | 0 | 0 | 0 | 0 | 0 / 35 | 0 |
| 可回收 · 深色 | 167 | 0 | 0 | 0 | 0 | 0 / 41 | 0 |
| 检查器 · 目录 | 224 | 0 | 0 | 0 | 0 | 0 / 38 | 0 |
| 热图 · 深色 | 123 | 0 | 0 | 0 | 0 | 0 / 28 | 0 |
| 命令面板 | 238 | 0 | 0 | 0 | 0 | 0 / 34 | 0 |
| 全盘搜索 | 133 | 0 | 0 | 0 | 0 | 0 / 31 | 0 |
| 可回收 · 自定义匹配 | 168 | 0 | 0 | 0 | 0 | 0 / 41 | 0 |
| 设置 · 深色 | 295 | 0 | 0 | 0 | 0 | 0 / 75 | 0 |
| 设置 · 浅色 | 295 | 0 | 0 | 0 | 0 | 0 / 75 | 0 |
| 文件 · 1200×800 | 223 | 0 | 0 | 0 | 0 | 0 / 37 | 0 |
| 文件 · 1024×768 | 223 | 0 | 0 | 0 | 0 | 0 / 37 | 0 |
| 紧凑密度（26px 行） | 223 | 0 | 0 | 0 | 0 | 0 / 37 | 0 |
| 中性图标（设置项） | 223 | 0 | 0 | 0 | 0 | 0 / 37 | 0 |

对比现状（文件视图）：对比度失败 64 → 0，等宽字体占比 65% → 0%（路径除外），1px 边框 141 → 45，字号 6 级挤在 9–12px → 5 级 11–28px（+40px 主数字），字重 2 档 → 3 档。

### 8.2 局限

- 截图由无头浏览器生成，**我没有做人眼评审**——审美判断需要你看截图。建议先看 `shots/after/01-files-dark.png`、`04-growth-dark.png`、`06-reclaim-dark.png`、`02-files-light.png`。
- 原型使用合成数据（一个虚构的工作区），数字不代表真实机器。
- 原型未实现：虚拟滚动、真实 IPC、变更流水浮层、设置 / 关于弹窗。这些在现有代码里已有实现，提案只改它们的样式。
- 浅色主题的强调色（青柠）只作填充用；作文字时用 `--accent-text`（深橄榄），已验证 ≥ 4.5:1。

---

## 9. 截图索引

| 场景 | 现状 | 提案 |
|---|---|---|
| 文件 · 深色 | [before/b01-files-dark.png](shots/before/b01-files-dark.png) | [after/01-files-dark.png](shots/after/01-files-dark.png) |
| 文件 · 浅色 | [before/b02-files-light.png](shots/before/b02-files-light.png) | [after/02-files-light.png](shots/after/02-files-light.png) |
| 增长 · 深色 | [before/b03-growth-dark.png](shots/before/b03-growth-dark.png) | [after/04-growth-dark.png](shots/after/04-growth-dark.png) |
| 增长 · 浅色 | — | [after/05-growth-light.png](shots/after/05-growth-light.png) |
| 可回收 · 深色 | [before/b04-reclaim-dark.png](shots/before/b04-reclaim-dark.png) | [after/06-reclaim-dark.png](shots/after/06-reclaim-dark.png) |
| 可回收 · 浅色 | — | [after/07-reclaim-light.png](shots/after/07-reclaim-light.png) |
| 热图 | [before/b06-map-dark.png](shots/before/b06-map-dark.png) | [after/03-map-dark.png](shots/after/03-map-dark.png) |
| 命令面板 | [before/b05-palette-dark.png](shots/before/b05-palette-dark.png) | [after/08-palette-dark.png](shots/after/08-palette-dark.png) |
| 检查器 · 目录 | — | [after/09-inspector-dir.png](shots/after/09-inspector-dir.png) |
| 全盘搜索 | — | [after/10-search-dark.png](shots/after/10-search-dark.png) |
| 监听开关（浅色，开启态） | — | [after/11-watch-light.png](shots/after/11-watch-light.png) |
| 1200×800 | [before/01-files-dark.png](shots/before/01-files-dark.png) | [after/12-files-1200.png](shots/after/12-files-1200.png) |
| 1024×768 | — | [after/15-files-1024.png](shots/after/15-files-1024.png) |
| 设置 · 深色 | — | [after/16-settings-dark.png](shots/after/16-settings-dark.png) |
| 设置 · 浅色 | — | [after/17-settings-light.png](shots/after/17-settings-light.png) |
| 中性图标（设置项） | — | [after/18-icons-neutral.png](shots/after/18-icons-neutral.png) |
| 可回收 · 自定义匹配 | — | [after/19-reclaim-custom.png](shots/after/19-reclaim-custom.png) |
| 设置 · 可回收段（深色） | — | [after/20-settings-reclaim.png](shots/after/20-settings-reclaim.png) |
| 设置 · 可回收段（浅色） | — | [after/21-settings-reclaim-light.png](shots/after/21-settings-reclaim-light.png) |
| 关闭确认框（首次关闭） | — | [after/22-close-dialog.png](shots/after/22-close-dialog.png) |
| 设置 · 启动与窗口 | — | [after/23-settings-startup.png](shots/after/23-settings-startup.png) |

---

## 10. 落地清单（实际改动）

### 10.1 新增 / 重写

| 文件 | 变化 |
|---|---|
| `src/style.css` | 全量重写：深/浅两套令牌（含 `data-theme="auto"` 跟随系统）、基础组件、布局、所有视图类；文件行高 30px、表头 34px、命令栏 44px、状态栏 28px |
| `src/components/CommandBar.vue` | **新增**：标题栏 + 工具栏合并为一行（面包屑可双击编辑、统一输入框、列表/热图、扫描、更多菜单） |
| `src/components/IconRail.vue` | 重写：三个主视图加文字标签 + 监听/目录树/检查器开关 + 主题/设置 |
| `src/components/FileTable.vue` | 重写：7 列 → 4 列（名称含提示胶囊 / 大小 + 占比 / 30 天变化 / 修改时间）；占比条「平静 / 热门」两级 |
| `src/components/GrowthView.vue` | 重写模板：主数字 + 30 天趋势图 + 变大 / 变小两段榜 + 新增 / 消失 / 文件级明细；脚本逻辑原样保留 |
| `src/components/ReclaimView.vue` | 重写模板：可腾出主数字 + 构成条 + 开发缓存 / 重复文件两张卡；新增「自定义匹配」类别（来自设置，并入开发缓存合计）与「忽略名称」过滤 |
| `src/components/Inspector.vue` | 重写：主数字 + 属性 + 4 个动作 + 同目录大文件 |
| `src/components/RightPanel.vue` | 重写：6 标签 → 检查 / 目录 两标签 |
| `src/components/DirOverview.vue` | **新增**：目录总量 + 30 天走势 + 最大文件 + 文件级快照（内嵌 SnapshotCompare） |
| `src/components/Sparkline.vue` | **新增**：SVG 趋势线（面积渐变、起止点、最大单日标注、随净变化取向着色） |
| `src/composables/useSettings.js` | **新增**：设置的单一持久化源（`localStorage: flashdir.settings.v1`），字段收敛、取值校验、恢复默认 |
| `src/utils/pattern.js` | **新增**：自定义匹配的名称/通配求值与多行文本解析（`*` 通配、无 `*` 精确匹配、去重限长） |
| `src/components/SettingsPanel.vue` | **新增**：设置面板（启动与窗口 / 外观 / 文件视图 / 搜索 / 可回收 / 增长与监听 / MCP），共 7 组 24 行 |
| `src/components/Icon.vue` | 图标改为显式描边（`class="ic"` + `fill/stroke` 属性），默认取绿色（`--icon-ink`），设置里可切回中性 |
| `src-tauri/icons/*` | 应用图标（窗口/任务栏/托盘/Store）全部按新强调色 `#d3fb58` 重新光栅化；`tray-watching-32.png` 为监听态变体 |
| `src/components/{DirTree,Treemap,StatusBar,CommandPalette,SearchResults,ChangeStream,SnapshotCompare,Toasts,UiModal,ContextMenu}.vue` | 模板 + 样式迁移到新令牌与新类名 |
| `src/App.vue` | 新骨架；新增 `deltaMap` 加载（`dir_history_list` + `dir_history_diff`）；面板标签与快捷键改为新映射；`Ctrl+F` 指向新的统一输入框 |

### 10.2 删除

`TitleBar.vue`、`Toolbar.vue`（并入 CommandBar）；`GrowthPanel.vue`（能力归「增长」主视图）、`DuplicateFinder.vue`、`DevAnalyzer.vue`（能力归「可回收」主视图）。

### 10.3 验证

- `npm run build` 通过（产物 160.79 kB JS / 44.98 kB CSS，gzip 53.05 / 8.28 kB）。
- `npm test` 通过（3/3，`useGlobalSearch` 回归用例未受影响）。
- 12 个状态的设计审计全绿（见 8.1）：对比度、裁切、重叠、越界、点击目标、JS 报错。
- 图标审计：场景内 **91 / 74 / 88 个图标全部为描边式**（`fill:none`、`stroke:currentColor`、`stroke-width:1.5`），颜色随上下文（品牌=强调色、主按钮=深色墨、正文图标=`--tx-2`），浅色主题下自动改用 `--accent-text`（深橄榄）。
- 帧结构实测：命令栏 44 · 图标栏 60 · 目录树 232 · 主区 836 · 检查器 312 · 状态栏 28（1440×900）；1200×800 下目录树 208 / 检查器 288，文件表列宽自动收窄。

### 10.4 仍待人工确认

- 视觉审美需要你看一眼：`shots/after/01-files-dark.png`、`03-map-dark.png`、`04-growth-dark.png`、`06-reclaim-dark.png`、`02-files-light.png`。
- 监听提示条（黄色横条）只在**真的收到变更事件**时出现；静态截图里只能看到图标栏的监听开关。
- 深色 / 浅色 / 跟随系统三种模式都已接线；「跟随系统」在系统切浅色时取浅色令牌（已用 CDP 模拟 prefers-color-scheme 验证）。

### 10.5 设置项清单（全部真实生效）

设置入口：命令面板「设置」、图标栏底部齿轮。界面设置保存于 `localStorage` 的 `flashdir.settings.v1`；窗口/托盘偏好保存于 `~/.flashdir/ui-prefs.json`（关窗决策发生在 Rust 侧，WebView 可能已销毁）；MCP 端点仍由后端持久化。

| 分组 | 选项 | 取值 | 生效位置 |
|---|---|---|---|
| 启动与窗口 | 开机自启 | 开 / 关 | 后端 `autostart`：写 HKCU Run 键 |
| 启动与窗口 | 关闭主窗口时 | 每次询问 / 最小化到托盘 / 直接退出 | 后端 `ui_prefs`：`CloseRequested` 分支 |
| 启动与窗口 | 托盘显示监听状态 | 开 / 关 | 后端 `apply_tray_watch_state`：图标 / tooltip / 菜单行 |
| 外观 | 主题 | 跟随系统 / 深色 / 浅色 | `useTheme` → `data-theme` |
| 外观 | 图标颜色 | 绿色（默认）/ 中性 | `html[data-icons]` → `--icon-ink` |
| 外观 | 行密度 | 舒适 30px / 紧凑 26px | `html[data-density]` → `--row-h` |
| 外观 | 行内提示胶囊 | 开 / 关 | FileTable `showHints` |
| 文件视图 | 每页条数 | 100 / 200 / 500 / 1000 | App `pageSize` + 重新分页 |
| 文件视图 | 默认排序 | 大小↓ / 大小↑ / 名称 / 时间↓ | App `sortConfig` 初始值与联动 |
| 文件视图 | 「30 天变化」列 | 开 / 关 | FileTable 三列/四列两套布局 |
| 搜索 | 结果上限 | 20–500 | 命令面板 `global_search` limit |
| 搜索 | 结果排序 | 相关度 / 体积 / 名称 | 命令面板与全盘搜索结果重排 |
| 搜索 | 包含目录 | 开 / 关 | 两处搜索结果过滤 |
| 搜索 | 输入防抖 | 0–1000 ms | 公共字段过滤与命令面板 |
| 可回收 | 重复文件最小体积 | 0–1024 MB | `find_duplicates` 的 `minSize` |
| 可回收 | 隐藏较小的开发缓存类别 | 0–1024 MB | 类别列表过滤 |
| 可回收 | 隐藏较小的重复组 | 0–1024 MB | 重复组列表过滤 |
| 可回收 | **额外视为开发缓存（自定义匹配）** | 每行一条名称/通配，最多 40 条 | ReclaimView 合成「自定义匹配」类别并计入开发缓存合计 |
| 可回收 | **忽略这些名称** | 每行一条名称/通配 | 从自定义匹配、开发缓存 Top 项、整组命中的重复组中排除 |
| 增长 | 默认范围 | 7 / 30 / 90 天 | GrowthView 初始 `rangeMode` |
| 监听 | 轮询间隔 | 2–60 s | `watch_start` 的 `intervalSecs` |
| MCP | 启用端点 / 端口 / 地址 | 1024–65535 | 后端 `set_mcp_settings` |

新增一个设置的成本：`useSettings.js` 的 `DEFAULTS` + `normalize()` 加字段 → `SettingsPanel.vue` 加一行 → 在消费点读 `settings.x.y`。

### 10.6 窗口与托盘（本次新增）

| 能力 | 实现 | 关键不变量 |
|---|---|---|
| 关闭主窗口：询问 / 托盘 / 退出 | `ui_prefs::close_action()` 在 `WindowEvent::CloseRequested` 里分支；「询问」= `prevent_close` + `emit("close-requested")`，界面弹框后调 `hide_to_tray` / `quit_app` | 决策必须在 Rust 侧读：那一刻 WebView 可能已销毁，让前端临时决定既不可靠也闪烁 |
| 首次关闭的选择框 | 默认 `closeAction = ask`，所以「首次关闭」天然出现；勾选记住后写回 `~/.flashdir/ui-prefs.json` | 偏好文件解析失败一律回默认，不能因为手改坏了导致程序起不来 |
| 托盘监听状态 | 监听开关变化 → `tray_set_watch_state(watching, path)` → 换图标（右下角强调色圆点）、改 tooltip、改菜单首行文案 | 图标 / tooltip / 菜单三处由一个函数统一刷新，避免三份状态漂移 |
| 开机自启 | `autostart.rs` 直接读写 `HKCU\…\Run` 的 `FlashDir` 值，不引入插件 | 路径必须加引号（Program Files 带空格）；只删自己那一条；指向当前 exe 才算「已启用」 |

审计（本轮）：「关闭确认框」211 文本元素 / 对比度 0 失败 / 小目标 0；「设置」295 文本元素 / 0 失败 / 0 小目标；文件、增长、可回收、1200×800 均 0 问题。前端新增 7 个回归用例（自定义匹配 4 个 + 设置收敛 3 个），`npm test` 共 10 项全过。