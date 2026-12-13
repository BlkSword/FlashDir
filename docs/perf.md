# 性能基准与优化记录

本文记录 FlashDir 的**可复现性能基准**、每项优化的前后对比，以及测量口径上的坑。
所有数字都在 release 下、用本机真实数据测得，不使用合成数据（除注明者）。

## 1. 怎么跑

```powershell
cd src-tauri

# 单元测试（含正确性回归）
cargo test --lib

# 基准：全部 ignored 基准
cargo test --release --lib -- --ignored --nocapture bench

# ⚠️ 基准必须**按名字单独跑**：
#    测试框架会并行执行多个 ignored 基准，彼此争抢 CPU/磁盘/页缓存，数字会互相污染
#    （实测同一基准并行跑时 load_global_index 从 2.3s 变成 14.5s）。
cargo test --release --lib -- --ignored --nocapture bench_search_pagination
cargo test --release --lib -- --ignored --nocapture bench_real_global_search
cargo test --release --lib -- --ignored --nocapture bench_blob_disk_form
cargo test --release --lib -- --ignored --nocapture bench_index_io_does_not_block_dir_cache
```

### 测量口径（务必先读，否则会得出错误结论）

| 事项 | 说明 |
|---|---|
| 串行 vs 并行 | 基准里手写的 A/B 循环是**串行逐条**；而真实查询 `search_internal` 走 rayon 并行（本机约 8×）。两者**不能直接比较**：串行 800ms ≈ 查询级 100ms。 |
| 页缓存冷热 | 同一份 370MB blob：热页缓存读取 ~100ms，冷页缓存（重启后首次）**~17.2s**。跨机器/跨次比较必须说明冷热。 |
| 单次运行波动 | 同机重复测量波动可达 ±20~30%（例：`dir:windows` 出现过 90ms 与 118ms）。判定优化是否成立要看**同一批次内的 A/B**，不要拿不同批次的两个数对比。 |
| 索引在被并发修改 | 桌面端在运行时其后台线程每 5 分钟做一次 USN 增量同步，会**持续改写持久化索引**。实测同一台机器上索引条目数在几十分钟内从 3,104,835 漂到 3,106,896。要拿到可比数字，要么确认桌面端已退出，要么接受条目数会变并在报告里注明。 |
| K 的影响 | top-K 的 K 直接决定"命中数百万条"时的成本，见下表。**为后续翻页预先放大 K 是错的**（曾因此让首屏 24ms→155ms）。 |

### 测试数据（本机）

| 项 | 值 |
|---|---|
| 持久化全局索引 | 3,104,860 条 |
| 目录缓存 blob（`C:/`，最大一份） | 370.6 MB / 1,931,004 条 |
| 缓存库 | `~/.flashdir/cache_v2.db`（约 1GB） |

## 2. 优化前后对比

### 2.1 检索（global_search）

| 场景 | 优化前 | 优化后 | 备注 |
|---|---|---|---|
| 连续加载 10 页（每页 1000） | 215 ms | **1.16 ms** | 新增按索引代次失效的查询结果缓存 |
| 越界翻页 offset=5万 / 20万 | 21.7 / 21.8 ms | **600 ns / 200 ns** | 缓存已含全部命中 |
| 首屏单页 | 20.1 ms | 23.5 ms | 缓存 miss 那一次的代价（+17%），换后续翻页免费 |
| `report*`（首字符桶快路径） | 3.6 ms | 3.6–13 ms | 分桶设计本身有效；数字波动大 |
| 全量扫描地板（条件永不命中） | 24.4 ms（**口径错误**） | **7.8–8.3 ms** | 旧基准写的是 `size:>1PB`，而单位只支持到 TB → 未知单位被当 1 字节，实际匹配了全部条目，测的根本不是地板 |
| CJK 包含匹配（3,104,860 条） | 509.9 ms | **318.2 ms（−37.6%）** | 去掉逐条 `to_lowercase` 分配；另两次运行 424.5→306.8、372.4→264.3 |
| ASCII 路径包含（`dir:`/`PathText` 热点，串行） | 789–829 ms | 待 `path_ascii` 落地后逼近 **510 ms** 下限 | 窗口扫描 510ms 是下限；差额来自每条路径一次 `is_ascii()` 全串扫描 |
| 索引内存构建（3,104,862 条） | 2.2687 s | **0.6630 s（−70.8%）** | 并行构建 `by_path`/`name_index` + 预分配 arena |

K 敏感度（命中 310 万条的查询，实测）：

| K | 耗时 |
|---|---|
| 500 | 21.7–28 ms |
| 5,000 | 74.5–88.7 ms |
| 50,000 | 244.5–282 ms |

### 2.2 目录缓存与索引持久化（disk_cache / scan）

| 场景 | 优化前 | 优化后 | 备注 |
|---|---|---|---|
| blob 体积（`C:/`，193 万条） | 388,594,345 B | **308,364,528 B（−20.6%）** | 只落盘不可派生字段（`BLOB_VERSION` 2→3） |
| blob 解码（同批 193 万条，取最小值） | 818.5 ms | **545.8 ms（−33.3%）** | 含 rayon 并行派生 `name`；并行 38.1ms vs 顺序 349.6ms |
| blob 原始读取 370.6 MB | 冷 17.2 s / 热 100 ms | 未变（分片是下一步） | 磁盘带宽瓶颈 |
| 索引载入期间目录缓存延迟 | 旧单锁最大 1491 ms | **最大 0.2 ms / 平均 0.011 ms**（112,736 次采样） | 索引改用独立 SQLite 连接；旧值由临时绕过索引连接测得 |
| `load_global_index` 310 万行 | 2.55 s | 2.47 s（−3.1%） | 微优化，收益有限 |

> `BLOB_VERSION` 升到 3 后，磁盘上旧的 v2 blob 会被版本校验判为未命中 →
> **每个目录首次访问会重扫一次**并写成新格式。这是有意取舍（避免写迁移代码）。

### 2.3 索引常驻内存（P2 内存局部性的 before 基线）

`bench_index_memory`（3,105,150 条，逻辑占用，不含分配器元数据）：

| 组成 | 占用 | 每条约 |
|---|---|---|
| arena（`size_of::<IndexEntry>()` = 72B） | 213.2 MB | 72 B |
| `path` 的 String capacity | **349.8 MB** | 118 B |
| `name_lower` 的 String capacity | 75.9 MB | 26 B |
| **合计（逻辑）** | **638.9 MB** | **216 B** |

- 分配器元数据另计：每条约 3 个分配块（arena 批量分配 + 2 个 String），
  mimalloc 每块约 16B 头 → 约 48 B/条，即再 +150 MB 量级。
- **路径本身占了一半以上**（350/639 MB），这正是"目录前缀驻留"的优化空间：
  同一目录下的条目共享长前缀，改成 `(目录 id: u32, 文件名)` 理论上能省下大部分，
  但 `entry.path` 被过滤、`is_same_or_child`、前缀删除、blob 往返、前端序列化
  等大量代码直接消费，属深度重构，需要独立一轮。
- `name_lower` 按需派生可省 75.9 MB，但它是 `Text`/`Name` 过滤的热路径（每条目都要
  `contains`），改成每次重算会拖慢查询 —— **不建议**为省内存牺牲查询速度。
- **非 ASCII 路径 164,215 条（5.3%）**：这 5.3% 就是 `contains_ignore_case` 里
  Unicode 折叠回退（`to_lowercase()`）无法移除的原因 —— 移除会让西里尔/土耳其语
  等路径漏掉命中。实测这部分回退占 `dir:` 类查询成本约 71ms（见 2.1 与第 3 节）。

**已落地：`name_lower` 改用内联 `CompactString`**（`SmartString<Compact>`，内联 ≤23 字节）。
`name_lower` 是小写文件名（通常远短于路径），原本为每条做一次堆分配；`CompactString` 与
`String` 同为 24 B，所以内联收益**不换来 arena 膨胀**（有断言测试钉住 `<=72B`）：

| 指标 | 前 | 后 |
|---|---|---|
| `size_of::<IndexEntry>()`（arena） | 72 B | **72 B（零代价）** |
| `name_lower` 堆占用 | 123.6 MB | **73.7 MB（−40.4%）** |
| 堆口径合计（含 16 B/块分配器头） | 735.7 MB | **686.2 MB（−49.9 MB ≈ −6.8%）** |
| 内联命中率 | — | **68.6%**（2,138,284/3,116,328） |

文本查询（12 before / 18 after 样本均值）：`report` −11.8%、`ab` −10.2%、`node_modules`
−10.8%、`readme.md` −10.1%、`*.pdf` −19.2%、`ext:zip size:>10MB` −15.3%；
对照组（不碰 `name_lower`）`size:>1GB` +0.5%、`dir:windows` +1.4% → 提速不是全局漂移。

**口径提醒**：内联 `CompactString` 的 `.capacity()` 恒返回 23（MAX_INLINE），与 `String`
不可比。因此 `bench_index_memory` 现在**同时打印两种口径**（裸 capacity 与堆分配字节数），
判断收益只看**堆口径**（否则会看到"内存反而涨了"的假象）。

### 2.4 其它实测（未优化，供参考）

| 场景 | 耗时 |
|---|---|
| 聚合目录大小 40 万条 | 47.4 ms |
| 按大小排序 40 万条 | 14.7 ms |
| `format_size` × 40 万 | 41.1 ms |

## 3. 被实测证伪的尝试（不要重复）

| 尝试 | 结果 | 原因 |
|---|---|---|
| 给字节窗口匹配加"首字节大小写两态定位" | **828 ms**（比原 510 ms 更慢） | needle 首字节 `w` 在 Windows 路径里极常见，过滤率低；逐位置分支还引入不可预测跳转。std 的 `windows().any(eq_ignore_ascii_case)` 已足够好。 |
| `Vec::with_capacity(COUNT(*))` 预分配索引 Vec | 未采用 | `COUNT(*)` 自身 0.5s，大于省下的搬运开销 |
| SQLite `mmap_size=2GB` + `cache_size=256MB` | 无收益（3.0–3.6s 噪声内） | — |
| `path` 也改成 `CompactString`（或 `Box<str>`） | 否决（省不下任何东西） | 实测 `path` 的 capacity 合计 **== 长度合计（冗余 0.0%）**，≤23 B 可内联的路径仅 **0.603%**（18,786/3,116,328）→ 换表示无收益，却要在 `format!`/`into_owned()` 等多条生产路径上加转换。路径内存（350 MB，占逻辑占用一半以上）只能靠"目录前缀驻留"解决 |
| `path` 改为 `(dir_id, name)` + 目录表（`StoredEntry` + `DirTable`，`IndexEntry` 变按需拼出的视图） | 否决（`dir:` **+22%**，且无法证明内存收益） | arena 换 `StoredEntry` 后 `IndexEntry.path` 变成现场拼接：**`dir:` 类查询要整条路径，最吃亏** —— 实测 `dir:windows` 74.78 → **90.88 / 91.92 ms（+22%）**，`a` 35.31 → 42.69/42.04、`report` 17.58 → 19.86/20.35；**内存收益确实达成**：把基准口径改为 `StoredEntry` arena + 目录表 + 文件名堆占用后实测 **686.3 MB → 350.0 MB / 118 B·条（−49%）**（arena 214.0 + 目录表 47.8（427,147 个目录）+ 文件名 73.7 + 目录哈希 14.4）；先前"686.6 MB 与改造前一字不差"是口径失效所致（量到了按需拼出的临时视图）。`dir:` 在**六种**变体（全路径 tie-break 逐字节／memcmp、`(dir_id,name)` tie-break、无 tie-break、冷路径重排、needle 预分析上提）下都稳定 **+19~28%**（before 66.5–77ms vs after 83.5–93ms，区间不重叠），代价定位为**分段路径匹配本身**（每条目 1 次目录表查表 + 两段扫描），另索引构建 673 → 1251~1743 ms；`a` −2~13%、`NOT *.tmp` −6~13% 反而更快。**因此被否决的是"用 `dir:` +19~28% 换 −49% 内存"这一取舍本身，而不是"优化失败"** —— 20% 阈值是预先设定的，最终取舍待用户决定。WIP 保留在 `git stash@{0}` 可复查 |
| `dir:` 加速：段倒排索引 / 逐条位图预过滤 | 否决（典型 needle 1.8x、长路径片段 3.0x；理论上限仅 ~5–6x） | 实测 `dir:windows` 的真实命中率本就占 14.91%（完美索引也只能把候选降到 14.91%）；段倒排需 **33.66M postings / ≥128MB**，且 postings 存 arena 下标后**每次 `swap_remove` 都要修正**（静默错结果的不变式）；4B/条位图正好塞进 `IndexEntry` 现有 padding（零额外内存）但只值 **1.0–1.2x**；8B/条（+23.8MB）才 1.9–3.0x。判据测试已就位：`tests_regression::dir_query_equivalence_under_random_mutations`（随机变异 + 暴力参考对拍，且已验证"有牙"） |

## 4. 待办与预期收益

| 项 | 预期 | 风险/前置 |
|---|---|---|
| `path_ascii` 标记，免掉逐条 `is_ascii()` | `dir:`/`PathText` 串行 789→~510ms（查询级 ~100→~65ms） | 需迁移约 18 个 `IndexEntry` 构造点；必须证明语义不变（西里尔/德语等 Unicode 折叠仍要命中） |
| 真正的 `dir:` 段索引 | `dir:X` 降到个位数 ms | 需维护"父目录→子条目"邻接表，**每条 USN 删除/改名都要同步**；邻接表陈旧会静默返回错误结果，必须有专门测试 |
| blob 分片（按子目录，每片 ≤8–16MB） | 冷读 17s → <0.5s；变更不再整块重写 370MB | 落盘格式 + 淘汰粒度 + 迁移，改动最大 |
| 索引内存布局（目录前缀驻留） | 路径占 **350 MB**（逻辑占用的一半以上）；`name_lower` 内联已完成（−50 MB） | 深度重构：`entry.path` 被过滤、前缀删除、blob 往返、前端序列化直接消费；表示层面的捷径已被实测排除（见第 3 节）。基线见 2.3 |
| USN 增量就地更新 | 单条变更不再重算全部祖先体积、不重写整份 blob | 与 blob 分片联动 |
| `global_index` 4 个只写不读列（约 496MB） | 表 −24.6%、库 −19.3%、载入 −14.5% | **已并入 main**，见 4.1 |

### 4.1 已并入：`global_index` schema 收拢（迁移移到"重建索引"路径）

复核确认 `name`/`ext`/`drive`/`created_at` 在 `global_index` 上无任何生产读取方
（`name_lower` 亦已改为由 `path` 派生），因此收拢为 `path, size, is_dir, mtime`。
在**真实库的副本**上实测（`FLASHDIR_CACHE_DB` 指向副本，真实库全程只读）：

| 指标 | 迁移前 | 重建后(未 VACUUM) | +VACUUM |
|---|---|---|---|
| `global_index` 表 | 549.4 MB | 414.5 MB | 414.5 MB（−24.6%） |
| DB 文件 | 995.4 MB | 1854.9 MB（**+86.5%**） | **803.8 MB（−19.3%）** |
| 载入 | 2.269 s | 1.773 s | **1.941 s（−14.5%）** |

**关键发现**：重建表 + 改名**不会**回收文件空间（老表页只进 freelist，SQLite 提交时不
truncate），必须补 `VACUUM`，否则首次迁移会把库从 995MB 撑到 **1.85GB**。

**最终落地方案（消除启动冻结）**：
1. **启动路径只留 `CREATE TABLE IF NOT EXISTS`**：老库上是 no-op（SQLite 只读 schema、
   不碰数据页），实测 `DiskCache::open` 从 **53.3s → 1.31ms**，schema 与 b-tree 根页均未变。
2. **写路径按列集合自适应**（每实例探测一次并缓存）：老库照 9 列写、新库只写 4 列，
   调用方语义不变 —— 因此老库**不迁移也能继续读写**，启动期不再需要迁移。
3. **收拢搬到 `save_global_index_stream`**（用户主动"重建索引"才会走到）：该函数本就要
   清空整表全量重灌，直接 DROP + CREATE 即可（无需拷 9 列），DDL 参与事务可整体回滚；
   提交后事务外补 VACUUM。

**当初不并入的原因，及其解决情况**：
1. ~~42s 窗口冻结~~ → **已解决**（启动 1.31ms，且不动老库 schema）。
2. **不可逆**（仍存在）：收拢后无回滚路径，恢复只能删库重建整份索引。
3. **破坏降级**（仍存在）：收拢后旧构建（≤3.5.1）的索引写入会失败（其 INSERT 显式列出
   被删掉的列），表现为"持久化失败"日志 + 索引不再落盘，内存搜索不受影响。属本项目既有
   做法（3.5.0 已发生过磁盘缓存格式变更），但必须写进版本说明。
4. ~~启动期 2.7GB 峰值~~ → 已推迟到重建路径（用户主动触发）。

**建议改造方向**：迁移放后台线程 + 迁移完成前暂缓索引写入（或让写入按表结构自适应、
永不迁移，只在新建库/用户主动重建索引时使用新 schema），并把 VACUUM 延后到空闲时。
| 索引重建单事务期间的 `SQLITE_BUSY` | 消除目录缓存写失败 | 需分块事务（牺牲重建原子性）或调大 busy_timeout，属产品取舍 |

### 4.2 剩余两项的具体做法（交给下一轮/下一个会话，避免重走弯路）

#### (a) P2 剩余：目录前缀驻留，攻那 350 MB 路径内存

现状（见 2.3）：逻辑占用里 `path` 350 MB、arena 214 MB、`name_lower` 74 MB（内联已做完）。
表示层面的捷径已实测排除（第 3 节），**只能改结构**。做法要点：

1. **先写判据测试，再改实现**（沿用 `dir:` 那次的做法，这是本仓库已验证有效的模式）：
   建索引 → 随机变异（upsert/替换/`remove_by_path`/批内重复/前缀子树删除）→ 每步与
   **独立暴力参考模型**对拍：`search_with_filter` 各类查询的命中集合、顺序、命中总数、
   `entries_len` 全部一致。判据没过就不许改实现。
2. `IndexEntry` 存 `(dir_id: u32, name: CompactString)` 而非完整 `path`：
   - 新增目录表 `dirs: Vec<Box<str>>` + `dir_of_path: HashMap<u128, u32>`（哈希→dir_id），
     路径由 `dirs[dir_id] + '/' + name` **按需拼接**；
   - 需要真实路径的地方按代价分三类处理：**热路径**（`Text`/`Ext`/`Size`/`Mtime`/`Type` 过滤、
     `name_lower` 比较）继续用 `name`/`name_lower`，完全不需要拼路径；
     **中等**（`Dir`/`PathText` 包含匹配）需要遍历祖先段——可在 `dirs` 表上逐级向上走，
     不必每次拼全串；**冷路径**（命中后返回前 `limit` 条、`is_same_or_child`、前缀删除、
     blob 往返、前端序列化）才真正拼接。
3. **`swap_remove` 是正确性核心**：`remove_path_internal` 会把末位条目搬到被删位置。
   只存 `dir_id`（不存下标）的布局天然免疫这一搬迁——这是选它而不是"段倒排 postings"的
   主要原因（后者必须修正所有引用末位下标的 postings，见第 3 节）。
4. 预期收益上界：路径内容 350 MB 里目录前缀部分（可由 `dirs` 表共享）保守估计能省
   150–250 MB；代价是冷路径拼接的分配。**先用 `bench_index_memory` 量 before，再决定值不值**。

⚠️ **改布局后 `bench_index_memory` 会失效（必须同步改造它，否则会得出反结论）**：
一旦 `IndexEntry` 变成"按需从目录表拼出来的视图"（例如 `IndexEntry::from_stored(&DirTable, ..)`）、
而 arena 里实际存的是 `StoredEntry{dir_id, name}`，那么 benchmark 里
`entries.iter().map(|e| e.path.capacity())` 量到的是**每次现场拼出来的临时 String**，
既不是真实常驻，还自带分配开销——实测会出现"堆口径合计 686.6 MB / 231 B 每条、
与改造前完全一致"的假象（数字一字不差正是"量错了对象"的信号）。
**正确做法**：改为直接统计 `StoredEntry` arena（`size_of::<StoredEntry>() × n`）+
`DirTable`（`dirs` 的字符串长度与容量 + `dir_of_path` 哈希表规模）+ `name` 的堆占用，
并**同时**给出改造前的等价口径（谁都不含临时视图）；两者必须口径一致才可比。

#### (b) P2 USN 增量就地更新：先解决"能不能验证"，再谈实现

**当前环境不具备验证条件**（这是它一直没动的唯一原因，不是难度）：
`MftScanner::open(r"\\.\D:")` 直接返回"需要管理员权限"，`bench_mft_streaming` 自行跳过，
因此 `try_usn_incremental_update` 这条路径在本机**完全跑不起来**。而它恰是刚修过
"跨批失配丢子树"的正确性热点，**不接受只靠代码审查的改动**。

动手前置条件（缺一不可）：
1. 管理员权限 + 真实 NTFS 卷；
2. 能生成真实改名/删除/追加序列（脚本即可：建目录树 → 改名 → 删子树 → 追加数据）；
3. 把"纯逻辑部分"抽成可单测的函数（例如 `apply_delta_to_items(&mut Vec<Item>, &[Change])`），
   先对拍"就地更新"与"重建整份"的结果一致，再把外层接进 USN 流程。

现状成本（供评估收益）：任何一条变更都会克隆全量条目进 `HashMap`、重算所有祖先体积、
重新排序、整块重写 blob（`C:/` 一份 370 MB）——这是 `MAX_USN_CHANGES=1200` 阈值与
"约 1.67ms/条"的来源。就地化后应能降到"只改受影响的条目 + 沿父链增量更新体积"。

## 4.3 检索链路优化（3.5.6）

三项改动，全部不改语义（结果集与命中判定不变），只改「谁先算、算几次、在哪个线程算」。

| 改动 | 位置 | 原理 |
|---|---|---|
| 本地目录过滤并行化 | `commands.rs` `scan_directory_paged` | 过滤整份目录结果（百万级）是**每次按键**都要付的成本，旧实现是串行 `for`。改 `par_iter()`，`IndexedParallelIterator::collect` 保序，维持「已按 size 降序」的隐式不变量与分页顺序 |
| needle 大小写特征预编译 | `SearchFilter::new` + `contains_ignore_case_known_ascii_pre` | `has_cased_char(needle)` 的答案在整次查询里是常量，旧实现每条目算一次（310 万条 = 310 万次白算） |
| 条件按求值成本重排 | `sort_filters_by_cost` | AND 可交换，顺序只影响短路位置。按 `type/size/mtime`(O(1)) → `ext` → 文件名级 → 整条路径 → 通配 排序。低成本的先算在期望上弱优：全放行也只多一次整数比较 |
| 命中总数封顶 | `TOTAL_COUNT_CAP`（100 万） | 总数只用于文案，不参与排序分页。超过封顶后停止累加，IPC 返回 `totalCapped: true`，界面显示「N+」 |

### 契约与测试

- `test_filter_order_is_cost_based`：固定「按成本升序」这条契约，防止昂贵的路径扫描被排回 O(1) 谓词之前。
- `test_filter_order_does_not_change_matching`：同一组条件正序 / 逆序对同一批条目判定必须一致（重排不得改变语义）。
- 既有 `search_semantics_equivalence_under_random_mutations`、`dir_query_equivalence_under_random_mutations` 继续覆盖随机变异下的结果等价。
- 解析顺序相关的老断言（`test_parse_search_filter_text_and_ext` / `_mtime_and_dir`）改为集合语义 + 新契约断言，不再依赖书写顺序。

### 基准

`bench_search_optimizations`（默认 ignored，需 `cargo test --release --lib -- --ignored bench_search_optimizations --nocapture`）
在 100 万条合成索引上直接对比：串行 vs 并行过滤、成本序 vs 逆序、以及几个典型查询的端到端耗时。

### 明确不做的

| 想法 | 结论 | 原因 |
|---|---|---|
| `ext:` 扩展名倒排 | 未采用（按需求取舍：不用内存换速度） | 能把这类型查询降到 <1ms，但需在 upsert/删除/载入/USN 增量四处维护 postings 不变式 |
| Top-K tie-break 改哈希指纹 | 未采用 | 分数已含 `size`（`base + entry.size`），而体积几乎总是不同 → 整数比较已足够，字符串 tie-break 极少触发，收益接近 0 |
| n-gram 子串索引 | 不建议 | 维护成本与 `dir:` 段倒排同级（数千万 postings），而 contains 当前地板仅 8ms |

### 实测（release，100 万条合成索引）

`bench_search_optimizations` 的对照结果 —— 同一批数据、同一次运行内直接比较新旧行为：

| 场景 | 旧行为 | 新行为 | 加速 |
|---|---|---|---|
| 本地目录过滤（100 万条，`report`） | 串行 31.6 ms | 并行 9.0 ms | **3.5x** |
| 条件顺序 `report ext:zip size:>1GB` | 逆序 9.8 ms | 成本序 2.0 ms | **4.8x** |
| 条件顺序 `dir:node_modules report size:>1GB ext:rs` | 逆序 33.2 ms | 成本序 2.3 ms | **14.7x** |
| 端到端 `report` K=60 | — | 11.0 ms（命中 125,004） | — |
| 端到端 `report` K=1000 | — | 13.5 ms | — |
| 端到端 `dir:node_modules` K=60 | — | 35.0 ms（命中 142,856） | — |
| 端到端 `size:>1GB ext:zip` K=60 | — | 3.3 ms | — |

> 注：合成索引的条件分布（`size:>1GB` 命中 0 条）比真实索引更"选择性"，因此重排收益偏乐观；
> 真实盘上带体积/类型条件的查询预期落在 1.5–5x。并行过滤的 3.5x 与数据分布无关，只取决于核数。

### 验证状态

| 项 | 结果 |
|---|---|
| `cargo test --release --lib` | **163 通过 / 0 失败**（含两条新契约测试） |
| `bench_search_optimizations` | 已运行，见上表 |
| 前端构建 | `index-Dgj0SbDZ.js` / `index-iU74-6FM.css` |
| 二进制 | `flashdir.exe` 11.29 MB · `cli.exe` 3.51 MB（内嵌当前前端，`--selftest` 13 项通过） |

> 清理记录：删除 `target/debug`（1.71 GB）与 `target/release` 中间产物后，C 盘可用从 2.15 GB 回升到 3.91 GB，
> 全量重编后剩余 3.47 GB。
