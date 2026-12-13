// 全局文件搜索索引管理器
//
// 复用 fs::try_mft_scan 扫描所有 NTFS 卷，构建常驻内存索引，
// 支持按文件名毫秒级跨盘搜索（Everything 式）。索引构建一次后常驻，
// 后续搜索仅为内存过滤；刷新通过 global_search_ensure_index / refresh 全量重建。

use std::collections::{BinaryHeap, HashMap};
use std::sync::mpsc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use parking_lot::{Mutex, RwLock};
use rayon::prelude::*;
use serde::Serialize;

use crate::scan::CompactString;

/// 索引中的一项（绝对路径）。
///
/// 存储态只保留 path + name_lower（匹配必需）：
/// - `name` 由 path 派生（序列化给前端时现算），省掉 114 万次 String 分配；
/// - `ext` 在 `ext:` 过滤时从 name_lower 现算。
#[derive(Debug, Clone)]
pub struct IndexEntry {
    pub path: String,
    /// 小写文件名（搜索用，避免每次搜索对全量 name 做 to_lowercase）。
    ///
    /// P2 内存局部性：用 `CompactString`（`SmartString<Compact>`）而不是 `String`。
    /// 它 ≤23 字节**内联**存放、不占堆块；实测 3,115,724 条里 68.6% 的文件名在 23 字节内，
    /// 这些条目省掉了一次堆分配（内容 + 每块约 16B 分配器元数据，−40% name_lower 堆占用）；
    /// `size_of` 与 `String` 同为 24B，**arena 不膨胀**（见 `test_index_entry_size_*`）。
    /// 匹配热路径 `entry.name_lower.contains(t)` 也因此不再解引用指针。
    /// `Ord`/`Eq`/`Hash` 都按 `as_str()` 内容比较（见 smartstring 实现），语义与 `String` 一致。
    pub name_lower: CompactString,
    pub size: i64,
    pub is_dir: bool,
    /// 路径是否全为 ASCII。用于免掉 `contains_ignore_case` 对每条路径的 `is_ascii()` 全串扫描：
    /// 纯 ASCII 路径上字节窗口扫描就是最终结论，不需要 Unicode 折叠回退。
    /// 结构体本就有 `is_dir: bool`，两个 bool 共用填充：实测 `size_of::<IndexEntry>()`
    /// 加字段前后都是 72B（旧字段 65B → 对齐 72B，新 66B → 仍 72B），每条不增加内存。
    pub path_ascii: bool,
    /// 文件修改时间（Windows FILETIME 转换而来的 Unix 时间戳，目录为 0）
    pub mtime: i64,
}

impl IndexEntry {
    /// 唯一推荐的构造入口：`path_ascii` 与 `path` 必须同步派生（手写字段极易漏算）。
    pub fn new(
        path: String,
        name_lower: CompactString,
        size: i64,
        is_dir: bool,
        mtime: i64,
    ) -> Self {
        Self {
            path_ascii: path.is_ascii(),
            path,
            name_lower,
            size,
            is_dir,
            mtime,
        }
    }
}

impl Serialize for IndexEntry {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeStruct;
        // 与前端约定一致的字段：path / name / size / isDir / mtime
        let mut state = serializer.serialize_struct("IndexEntry", 5)?;
        state.serialize_field("path", &self.path)?;
        state.serialize_field("name", &name_from_path(&self.path))?;
        state.serialize_field("size", &self.size)?;
        state.serialize_field("isDir", &self.is_dir)?;
        state.serialize_field("mtime", &self.mtime)?;
        state.end()
    }
}

/// 索引就绪时的元数据（独立 struct：enum 级 rename_all 在 serde 里只作用于 variant 名，
/// 不保证 struct variant 字段被重命名，故抽出来确保字段序列化为 camelCase）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadyData {
    pub file_count: usize,
    pub dir_count: usize,
    pub drive_count: usize,
    /// MFT 扫描失败的盘（需管理员或非 NTFS），以及枚举到的全部 NTFS 盘符（诊断用）
    pub failed_drives: Vec<String>,
    pub all_drives: Vec<String>,
    /// true = 仅包含"主界面扫描过的目录"，并非全盘索引。
    /// 前端据此提示"部分目录"，避免用户误以为跨盘搜索已完整。
    pub partial: bool,
    /// 最近一次增量同步时间（Unix 秒，0 = 尚未同步）
    pub usn_last_sync: i64,
    /// 增量窗口失效、建议重建索引的盘
    pub usn_stale_drives: Vec<String>,
    /// 索引构建完成时间（Unix 秒，0 = 未知）
    pub built_at: i64,
    /// 索引年龄（秒）：越大越可能不含新建文件，界面据此提示重建
    pub index_age_secs: i64,
}

/// 索引状态（前端据 kind 判断）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "data")]
pub enum IndexState {
    NotLoaded,
    Loading { drive: String, scanned: usize },
    Ready(ReadyData),
    Failed { reason: String },
}

#[derive(Debug, Clone, Default, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct IndexMeta {
    drive_count: usize,
    failed_drives: Vec<String>,
    all_drives: Vec<String>,
    /// 是否由"全盘索引构建"产生（false = 只散落了主界面扫描过的目录）
    full_build: bool,
    /// 是否已完成历史畸形路径修复（旧版本把反斜杠形式的扫描根与已经是绝对路径的
    /// 条目直接拼接，产生 "C:\root/C:/root/xxx" 这类损坏路径，曾占索引三成）。
    /// 修复成功执行一次即可，之后不再重复扫描。
    path_repair_done: bool,
    /// USN 增量同步状态（检查点 / 需要重建的盘 / 最近同步时间）
    usn: UsnSyncState,
    /// 最近一次**全量构建完成**的时间（Unix 秒，0 = 未知/旧版本数据）
    ///
    /// 存在的理由：USN 增量窗口失效后，索引会停在构建那一刻，
    /// 而界面此前只有一个「可能不完整」的提示、看不出它到底多旧。
    built_at: i64,
    /// 最近一次**自动重建**的时间（Unix 秒，0 = 从未自动重建过）
    ///
    /// 用于限流：增量失效时不能每 5 分钟重建一次索引。
    last_auto_rebuild_at: i64,
}

pub struct GlobalIndex {
    /// 条目 arena：Vec 连续存储，搜索顺序/并行扫描时缓存局部性好
    entries: RwLock<Vec<IndexEntry>>,
    /// 路径 128 位哈希 → arena 下标（去重 + 按路径增删）。
    /// 用哈希代替路径字符串作 key：省掉 114 万份路径副本（约 130MB）；
    /// 命中后再用 arena 里的 path 校验，128 位下冲突概率可忽略。
    by_path: RwLock<HashMap<u128, u32>>,
    /// 文件名首字符分桶：char → arena 下标列表。
    /// 早期是 HashSet<String>，相当于把每个路径再存一份（百万级额外分配）；
    /// 改存 u32 下标后不再复制路径，分桶查询也省掉了按路径哈希查找。
    name_index: RwLock<HashMap<char, Vec<u32>>>,
    state: RwLock<IndexState>,
    meta: RwLock<IndexMeta>,
    /// 增量维护的文件/目录计数，避免每次状态刷新都 O(n) 全量重数
    file_count: AtomicUsize,
    dir_count: AtomicUsize,
    /// 索引构建中标志（进程内互斥；跨进程还有锁文件）
    building: AtomicBool,
    /// 索引内容代次：任何增删都会 +1，用于让查询结果缓存立刻失效。
    /// 用代次而不是"逐条精确校验"，是因为失效只是性能问题、漏失效才是正确性问题。
    generation: AtomicU64,
    /// 上一次查询的有序命中集（仅服务 offset 分页）。
    ///
    /// 为什么需要：`search_with_filter_paged` 原本每翻一页都要**重跑整个 top-K**
    /// 并 clone(limit+offset) 再丢弃前 offset 条；前端"触底加载更多"连续 10 页
    /// 实测 215ms，几乎全是重复劳动。这里按 (query, generation) 缓存一次有序结果
    /// （上限 `QUERY_CACHE_CAP` 条），翻页直接切片；索引任何增删都会让代次变化，
    /// 使缓存自动失效。
    query_cache: Mutex<Option<QueryCache>>,
}

/// 结果缓存最多保存多少条有序命中。
///
/// 它只影响"是否值得把整个命中集补齐进缓存"与内存上限，**不影响首屏取数条数**
/// （首屏永远只取本页所需）。5 万条约 6MB，足以让常见查询（几千到几万命中）的
/// 后续翻页全部免扫描。
const QUERY_CACHE_CAP: usize = 50_000;

/// 命中总数的统计上限：超过后停止累加，界面显示成「N+」。
///
/// 总数只用于文案（"共 N 项命中"），不参与排序与分页 —— 分页依据的是 top-K
/// 结果本身与 offset。因此对超大命中集（`type:file` 之类命中上百万条）没有必要
/// 精确到个位；把它封顶同时避免 `usize` 计数在大结果集上继续做无意义的工作。
pub const TOTAL_COUNT_CAP: usize = 1_000_000;

/// 触发"并行构建索引表"的最小批量。首次全量载入才会到这个量级；
/// 小批量（测试、增量同步）保持原串行语义，避免 rayon 调度开销。
const PARALLEL_BUILD_MIN: usize = 10_000;

/// 载入持久化索引时每块消费多少条。
///
/// 中间缓冲的峰值 ≈ 块内条目的 arena（72B）+ path（约 113B）+ name_lower（约 25B）
/// 再加分配器头，10 万条约 25MB：相对 310 万条常驻 750MB 可忽略，块再大就失去
/// "消掉整表中间缓冲"的意义（旧实现是整份 224MB 的 arena 与 arena 再翻一倍）。
/// 下限受 `PARALLEL_BUILD_MIN` 约束 —— 块内要够大，并行构建块内表才划算。
const LOAD_CHUNK_ITEMS: usize = 100_000;

/// 载入前内存守卫的"快速放行"门槛（条目数）。
///
/// 取 400 万条（估算约 1.0GB）：本机最大实测索引 310 万条，家用机普遍在 100~400 万。
/// 可用内存够这个数就直接放行，不必先 `COUNT(*)`（那是 0.5s 的全表计数）。
const GUARD_PROBE_ITEMS: u64 = 4_000_000;

/// 单条查询的结果缓存。只保留一份：搜索是"一个查询连续翻很多页"的访问模式，
/// 多查询 LRU 的收益远小于它带来的内存与失效复杂度。
struct QueryCache {
    generation: u64,
    query: String,
    /// 有序命中集（已按相关性/体积排好），长度 ≤ QUERY_CACHE_CAP
    entries: Vec<IndexEntry>,
    /// 全量命中总数（不受缓存容量限制）
    total: usize,
}

/// 路径 → 128 位哈希（双 64 位 FNV-1a 拼接，冲突概率可忽略）
fn path_hash(path: &str) -> u128 {
    let mut a: u64 = 0xcbf2_9ce4_8422_2325;
    let mut b: u64 = 0x8422_2325_cbf2_9ce4;
    for byte in path.as_bytes() {
        a ^= *byte as u64;
        a = a.wrapping_mul(0x0000_0100_0000_01b3);
        b ^= *byte as u64;
        b = b.wrapping_mul(0x0000_0100_0000_01b3).rotate_left(7);
    }
    ((a as u128) << 64) | b as u128
}

/// 全局搜索命令的返回结构。
///
/// 放在 lib 内（而不是 bin 的 commands.rs）有两个原因：
/// 1. 契约可被 `cargo test --lib` 覆盖（bin crate 的测试二进制在本环境无法加载）；
/// 2. 前端依赖 `results` 是数组、字段为 camelCase —— 曾经前端把整个响应当数组用，
///    导致 `rows.map is not a function` 让命令面板渲染失败。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalSearchResponse {
    pub ready: bool,
    pub state: IndexState,
    pub results: Vec<IndexEntry>,
    /// 命中总数（不受 limit/offset 影响）：前端用于"共 N 项命中，已显示前 M 项"
    pub total: usize,
    /// 是否还有更多结果（total > offset + results.len()）
    pub truncated: bool,
    /// 命中总数是否被 `TOTAL_COUNT_CAP` 封顶（为 true 时界面显示 "N+"）
    pub total_capped: bool,
    /// 诊断：搜索无结果时返回索引实际条目数
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_size: Option<usize>,
    /// 诊断：搜索无结果时返回前几个索引条目名称（确认 name 字段是否正常）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_names: Option<Vec<String>>,
}

/// 从绝对路径取文件名（存储态不再保存 name，结果/诊断时才派生）
fn name_from_path(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(_, name)| name.to_string())
        .unwrap_or_else(|| path.to_string())
}

/// 取小写文件名的首字符（空名归入 char::MIN 桶）
fn bucket_char(name_lower: &str) -> char {
    name_lower.chars().next().unwrap_or(char::MIN)
}

impl GlobalIndex {
    fn new() -> Self {
        GlobalIndex {
            entries: RwLock::new(Vec::new()),
            by_path: RwLock::new(HashMap::new()),
            name_index: RwLock::new(HashMap::new()),
            state: RwLock::new(IndexState::NotLoaded),
            meta: RwLock::new(IndexMeta::default()),
            file_count: AtomicUsize::new(0),
            dir_count: AtomicUsize::new(0),
            building: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            query_cache: Mutex::new(None),
        }
    }

    /// 索引内容发生变化时调用：让查询结果缓存失效。
    #[inline]
    fn bump_generation(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }


    /// 从 SQLite 磁盘缓存异步恢复持久化索引。
    /// 应在后台任务中调用，避免阻塞启动路径。
    pub fn load_persisted(&self) {
        self.load_from_cache(&crate::disk_cache::DiskCache::instance());
    }

    /// `load_persisted` 的实参化版本：生产走全局单例，测试指向临时库。
    fn load_from_cache(&self, cache: &crate::disk_cache::DiskCache) {
        self.load_from_cache_chunked(cache, LOAD_CHUNK_ITEMS);
    }

    /// 分块大小也是参数：生产固定 `LOAD_CHUNK_ITEMS`，测试用小块把"多块"这条路径跑起来。
    ///
    /// 与旧实现的区别只有一处，但决定峰值内存：**边读边建 arena**，不再把整表读成
    /// 一个 `Vec<IndexEntry>` 再一次性 upsert。旧形状在 310 万条时同时存在三份整表规模的
    /// 临时物：读入的 Vec、`repair_entry_path` 并行 collect 出的第二个 Vec、
    /// 3.1M×16B 的哈希向量；新形状只有一块 10 万条的缓冲。
    /// 实测（75.7 万条真实索引、同批、页缓存热、debug）：旧形状 2.32~2.40s →
    /// 新形状 1.74~1.78s，且逐条内容指纹一致。
    /// 行顺序仍严格等于磁盘返回顺序（`for_each_global_index_chunk` 与
    /// `load_global_index` 是同一条 SELECT），分页与 top-K 的确定性不受影响。
    fn load_from_cache_chunked(&self, cache: &crate::disk_cache::DiskCache, chunk_items: usize) {
        if !matches!(self.state(), IndexState::NotLoaded) {
            return;
        }
        self.set_loading();

        // 内存守卫按"条目数 × 单条估算 × 安全系数"判定（旧实现是固定 300MB）。
        // 拒载时必须把**具体数字**落到状态里：旧实现写回 NotLoaded，界面上只是"没有
        // 索引"，用户既不知道为什么，也不知道关掉几个程序就能载入。
        if let Err(reason) = self.load_memory_guard(cache) {
            crate::diag::log_line(&format!("[GlobalIndex] 跳过载入持久化索引：{reason}"));
            *self.state.write() = IndexState::Failed { reason };
            return;
        }

        // 元数据先读：畸形路径修复必须在建内存索引之前（修复会改写库里的 path）。
        // 旧实现是"整表读进 Vec → 修复 → 再整表重读一遍"，白付了一次全表载入；
        // 现在修复发生在流式读取之前，读到的直接就是修好的数据。
        let mut meta = match cache.load_index_meta() {
            Some(json) => serde_json::from_str::<IndexMeta>(&json).unwrap_or_default(),
            None => {
                // 兼容旧库：升级前只有"全盘构建"才会持久化索引，且没有 full_build 标记，
                // 按全盘处理，避免老用户升级后看到"部分目录"
                IndexMeta {
                    full_build: true,
                    ..Default::default()
                }
            }
        };
        if meta.all_drives.is_empty() {
            // 盘符列表缺失时用当前枚举结果补齐（仅诊断展示用）
            let drives = list_ntfs_drives();
            meta.drive_count = meta.drive_count.max(drives.len());
            meta.all_drives = drives.iter().map(|c| c.to_string()).collect();
        }
        if !meta.path_repair_done {
            match cache.repair_corrupt_paths() {
                Ok((merged, written)) => {
                    if merged + written > 0 {
                        eprintln!(
                            "[GlobalIndex] 已修复畸形索引路径 {} 条（合并 {} / 补写 {}）",
                            merged + written,
                            merged,
                            written
                        );
                    }
                    meta.path_repair_done = true;
                    if let Ok(json) = serde_json::to_string(&meta) {
                        let _ = cache.save_index_meta(&json);
                    }
                }
                Err(e) => eprintln!("[GlobalIndex] 畸形路径修复失败: {e}"),
            }
        }
        *self.meta.write() = meta;

        let started = std::time::Instant::now();
        // 冷启动读 300~400MB 库可能要十几秒：每载入一块就推进一次状态里的计数，
        // 界面（1s 轮询 global_search_status）才能显示「已载入 N 条」而不是一直停在 0。
        let mut loaded_so_far = 0usize;
        let mut last_report = 0usize;
        let loaded = cache.for_each_global_index_chunk(chunk_items, |chunk| {
            loaded_so_far += chunk.len();
            self.append_loaded_chunk(chunk);
            if loaded_so_far - last_report >= 50_000 {
                last_report = loaded_so_far;
                *self.state.write() = IndexState::Loading {
                    drive: String::new(),
                    scanned: loaded_so_far,
                };
            }
            Ok(())
        });
        match loaded {
            Ok(n) if n > 0 => {
                // 三容器在收尾一次性并行建成（逐块建表会退化成串行插入，见该函数注释）；
                // 异常数据上的退回分支内部已记日志。
                self.finish_loaded_stream();
                // 分块 push 走倍增扩容，尾部容量明显大于 len（见 shrink_after_load）
                self.shrink_after_load();
                eprintln!("[GlobalIndex] 从磁盘恢复 {n} 条索引");
                crate::diag::breadcrumb(&format!(
                    "索引载入完成：{n} 条，用时 {:?}，可用内存 {}（估算常驻 {} MB）",
                    started.elapsed(),
                    crate::diag::memory_text(),
                    crate::diag::estimate_index_mb(n as u64)
                ));
                self.update_ready_state();
            }
            Ok(_) => {
                *self.state.write() = IndexState::NotLoaded;
            }
            Err(e) => {
                // 读到一半失败：已建的部分只覆盖表的前一段，绝不能当可用索引留着
                crate::diag::log_line(&format!(
                    "[GlobalIndex] 载入持久化索引失败，已清空半成品: {e:#}"
                ));
                self.clear_internal();
                *self.state.write() = IndexState::Failed {
                    reason: format!("载入持久化索引失败: {e}"),
                };
            }
        }
    }

    /// 载入前的内存守卫：按条目数估算（见 `diag::ensure_memory_for_index`）。
    ///
    /// 先用"本机已知最大索引"的估算值做一次快速放行：健康机器上连条目数都不必知道。
    /// 只有可能不够时才真的数一遍 —— `COUNT(*)` 在 310 万行上约 0.5s，而整个载入
    /// 才 2s 量级，不该每次启动都付这笔钱。
    fn load_memory_guard(&self, cache: &crate::disk_cache::DiskCache) -> Result<(), String> {
        if crate::diag::available_physical_mb()
            .is_some_and(|avail| avail >= crate::diag::estimate_index_mb(GUARD_PROBE_ITEMS))
        {
            return Ok(());
        }
        let count = cache.global_index_count().unwrap_or(0) as u64;
        crate::diag::ensure_memory_for_index(count, "载入持久化索引").map(|_| ())
    }

    pub fn state(&self) -> IndexState {
        self.state.read().clone()
    }

    fn update_ready_state(&self) {
        let fc = self.file_count.load(Ordering::Relaxed);
        let dc = self.dir_count.load(Ordering::Relaxed);

        let meta = self.meta.read();
        *self.state.write() = IndexState::Ready(ReadyData {
            file_count: fc,
            dir_count: dc,
            drive_count: meta.drive_count,
            failed_drives: meta.failed_drives.clone(),
            all_drives: meta.all_drives.clone(),
            partial: !meta.full_build,
            usn_last_sync: meta.usn.last_sync_at,
            usn_stale_drives: meta.usn.stale_drives.clone(),
            built_at: meta.built_at,
            index_age_secs: if meta.built_at > 0 {
                (chrono::Utc::now().timestamp() - meta.built_at).max(0)
            } else {
                0
            },
        });
    }

    /// 持久化索引元数据（重启后可恢复"是否全盘构建"的语义）
    fn persist_meta(&self) {
        let meta = self.meta.read().clone();
        if let Ok(json) = serde_json::to_string(&meta) {
            let _ = crate::disk_cache::DiskCache::instance().save_index_meta(&json);
        }
    }

    /// 添加或替换一条索引。entries / by_path / name_index 在同一锁临界区内更新。
    /// 锁顺序：永远先 entries 再 by_path 再 name_index，避免死锁。
    fn upsert_internal(&self, entry: IndexEntry) {
        let entry = repair_entry_path(entry);
        let first_char = bucket_char(&entry.name_lower);
        let hash = path_hash(&entry.path);
        let is_dir = entry.is_dir;

        let mut entries = self.entries.write();
        let mut by_path = self.by_path.write();
        let mut name_index = self.name_index.write();

        // 命中校验：哈希命中且路径一致才算更新（128 位下冲突可忽略）
        let existing = by_path.get(&hash).copied().filter(|&idx| {
            entries
                .get(idx as usize)
                .map(|e| e.path == entry.path)
                .unwrap_or(false)
        });

        match existing {
            Some(idx) => {
                let old = &entries[idx as usize];
                if old.is_dir != is_dir {
                    self.bump_count(old.is_dir, -1);
                    self.bump_count(is_dir, 1);
                }
                let old_char = bucket_char(&old.name_lower);
                entries[idx as usize] = entry;
                if old_char != first_char {
                    // 换桶：从旧桶摘掉，加入新桶（不做 contains 线性扫描）
                    if let Some(bucket) = name_index.get_mut(&old_char) {
                        bucket.retain(|&i| i != idx);
                    }
                    name_index.entry(first_char).or_default().push(idx);
                }
                // 同桶更新：桶内已有该下标，无需处理
            }
            None => {
                let idx = entries.len() as u32;
                entries.push(entry);
                by_path.insert(hash, idx);
                name_index.entry(first_char).or_default().push(idx);
                self.bump_count(is_dir, 1);
            }
        }
        // 代次必须在**数据真的改完**之后才 +1（此时三把写锁仍在本函数手里）。
        // 旧实现放在函数开头、取锁之前：搜索若在"代次已前进、数据还没变"的空档里
        // 读到代次与旧数据，就会把旧结果标成新代次写进 query_cache，此后一直命中
        // 陈旧结果，直到索引下一次变化（见 search_with_filter_paged 的捕获点）。
        self.bump_generation();
    }

    fn bump_count(&self, is_dir: bool, delta: isize) {
        let counter = if is_dir { &self.dir_count } else { &self.file_count };
        if delta >= 0 {
            counter.fetch_add(delta as usize, Ordering::Relaxed);
        } else {
            counter.fetch_sub((-delta) as usize, Ordering::Relaxed);
        }
    }

    /// 批量 upsert：整批在同一个锁临界区内完成（按值消费，避免逐条 clone）
    ///
    /// 首次全量载入（索引为空 + 大批量）走并行构建：310 万条时旧实现是纯串行
    /// （逐条 `path_hash`、逐条 HashMap 插入、逐条 push 触发多次 arena 整块搬迁），
    /// 实测 2.27s，直接决定"启动后多久能搜索"。这里做三件事：
    /// 1. 路径规范化与 128 位路径哈希并行计算（纯字符串扫描，可完全并行）；
    /// 2. `entries` 预分配，避免 310 万条约 200MB 的反复整块拷贝；
    /// 3. `by_path` / `name_index` 并行构建。
    ///
    /// **安全条件**：只有所有路径哈希两两不同（`by_path.len() == batch.len()`）时才采用
    /// 并行结果 —— 此时"逐条插入"必然全走"新增"分支，与批量构建完全等价。
    /// 一旦出现重复路径或哈希冲突，逐条实现会走"替换已有条目"分支，必须回退串行，
    /// 否则会产生重复条目（此时 entries 尚未被改动，回退是干净的）。
    fn upsert_batch_internal(&self, batch: Vec<IndexEntry>) {
        let mut entries = self.entries.write();
        let mut by_path = self.by_path.write();
        let mut name_index = self.name_index.write();

        let parallel = batch.len() >= PARALLEL_BUILD_MIN;
        let batch: Vec<IndexEntry> = if parallel {
            batch.into_par_iter().map(repair_entry_path).collect()
        } else {
            batch.into_iter().map(repair_entry_path).collect()
        };
        let hashes: Vec<u128> = if parallel {
            batch.par_iter().map(|e| path_hash(&e.path)).collect()
        } else {
            batch.iter().map(|e| path_hash(&e.path)).collect()
        };
        entries.reserve(batch.len());

        if parallel && entries.is_empty() && by_path.is_empty() && name_index.is_empty() {
            let new_by_path: HashMap<u128, u32> = hashes
                .par_iter()
                .enumerate()
                .map(|(i, h)| (*h, i as u32))
                .collect();
            if new_by_path.len() == batch.len() {
                let new_name_index: HashMap<char, Vec<u32>> = batch
                    .par_iter()
                    .enumerate()
                    .fold(HashMap::<char, Vec<u32>>::new, |mut acc, (i, e)| {
                        acc.entry(bucket_char(&e.name_lower))
                            .or_default()
                            .push(i as u32);
                        acc
                    })
                    .reduce(HashMap::<char, Vec<u32>>::new, |mut a, b| {
                        for (k, mut v) in b {
                            a.entry(k).or_default().append(&mut v);
                        }
                        a
                    });
                let files = batch.par_iter().filter(|e| !e.is_dir).count();
                self.file_count.fetch_add(files, Ordering::Relaxed);
                self.dir_count
                    .fetch_add(batch.len() - files, Ordering::Relaxed);
                *by_path = new_by_path;
                *name_index = new_name_index;
                entries.extend(batch);
                // 同上：代次在数据落定之后、写锁释放之前 +1
                self.bump_generation();
                return;
            }
            // 有重复路径 / 哈希冲突 → 丢弃并行结果，走下面的串行插入
        }

        self.insert_batch_locked(&mut entries, &mut by_path, &mut name_index, batch, hashes);
        // 代次在整批数据落定之后 +1（见 upsert_internal 的说明）
        self.bump_generation();
    }

    /// 串行并入一批（调用方必须已持有三把写锁）。
    ///
    /// 命中已有路径时**保留原槽位**（只替换内容），与 `upsert_internal` 同一语义。
    /// 分块载入遇到"修复后路径撞车"的极少数块时也退回这里（见 `append_loaded_chunk`），
    /// 两条路径共用同一份实现，结果不会分叉。
    fn insert_batch_locked(
        &self,
        entries: &mut Vec<IndexEntry>,
        by_path: &mut HashMap<u128, u32>,
        name_index: &mut HashMap<char, Vec<u32>>,
        batch: Vec<IndexEntry>,
        hashes: Vec<u128>,
    ) {
        for (entry, hash) in batch.into_iter().zip(hashes) {
            let first_char = bucket_char(&entry.name_lower);
            let is_dir = entry.is_dir;

            let existing = by_path.get(&hash).copied().filter(|&idx| {
                entries
                    .get(idx as usize)
                    .map(|e| e.path == entry.path)
                    .unwrap_or(false)
            });

            match existing {
                Some(idx) => {
                    let old = &entries[idx as usize];
                    if old.is_dir != is_dir {
                        self.bump_count(old.is_dir, -1);
                        self.bump_count(is_dir, 1);
                    }
                    let old_char = bucket_char(&old.name_lower);
                    entries[idx as usize] = entry;
                    if old_char != first_char {
                        if let Some(bucket) = name_index.get_mut(&old_char) {
                            bucket.retain(|&i| i != idx);
                        }
                        name_index.entry(first_char).or_default().push(idx);
                    }
                }
                None => {
                    let idx = entries.len() as u32;
                    entries.push(entry);
                    by_path.insert(hash, idx);
                    name_index.entry(first_char).or_default().push(idx);
                    self.bump_count(is_dir, 1);
                }
            }
        }
    }

    /// 流式载入：把一块磁盘条目**只**追加进 arena（顺序 == 磁盘返回顺序）。
    ///
    /// 这里刻意不建 by_path / name_index：它们在 `finish_loaded_stream` 里由 arena
    /// 一次性并行构建。理由是成本 —— 边读边并入是**串行** `HashMap` 插入（每条约
    /// 20~40ns，310 万条 0.2s 以上），而并行构建整表只要 0.66s（perf.md 2.1），
    /// 逐块串行并入等于把并行省下的收益还回去（实测 50 万条 debug：一次性建表
    /// 0.43s vs 逐块串行并入 1.12s）。改完的构建开销与旧实现持平，只省掉中间 Vec。
    ///
    /// 可见性：载入期间 `entries` 会逐渐变长，而两张索引表要到收尾才出现。旧实现
    /// 是"读完整表才一次性 upsert"，载入期间 `entries` 为空 —— 两者都只在最后一致，
    /// 前端在 `Loading` 状态下的提示语义不变。
    fn append_loaded_chunk(&self, chunk: Vec<IndexEntry>) {
        if chunk.is_empty() {
            return;
        }
        let repaired: Vec<IndexEntry> = if chunk.len() >= PARALLEL_BUILD_MIN {
            chunk.into_par_iter().map(repair_entry_path).collect()
        } else {
            chunk.into_iter().map(repair_entry_path).collect()
        };
        self.entries.write().extend(repaired);
        // 代次在数据落定之后、写锁释放之前 +1（同 upsert_batch_internal）
        self.bump_generation();
    }

    /// 载入收尾：由 arena 一次性并行重建 `by_path` / `name_index` / 计数。
    ///
    /// 形状与 `upsert_batch_internal` 的并行分支完全同构（同样的并行派发 + 树形归并），
    /// 只是数据源从"待插入的批"换成了"已经堆好的 arena"—— 下标在载入期间只追加，
    /// 因此 arena 下标就是最终下标。
    ///
    /// 正常情况下 arena 里的路径两两不同（库里 path 是主键），于是 `by_path.len()`
    /// 必然等于 `entries.len()`；不等只可能来自 `repair_entry_path` 把两条历史脏路径
    /// 归一化成同一条，或载入期间有并发 upsert 追加了已存在的路径。此时唯一能正确处理
    /// "同一路径两条条目"的实现是逐条 upsert（保留首个槽位并覆盖内容），所以把 arena
    /// 整份退回重做 —— 代价是一次 O(n)，且只在异常数据上发生。
    ///
    /// 返回 false 表示走了退回路径（供测试与诊断确认发生了什么）。
    fn finish_loaded_stream(&self) -> bool {
        let mut entries = self.entries.write();
        let mut by_path = self.by_path.write();
        let mut name_index = self.name_index.write();

        let n = entries.len();
        if n == 0 {
            return true;
        }
        // arena 下标类型是 u32（见 entries 字段注释），与其余写入路径同一假设
        let n32 = n as u32;
        let rebuilt: HashMap<u128, u32> = (0..n32)
            .into_par_iter()
            .map(|idx| (path_hash(&entries[idx as usize].path), idx))
            .collect();
        if rebuilt.len() != n {
            crate::diag::log_line(&format!(
                "[GlobalIndex] 载入发现 {} 条重复路径（{} 条 / {} 个槽位），退回逐条插入",
                n - rebuilt.len(),
                n,
                rebuilt.len()
            ));
            let all = std::mem::take(&mut *entries);
            by_path.clear();
            name_index.clear();
            self.file_count.store(0, Ordering::Relaxed);
            self.dir_count.store(0, Ordering::Relaxed);
            let hashes: Vec<u128> = all.par_iter().map(|e| path_hash(&e.path)).collect();
            self.insert_batch_locked(&mut entries, &mut by_path, &mut name_index, all, hashes);
            self.bump_generation();
            return false;
        }
        let buckets: HashMap<char, Vec<u32>> = (0..n32)
            .into_par_iter()
            .fold(HashMap::<char, Vec<u32>>::new, |mut acc, idx| {
                acc.entry(bucket_char(&entries[idx as usize].name_lower))
                    .or_default()
                    .push(idx);
                acc
            })
            .reduce(HashMap::<char, Vec<u32>>::new, |mut a, b| {
                for (ch, mut idxs) in b {
                    a.entry(ch).or_default().append(&mut idxs);
                }
                a
            });
        // 计数用 store 而不是 fetch_add：载入期间若有并发写入加过计数，这里以
        // arena 的实际内容为准重新对齐（旧实现整批 fetch_add，会与并发写入叠加）。
        let files = entries.par_iter().filter(|e| !e.is_dir).count();
        self.file_count.store(files, Ordering::Relaxed);
        self.dir_count.store(n - files, Ordering::Relaxed);
        *by_path = rebuilt;
        *name_index = buckets;
        // 代次必须在两张表落定之后前进（此时写锁仍在本函数手里）：载入期间桶是空的，
        // 只看得到 arena 的查询（例如前缀快路径）会算出"0 命中"；若收尾不推进代次，
        // 那次结果会被当成当前内容缓存下来，直到索引下一次变化才失效。
        self.bump_generation();
        true
    }

    /// 载入完成后收回容器尾部多余的容量。
    ///
    /// 逐块 push 走倍增扩容：310 万条时 `entries` 的 capacity 落在 419 万
    /// （多留 1.09M × 72B ≈ 78MB，实测 50 万条时冗余 30 万项 = 20.6MB），
    /// `name_index` 每个桶最后一次扩容同样留下近一倍冗余；读表期间 capacity 大于 len
    /// 没有任何好处，没理由一起常驻。
    ///
    /// 只回收冗余超过 4096 项的容器：小索引/测试数据不值得为几 KB 重新分配一次。
    /// `HashMap` 的桶数是 2 的幂，纯载入场景下通常已是最小值，这里的 `shrink_to_fit`
    /// 是 no-op（留着是为了覆盖"载入后又被大量删除过"的情形）。
    /// Vec 的缩容在 mimalloc 上是**原地**完成的（新尺寸 ≥ 旧块可用尺寸的一半即复用，
    /// 419万→310万 为 74%），因此不会为了回收 78MB 再临时多占一份 arena。
    fn shrink_after_load(&self) {
        const SHRINK_MIN_SLACK: usize = 4096;
        {
            let mut entries = self.entries.write();
            if entries.capacity() - entries.len() >= SHRINK_MIN_SLACK {
                entries.shrink_to_fit();
            }
        }
        {
            let mut by_path = self.by_path.write();
            if by_path.capacity() - by_path.len() >= SHRINK_MIN_SLACK {
                by_path.shrink_to_fit();
            }
        }
        {
            let mut name_index = self.name_index.write();
            for bucket in name_index.values_mut() {
                if bucket.capacity() - bucket.len() >= SHRINK_MIN_SLACK {
                    bucket.shrink_to_fit();
                }
            }
            if name_index.capacity() - name_index.len() >= SHRINK_MIN_SLACK {
                name_index.shrink_to_fit();
            }
        }
    }

    /// 移除指定路径的索引（swap_remove 保持 arena 紧凑）
    fn remove_path_internal(&self, path: &str) {
        let mut entries = self.entries.write();
        let mut by_path = self.by_path.write();
        let mut name_index = self.name_index.write();

        let hash = path_hash(path);
        // 正常路径：哈希命中且路径一致；哈希冲突时线性兜底（实际不会发生）
        let idx = match by_path.get(&hash).copied() {
            Some(idx)
                if entries
                    .get(idx as usize)
                    .map(|e| e.path == path)
                    .unwrap_or(false) =>
            {
                idx
            }
            _ => match entries.iter().position(|e| e.path == path) {
                Some(i) => i as u32,
                None => return,
            },
        };

        let removed_is_dir = entries[idx as usize].is_dir;
        let removed_char = bucket_char(&entries[idx as usize].name_lower);
        if by_path.get(&hash).copied() == Some(idx) {
            by_path.remove(&hash);
        }

        // 先从"被删条目"自己的桶里摘掉它那**一个**槽位，再处理 swap_remove 搬来的末位条目。
        // 顺序与"只摘一个"都是必需的：被删条目与末位条目可能首字符同桶，若先改写 moved 的
        // 槽位（last → idx）再按值 retain，两个槽位都会等于 idx，于是被一起摘掉 —— moved
        // 条目仍留在 entries/by_path 中，却永久失去桶槽位，之后所有 `前缀*` 快路径查询都
        // 搜不到它（直到该路径被重新 upsert 或重建索引）。USN 删除走的正是这条路径。
        if let Some(bucket) = name_index.get_mut(&removed_char) {
            if let Some(pos) = bucket.iter().position(|&i| i == idx) {
                bucket.swap_remove(pos);
            }
        }

        let last = entries.len() - 1;
        if idx as usize != last {
            entries.swap_remove(idx as usize);
            // 被换过来的条目：同步 by_path 与 name_index
            let moved_hash = path_hash(&entries[idx as usize].path);
            let moved_char = bucket_char(&entries[idx as usize].name_lower);
            by_path.insert(moved_hash, idx);
            if let Some(bucket) = name_index.get_mut(&moved_char) {
                for slot in bucket.iter_mut() {
                    if *slot == last as u32 {
                        *slot = idx;
                        break;
                    }
                }
            }
        } else {
            entries.pop();
        }

        self.bump_count(removed_is_dir, -1);
        // 代次在删除落定之后 +1（见 upsert_internal 的说明）；
        // 路径本来就不在索引里时提前返回，不计入"内容变化"。
        self.bump_generation();
    }

    /// 按前缀移除索引（仅该路径本身及其子路径）
    fn remove_prefix_internal(&self, prefix: &str) {
        // 不再在这里 +1：下面的 remove_path_internal 会在每条真正删掉之后各自 +1。
        // 在数据还没删之前就前进代次，会重现"旧数据配新代次"的陈旧缓存问题。
        let paths: Vec<String> = {
            let entries = self.entries.read();
            entries
                .iter()
                .filter(|e| is_same_or_child(prefix, &e.path))
                .map(|e| e.path.clone())
                .collect()
        };
        for path in paths {
            self.remove_path_internal(&path);
        }
    }


    /// 清空所有索引数据。
    fn clear_internal(&self) {
        self.entries.write().clear();
        self.by_path.write().clear();
        self.name_index.write().clear();
        self.file_count.store(0, Ordering::Relaxed);
        self.dir_count.store(0, Ordering::Relaxed);
    }


    /// 准备开始构建索引（设置 Loading 状态）
    pub fn set_loading(&self) {
        // 先清空再前进代次：顺序反了会留出"旧条目配新代次"的窗口，
        // 搜索可能把清空前的旧结果标成新代次缓存起来（见 upsert_internal 的说明）。
        self.clear_internal();
        self.bump_generation();
        *self.state.write() = IndexState::Loading { drive: String::new(), scanned: 0 };
        *self.meta.write() = IndexMeta::default();
    }

    /// 标记索引构建失败（例如启动时无管理员权限读取 MFT）
    pub fn set_failed(&self, reason: String) {
        *self.state.write() = IndexState::Failed { reason };
    }

    /// 直接追加 MFT 全卷扫描结果，避免先转成 `Item` 再转成 `IndexEntry` 的中间分配。
    pub fn append_mft_files(&self, drive: char, mft_files: &[crate::fs::MftFileInfo]) {
        let batch: Vec<IndexEntry> = mft_files
            .iter()
            .map(|f| {
                // 存储态不保留 name / ext（结果与诊断时由 path 派生），
                // 只保留匹配所需的 name_lower，省掉百万级 String 分配。
                IndexEntry::new(
                    normalize_abs_path(drive, &f.path),
                    f.name.to_lowercase().into(),
                    f.size as i64,
                    f.is_dir,
                    f.mtime,
                )
            })
            .collect();
        self.upsert_batch_internal(batch);

        let total = self.entries.read().len();
        *self.state.write() = IndexState::Loading {
            drive: drive.to_string(),
            scanned: total,
        };
    }

    /// 增量窗口失效后，判断是否该自动重建一次索引。
    ///
    /// 规则（都返回 true 才会重建）：
    /// 1. 当前处于 Ready 且没有构建在跑；
    /// 2. 存在 stale 盘（USN 增量已经追不平，索引会永久停在某个时刻）；
    /// 3. 距上次自动重建超过 `AUTO_REBUILD_MIN_SECS`，且索引本身不是刚建好的。
    ///
    /// 为什么要有这条：增量失效时旧实现只在界面提示「建议重建」，用户不点就一直是旧索引 ——
    /// 表现就是「明明有的文件搜不到」。自动重建把这种静默失效变成自愈。
    pub fn should_auto_rebuild(&self) -> bool {
        const AUTO_REBUILD_MIN_SECS: i64 = 6 * 60 * 60;
        // 索引太新（10 分钟内）不重建：避免刚建完又因为残留标记立刻重建
        const MIN_INDEX_AGE_SECS: i64 = 10 * 60;
        if !matches!(self.state(), IndexState::Ready(_)) || self.is_building() {
            return false;
        }
        let meta = self.meta.read();
        if meta.usn.stale_drives.is_empty() {
            return false;
        }
        let now = chrono::Utc::now().timestamp();
        if meta.built_at > 0 && now - meta.built_at < MIN_INDEX_AGE_SECS {
            return false;
        }
        if meta.last_auto_rebuild_at > 0 && now - meta.last_auto_rebuild_at < AUTO_REBUILD_MIN_SECS {
            return false;
        }
        true
    }

    /// 记录一次自动重建的开始时间（限流用，落盘）
    pub fn mark_auto_rebuild(&self) {
        {
            let mut meta = self.meta.write();
            meta.last_auto_rebuild_at = chrono::Utc::now().timestamp();
        }
        self.persist_meta();
    }

    /// 逐盘追加 scan_directory 结果（回退路径，已含完整字段）
    pub fn append_scan(&self, drive: char, items: &[crate::scan::Item]) {
        let batch: Vec<IndexEntry> = items
            .iter()
            .map(|item| {
                IndexEntry::new(
                    normalize_abs_path(drive, item.path.as_str()),
                    item.name.to_lowercase().into(),
                    item.size,
                    item.is_dir,
                    item.mtime,
                )
            })
            .collect();
        self.upsert_batch_internal(batch);

        let total = self.entries.read().len();
        *self.state.write() = IndexState::Loading {
            drive: drive.to_string(),
            scanned: total,
        };
    }

    /// 所有盘扫描完毕后标记为就绪，并后台持久化到 SQLite。
    /// `ok_drives` 为成功建索引的盘，`failed_drives` 为失败/跳过的 NTFS 盘。
    pub fn finish_building(&self, ok_drives: &[char], failed_drives: &[char]) {
        {
            let mut meta = self.meta.write();
            meta.drive_count = ok_drives.len();
            meta.all_drives = ok_drives.iter().map(|c| c.to_string()).collect();
            meta.failed_drives = failed_drives.iter().map(|c| c.to_string()).collect();
            meta.full_build = true;
            // 构建完成即刷新时间戳；增量失效后的「索引有多旧」全靠它
            meta.built_at = chrono::Utc::now().timestamp();
        }
        self.persist_meta();
        self.update_ready_state();

        crate::diag::breadcrumb(&format!(
            "索引持久化：开始写出 {} 条（可用内存 {}）",
            self.entries_len(),
            crate::diag::memory_text()
        ));
        // 流式持久化：后台 SQLite 写入，前台分批发送，避免整表 clone
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            match crate::disk_cache::DiskCache::instance().save_global_index_stream(rx) {
                Ok(_) => eprintln!("[GlobalIndex] 已持久化全局索引"),
                Err(e) => eprintln!("[GlobalIndex] 持久化失败: {}", e),
            }
        });

        const CHUNK_SIZE: usize = 5000;
        {
            let entries = self.entries.read();
            let mut chunk = Vec::with_capacity(CHUNK_SIZE);
            for entry in entries.iter() {
                chunk.push(entry.clone());
                if chunk.len() >= CHUNK_SIZE {
                    let _ = tx.send(std::mem::take(&mut chunk));
                }
            }
            if !chunk.is_empty() {
                let _ = tx.send(chunk);
            }
        }
        drop(tx);
    }

    /// 将主界面某次扫描的结果追加到全局索引（复用已验证可用的 scan_dir 结果）。
    pub fn add_items(&self, scan_path: &str, items: &[crate::scan::Item]) {
        // 扫描根统一成规范形式（正斜杠 / 盘符大写 / 无末尾分隔符）：
        // 早期版本把 "C:\Users\me" 这类根直接与已经是绝对路径的条目拼接，
        // 生成 "C:\Users\me/C:/Users/me/xxx" 脏路径（历史上一度占索引三成）。
        let path_base =
            normalize_index_path(scan_path.trim_end_matches(|c| c == '/' || c == '\\')).into_owned();

        // 先移除该路径下已有的条目，避免重复（内存 + 磁盘同步移除）
        let prefix = format!("{}/", path_base);
        self.remove_prefix_internal(&prefix);
        let _ = crate::disk_cache::DiskCache::instance().remove_global_index_by_prefix(&prefix);

        let batch: Vec<IndexEntry> = items
            .iter()
            .map(|item| {
                IndexEntry::new(
                    index_path_for(&path_base, item.path.as_str()),
                    item.name.to_lowercase().into(),
                    item.size,
                    item.is_dir,
                    item.mtime,
                )
            })
            .collect();

        // 增量持久化到磁盘，避免全量重建
        let _ = crate::disk_cache::DiskCache::instance().upsert_global_index_entries(&batch);

        self.upsert_batch_internal(batch);

        // 状态处理：
        // - 正在建索引：只更新进度，等 finish_building 统一置 Ready；
        // - 其它情况：置 Ready，但保留 full_build 标记，
        //   前端会提示"部分目录"，用户仍可点刷新重建全盘索引。
        let is_loading = matches!(*self.state.read(), IndexState::Loading { .. });
        if is_loading {
            let total = self.entries_len();
            *self.state.write() = IndexState::Loading {
                drive: String::new(),
                scanned: total,
            };
        } else {
            self.update_ready_state();
        }
        self.persist_meta();
    }

    /// 更新或插入单条条目（供 USN 增量同步使用）
    pub fn upsert(&self, entry: IndexEntry) {
        self.upsert_internal(entry);
        // 保持 Ready 状态计数准确
        if matches!(*self.state.read(), IndexState::Ready(..)) {
            self.update_ready_state();
        }
    }

    /// 按绝对路径移除条目（供 USN 增量同步使用）
    pub fn remove_by_path(&self, path: &str) {
        self.remove_path_internal(path);
        if matches!(*self.state.read(), IndexState::Ready(..)) {
            self.update_ready_state();
        }
    }

    /// 批量更新或插入条目（USN 增量同步）：整批一次锁临界区 + 一次状态刷新
    pub fn upsert_batch(&self, entries: Vec<IndexEntry>) {
        if entries.is_empty() {
            return;
        }
        self.upsert_batch_internal(entries);
        if matches!(*self.state.read(), IndexState::Ready(..)) {
            self.update_ready_state();
        }
    }

    /// 批量按绝对路径移除条目（USN 增量同步）：一次锁临界区 + 一次状态刷新
    pub fn remove_paths_batch(&self, paths: &[String]) {
        if paths.is_empty() {
            return;
        }
        for path in paths {
            self.remove_path_internal(path);
        }
        if matches!(*self.state.read(), IndexState::Ready(..)) {
            self.update_ready_state();
        }
    }

    /// 仅测试用：暴露 `remove_prefix_internal`（按前缀删子树）。
    ///
    /// 生产路径由 `add_items` 触发，但它同时会写真实 SQLite 缓存
    /// （`DiskCache::instance()`），lib 测试不该污染用户的索引库；
    /// 这里只暴露同一份内部实现，供 `tests_regression` 的等价性测试驱动。
    #[cfg(test)]
    pub fn remove_prefix_for_test(&self, prefix: &str) {
        self.remove_prefix_internal(prefix);
    }

    /// 返回索引中的条目总数（诊断用：若 >0 但搜索无结果，说明匹配逻辑有问题）
    pub fn entries_len(&self) -> usize {
        self.entries.read().len()
    }

    /// 返回前 n 个条目名称样本（诊断：搜索无结果时确认 name 字段是否正常）
    pub fn sample_names(&self, n: usize) -> Vec<String> {
        self.entries
            .read()
            .iter()
            .take(n)
            .map(|e| name_from_path(&e.path))
            .collect()
    }

    /// 支持 Everything 式过滤语法与相关性排序的搜索（返回前 limit 条）。
    /// 过滤语法：ext:zip size:>100MB type:file dir:xxx name:xxx mtime:>7d NOT .tmp
    pub fn search_with_filter(&self, query: &str, limit: usize) -> Vec<IndexEntry> {
        self.search_with_filter_paged(query, limit, 0).0
    }

    /// 分页搜索：返回 `(结果, 命中总数)`。
    ///
    /// 搜索本身是 top-K 收集，没有可随机访问的全序结果，因此**首次**访问仍需一次全量扫描；
    /// 但同一查询的后续翻页会命中 `query_cache`（按索引代次失效），直接从内存切片，
    /// 不再重跑全量。首屏取数条数只取本页所需，绝不为了后续页放大 K。
    pub fn search_with_filter_paged(
        &self,
        query: &str,
        limit: usize,
        offset: usize,
    ) -> (Vec<IndexEntry>, usize) {
        let generation = self.generation.load(Ordering::Acquire);

        // 1) 缓存命中：直接从有序结果切片，不再重跑 top-K。
        //    - `complete`：缓存已包含全部命中，越界请求可直接回空页（且 total 准确）；
        //    - `enough`：缓存窗口覆盖本次 [offset, offset+limit)，可正常切片。
        //    两者都不满足就必须重取：否则"先小 limit 查询、再大 limit 翻页"
        //    （命令面板 60 条 → 结果视图 1000 条）会静默返回不足一页。
        let known_total = {
            let guard = self.query_cache.lock();
            match guard.as_ref() {
                Some(cache) if cache.generation == generation && cache.query == query => {
                    let complete = cache.entries.len() >= cache.total;
                    let enough = offset.saturating_add(limit) <= cache.entries.len();
                    if complete || enough {
                        let end = offset.saturating_add(limit).min(cache.entries.len());
                        let page = if offset < cache.entries.len() {
                            cache.entries[offset..end].to_vec()
                        } else {
                            Vec::new()
                        };
                        return (page, cache.total);
                    }
                    Some(cache.total)
                }
                _ => None,
            }
        };

        // 2) 决定本次取数条数 K（top-K 的 K）。
        //    首屏只取本页所需：K 直接决定堆维护成本，实测"命中数百万条"的查询在
        //    K=20000 时 24ms → 155ms，绝不能为后续翻页先付这笔钱。
        //    只有在**已知**总命中数装得进缓存（≤ CAP）时才一次补齐到 total，
        //    使之后所有翻页都命中缓存；总数超过 CAP 时逐页按需取（与改造前一致）。
        let want = limit.saturating_add(offset);
        let fetch = match known_total {
            Some(total) if total <= QUERY_CACHE_CAP => want.max(total),
            _ => want,
        };
        let (all, total) = self.search_internal(query, fetch);

        if fetch <= QUERY_CACHE_CAP {
            let page = if offset < all.len() {
                let end = offset.saturating_add(limit).min(all.len());
                all[offset..end].to_vec()
            } else {
                Vec::new()
            };
            // 条目整体移入缓存（不额外拷贝），只克隆真正要返回的这一页。
            // 代次必须用**入口捕获的那一次**（与上面的命中判断同一快照口径），
            // 不能写缓存时重新 load：扫描期间索引可能被 USN 增量同步改动，这批结果
            // 对应的其实是旧内容，那样写就会把旧结果标成"新一代次"，之后所有翻页
            // 都命中它（直到索引下次变化）——表现为搜索长期陈旧。
            self.cache_query_page(generation, query, all, total);
            (page, total)
        } else {
            // 超大请求（如导出 5 万条以上）：按原样取数且不写缓存，避免大结果集常驻内存
            let mut all = all;
            let page = if offset >= all.len() {
                Vec::new()
            } else {
                all.split_off(offset)
            };
            (page, total)
        }
    }

    /// 把整份扫描结果放进翻页缓存，返回是否真的写入。
    ///
    /// 两条规则都在这里：
    /// 1. 缓存标的是 `generation` 这个**入口快照**（不是写入时刻的当前代次）；
    /// 2. 快照之后索引又变过（代次前进）就不写 —— 这批结果对应的已经是旧内容，
    ///    写进去只会让下一页命中陈旧数据，直到索引下一次变化才失效。
    ///
    /// 单独成函数是为了让这条规则能被单元测试直接驱动：并发交错在测试里没法稳定复现，
    /// 但"代次已变时必须拒写"可以用两次调用直接验出来。
    fn cache_query_page(
        &self,
        generation: u64,
        query: &str,
        entries: Vec<IndexEntry>,
        total: usize,
    ) -> bool {
        if self.generation.load(Ordering::Acquire) != generation {
            return false;
        }
        *self.query_cache.lock() = Some(QueryCache {
            generation,
            query: query.to_string(),
            entries,
            total,
        });
        true
    }

    fn search_internal(&self, query: &str, limit: usize) -> (Vec<IndexEntry>, usize) {
        if limit == 0 {
            return (Vec::new(), 0);
        }
        let filters = parse_search_filter(query);
        // 过滤条件为空（例如输入只有 AND/OR 或未识别的空 token）：
        // 直接返回空结果，绝不能退化成"全量按大小返回前 N 条"。
        if filters.is_empty() {
            return (Vec::new(), 0);
        }

        // 文本条件用于相关性排序：取第一个正向文本条件。
        let q_lower = filters
            .iter()
            .find_map(|f| match &f.kind {
                SearchFilterKind::Text(t) if !f.negate => Some(t.to_lowercase()),
                _ => None,
            })
            .unwrap_or_default();

        // 首字符分桶只在前缀语义下成立：`contains` 命中的名字，首字符可以是任意字符。
        // 历史 bug：3 个字符以上的查询被限制在"查询首字符"桶内，于是搜
        // `qm1-methodology` 永远找不到 `EQM1-METHODOLOGY.md`（E != Q）。
        // 现在只有 `前缀*`（Prefix）能提供首字符约束，其余一律全量并行过滤
        // （75 万条目实测 10-30ms，不值得为了这点开销去换漏结果）。
        let bucket = filters.iter().find_map(|f| match &f.kind {
            SearchFilterKind::Prefix(p) if !f.negate && !p.is_empty() => p.chars().next(),
            _ => None,
        });

        let entries = self.entries.read();

        // mtime 条件的"现在"只取一次（见 apply_filters_at 的说明）
        let now = chrono::Utc::now().timestamp();
        let matches = |e: &IndexEntry| -> bool { apply_filters_at(e, &filters, now) };

        // 每线程维护一个大小为 limit 的 top-K 堆，最后归并；
        // 只会 clone 最终 ≤limit 条，而不是克隆全部命中。
        let topk = if let Some(first_char) = bucket {
            // 前缀条件提供首字符约束：候选只可能落在该桶内。
            // 收集的是 &IndexEntry 引用（几百 KB），不 clone 候选路径。
            let name_index = self.name_index.read();
            let bucket_topk = match name_index.get(&first_char) {
                Some(bucket) => bucket
                    .par_iter()
                    .fold(
                        || TopK::new(limit),
                        |mut acc, &idx| {
                            if let Some(e) = entries.get(idx as usize) {
                                if matches(e) {
                                    acc.push(e, relevance_score(e, &q_lower));
                                }
                            }
                            acc
                        },
                    )
                    .reduce(|| TopK::new(limit), TopK::merge),
                None => TopK::new(limit),
            };
            drop(name_index);
            bucket_topk
        } else {
            // 无首字符约束（包含匹配 / 扩展名 / 体积 / 时间等）：全量并行过滤。
            // 直接在 entries 上并行遍历，不再先收集 Vec<&IndexEntry>：旧实现每次查询
            // 都要分配一个与索引等长的指针数组（百万级约 8–9 MB / 次查询）。
            entries
                .par_iter()
                .fold(
                    || TopK::new(limit),
                    |mut acc, e| {
                        if matches(e) {
                            acc.push(e, relevance_score(e, &q_lower));
                        }
                        acc
                    },
                )
                .reduce(|| TopK::new(limit), TopK::merge)
        };

        let total = topk.total();
        let results = topk.into_entries();

        drop(entries);
        (results, total)
    }
}

/// 搜索过滤条件
#[derive(Debug, Clone)]
pub struct SearchFilter {
    pub kind: SearchFilterKind,
    pub negate: bool,
    /// 预编译：needle 是否含真正的大小写字符（CJK/数字/标点不算）。
    ///
    /// 路径类条件（dir: / 粘贴路径）要对**每个条目**做一次大小写不敏感包含匹配，
    /// 而旧实现每次都重新问一遍"这个 needle 有没有大小写"——needle 是常量，
    /// 310 万条索引上这就是 310 万次白算。构造时算一次即可。
    needle_cased: bool,
}

impl SearchFilter {
    /// 唯一推荐构造入口：顺带把 needle 的大小写特征算出来
    pub fn new(kind: SearchFilterKind, negate: bool) -> Self {
        let needle_cased = match &kind {
            SearchFilterKind::Text(t)
            | SearchFilterKind::PathText(t)
            | SearchFilterKind::Name(t)
            | SearchFilterKind::Prefix(t)
            | SearchFilterKind::Suffix(t)
            | SearchFilterKind::Dir(t) => has_cased_char(t),
            _ => false,
        };
        Self { kind, negate, needle_cased }
    }
}

#[derive(Debug, Clone)]
pub enum SearchFilterKind {
    Text(String),
    /// 含路径分隔符的查询：按整条路径做包含匹配（用户常直接粘贴完整路径）
    PathText(String),
    /// 含路径分隔符**且含 `*`** 的查询：按路径通配匹配（`docs/*.pdf`）。
    /// 旧实现把 `*` 直接删掉（`docs/*.pdf` → `docs/.pdf`），这类查询恒 0 命中
    /// 且没有任何提示，用户只会以为"路径明明对却搜不到"。
    PathGlob(String),
    Name(String),
    Ext(String),
    Prefix(String),
    Suffix(String),
    Dir(String),
    Type { is_dir: bool },
    Size { op: FilterOp, bytes: i64 },
    Mtime { op: FilterOp, seconds: i64 },
}

#[derive(Debug, Clone, Copy)]
pub enum FilterOp {
    Gt,
    Gte,
    Lt,
    Lte,
    Eq,
    Ne,
}

fn parse_op(s: &str) -> Option<FilterOp> {
    match s {
        ">" => Some(FilterOp::Gt),
        ">=" => Some(FilterOp::Gte),
        "<" => Some(FilterOp::Lt),
        "<=" => Some(FilterOp::Lte),
        "=" | "==" => Some(FilterOp::Eq),
        "!=" | "<>" => Some(FilterOp::Ne),
        _ => None,
    }
}

fn parse_size(value: &str) -> Option<(FilterOp, i64)> {
    let s = value.trim();
    if s.is_empty() { return None; }
    let (op_str, rest) = if s.starts_with(">=") {
        (">=", &s[2..])
    } else if s.starts_with("<=") {
        ("<=", &s[2..])
    } else if s.starts_with("!=") {
        ("!=", &s[2..])
    } else if s.starts_with('=') {
        ("=", &s[1..])
    } else if s.starts_with('>') {
        (">", &s[1..])
    } else if s.starts_with('<') {
        ("<", &s[1..])
    } else {
        (">=", s)
    };
    let op = parse_op(op_str)?;
    let rest = rest.trim();

    let mut num_end = rest.len();
    let mut unit = "B";
    for (i, c) in rest.char_indices() {
        if !c.is_ascii_digit() && c != '.' {
            num_end = i;
            unit = &rest[i..];
            break;
        }
    }
    if num_end == 0 { return None; }
    let num: f64 = rest[..num_end].trim().parse().ok()?;
    // 未知单位（PB / 拼错的后缀）绝不能退化成"1 字节"：`size:>1PB` 会变成
    // `size:>1`，条件恒真 → 把"体积大于 1 字节"的全部条目都放进来，用户看到的是
    // "过滤条件没生效"，实际是条件反向失效。返回 None 让该 token 落到未识别分支
    // （按纯文本匹配）→ 即"条件不成立"，而不是"匹配全部"。
    let multiplier = match unit.trim().to_uppercase().as_str() {
        "B" => 1i64,
        "KB" => 1024i64,
        "MB" => 1024i64 * 1024,
        "GB" => 1024i64 * 1024 * 1024,
        "TB" => 1024i64 * 1024 * 1024 * 1024,
        _ => return None,
    };
    Some((op, (num * multiplier as f64) as i64))
}

fn parse_mtime(value: &str) -> Option<(FilterOp, i64)> {
    let s = value.trim();
    if s.is_empty() { return None; }
    let (op_str, rest) = if s.starts_with(">=") {
        (">=", &s[2..])
    } else if s.starts_with("<=") {
        ("<=", &s[2..])
    } else if s.starts_with("!=") {
        ("!=", &s[2..])
    } else if s.starts_with('=') {
        ("=", &s[1..])
    } else if s.starts_with('>') {
        (">", &s[1..])
    } else if s.starts_with('<') {
        ("<", &s[1..])
    } else {
        ("<=", s)
    };
    let op = parse_op(op_str)?;
    let rest = rest.trim();

    let mut num_end = rest.len();
    let mut unit = "d";
    for (i, c) in rest.char_indices() {
        if !c.is_ascii_digit() && c != '.' {
            num_end = i;
            unit = &rest[i..];
            break;
        }
    }
    if num_end == 0 { return None; }
    let num: f64 = rest[..num_end].trim().parse().ok()?;
    let multiplier = match unit.trim().to_lowercase().as_str() {
        "s" => 1i64,
        "m" => 60i64,
        "h" => 60i64 * 60,
        "d" => 24i64 * 60 * 60,
        "w" => 7i64 * 24 * 60 * 60,
        "mo" => 30i64 * 24 * 60 * 60,
        "y" => 365i64 * 24 * 60 * 60,
        _ => 24i64 * 60 * 60,
    };
    Some((op, (num * multiplier as f64) as i64))
}

/// 解析通配符/后缀等简写语法。
/// 支持 *.pdf / .pdf → Ext，prefix* → Prefix，*suffix → Suffix，
/// *mid* → Text（包含）。
fn parse_wildcard_filter(value: &str) -> Option<SearchFilterKind> {
    if value.starts_with("*.") && value.len() > 2 && !value[2..].contains('*') {
        Some(SearchFilterKind::Ext(value[2..].to_string()))
    } else if value.starts_with('.') && value.len() > 1 && !value.contains('*') {
        Some(SearchFilterKind::Ext(value[1..].to_string()))
    } else if value.starts_with('*') && value.ends_with('*') && value.len() > 2 {
        Some(SearchFilterKind::Text(value[1..value.len() - 1].to_string()))
    } else if value.starts_with('*') && value.len() > 1 {
        Some(SearchFilterKind::Suffix(value[1..].to_string()))
    } else if value.ends_with('*') && value.len() > 1 {
        Some(SearchFilterKind::Prefix(value[..value.len() - 1].to_string()))
    } else {
        None
    }
}

fn split_filter_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;
    for c in input.chars() {
        if c == '"' {
            in_quote = !in_quote;
        } else if c.is_whitespace() && !in_quote {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

pub fn parse_search_filter(input: &str) -> Vec<SearchFilter> {
    let mut filters = Vec::new();
    let mut text_parts = Vec::new();
    let mut negate_next = false;

    for raw in split_filter_tokens(input) {
        let word = raw.trim();
        if word.is_empty() { continue; }

        let upper = word.to_uppercase();
        if upper == "NOT" {
            negate_next = true;
            continue;
        }
        if upper == "AND" || upper == "OR" {
            negate_next = false;
            continue;
        }

        // `!xxx` 与 `NOT xxx` 等价（界面与文档一直宣传 `!tmp` 这类写法，
        // 但早期只实现了 NOT，导致 `!tmp` 被当成字面量 "!tmp" 去匹配、结果恒为空）
        let (word, bang) = match word.strip_prefix('!') {
            Some(rest) if !rest.is_empty() => (rest, true),
            _ => (word, false),
        };

        // 先按 `key:value` 解析；只有"已知键名"才走字段过滤，未识别的
        // （包括 `C:\x\y` 这类带盘符的路径）落到下面的纯文本分支。
        if let Some((key, value)) = word.split_once(':') {
            let key_lower = key.to_lowercase();
            let negate = negate_next || bang;
            let kind = match key_lower.as_str() {
                "ext" => Some(SearchFilterKind::Ext(value.to_lowercase())),
                "name" => Some(SearchFilterKind::Name(value.to_lowercase())),
                "dir" => Some(SearchFilterKind::Dir(normalize_query_path(&value.to_lowercase()))),
                "type" => {
                    let v = value.to_lowercase();
                    match v.as_str() {
                        "dir" | "directory" | "folder" => {
                            Some(SearchFilterKind::Type { is_dir: true })
                        }
                        "file" | "files" => Some(SearchFilterKind::Type { is_dir: false }),
                        // 未识别的 type 值**不能**默认成"只看文件"：旧实现下 `type:xyz`
                        // 会静默变成"仅文件"过滤，用户以为条件生效了却拿到被偷偷过滤的
                        // 结果。这里直接忽略该条件（不加约束）。README 只承诺
                        // type:file / type:dir，两个别名集已覆盖其全部写法。
                        _ => {
                            // 忽略条件时也必须复位挂起的 NOT：否则 `NOT type:xyz foo`
                            // 里的否定会泄漏到下一个词，把 `foo` 悄悄变成否定条件。
                            negate_next = false;
                            continue;
                        }
                    }
                }
                "size" => parse_size(value).map(|(op, bytes)| SearchFilterKind::Size { op, bytes }),
                "mtime" => parse_mtime(value).map(|(op, seconds)| SearchFilterKind::Mtime { op, seconds }),
                // 未识别的 `key:value` 不再被静默丢弃（丢弃会让过滤条件变空，
                // 进而退化成"返回全量中最大的若干项"），而是按纯文本处理。
                _ => None,
            };
            if let Some(kind) = kind {
                negate_next = false;
                filters.push(SearchFilter::new(kind, negate));
                continue;
            }
        }

        let value = word.to_lowercase();
        let negate = negate_next || bang;
        negate_next = false;
        // 含路径分隔符的查询按路径匹配：Windows 文件名不允许出现 `/` 或 `\\`，
        // 这类输入只可能是路径（把完整路径或路径片段粘进搜索框是很常见的用法）。
        if let Some(kind) = path_query_kind(&value) {
            filters.push(SearchFilter::new(kind, negate));
        } else if let Some(kind) = parse_wildcard_filter(&value) {
            filters.push(SearchFilter::new(kind, negate));
        } else if negate {
            filters.push(SearchFilter::new(SearchFilterKind::Text(value), true));
        } else {
            text_parts.push(value);
        }
    }

    if !text_parts.is_empty() {
        // 每个裸词各自成为一个 Text 条件（AND 语义），而不是拼成一个含空格的短语。
        // 旧实现把多个裸词 join(" ") 成**单个**短语，于是 `report 2024` 要求文件名里
        // 出现字面量 "report 2024"，几乎必然 0 结果 —— 与 README「组合：多条件同时满足」
        // 不符。需要短语匹配时加引号即可：`"report 2024"` 在分词阶段就是一个 token，
        // 行为与旧实现完全一致。
        // 仍然插到最前面，保持"最便宜、命中率最高的文本条件先求值"的顺序。
        let text_filters: Vec<SearchFilter> = text_parts
            .into_iter()
            .map(|part| SearchFilter::new(SearchFilterKind::Text(part), false))
            .collect();
        filters.splice(0..0, text_filters);
    }

    sort_filters_by_cost(&mut filters);
    filters
}

/// 条件求值成本分级：小的先算。
///
/// AND 语义可交换，所以调整顺序不影响结果，只影响短路发生在哪一步。排序依据是
/// **单条目求值成本**而不是命中率 —— 成本低的先算在期望上是弱优的：
///   * O(1) 谓词（type / size / mtime）即使全放行也只多一次整数比较，代价可忽略；
///   * 反过来，先算一次全路径扫描再算体积，贵的那次就白做了。
/// 同一档内保持用户书写顺序（稳定排序），便于解释与排查。
fn filter_cost_rank(kind: &SearchFilterKind) -> u8 {
    match kind {
        // O(1)：整数比较
        SearchFilterKind::Type { .. }
        | SearchFilterKind::Size { .. }
        | SearchFilterKind::Mtime { .. } => 0,
        // 只看文件名末段
        SearchFilterKind::Ext(_) => 1,
        // 文件名级匹配（比整条路径短得多）
        SearchFilterKind::Prefix(_)
        | SearchFilterKind::Suffix(_)
        | SearchFilterKind::Name(_)
        | SearchFilterKind::Text(_) => 2,
        // 整条路径扫描
        SearchFilterKind::Dir(_) | SearchFilterKind::PathText(_) => 3,
        // 通配要额外分配一份小写路径
        SearchFilterKind::PathGlob(_) => 4,
    }
}

fn sort_filters_by_cost(filters: &mut [SearchFilter]) {
    filters.sort_by_key(|f| filter_cost_rank(&f.kind));
}

/// 在给定"现在"下求值全部条件。
///
/// `now` 由调用方传入：搜索热路径对百万级索引逐条目判定，旧实现在 Mtime 条件里
/// 每条目都调一次 `chrono::Utc::now()`，带 `mtime:` 的查询会做上百万次时钟读取。
fn apply_filters_at(entry: &IndexEntry, filters: &[SearchFilter], now: i64) -> bool {
    for f in filters {
        let matched = match &f.kind {
            SearchFilterKind::Text(t) => entry.name_lower.contains(t),
            SearchFilterKind::PathText(p) => {
                contains_ignore_case_known_ascii_pre(&entry.path, p, entry.path_ascii, f.needle_cased)
            }
            SearchFilterKind::Name(n) => entry.name_lower.contains(n),
            SearchFilterKind::Prefix(p) => entry.name_lower.starts_with(p),
            SearchFilterKind::Suffix(s) => entry.name_lower.ends_with(s),
            // ext 不再单独存储：从 name_lower 现算（零分配）
            SearchFilterKind::Ext(e) => {
                !entry.is_dir
                    && entry
                        .name_lower
                        .rsplit_once('.')
                        .map(|(_, ext)| ext.eq_ignore_ascii_case(e))
                        .unwrap_or(false)
            }
            // 用无分配的 ASCII 快速路径，避免每条目一次 String 分配
            SearchFilterKind::Dir(d) => {
                contains_ignore_case_known_ascii_pre(&entry.path, d, entry.path_ascii, f.needle_cased)
            }
            SearchFilterKind::PathGlob(p) => path_glob_matches(&entry.path, p),
            SearchFilterKind::Type { is_dir } => entry.is_dir == *is_dir,
            SearchFilterKind::Size { op, bytes } => compare_op(entry.size, *op, *bytes),
            SearchFilterKind::Mtime { op, seconds } => {
                let age = now - entry.mtime;
                compare_op(age, *op, *seconds)
            }
        };
        if matched == f.negate {
            return false;
        }
    }
    true
}

/// 便捷入口：自行取一次当前时间（测试与非热路径使用）。
#[cfg(test)]
fn apply_filters(entry: &IndexEntry, filters: &[SearchFilter]) -> bool {
    apply_filters_at(entry, filters, chrono::Utc::now().timestamp())
}

fn compare_op(a: i64, op: FilterOp, b: i64) -> bool {
    match op {
        FilterOp::Gt => a > b,
        FilterOp::Gte => a >= b,
        FilterOp::Lt => a < b,
        FilterOp::Lte => a <= b,
        FilterOp::Eq => a == b,
        FilterOp::Ne => a != b,
    }
}

/// 本地（当前目录）过滤：与全局搜索共用同一套 Everything 式语法。
///
/// 与 `apply_filters` 的区别：直接作用于 `Item` 的字段，不需要构造 `IndexEntry`；
/// 且纯文本条件同时匹配"文件名或完整路径"（与 README 的本地过滤说明一致）。
pub fn item_matches_filters(
    name: &str,
    path: &str,
    size: i64,
    is_dir: bool,
    mtime: i64,
    filters: &[SearchFilter],
) -> bool {
    item_matches_filters_at(
        name,
        path,
        size,
        is_dir,
        mtime,
        filters,
        chrono::Utc::now().timestamp(),
    )
}

/// 同 `item_matches_filters`，但"现在"由调用方传入。
///
/// 本地过滤是**逐条目**调用的，旧实现每次都在 Mtime 条件里读一次时钟；
/// 上层循环取一次时间传入即可（见 `commands::scan_directory_paged`）。
pub fn item_matches_filters_at(
    name: &str,
    path: &str,
    size: i64,
    is_dir: bool,
    mtime: i64,
    filters: &[SearchFilter],
    now: i64,
) -> bool {
    for f in filters {
        let matched = match &f.kind {
            SearchFilterKind::Text(t) => {
                contains_ignore_case_pre(name, t, f.needle_cased)
                    || contains_ignore_case_pre(path, t, f.needle_cased)
            }
            SearchFilterKind::PathText(p) => contains_ignore_case_pre(path, p, f.needle_cased),
            SearchFilterKind::Name(n) => contains_ignore_case_pre(name, n, f.needle_cased),
            SearchFilterKind::Prefix(p) => starts_with_ignore_case_ci(name, p),
            SearchFilterKind::Suffix(sfx) => ends_with_ignore_case_ci(name, sfx),
            SearchFilterKind::Ext(e) => !is_dir && extension_matches(name, e),
            SearchFilterKind::Dir(d) => contains_ignore_case_pre(path, d, f.needle_cased),
            SearchFilterKind::PathGlob(p) => path_glob_matches(path, p),
            SearchFilterKind::Type { is_dir: want_dir } => is_dir == *want_dir,
            SearchFilterKind::Size { op, bytes } => compare_op(size, *op, *bytes),
            SearchFilterKind::Mtime { op, seconds } => compare_op(now - mtime, *op, *seconds),
        };
        if matched == f.negate {
            return false;
        }
    }
    true
}

/// 是否含"有大小写区分"的字符（Unicode 语义）。
///
/// 用来判断大小写折叠是否**可能**改变匹配结果：CJK、数字、标点都不算有大小写。
/// 若一段文本没有任何这类字符，折叠对它就是恒等变换。
fn has_cased_char(s: &str) -> bool {
    s.chars().any(|c| c.is_lowercase() || c.is_uppercase())
}

/// 大小写不敏感的包含匹配（尽量零分配）。
///
/// 旧实现对非 ASCII 场景一律 `haystack.to_lowercase().contains(..)`：在 310 万条索引上
/// 每个条目都要分配一份小写路径 —— CJK 查询（其折叠本是恒等变换）为此白付 310 万次
/// 堆分配。现在按"折叠是否可能改变结果"分流：
/// 1. needle 不含大小写字符（CJK/数字/标点）→ 折叠不可能创造或破坏匹配 → 朴素包含；
/// 2. 否则先做 ASCII 字节窗口扫描（零分配，且对 ASCII 折叠 + 非 ASCII 逐字节精确）；
/// 3. 窗口未命中且 haystack 也不含大小写字符 → 折叠是恒等，结论已完整，无需再分配；
/// 4. 仅当两侧都涉及真正的大小写字符（如西里尔/希腊文）时才回退到小写副本比较。
fn contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    contains_ignore_case_pre(haystack, needle_lower, has_cased_char(needle_lower))
}

/// 与 `contains_ignore_case` 完全等价，但 needle 的大小写特征由调用方给出（常量，可预编译）。
///
/// 本地目录过滤（`item_matches_filters_at`）对同一批条件要判定整个目录的条目，
/// needle 特征在整次过滤里不变，没必要逐条重算。
fn contains_ignore_case_pre(haystack: &str, needle_lower: &str, needle_cased: bool) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.len() < needle_lower.len() {
        return false;
    }
    if !needle_cased {
        return haystack.contains(needle_lower);
    }

    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n)) {
        return true;
    }
    // 窗口扫描未命中后，只有在"Unicode 折叠可能创造匹配"时才值得分配小写副本：
    // - 纯 ASCII haystack：字节窗口比较已是最终结论（ASCII 折叠全覆盖），直接 false。
    //   这一条曾经被我丢掉，导致 ASCII needle 的每次未命中都要 `to_lowercase()` 分配
    //   一份路径副本 —— 310 万条上实测 448ms → 829ms 的退化。
    // - 非 ASCII 但无大小写字符（CJK/数字/标点）：折叠是恒等，同样 false。
    // `is_ascii()` 是 SIMD 短路检查，比逐字符 `has_cased_char` 便宜得多，故放在前面。
    if haystack.is_ascii() || !has_cased_char(haystack) {
        return false;
    }
    haystack.to_lowercase().contains(needle_lower)
}

/// 与 `contains_ignore_case` 语义完全一致，但调用方已知 `haystack_is_ascii`
/// （来自 `IndexEntry::path_ascii`，入库时算过一次）。
///
/// 热路径收益：`dir:` / `PathText` 要在 310 万条完整路径上逐条判定。原实现窗口未命中后
/// 必然对每条路径再做一次 `is_ascii()` 全串扫描；带标记后纯 ASCII 路径（本机索引 94.7%）
/// 的未命中判定只剩字节窗口扫描，不再扫 `is_ascii()`、也不分配。
///
/// 实测（约 310 万条真实索引，needle="windows"，4 个变体交替跑 3 轮取最小，多次运行波动 ±3ms）：
/// 纯窗口扫描 427ms / 旧 `contains_ignore_case` 562ms / 本函数（真实标记）506ms。
/// 差掉的约 56ms 正是 294 万条 ASCII 路径上的 `is_ascii()`（单次全量冷扫 100~145ms，
/// 但热路径里路径字节已被窗口扫描带入缓存，故计入 loop 后只值这个数）；剩下的约 72ms
/// 是 16.4 万条非 ASCII 路径走 Unicode 折叠回退时 `to_lowercase()` 分配的成本 —— 那部分
/// 不能省，省掉就会漏掉西里尔 / `İ` 这类只有折叠后才能命中的路径。
///
/// 语义等价性：`haystack_is_ascii == true` 时，字节窗口比较已覆盖全部 ASCII 折叠，
/// 未命中就是最终结论 —— 与原实现 `if haystack.is_ascii() { return false; }` 是同一条分支，
/// 只是判定结果改成构造期缓存。`haystack_is_ascii == false` 时原样回退完整实现。
#[cfg(test)]
fn contains_ignore_case_known_ascii(
    haystack: &str,
    needle_lower: &str,
    haystack_is_ascii: bool,
) -> bool {
    if !haystack_is_ascii {
        return contains_ignore_case(haystack, needle_lower);
    }
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.len() < needle_lower.len() {
        return false;
    }
    // needle 不含大小写字符（CJK/数字/标点）时折叠是恒等变换，字节包含即最终结论。
    if !has_cased_char(needle_lower) {
        return haystack.contains(needle_lower);
    }
    // 纯 ASCII haystack：大小写折叠只涉及 ASCII，字节窗口扫描即完整判定。
    haystack
        .as_bytes()
        .windows(needle_lower.len())
        .any(|w| w.eq_ignore_ascii_case(needle_lower.as_bytes()))
}

/// 与 `contains_ignore_case_known_ascii` 相同，但 needle 的大小写特征由调用方预编译给出。
///
/// 为什么值得单开一个入口：这条路径对**每个条目**求值一次，而 `has_cased_char(needle)`
/// 的结果在整个查询里是常量。310 万条索引上旧写法每次查询白算 310 万次。
fn contains_ignore_case_known_ascii_pre(
    haystack: &str,
    needle_lower: &str,
    haystack_is_ascii: bool,
    needle_cased: bool,
) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.len() < needle_lower.len() {
        return false;
    }
    // needle 不含大小写字符（CJK/数字/标点）时折叠是恒等变换，字节包含即最终结论
    if !needle_cased {
        return haystack.contains(needle_lower);
    }
    if haystack_is_ascii {
        return haystack
            .as_bytes()
            .windows(needle_lower.len())
            .any(|w| w.eq_ignore_ascii_case(needle_lower.as_bytes()));
    }
    // 非 ASCII haystack：仍要覆盖 Unicode 折叠（西里尔 / İ 等），回退完整实现
    contains_ignore_case(haystack, needle_lower)
}
fn starts_with_ignore_case_ci(haystack: &str, prefix_lower: &str) -> bool {
    if haystack
        .get(..prefix_lower.len())
        .is_some_and(|h| h.eq_ignore_ascii_case(prefix_lower))
    {
        return true;
    }
    // 只有"含真正大小写字符"的非 ASCII 文本才需要小写副本比较；
    // CJK 路径的折叠是恒等变换，前面按字节的比较已经给出完整结论。
    !haystack.is_ascii() && has_cased_char(haystack) && haystack.to_lowercase().starts_with(prefix_lower)
}

fn ends_with_ignore_case_ci(haystack: &str, suffix_lower: &str) -> bool {
    if haystack.len() >= suffix_lower.len()
        && haystack
            .get(haystack.len() - suffix_lower.len()..)
            .is_some_and(|h| h.eq_ignore_ascii_case(suffix_lower))
    {
        return true;
    }
    // 同 starts_with：无大小写字符的 haystack 不需要分配小写副本
    !haystack.is_ascii() && has_cased_char(haystack) && haystack.to_lowercase().ends_with(suffix_lower)
}

fn extension_matches(name: &str, ext_lower: &str) -> bool {
    match name.rsplit_once('.') {
        Some((_, ext)) => ext.eq_ignore_ascii_case(ext_lower),
        None => false,
    }
}

/// 路径通配匹配：`docs/*.pdf`、`*/photos/*.jpg`、`C:/proj/*/src/*.rs`。
///
/// 语义：`*` 匹配任意字符（含分隔符），其余字面片段必须**按顺序**出现在路径里；
/// 后一段必须在前一段结束之后才继续找。与 Everything 的路径通配口径一致
/// （`docs\*.pdf` 命中 `.../docs/x.pdf`，也命中 `.../docs/a/b.pdf`）。
///
/// 为什么单独走"小写副本 + `str::find`"：定位后续片段需要命中位置，
/// `contains_ignore_case_known_ascii` 只返回 bool。只有含 `*` 的路径查询会走到这里，
/// 每条目多一次小写副本是可接受的代价 —— 旧实现是直接把 `*` 删掉，恒 0 命中。
fn path_glob_matches(haystack: &str, pattern_lower: &str) -> bool {
    let hay = haystack.to_lowercase();
    let mut cursor = 0usize;
    for seg in pattern_lower.split('*') {
        if seg.is_empty() {
            // 连续 `**` 与单个 `*` 等价
            continue;
        }
        match hay[cursor..].find(seg) {
            Some(pos) => cursor += pos + seg.len(),
            None => return false,
        }
    }
    true
}

/// 搜索结果 top-K 收集器。
///
/// BinaryHeap 的 Ord 定义为"越差越大"，因此堆顶始终是当前最差候选：
/// 堆未满时直接压入；已满时只在"新候选优于堆顶"时替换，单次 O(log k)。
struct TopK<'a> {
    limit: usize,
    heap: BinaryHeap<Candidate<'a>>,
    /// 命中总数（用于"共 N 项命中，已显示前 M 项"）
    count: usize,
}

#[derive(Clone, Copy)]
struct Candidate<'a> {
    entry: &'a IndexEntry,
    score: i64,
}

impl<'a> Candidate<'a> {
    /// 与最终排序一致的"更优"判断：
    /// 相关性分数降序 → name_lower 升序 → path 升序
    fn better_than(&self, other: &Self) -> bool {
        self.score > other.score
            || (self.score == other.score
                && (self.entry.name_lower < other.entry.name_lower
                    || (self.entry.name_lower == other.entry.name_lower
                        && self.entry.path < other.entry.path)))
    }
}

impl PartialEq for Candidate<'_> {
    fn eq(&self, other: &Self) -> bool {
        !self.better_than(other) && !other.better_than(self)
    }
}
impl Eq for Candidate<'_> {}
impl PartialOrd for Candidate<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Candidate<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        if self.better_than(other) {
            std::cmp::Ordering::Less
        } else if other.better_than(self) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    }
}

impl<'a> TopK<'a> {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            heap: BinaryHeap::with_capacity(limit.min(1024)),
            count: 0,
        }
    }

    fn push(&mut self, entry: &'a IndexEntry, score: i64) {
        // 计数封顶：到顶后不再累加（结果集本身不受影响，见 TOTAL_COUNT_CAP 说明）
        if self.count < TOTAL_COUNT_CAP {
            self.count += 1;
        }
        let candidate = Candidate { entry, score };
        if self.heap.len() < self.limit {
            self.heap.push(candidate);
        } else if let Some(worst) = self.heap.peek() {
            if candidate.better_than(worst) {
                self.heap.pop();
                self.heap.push(candidate);
            }
        }
    }

    fn merge(mut self, other: Self) -> Self {
        self.count = (self.count + other.count).min(TOTAL_COUNT_CAP);
        for candidate in other.heap {
            if self.heap.len() < self.limit {
                self.heap.push(candidate);
            } else if let Some(worst) = self.heap.peek() {
                if candidate.better_than(worst) {
                    self.heap.pop();
                    self.heap.push(candidate);
                }
            }
        }
        self
    }

    /// 命中总数
    fn total(&self) -> usize {
        self.count
    }

    /// 升序出堆（最优在前），此时才 clone 结果条目并补上文件名
    fn into_entries(self) -> Vec<IndexEntry> {
        self.heap
            .into_sorted_vec()
            .into_iter()
            // 存储态没有 name：序列化给前端时由 path 派生（见 IndexEntry 的 Serialize）
            .map(|c| c.entry.clone())
            .collect()
    }
}

fn relevance_score(entry: &IndexEntry, query_lower: &str) -> i64 {
    if query_lower.is_empty() {
        return entry.size;
    }
    let base = if entry.name_lower == query_lower {
        3i64 << 60
    } else if entry.name_lower.starts_with(query_lower) {
        2i64 << 60
    } else {
        1i64 << 60
    };
    base + entry.size
}

/// 规范化路径为绝对路径（统一正斜杠，并确保含盘符前缀 C:/...）
pub(crate) fn normalize_abs_path(drive: char, path: &str) -> String {
    let p = path.replace('\\', "/");
    let vol_prefix = format!("{}:/", drive);
    let vol_alt = format!("{}:", drive);
    if p.starts_with(&vol_prefix) || p.starts_with(&vol_alt) {
        p
    } else if p.is_empty() {
        vol_prefix
    } else {
        format!("{}{}", vol_prefix, p)
    }
}

/// 判断 `key` 是否为 `base` 本身或其子路径（路径分隔符已统一为 `/`）。
fn is_same_or_child(base: &str, key: &str) -> bool {
    if key.eq_ignore_ascii_case(base) {
        return true;
    }
    let child_prefix = if base.ends_with('/') {
        base.to_string()
    } else {
        format!("{}/", base)
    };
    key.get(..child_prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(&child_prefix))
}

/// 索引路径规范化：统一正斜杠、折叠重复分隔符、盘符大写、去掉末尾分隔符。
///
/// 只做分隔符与盘符层面的规范化：索引里存的是展示给用户的路径，
/// 卷内真实大小写由文件系统枚举给出，保持原样。
/// 已经是规范形式时原样借用，避免每次写入索引都多一次分配。
pub fn normalize_index_path(path: &str) -> std::borrow::Cow<'_, str> {
    let bytes = path.as_bytes();
    let has_drive = bytes.len() >= 2 && bytes[1] == b':';
    let clean = !bytes.contains(&b'\\')
        && !path.contains("//")
        && !path.ends_with('/')
        && (!has_drive || bytes[0].is_ascii_uppercase());
    if clean {
        return std::borrow::Cow::Borrowed(path);
    }

    let mut out = String::with_capacity(path.len() + 4);
    let mut prev_slash = false;
    for (i, ch) in path.chars().enumerate() {
        let c = if ch == '\\' { '/' } else { ch };
        if c == '/' {
            if prev_slash {
                continue;
            }
            prev_slash = true;
        } else {
            prev_slash = false;
        }
        if i == 0 && has_drive && c.is_ascii_lowercase() {
            out.push(c.to_ascii_uppercase());
        } else {
            out.push(c);
        }
    }
    while out.len() > 3 && out.ends_with('/') {
        out.pop();
    }
    std::borrow::Cow::Owned(out)
}

/// 判断（已规范化的）路径是否为绝对路径：`C:/...` 或 `/...`。
fn is_absolute_index_path(path: &str) -> bool {
    let b = path.as_bytes();
    (b.len() >= 3 && b[1] == b':' && b[2] == b'/') || b.first() == Some(&b'/')
}

/// 计算某个扫描条目在索引里的绝对路径。
///
/// `item.path` 在 CLI/管道场景下可能是扫描根下的相对路径，主界面扫描结果则已经
/// 是绝对路径，因此必须按"是否绝对路径 / 是否落在扫描根下"判断，而不能靠字符串
/// 前缀比较：扫描根写成 `C:\Users\me` 这类反斜杠形式时比较必然失败，
/// 于是拼出 `C:\Users\me/C:/Users/me/xxx` 脏路径（既污染搜索又制造重复项）。
pub fn index_path_for(scan_path: &str, item_path: &str) -> String {
    let base =
            normalize_index_path(scan_path.trim_end_matches(|c| c == '/' || c == '\\')).into_owned();
    if item_path.is_empty() {
        return base;
    }
    let rel = normalize_index_path(item_path);
    let joined = if is_absolute_index_path(&rel) || is_same_or_child(&base, &rel) {
        rel.into_owned()
    } else {
        format!("{}/{}", base, rel.trim_start_matches('/'))
    };
    normalize_index_path(&joined).into_owned()
}

/// 修复历史版本拼坏的索引路径（形如 `C:\root/C:/root/xxx`）。
///
/// Windows 文件名里不允许出现 `:`，所以第一个 `/<盘符>:/` 之后的一定是真实绝对路径。
/// 返回修好的路径；不需要修复时返回 None。
pub fn repair_corrupt_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if bytes.len() < 6 {
        return None;
    }
    let mut start = None;
    for i in 0..bytes.len() - 3 {
        if bytes[i] == b'/'
            && bytes[i + 1].is_ascii_alphabetic()
            && bytes[i + 2] == b':'
            && bytes[i + 3] == b'/'
        {
            start = Some(i + 1);
            break;
        }
    }
    let fixed = normalize_index_path(&path[start?..]).into_owned();
    if is_absolute_index_path(&fixed) {
        Some(fixed)
    } else {
        None
    }
}

/// 入库兜底：路径里出现反斜杠说明上游漏了规范化（历史脏数据或新增调用点）。
/// 命中概率极低，因此只有真的含 `\` 时才走慢路径。
fn repair_entry_path(entry: IndexEntry) -> IndexEntry {
    if entry.path.as_bytes().contains(&b'\\') {
        // 路径被改写 → 必须重算 path_ascii（走构造函数，别手写字段）
        let path = normalize_index_path(&entry.path).into_owned();
        return IndexEntry::new(path, entry.name_lower, entry.size, entry.is_dir, entry.mtime);
    }
    entry
}

/// 查询里的路径片段规范化（与索引里的写法对齐：正斜杠、无重复分隔符、无末尾分隔符）。
fn normalize_query_path(value_lower: &str) -> String {
    let mut out = String::with_capacity(value_lower.len());
    let mut prev_slash = false;
    for ch in value_lower.chars() {
        let c = if ch == '\\' { '/' } else { ch };
        if c == '/' {
            if prev_slash {
                continue;
            }
            prev_slash = true;
        } else {
            prev_slash = false;
        }
        out.push(c);
    }
    while out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    out
}

/// 含路径分隔符的查询：Windows 文件名不允许出现 `/` 与 `\`，
/// 因此这类输入只可能是路径，按"整条路径包含"匹配（用户常直接粘贴完整路径）。
fn path_query_kind(value_lower: &str) -> Option<SearchFilterKind> {
    if !value_lower.contains('/') && !value_lower.contains('\\') {
        return None;
    }
    // 通配符不能像旧实现那样直接删掉：`docs/*.pdf` 会被清成 `docs/.pdf`，
    // 于是这条查询恒 0 命中（且用户看不到任何提示）。含 `*` 时保留通配，
    // 交给 path_glob_matches 按"片段顺序出现"匹配。
    let cleaned = normalize_query_path(value_lower);
    if cleaned.is_empty() {
        return None;
    }
    if cleaned.contains('*') {
        return Some(SearchFilterKind::PathGlob(cleaned));
    }
    Some(SearchFilterKind::PathText(cleaned))
}

// ─── 索引构建锁 ────────────────────────────────────────────

/// NTFS 目录属性位（USN 记录里的 attributes 用同一位）
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
/// 单次同步允许"目录改名重挂子树"的最大条目数：超过就交给全量重建
const MAX_REPATH_ENTRIES: usize = 20_000;
/// 首次追赶时允许的历史积压上限。
///
/// 增量应用约 1.67ms/条（每条要随机读 MFT 解析 FRN→路径），而全盘 MFT 重建
/// 只要 2.4-3.5s——也就是说积压超过约 2000 条时，直接让用户重建索引反而更快。
/// 因此超过这个量就播种到当前位置并标记"建议重建"，不做无谓的追赶。
const MAX_CATCHUP_RECORDS: i64 = 2_000;
/// 增量同步每次读取并处理的记录条数上限。
///
/// 每条变更要随机读 MFT 解析 FRN→路径（跨目录约 5-8ms），200 条 ≈ 1-1.6s，
/// 配合时间预算可以保证一次同步不会长时间占用后台线程。
const CHUNK_RECORDS: usize = 200;
/// 锁文件被视为残留的时限（秒）
const BUILD_LOCK_STALE_SECS: u64 = 30 * 60;

/// 每个盘的 USN 检查点与同步状态（随 IndexMeta 一起持久化）。
#[derive(Debug, Clone, Default, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsnSyncState {
    /// 盘符（"C"）→ 检查点；只有全盘构建过的盘才会有
    pub checkpoints: HashMap<String, crate::fs::UsnCheckpoint>,
    /// 增量窗口已失效、只能靠重建索引恢复的盘
    pub stale_drives: Vec<String>,
    /// 最近一次同步完成时间（Unix 秒，0 = 尚未同步）
    pub last_sync_at: i64,
    /// 累计应用的变更条数
    pub applied_total: u64,
}

/// 一次增量同步的结果（诊断与界面提示用）
#[derive(Debug, Clone, Default)]
pub struct UsnSyncReport {
    /// 本次**真正落到索引**的变更条数
    pub applied: usize,
    /// 需要应用但路径解析失败而被跳过的条数（checkpoint 仍会越过它们）。
    ///
    /// 单列而不并进 applied：这些变更没有落到索引，混进"应用 N 条"会把
    /// 真实遗漏藏起来（旧实现就是这样：解析失败的记录照样 +1）。
    pub skipped: usize,
    /// 删除的条目数
    pub removals: usize,
    /// 新增/更新的条目数
    pub upserts: usize,
    /// 目录改名重挂的条目数
    pub repathed: usize,
    /// 增量窗口失效、需要重建索引的盘
    pub stale: Vec<char>,
    /// 本次因预算耗尽而仍有积压
    pub backlog: bool,
    pub elapsed_ms: u64,
}

impl UsnSyncReport {
    pub fn summary(&self) -> String {
        if self.applied == 0 && self.skipped == 0 && self.stale.is_empty() && !self.backlog {
            return format!("索引已是最新（{}ms）", self.elapsed_ms);
        }
        let mut parts = vec![format!(
            "增量同步：应用 {} 条（新增/更新 {}，删除 {}）",
            self.applied, self.upserts, self.removals
        )];
        if self.repathed > 0 {
            parts.push(format!("目录改名重挂 {} 条", self.repathed));
        }
        if self.skipped > 0 {
            // 这部分是真实遗漏（checkpoint 已越过），必须在界面上可见
            parts.push(format!("跳过 {} 条（路径解析失败）", self.skipped));
        }
        if !self.stale.is_empty() {
            parts.push(format!("{:?} 增量窗口失效，建议重建索引", self.stale));
        }
        if self.backlog {
            parts.push(String::from("仍有积压，稍后继续"));
        }
        parts.push(format!("{}ms", self.elapsed_ms));
        parts.join("，")
    }
}

/// 索引构建锁：进程内原子标志 + 跨进程锁文件。
///
/// 构建未完成时再次触发构建，不仅会互相覆盖结果，峰值内存还会翻倍
/// （低内存机器上这是闪退的直接诱因），因此必须互斥。
pub struct IndexBuildGuard<'a> {
    index: &'a GlobalIndex,
    lock_path: Option<std::path::PathBuf>,
    /// 本 Guard 写进锁文件的随机 token：drop 时用它判断"锁还是不是我那份"
    token: String,
}

impl std::fmt::Debug for IndexBuildGuard<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IndexBuildGuard")
            .field("lock_path", &self.lock_path)
            .finish()
    }
}

impl Drop for IndexBuildGuard<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.lock_path.take() {
            // 只删"自己写的那份"锁：构建超过 BUILD_LOCK_STALE_SECS 后可能已被别的
            // 实例合法接管（见 may_take_over），旧实现无条件 remove_file 会把
            // **接管者**的锁删掉 —— 第三个实例随即也能拿到锁，并发构建、内存翻倍。
            // 读不到锁文件（已被删除/改名）说明无需处理，什么都不做。
            let still_mine = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| BuildLockInfo::parse(&text))
                .is_some_and(|info| info.token == self.token);
            if still_mine {
                let _ = std::fs::remove_file(&path);
            }
        }
        self.index.building.store(false, Ordering::SeqCst);
    }
}

/// 锁文件内容：pid / 夺取时刻 / 随机 token，一行一个。
///
/// pid 判断"持有者还活着吗"，token 判断"锁还是不是我的"。旧锁文件只有一行 pid，
/// `parse` 对缺失字段做容错（token 视为空），于是老版本留下的残锁照样能识别，
/// 也不会因为 token 为空而误删别人的锁。
#[derive(Debug, Clone)]
struct BuildLockInfo {
    pid: u32,
    started_at: u64,
    token: String,
}

impl BuildLockInfo {
    fn to_file_text(&self) -> String {
        format!("{}\n{}\n{}\n", self.pid, self.started_at, self.token)
    }

    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let pid = lines.next()?.trim().parse::<u32>().ok()?;
        let started_at = lines
            .next()
            .and_then(|line| line.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let token = lines.next().unwrap_or_default().trim().to_string();
        Some(BuildLockInfo {
            pid,
            started_at,
            token,
        })
    }
}

/// 是否允许夺取已有锁文件。
///
/// 旧判据是 `!alive || !fresh`：只要锁文件超过 BUILD_LOCK_STALE_SECS（30 分钟）就夺取。
/// 但慢盘/大容量的 MFT 全盘构建超过 30 分钟是常态，于是第二个实例会把仍在跑的构建
/// 的锁抢走：两边同时构建（峰值内存翻倍，低内存机器直接闪退），原实例 drop 时还会
/// 删掉新持有者的锁。
///
/// 现在的判据只有一条：**记录里的 pid 必须已经不在了**。
/// - pid 还活着 → 哪怕锁文件很旧也绝不夺取（长时间构建是合法状态）；
/// - pid 已不存在 → 可以接管（进程崩溃留下的残锁）；
/// - 锁文件读不出 pid（写了一半 / 内容损坏）→ 只有 mtime 也超时才接管，
///   避免抢走"刚 create、内容还没写完"的活锁。
fn may_take_over(pid_known: bool, alive: bool, mtime_stale: bool) -> bool {
    if pid_known {
        return !alive;
    }
    mtime_stale
}

/// 锁文件路径（`FLASHDIR_BUILD_LOCK` 可覆盖，便于自测）。
fn build_lock_path() -> std::path::PathBuf {
    if let Ok(custom) = std::env::var("FLASHDIR_BUILD_LOCK") {
        if !custom.trim().is_empty() {
            return std::path::PathBuf::from(custom);
        }
    }
    let mut path = std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    path.push(".flashdir");
    path.push("index-build.lock");
    path
}

#[cfg(target_os = "windows")]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle == 0 {
            return false;
        }
        CloseHandle(handle);
        true
    }
}

#[cfg(not(target_os = "windows"))]
fn process_alive(_pid: u32) -> bool {
    false
}

/// 获取跨进程构建锁。成功返回 (锁文件路径, 本 Guard 的 token)，Drop 时按 token 删除。
fn acquire_build_lock_file() -> Result<(std::path::PathBuf, String), String> {
    let path = build_lock_path();
    acquire_build_lock_at(&path)
}

/// 同上，但锁文件路径由调用方给出。
///
/// 独立成函数是为了让测试直接指定路径：`FLASHDIR_BUILD_LOCK` 是进程级环境变量，
/// 多个并行测试争用同一个变量会互相踩（偶发失败），而这里只需要一个临时文件。
fn acquire_build_lock_at(path: &std::path::Path) -> Result<(std::path::PathBuf, String), String> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let mine = BuildLockInfo {
        pid: std::process::id(),
        started_at: chrono::Utc::now().timestamp().max(0) as u64,
        token: uuid::Uuid::new_v4().simple().to_string(),
    };
    for attempt in 0..2 {
        match std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
        {
            Ok(mut file) => {
                // 内容必须写成功才算"拿到锁"：只有 pid 的空文件谁都判断不了，
                // 反而会卡住所有实例（宁可失败重试，也不要留下半截锁）。
                if let Err(e) = file.write_all(mine.to_file_text().as_bytes()) {
                    drop(file);
                    let _ = std::fs::remove_file(path);
                    return Err(format!("无法写入索引构建锁: {e}"));
                }
                return Ok((path.to_path_buf(), mine.token.clone()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let recorded = std::fs::read_to_string(path)
                    .ok()
                    .and_then(|text| BuildLockInfo::parse(&text));
                let alive = recorded.as_ref().is_some_and(|info| process_alive(info.pid));
                let mtime_stale = std::fs::metadata(path)
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|time| time.elapsed().ok())
                    .map(|age| age.as_secs() >= BUILD_LOCK_STALE_SECS)
                    .unwrap_or(false);
                if attempt == 0 && may_take_over(recorded.is_some(), alive, mtime_stale) {
                    if let Some(info) = &recorded {
                        // 接管是"跨实例改状态"的行为，必须留痕（含旧持有者的 pid/时刻）
                        crate::diag::log_line(&format!(
                            "[BuildLock] 接管残留构建锁：pid={} started_at={}",
                            info.pid, info.started_at
                        ));
                    }
                    let _ = std::fs::remove_file(path);
                    continue;
                }
                return Err(match recorded {
                    Some(info) if alive => format!(
                        "另一个 FlashDir 实例（pid {}）正在构建索引，请等它完成后重试",
                        info.pid
                    ),
                    _ => String::from("索引构建锁被占用（疑似残留锁文件），请稍后重试"),
                });
            }
            Err(e) => return Err(format!("无法创建索引构建锁: {e}")),
        }
    }
    Err(String::from("无法获取索引构建锁"))
}

// ─── USN 增量同步 ──────────────────────────────────────────

/// 本次同步产生的磁盘操作（内存已经即时生效，磁盘统一在最后落库）
#[derive(Default)]
struct DeltaSink {
    upserts: Vec<IndexEntry>,
    /// 需要删除的确切路径（文件删除、目录子树的每个条目、改名前的旧路径）。
    /// 用确切路径而不是前缀：`DELETE ... LIKE 'prefix/%'` 是整表扫描，
    /// 几十个目录删除就能让一次同步卡二十秒。
    removals: Vec<String>,
    /// 目录删除/改名涉及的前缀，仅用于在内存里一次性收集命中路径
    dir_prefixes: Vec<String>,
}

impl DeltaSink {
    fn flush(&self) {
        self.flush_to(&crate::disk_cache::DiskCache::instance());
    }

    /// 落库的实参化版本（测试可指向临时库，不必碰用户真实的 cache_v2.db）。
    ///
    /// **顺序是契约：先删后插。** 同一路径同时出现在 `removals` 与 `upserts` 里是
    /// 正常现象 —— `repath_subtree` 会同时登记"旧路径删除 + 新路径写入"，文件"删了
    /// 又建"也走同一条路。倒过来执行会把刚写进去的条目再删掉，磁盘索引上这条路径
    /// 就永久缺了（重启后搜索与界面不一致，且只有重建索引能恢复）。
    ///
    /// 空 sink 必须是无操作：`sync_usn` 每个盘都会 flush 一次，没有变更时不该产生
    /// 任何 SQL（`remove_global_index_by_paths` 内部也各自挡了空列表，这里是第二道）。
    fn flush_to(&self, cache: &crate::disk_cache::DiskCache) {
        // 旧实现用 `let _ = ...` 静默吞掉错误：内存索引已经更新而磁盘索引没有，
        // 两者会长期分叉且没有任何线索。这里至少各留一条日志，便于诊断"重启后
        // 搜索与界面不一致"这类问题。
        if !self.removals.is_empty() {
            if let Err(e) = cache.remove_global_index_by_paths(&self.removals) {
                crate::diag::log_line(&format!(
                    "[USN] 磁盘索引批量删除失败: {e}（内存与磁盘可能不一致，建议重建索引）"
                ));
            }
        }
        if !self.upserts.is_empty() {
            if let Err(e) = cache.upsert_global_index_entries(&self.upserts) {
                crate::diag::log_line(&format!(
                    "[USN] 磁盘索引批量写入失败: {e}（内存与磁盘可能不一致，建议重建索引）"
                ));
            }
        }
    }
}

/// Windows FILETIME（自 1601-01-01 起的 100ns 计数）→ Unix 秒。
///
/// 旧实现直接用 `timestamp / 10_000_000` 当 mtime：那是"自 1601 年起"的秒数，
/// 比 Unix 秒多 11644473600（约 369 年），于是兜底 mtime 落在未来 ——
/// `mtime:<1d` 会把这些条目当成"刚刚修改过"，时间展示也完全错乱。
fn filetime_to_unix_secs(filetime: i64) -> i64 {
    const FILETIME_UNIX_EPOCH_DIFF_SECS: i64 = 11_644_473_600;
    (filetime / 10_000_000).saturating_sub(FILETIME_UNIX_EPOCH_DIFF_SECS)
}

/// 卷内相对路径 → 索引里的绝对路径（`C:/Users/...`）
fn full_index_path(drive: char, rel: &str) -> String {
    let rel = rel.trim_matches('/');
    if rel.is_empty() {
        format!("{drive}:/")
    } else {
        normalize_index_path(&format!("{drive}:/{rel}")).into_owned()
    }
}

/// 路径自身或任一上层祖先是否命中前缀集合（用于批量移除）
fn path_has_ancestor_in(path: &str, set: &std::collections::HashSet<&str>) -> bool {
    if set.contains(path) {
        return true;
    }
    let mut end = path.len();
    while let Some(pos) = path[..end].rfind('/') {
        if set.contains(&path[..pos]) {
            return true;
        }
        end = pos;
    }
    false
}

/// 拼接父目录与子项名字（索引统一用正斜杠）
fn join_child(parent: &str, name: &str) -> String {
    let parent = parent.trim_end_matches('/');
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

/// 首次追赶用的检查点：从 Journal 仍可读的最早位置开始；
/// 积压过大（超过 `MAX_CATCHUP_RECORDS`）则返回 skipped=true，由调用方提示重建。
fn catchup_checkpoint(drive: char) -> Option<(crate::fs::UsnCheckpoint, bool)> {
    let mut fresh = crate::fs::get_checkpoint(drive)?;
    let journal = crate::fs::UsnJournal::open(drive).ok()?;
    let (lowest_valid_usn, next_usn) = journal.window().ok()?;
    if next_usn - lowest_valid_usn > MAX_CATCHUP_RECORDS {
        return Some((fresh, true));
    }
    fresh.next_usn = lowest_valid_usn;
    Some((fresh, false))
}

impl GlobalIndex {
    /// 本进程内是否正在构建索引
    pub fn is_building(&self) -> bool {
        self.building.load(Ordering::SeqCst)
    }

    /// 获取构建权（进程内原子 + 跨进程锁文件）。失败时不要继续构建。
    pub fn try_begin_build(&self) -> Result<IndexBuildGuard<'_>, String> {
        if self
            .building
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(String::from("索引正在构建中，请等当前任务完成"));
        }
        match acquire_build_lock_file() {
            Ok((lock_path, token)) => Ok(IndexBuildGuard {
                index: self,
                lock_path: Some(lock_path),
                token,
            }),
            Err(e) => {
                self.building.store(false, Ordering::SeqCst);
                Err(e)
            }
        }
    }

    /// 构建开始前播种检查点：记住"构建开始时刻"的 Journal 位置，
    /// 这样构建期间发生的变更也会被下一次增量同步捞回来，而不是永久漏掉。
    pub fn seed_usn_checkpoints(&self, drives: &[char]) {
        let mut seeded: Vec<String> = Vec::new();
        {
            let mut meta = self.meta.write();
            for &drive in drives {
                let key = drive.to_string();
                if let Some(checkpoint) = crate::fs::get_checkpoint(drive) {
                    meta.usn.checkpoints.insert(key.clone(), checkpoint);
                    meta.usn.stale_drives.retain(|d| d != &key);
                    seeded.push(key);
                }
            }
        }
        if !seeded.is_empty() {
            crate::diag::log_line(&format!("[USN] 已播种检查点 {:?}", seeded));
            self.persist_meta();
        }
    }

    /// 同步状态快照（界面与诊断用）
    pub fn usn_state(&self) -> UsnSyncState {
        self.meta.read().usn.clone()
    }

    /// 应用 USN 增量：把"索引构建之后新建/改名/删除的文件"补进索引。
    ///
    /// `budget` 是本次最多处理多少条变更，`time_budget` 是总时间上限；
    /// 任一到达就返回（剩余积压留给下一次），因此可以安全地周期性调用。
    pub fn sync_usn(&self, budget: usize, time_budget: std::time::Duration) -> UsnSyncReport {
        let started = std::time::Instant::now();
        let deadline = started + time_budget;
        let mut report = UsnSyncReport::default();

        let (mut checkpoints, full_build, all_drives) = {
            let meta = self.meta.read();
            (
                meta.usn.checkpoints.clone(),
                meta.full_build,
                meta.all_drives.clone(),
            )
        };

        // 候选盘：已有检查点的盘；全盘索引在缺检查点时从 Journal 最早可读处追赶
        let mut drives: Vec<char> = if checkpoints.is_empty() {
            if full_build {
                all_drives.iter().filter_map(|d| d.chars().next()).collect()
            } else {
                Vec::new()
            }
        } else {
            checkpoints.keys().filter_map(|k| k.chars().next()).collect()
        };
        drives.sort_unstable();
        drives.dedup();
        if drives.is_empty() {
            report.elapsed_ms = started.elapsed().as_millis() as u64;
            return report;
        }

        let mut sink = DeltaSink::default();
        let mut parent_cache: HashMap<u64, Option<String>> = HashMap::new();

        for drive in drives {
            if report.applied >= budget || std::time::Instant::now() >= deadline {
                report.backlog = true;
                break;
            }
            let key = drive.to_string();
            let mut checkpoint = match checkpoints.get(&key).cloned() {
                Some(cp) => cp,
                None => match catchup_checkpoint(drive) {
                    Some((cp, skipped)) => {
                        if skipped {
                            crate::diag::log_line(&format!(
                                "[USN] {drive}: 历史积压超过 {MAX_CATCHUP_RECORDS} 条，跳过追赶"
                            ));
                            report.stale.push(drive);
                        }
                        cp
                    }
                    None => continue,
                },
            };

            let mut scanner = match crate::fs::MftScanner::open(drive) {
                Ok(s) => s,
                Err(e) => {
                    crate::diag::log_line(&format!("[USN] 打开 {drive} 盘 MFT 失败: {e}"));
                    continue;
                }
            };
            scanner.set_cancel_id(crate::cancel::begin());

            match self.apply_drive_delta(
                drive,
                &mut checkpoint,
                &mut scanner,
                budget,
                deadline,
                &mut report,
                &mut sink,
                &mut parent_cache,
            ) {
                Ok(()) => {
                    checkpoints.insert(key, checkpoint);
                }
                Err(()) => {
                    // 增量窗口失效：重新播种到当前位置，并标记该盘需要重建索引
                    report.stale.push(drive);
                    match crate::fs::get_checkpoint(drive) {
                        Some(fresh) => {
                            checkpoints.insert(key, fresh);
                        }
                        None => {
                            checkpoints.remove(&key);
                        }
                    }
                }
            }
        }

        // 目录删除/改名的前缀移除在这里一次性完成（内存），随后统一落库
        self.remove_prefixes_batch(&sink.dir_prefixes.clone(), &mut sink, &mut report);
        sink.flush();

        if report.applied > 0 || report.skipped > 0 || !report.stale.is_empty() || report.backlog {
            let mut meta = self.meta.write();
            meta.usn.checkpoints = checkpoints;
            for drive in &report.stale {
                let key = drive.to_string();
                meta.usn.stale_drives.retain(|d| d != &key);
                meta.usn.stale_drives.push(key);
            }
            meta.usn.last_sync_at = chrono::Utc::now().timestamp();
            meta.usn.applied_total += report.applied as u64;
            drop(meta);
            self.persist_meta();
            self.update_ready_state();
        }

        report.elapsed_ms = started.elapsed().as_millis() as u64;
        report
    }
}
impl GlobalIndex {
    /// 消费某个盘的增量，直到追平 / 预算耗尽 / 窗口失效。
    /// Err(()) 表示增量窗口失效（调用方负责标记 stale 并重新播种检查点）。
    #[allow(clippy::too_many_arguments)]
    fn apply_drive_delta(
        &self,
        drive: char,
        checkpoint: &mut crate::fs::UsnCheckpoint,
        scanner: &mut crate::fs::MftScanner,
        budget: usize,
        deadline: std::time::Instant,
        report: &mut UsnSyncReport,
        sink: &mut DeltaSink,
        parent_cache: &mut HashMap<u64, Option<String>>,
    ) -> Result<(), ()> {
        // 预算按"已消费的记录数"计算，而不是"相关变更数"：
        // Journal 里大量记录与索引无关（临时文件、系统活动），
        // 只统计相关变更会让一次同步读取几十批记录、卡住好几秒。
        let mut consumed = 0usize;
        // 跨批次保留"已改名旧名、等待配对 NEW_NAME"的目录。
        // RENAME_OLD_NAME 与 NEW_NAME 可能被批次边界或续读位置（next_usn）切开；
        // 旧实现在每个批次里重建这张表，于是被切开的目录改名会把旧前缀当"目录删除"
        // 整体移除，而下一批的 NEW_NAME 找不到待重挂的旧前缀，子树不会再重建
        // （直到用户重建索引）。现在这张表在整个 apply_drive_delta 期间有效。
        let mut pending_dir_renames: HashMap<u64, String> = HashMap::new();
        loop {
            if consumed >= budget
                || report.applied >= budget
                || std::time::Instant::now() >= deadline
            {
                report.backlog = true;
                // 预算/时限用尽而停止：未配对的改名按"旧前缀已失效"清理，避免留下
                // 指向不存在路径的条目。
                self.flush_pending_dir_renames(drive, &mut pending_dir_renames, sink, report);
                return Ok(());
            }
            let delta =
                match crate::fs::read_incremental_changes(drive, checkpoint, checkpoint.next_usn, CHUNK_RECORDS) {
                    Ok(delta) => delta,
                    Err(crate::fs::UsnReadError::WindowExpired)
                    | Err(crate::fs::UsnReadError::JournalReset)
                    | Err(crate::fs::UsnReadError::VolumeChanged) => {
                        self.flush_pending_dir_renames(drive, &mut pending_dir_renames, sink, report);
                        return Err(());
                    }
                    Err(crate::fs::UsnReadError::Io(e)) => {
                        // 窗口失效类的错误在 usn_journal 里已归一成 WindowExpired；
                        // 这里额外兜一层：只要错误码落在 USN 窗口失效范围，就按 stale 处理，
                        // 否则又会回到「索引静默停在旧快照」的老路上。
                        const WINDOW_CODES: [i32; 4] = [1181, 1180, 1179, 1178];
                        let window_invalid = e.kind() == std::io::ErrorKind::InvalidData
                            || e.raw_os_error().is_some_and(|c| WINDOW_CODES.contains(&c));
                        if window_invalid {
                            self.flush_pending_dir_renames(drive, &mut pending_dir_renames, sink, report);
                            return Err(());
                        }
                        crate::diag::log_line(&format!("[USN] {drive}: 读取增量失败: {e}"));
                        self.flush_pending_dir_renames(drive, &mut pending_dir_renames, sink, report);
                        return Ok(());
                    }
                };

            // 注意：`read_changes_since` 的批量参数只决定缓冲区大小，内核一次可能
            // 返回上千条记录。这里按条数精确截断，并把续读位置设为"第一条未处理记录"
            // 的 USN（USN 单调递增，下次从该位置读会重新拿到这条记录），
            // 这样单次同步的耗时才真正可控。
            let mut changes = delta.changes;
            let next_usn = if changes.len() > CHUNK_RECORDS {
                let resume = changes[CHUNK_RECORDS].usn;
                changes.truncate(CHUNK_RECORDS);
                resume
            } else {
                delta.next_usn
            };
            consumed += changes.len();
            for change in &changes {
                match self.apply_one_change(
                    drive,
                    scanner,
                    change,
                    report,
                    sink,
                    parent_cache,
                    &mut pending_dir_renames,
                ) {
                    ChangeOutcome::Applied => report.applied += 1,
                    ChangeOutcome::Ignored => {}
                    ChangeOutcome::Skipped => {
                        report.skipped += 1;
                        // checkpoint 会越过这条记录（变更实际上丢了），
                        // 日志是唯一可追溯的痕迹
                        crate::diag::log_line(&format!(
                            "[USN] {drive}: 跳过无法解析的变更 frn={} usn={} reason=0x{:x} name={}",
                            change.file_ref, change.usn, change.reason, change.name
                        ));
                    }
                }
            }

            checkpoint.next_usn = next_usn;
            if changes.is_empty() {
                // 本盘已追平：此时仍未等到 NEW_NAME 的目录改名才是真的"没有配对"，
                // 旧前缀下的条目已指向不存在的路径，整体移除。
                self.flush_pending_dir_renames(drive, &mut pending_dir_renames, sink, report);
                return Ok(());
            }
        }
    }

    /// FRN → 当前绝对路径（带缓存：同一父目录会被反复询问）
    fn path_of(
        &self,
        drive: char,
        scanner: &mut crate::fs::MftScanner,
        frn: u64,
        cache: &mut HashMap<u64, Option<String>>,
    ) -> Option<String> {
        if let Some(hit) = cache.get(&frn) {
            return hit.clone();
        }
        let resolved = match scanner.resolve_frn_path(frn) {
            Ok(Some(rel)) => Some(full_index_path(drive, &rel)),
            _ => None,
        };
        cache.insert(frn, resolved.clone());
        resolved
    }

    /// 从索引中移除条目；目录按前缀整体移除（子树里的路径已全部失效）
    fn record_removal(
        &self,
        path: &str,
        is_dir: bool,
        sink: &mut DeltaSink,
        report: &mut UsnSyncReport,
    ) {
        let path = path.trim_end_matches('/');
        if path.is_empty() {
            return;
        }
        if is_dir {
            // 目录（含子树）统一登记，最后用一次全量扫描批量移除：
            // 单条 remove_prefix_internal 是 O(全量条目)，几十个目录删除就能让一次
            // 同步卡十几秒（实测 200 条记录 22s），这里换成 O(n×深度) 的单次扫描。
            if !sink.dir_prefixes.iter().any(|p| p == path) {
                sink.dir_prefixes.push(path.to_string());
            }
        } else {
            let before = self.entries_len();
            self.remove_by_path(path);
            if self.entries_len() < before {
                report.removals += 1;
                sink.removals.push(path.to_string());
            }
        }
    }

    /// 批量按前缀移除（目录删除）：一次扫描收集命中路径，再逐条 O(1) 移除。
    fn remove_prefixes_batch(
        &self,
        prefixes: &[String],
        sink: &mut DeltaSink,
        report: &mut UsnSyncReport,
    ) {
        // 这里不再提前 +1：真正的删除由 remove_path_internal 逐条落定后各自 +1
        if prefixes.is_empty() {
            return;
        }
        let wanted: std::collections::HashSet<&str> =
            prefixes.iter().map(|p| p.as_str()).collect();
        let hits: Vec<String> = {
            let entries = self.entries.read();
            entries
                .iter()
                .filter(|entry| path_has_ancestor_in(&entry.path, &wanted))
                .map(|entry| entry.path.clone())
                .collect()
        };
        report.removals += hits.len();
        for path in &hits {
            self.remove_path_internal(path);
        }
        sink.removals.extend(hits);
    }

    /// 目录改名：把旧前缀下的条目整体改挂到新前缀。
    /// 条目过多时放弃（返回 false），交由重建索引处理。
    ///
    /// 处理"还在等配对 NEW_NAME"的目录改名：旧前缀已经不存在，但**不能当成删除静默吞掉**。
    ///
    /// 旧实现直接按目录删除清理旧前缀：新目录随后因为 repath_subtree 的 known 前置检查
    /// 判定"没有子树要重挂"而连自己都不写入 —— 用户看到的是整棵子树凭空消失，
    /// 界面上没有任何提示（索引与实际长期不一致）。现在照旧清理失效的旧路径，
    /// 但必须把该盘标成 stale（界面提示 + 走全量重建），让丢数据变成可见事件。
    fn flush_pending_dir_renames(
        &self,
        drive: char,
        pending: &mut HashMap<u64, String>,
        sink: &mut DeltaSink,
        report: &mut UsnSyncReport,
    ) {
        if pending.is_empty() {
            return;
        }
        for (_, old_path) in std::mem::take(pending) {
            crate::diag::log_line(&format!(
                "[USN] {drive}: 目录改名未配对（旧路径 {old_path}），标记该盘需重建索引"
            ));
            self.record_removal(&old_path, true, sink, report);
        }
        if !report.stale.contains(&drive) {
            report.stale.push(drive);
        }
    }

    fn repath_subtree(
        &self,
        drive: char,
        old_path: &str,
        new_path: &str,
        sink: &mut DeltaSink,
        report: &mut UsnSyncReport,
    ) -> bool {
        let old_prefix = old_path.trim_end_matches('/');
        let new_prefix = new_path.trim_end_matches('/');
        if old_prefix.is_empty() || old_prefix == new_prefix {
            return true;
        }
        // 目录本身不在索引里就没有子树要重挂（否则下面的全量扫描白跑一遍）。
        // 但**必须返回 false**，让调用方继续把新目录本身写进索引：旧实现返回 true，
        // 调用方直接 return，于是"旧目录已不在索引"时新目录也不会被写入 ——
        // 目录改名后整棵子树在索引里静默消失（配合 flush_pending_dir_renames 的
        // 未配对清理尤其明显）。返回 false 只是跳过重挂扫描，代价是一次普通 upsert。
        {
            let entries = self.entries.read();
            let by_path = self.by_path.read();
            let known = by_path
                .get(&path_hash(old_prefix))
                .copied()
                .is_some_and(|idx| {
                    entries
                        .get(idx as usize)
                        .is_some_and(|entry| entry.path == old_prefix)
                });
            if !known {
                return false;
            }
        }
        let moved: Vec<IndexEntry> = {
            let entries = self.entries.read();
            entries
                .iter()
                .filter(|e| is_same_or_child(old_prefix, &e.path))
                .take(MAX_REPATH_ENTRIES + 1)
                .cloned()
                .collect()
        };
        if moved.len() > MAX_REPATH_ENTRIES {
            crate::diag::log_line(&format!(
                "[USN] 目录改名涉及条目超过 {MAX_REPATH_ENTRIES} 条，跳过重挂: {old_prefix}"
            ));
            // 旧实现只写日志就返回 false：调用方随后只补上目录本身，子树永远不重建，
            // 而界面没有任何提示（索引与实际长期不一致）。这里把该盘标为"建议重建索引"。
            if !report.stale.contains(&drive) {
                report.stale.push(drive);
            }
            return false;
        }

        self.remove_prefix_internal(old_prefix);
        for entry in moved {
            let old_entry_path = entry.path.clone();
            let Some(suffix) = entry.path.get(old_prefix.len()..) else {
                // 极少见：字节索引不在字符边界上（前缀含多字节字符且大小写折叠改变了
                // 长度）。旧实现直接 continue —— 但该条目刚被 remove_prefix_internal
                // 从索引里删掉，于是永久消失。这里退化为"保持原路径不变"：宁可少重挂，
                // 也不能丢数据。
                crate::diag::log_line(&format!(
                    "[USN] 重挂时无法切出后缀，保留原路径: {}",
                    entry.path
                ));
                self.upsert_internal(entry);
                continue;
            };
            let path = format!("{new_prefix}{suffix}");
            let name = path.rsplit('/').next().unwrap_or("").to_string();
            let rewritten = IndexEntry::new(
                path,
                name.to_lowercase().into(),
                entry.size,
                entry.is_dir,
                entry.mtime,
            );
            self.upsert_internal(rewritten.clone());
            sink.upserts.push(rewritten);
            sink.removals.push(old_entry_path);
            report.repathed += 1;
        }
        true
    }
}

/// 单条 USN 变更的处理结果（决定 applied / skipped 计数）。
///
/// 只有真正落到内存索引（增 / 删 / 改 / 重挂 / 登记待重挂）的记录才算 Applied。
/// checkpoint 是按"读到的记录"推进的，把解析失败被跳过的记录也算进 applied，
/// 会让"应用 N 条"掩盖真实遗漏 —— 那些变更就永久丢失且不留任何痕迹。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChangeOutcome {
    /// 已落到内存索引
    Applied,
    /// 与索引无关的记录（系统活动 / 临时文件等）：不计数
    Ignored,
    /// 需要应用但路径解析失败而跳过：checkpoint 仍会前进，必须单独计数并留日志
    Skipped,
}

impl GlobalIndex {
    /// 应用单条 USN 变更
    #[allow(clippy::too_many_arguments)]
    fn apply_one_change(
        &self,
        drive: char,
        scanner: &mut crate::fs::MftScanner,
        change: &crate::fs::UsnChangeRecord,
        report: &mut UsnSyncReport,
        sink: &mut DeltaSink,
        parent_cache: &mut HashMap<u64, Option<String>>,
        pending_dir_renames: &mut HashMap<u64, String>,
    ) -> ChangeOutcome {
        use crate::fs::{
            USN_REASON_BASIC_INFO_CHANGE, USN_REASON_DATA_EXTEND, USN_REASON_DATA_OVERWRITE,
            USN_REASON_DATA_TRUNCATION, USN_REASON_FILE_CREATE, USN_REASON_FILE_DELETE,
            USN_REASON_RENAME_NEW_NAME, USN_REASON_RENAME_OLD_NAME,
        };

        let reason = change.reason;
        let interesting = reason
            & (USN_REASON_FILE_DELETE
                | USN_REASON_RENAME_OLD_NAME
                | USN_REASON_RENAME_NEW_NAME
                | USN_REASON_FILE_CREATE
                | USN_REASON_DATA_OVERWRITE
                | USN_REASON_DATA_EXTEND
                | USN_REASON_DATA_TRUNCATION
                | USN_REASON_BASIC_INFO_CHANGE);
        // 不再在本函数入口累加 applied：解析失败的记录会被跳过，
        // 而 checkpoint 照样前进，计成 applied 会掩盖真实的遗漏（见 ChangeOutcome）。
        if interesting == 0 {
            return ChangeOutcome::Ignored;
        }
        let is_dir = change.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;

        // 删除与"改名旧名"：按 父目录当前路径 + 记录里的名字 还原旧路径
        if reason & (USN_REASON_FILE_DELETE | USN_REASON_RENAME_OLD_NAME) != 0 {
            let old_path = self
                .path_of(drive, scanner, change.parent_ref, parent_cache)
                .map(|parent| join_child(&parent, &change.name));
            match old_path {
                Some(old_path) => {
                    if is_dir && reason & USN_REASON_RENAME_OLD_NAME != 0 {
                        // 目录改名：等 NEW_NAME 记录做整体重挂，先不动索引。
                        // 登记本身就视为已处理：即使最终没配上 NEW_NAME，
                        // flush_pending_dir_renames 会标 stale 并清理旧前缀。
                        pending_dir_renames.insert(change.file_ref, old_path);
                        return ChangeOutcome::Applied;
                    }
                    self.record_removal(&old_path, is_dir, sink, report);
                }
                None if reason & USN_REASON_FILE_DELETE != 0 => {
                    // 父目录路径都解析不出来：既删不掉也补不回来，这条变更实际丢失。
                    // 计入 skipped 并留日志，而不是混进 applied。
                    return ChangeOutcome::Skipped;
                }
                // 改名旧名解析失败不致命：下面还会按 FRN 写回"当前路径"，
                // 新路径落库后旧路径的残留留给全量重建纠正。
                None => {}
            }
            if reason & USN_REASON_FILE_DELETE != 0 {
                return ChangeOutcome::Applied;
            }
        }

        // 新建 / 改名后 / 数据与基本信息变更：按 FRN 解析"当前"路径后写回
        let Some(current) = self.path_of(drive, scanner, change.file_ref, parent_cache) else {
            // FRN → 路径解析失败（文件已被删除 / MFT 读取失败）：本条跳过，
            // 但 checkpoint 仍会前进，必须计入 skipped 才能被看见。
            return ChangeOutcome::Skipped;
        };
        let metadata = match std::fs::metadata(&current) {
            Ok(metadata) => metadata,
            Err(_) => {
                // 路径已不存在（删除记录缺失或竞态）：按删除处理
                self.record_removal(&current, is_dir, sink, report);
                return ChangeOutcome::Applied;
            }
        };
        let is_dir_now = metadata.is_dir();
        if is_dir_now && reason & USN_REASON_RENAME_NEW_NAME != 0 {
            if let Some(old_path) = pending_dir_renames.remove(&change.file_ref) {
                if self.repath_subtree(drive, &old_path, &current, sink, report) {
                    return ChangeOutcome::Applied;
                }
                // 返回 false：没有子树可重挂（或条目过多已标 stale）。
                // 绝不能就此收工 —— 至少要把新目录本身写进索引（下面统一 upsert），
                // 否则目录改名后新目录永远不存在，表现为整棵子树静默消失。
            }
        }
        let name = current.rsplit('/').next().unwrap_or("").to_string();
        let size = if is_dir_now { 0 } else { metadata.len() as i64 };
        let mtime = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or_else(|| filetime_to_unix_secs(change.timestamp));
        let entry = IndexEntry::new(current, name.to_lowercase().into(), size, is_dir_now, mtime);
        self.upsert_internal(entry.clone());
        sink.upserts.push(entry);
        report.upserts += 1;
        ChangeOutcome::Applied
    }
}
static GLOBAL_INDEX: OnceLock<GlobalIndex> = OnceLock::new();

pub fn instance() -> &'static GlobalIndex {
    GLOBAL_INDEX.get_or_init(GlobalIndex::new)
}

/// 创建一个空实例，仅用于测试。
#[cfg(test)]
pub fn empty_instance_for_test() -> GlobalIndex {
    GlobalIndex::new()
}

// ─── NTFS 盘枚举 ──────────────────────────────────────────

#[cfg(target_os = "windows")]
pub fn list_ntfs_drives() -> Vec<char> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };

    // DRIVE_REMOTE == 4。网络映射盘可能自报文件系统为 NTFS，但 MFT 直读与 USN Journal
    // 在远程卷上不可用：这类盘一旦进入构建列表，只会以 failed_drives 收尾并让索引构建
    // 白等一轮。这里与 volumes.rs 的 `is_ntfs`（语义为"MFT/USN 可用"）保持一致。
    // 用自备常量而不是 windows_sys 的 DRIVE_REMOTE，避免为此扩充依赖 feature。
    const DRIVE_REMOTE_TYPE: u32 = 4;

    let mut drives = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    if mask == 0 {
        return drives;
    }
    for i in 0..26u32 {
        if (mask & (1 << i)) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{}:\\", letter);
        let root_wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        if unsafe { GetDriveTypeW(root_wide.as_ptr()) } == DRIVE_REMOTE_TYPE {
            continue;
        }
        let mut fs_name = [0u16; 16];
        let ok = unsafe {
            GetVolumeInformationW(
                root_wide.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            )
        };
        if ok != 0 {
            let end = fs_name.iter().position(|&c| c == 0).unwrap_or(fs_name.len());
            let fs_str = String::from_utf16_lossy(&fs_name[..end]);
            if fs_str.eq_ignore_ascii_case("NTFS") {
                drives.push(letter);
            }
        }
    }
    drives
}

#[cfg(not(target_os = "windows"))]
pub fn list_ntfs_drives() -> Vec<char> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    /// 回归：粘贴完整路径或路径片段必须能搜到。
    ///
    /// 历史缺陷：纯文本条件只与文件名比较，于是把完整路径粘进搜索框恒为 0 条结果
    /// （Windows 文件名不允许出现 `/`、`\`，所以含分隔符的输入只能按路径匹配）。
    #[test]
    fn search_by_absolute_path_and_fragment() {
        let entry = IndexEntry::new(
            "C:/project/CTX-Audit/harness-private/EQM1-METHODOLOGY.md".to_string(),
            "eqm1-methodology.md".into(),
            59097,
            false,
            0,
        );
        let hit = |q: &str| apply_filters(&entry, &parse_search_filter(q));

        assert!(hit("eqm1-methodology.md"), "按文件名");
        assert!(hit("EQM1-METHODOLOGY"), "大小写不敏感");
        assert!(hit("*methodology*"), "通配符包含");
        assert!(hit(r"C:\project\CTX-Audit\harness-private\EQM1-METHODOLOGY.md"), "反斜杠完整路径");
        assert!(hit("C:/project/CTX-Audit/harness-private/EQM1-METHODOLOGY.md"), "正斜杠完整路径");
        assert!(hit("harness-private/EQM1-METHODOLOGY.md"), "路径片段");
        assert!(hit(r"harness-private\EQM1-METHODOLOGY.md"), "反斜杠路径片段");
        assert!(hit("harness-private/EQM1*"), "带通配符的路径片段");
        assert!(hit(r"dir:C:\project\CTX-Audit\harness-private"), "dir: 反斜杠路径");
        assert!(hit("dir:project"), "dir: 路径包含");

        assert!(!hit("harness-private/nope.md"), "不相关路径不命中");
        assert!(!hit("other/EQM1-METHODOLOGY.md"), "路径片段不匹配");
        // 纯词只匹配文件名，避免 "windows" 命中 C:/Windows 下所有文件
        assert!(!hit("project"), "纯词不匹配路径");
    }

    /// 回归：包含匹配不能被"首字符分桶"截断。
    ///
    /// 用户输入 `qm1-methodology.md` 想找 `EQM1-METHODOLOGY.md`：名字首字符是 E，
    /// 查询首字符是 Q，旧实现（>2 字符只扫查询首字符桶）必然 0 条。
    /// 现在只有 `前缀*` 条件才会走分桶快路径。
    #[test]
    fn search_matches_substring_anywhere_in_name() {
        let idx = empty_instance_for_test();
        idx.upsert(IndexEntry::new(
            "C:/project/CTX-Audit/harness-private/EQM1-METHODOLOGY.md".to_string(),
            "eqm1-methodology.md".into(),
            59097,
            false,
            0,
        ));
        for q in [
            "qm1-methodology",
            "qm1-methodology.md",
            "methodology",
            "-methodology",
            "1-method",
            "*methodology*",
            "eqm1-method",
            "eqm1-method*",
            "*.md",
        ] {
            assert_eq!(idx.search_with_filter(q, 10).len(), 1, "查询 {q:?} 应命中 1 条");
        }
        assert_eq!(idx.search_with_filter("qm2-methodology", 10).len(), 0, "无关查询不该命中");
        assert_eq!(idx.search_with_filter("not-here*", 10).len(), 0, "前缀不匹配时不命中");
    }

    /// 回归：扫描根写成反斜杠形式时，不能再拼出 `C:\root/C:/root/xxx` 脏路径。
    #[test]
    fn index_path_never_mixes_separators() {
        let abs = "C:/project/CTX-Audit/harness-private/EQM1-METHODOLOGY.md";
        for root in [
            r"C:\project\CTX-Audit\harness-private",
            "C:/project/CTX-Audit/harness-private",
            r"C:\project\CTX-Audit\harness-private/",
            "c:/project//CTX-Audit/harness-private",
        ] {
            assert_eq!(index_path_for(root, abs), abs, "绝对路径输入，扫描根 {root:?}");
        }
        for root in [r"C:\project\CTX-Audit", "C:/project/CTX-Audit"] {
            assert_eq!(
                index_path_for(root, "harness-private/EQM1-METHODOLOGY.md"),
                abs,
                "相对路径输入，扫描根 {root:?}"
            );
            assert_eq!(index_path_for(root, r"harness-private\EQM1-METHODOLOGY.md"), abs);
        }
        // 相对路径拼接后也必须是规范形式
    assert_eq!(index_path_for(r"C:\project\CTX-Audit\harness-private", "sub\\x.md"), "C:/project/CTX-Audit/harness-private/sub/x.md");
        assert_eq!(normalize_index_path(r"C:\Windows\System32"), "C:/Windows/System32");
        assert_eq!(normalize_index_path("c:/Windows//System32/"), "C:/Windows/System32");
        assert!(matches!(
            normalize_index_path("C:/Windows/System32"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    /// 回归：历史畸形索引路径能被还原（存量脏行里有一成没有对应的正确行，直接删会丢数据）。
    #[test]
    fn repair_historical_corrupt_path() {
        assert_eq!(
            repair_corrupt_path(r"C:\project/C:/project/CTX-Audit/harness-private/EQM1-METHODOLOGY.md")
                .as_deref(),
            Some("C:/project/CTX-Audit/harness-private/EQM1-METHODOLOGY.md")
        );
        assert_eq!(
            repair_corrupt_path(r"C:\Users\me/C:/Users/me/Desktop/flashdir.exe").as_deref(),
            Some("C:/Users/me/Desktop/flashdir.exe")
        );
        // 正常路径不该被误改
        assert_eq!(repair_corrupt_path("C:/Windows/System32/drivers/etc/hosts"), None);
        assert_eq!(repair_corrupt_path("C:/Users/me/Documents/a:b.txt"), None);
    }

    /// 构建锁：进程内重复获取必须失败；跨进程锁文件要区分"真的在构建"与"残留"。
    #[test]
    fn build_lock_guards_against_concurrent_builds() {
        let idx = empty_instance_for_test();
        let lock = std::env::temp_dir().join("flashdir-build-lock-test.lock");
        let _ = std::fs::remove_file(&lock);
        std::env::set_var("FLASHDIR_BUILD_LOCK", &lock);

        // 1) 进程内互斥：构建未完成时再次获取必须失败
        let guard = idx.try_begin_build().expect("首次获取构建权应成功");
        assert!(idx.is_building());
        assert!(idx.try_begin_build().is_err(), "构建未完成时不应再次获取");
        drop(guard);
        assert!(!idx.is_building(), "释放后标志应复位");
        assert!(!lock.exists(), "释放时应删除锁文件");

        // 2) 跨进程：锁文件里的 pid 仍存活 → 拒绝
        std::fs::write(&lock, format!("{}", std::process::id())).unwrap();
        let err = idx.try_begin_build().expect_err("别的进程持锁时必须拒绝");
        assert!(err.contains("正在构建索引"), "实际: {err}");
        assert!(!idx.is_building(), "被拒绝时不应留下本进程的构建标志");

        // 3) 跨进程：pid 已不存在（残留锁）→ 接管
        std::fs::write(&lock, "4294967294").unwrap();
        let guard = idx.try_begin_build().expect("残留锁应被接管");
        drop(guard);
        assert!(!lock.exists(), "接管后释放应删除锁文件");
        std::env::remove_var("FLASHDIR_BUILD_LOCK");
    }
    #[test]
    fn usn_path_helpers_and_report() {
        assert_eq!(full_index_path('C', "Users/me/x.txt"), "C:/Users/me/x.txt");
        assert_eq!(full_index_path('D', ""), "D:/");
        assert_eq!(join_child("C:/a", "b"), "C:/a/b");
        assert_eq!(join_child("C:/", "b"), "C:/b");
        assert_eq!(join_child("", "b"), "b");

        let report = UsnSyncReport {
            applied: 3,
            upserts: 2,
            removals: 1,
            elapsed_ms: 12,
            ..Default::default()
        };
        let text = report.summary();
        assert!(text.contains("应用 3 条"), "实际: {text}");
        assert!(text.contains("新增/更新 2"), "实际: {text}");
        assert!(UsnSyncReport::default().summary().contains("已是最新"));
    }

    /// 检查点随元数据持久化：重启后能从上次位置继续增量同步
    #[test]
    fn usn_state_round_trips_in_meta() {
        let mut meta = IndexMeta::default();
        meta.usn.checkpoints.insert(
            String::from("C"),
            crate::fs::UsnCheckpoint {
                volume_serial: 42,
                journal_id: 7,
                next_usn: 123_456,
                created_at: 1_700_000_000,
            },
        );
        meta.usn.stale_drives.push(String::from("D"));
        meta.usn.last_sync_at = 1_700_000_111;

        let json = serde_json::to_string(&meta).unwrap();
        let back: IndexMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.usn.checkpoints.get("C").map(|c| c.next_usn),
            Some(123_456)
        );
        assert_eq!(back.usn.stale_drives, vec![String::from("D")]);
        assert_eq!(back.usn.last_sync_at, 1_700_000_111);
        assert_eq!(back.usn.applied_total, 0);
    }

    /// 诊断：过滤表达式解析与匹配（本地过滤 / 在此目录内过滤共用）
    #[test]
    fn diag_filter_parse_and_match() {
        for expr in ["windows", "dir:Windows", "ext:exe", "size:>100MB", "!tmp", "type:dir", "*.pdf", "report*.pdf", "name:abc"] {
            let f = parse_search_filter(expr);
            eprintln!("[diag] 解析 {:>14} → {} 个过滤器 {:?}", expr, f.len(), f);
        }
        let items = [
            ("report.pdf", "C:/docs/report.pdf", 1024i64, false, 0i64),
            ("tmp.txt", "C:/tmp/tmp.txt", 10, false, 0),
            ("docs", "C:/docs", 0, true, 0),
        ];
        for expr in ["report", "!tmp", "dir:docs", "type:dir", "ext:pdf", "size:>100B"] {
            let f = parse_search_filter(expr);
            let hits: Vec<&str> = items
                .iter()
                .filter(|(n, p, sz, d, m)| item_matches_filters(n, p, *sz, *d, *m, &f))
                .map(|(_, p, ..)| *p)
                .collect();
            eprintln!("[diag] 匹配 {:>12} → {:?}", expr, hits);
        }
    }

    use super::*;


    /// 基准（默认 ignored）：量化本轮三处检索优化的收益。
    ///
    /// 运行：cargo test --release --lib -- --ignored bench_search_optimizations --nocapture
    ///
    /// 自带"改前/改后"对照：同一批数据上，
    ///   1) 本地过滤：串行 for 循环 vs rayon 并行；
    ///   2) 条件顺序：按成本重排 vs 原始（逆序）顺序；
    ///   3) 整体检索：几个典型查询的端到端耗时。
    /// 回归：自动重建只在「USN 增量已失效 + 索引偏旧 + 不在冷却期」时触发。
    ///
    /// 判定过松会导致每 5 分钟重建一次全盘索引；过严则又回到
    /// 「索引静默陈旧、用户搜不到文件」的老问题。
    #[test]
    fn auto_rebuild_requires_stale_drive_and_cooldown() {
        let idx = GlobalIndex::new();
        idx.update_ready_state();
        assert!(!idx.should_auto_rebuild(), "没有 stale 盘时不应重建");

        {
            let mut meta = idx.meta.write();
            meta.usn.stale_drives.push("C".to_string());
            meta.built_at = 0; // 旧版本数据没有构建时间，按「很久以前」处理
            meta.last_auto_rebuild_at = 0;
        }
        assert!(idx.should_auto_rebuild(), "stale + 索引偏旧 应触发自动重建");

        // 刚自动重建过：冷却期内不得再触发
        idx.meta.write().last_auto_rebuild_at = chrono::Utc::now().timestamp();
        assert!(!idx.should_auto_rebuild(), "冷却期内不应重复重建");

        // 冷却期过去但索引是刚建好的：也不重建
        {
            let mut meta = idx.meta.write();
            meta.last_auto_rebuild_at = 0;
            meta.built_at = chrono::Utc::now().timestamp();
        }
        assert!(!idx.should_auto_rebuild(), "刚构建完的索引不应立刻重建");
    }
    #[test]
    #[ignore]
    fn bench_search_optimizations() {
        use rayon::prelude::*;
        use std::time::Instant;

        // ── 造 100 万条贴近真实的索引 ────────────────────────────────
        const N: usize = 1_000_000;
        let projects = ["nebula", "orion", "atlas", "vector", "quantum", "harbor"];
        let dirs = ["src", "docs", "assets", "node_modules", "target", "test", "vendor"];
        let names = ["report", "index", "main", "config", "readme", "data", "cache", "log"];
        let exts = ["rs", "ts", "pdf", "zip", "png", "json", "tmp", "dll"];
        let mut entries: Vec<IndexEntry> = Vec::with_capacity(N);
        for i in 0..N {
            let proj = projects[i % projects.len()];
            let dir = dirs[(i / 7) % dirs.len()];
            let name = names[(i / 11) % names.len()];
            let ext = exts[(i / 13) % exts.len()];
            let path = format!(
                "C:/Users/dev/projects/{proj}/{dir}/sub{}/{name}_{}.{ext}",
                i % 97,
                i % 1000
            );
            entries.push(IndexEntry::new(
                path.clone(),
                name_from_path(&path).to_lowercase().into(),
                (i as i64 % 50_000) * 1024,
                i % 20 == 0,
                1_700_000_000 + (i as i64 % 2_000_000),
            ));
        }
        let now = chrono::Utc::now().timestamp();

        // ── 1) 本地过滤：串行 vs 并行 ───────────────────────────────
        let f_local = parse_search_filter("report");
        let serial = Instant::now();
        let mut hit = 0usize;
        for e in &entries {
            if apply_filters_at(e, &f_local, now) {
                hit += 1;
            }
        }
        let serial_ms = serial.elapsed().as_secs_f64() * 1000.0;

        let par = Instant::now();
        let hit_par = entries
            .par_iter()
            .filter(|e| apply_filters_at(e, &f_local, now))
            .count();
        let par_ms = par.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(hit, hit_par, "串行/并行结果必须一致");
        println!(
            "[local-filter] {N} 条 · 串行 {serial_ms:.1} ms / 并行 {par_ms:.1} ms · 命中 {hit} · 加速 {:.1}x",
            serial_ms / par_ms.max(0.001)
        );

        // ── 2) 条件顺序：成本序 vs 逆序（模拟旧行为）───────────────
        // 只测"过滤判定"这一段，绕开 top-K，把顺序影响隔离出来。
        for q in ["report ext:zip size:>1GB", "dir:node_modules report size:>1GB ext:rs"] {
            let ordered = parse_search_filter(q);
            let mut reversed = ordered.clone();
            reversed.reverse();

            let t1 = Instant::now();
            let a = entries.par_iter().filter(|e| apply_filters_at(e, &ordered, now)).count();
            let ordered_ms = t1.elapsed().as_secs_f64() * 1000.0;

            let t2 = Instant::now();
            let b = entries.par_iter().filter(|e| apply_filters_at(e, &reversed, now)).count();
            let reversed_ms = t2.elapsed().as_secs_f64() * 1000.0;

            assert_eq!(a, b, "顺序不得改变命中集合（{q}）");
            println!(
                "[filter-order] {q:?} · 成本序 {ordered_ms:.1} ms / 逆序 {reversed_ms:.1} ms · 命中 {a} · 加速 {:.1}x",
                reversed_ms / ordered_ms.max(0.001)
            );
        }

        // ── 3) 端到端检索（含 top-K 与解析）─────────────────────────
        let idx = GlobalIndex::new();
        idx.upsert_batch(entries.clone());
        for (q, limit) in [("report", 60usize), ("report", 1000), ("dir:node_modules", 60), ("size:>1GB ext:zip", 60)] {
            let t = Instant::now();
            let (rows, total) = idx.search_with_filter_paged(q, limit, 0);
            println!(
                "[search] {q:?} K={limit} · {:.2} ms · 返回 {} 条 · total {}{}",
                t.elapsed().as_secs_f64() * 1000.0,
                rows.len(),
                total,
                if total >= TOTAL_COUNT_CAP { "+" } else { "" }
            );
        }
    }

    #[test]
    fn test_parse_search_filter_text_and_ext() {
        let filters = parse_search_filter("report ext:pdf");
        assert_eq!(filters.len(), 2);
        // 顺序由「求值成本」决定（ext 比全文 Text 便宜，排在前面），
        // 条件集合与否定语义不受影响 —— 见 test_filter_order_is_cost_based
        assert!(filters.iter().any(|f| matches!(&f.kind, SearchFilterKind::Text(t) if t == "report")));
        assert!(filters.iter().any(|f| matches!(&f.kind, SearchFilterKind::Ext(e) if e == "pdf")));
        assert!(filters.iter().all(|f| !f.negate));
    }

    /// 解析结果按「单条目求值成本」升序：O(1) 谓词 → 文件名级 → 整条路径 → 通配。
    /// 这条契约只管顺序，不改变语义；它存在的意义是防止以后有人把昂贵的路径扫描
    /// 排回到 O(1) 谓词前面（那样等于让每次查询先付一次全路径匹配）。
    #[test]
    fn test_filter_order_is_cost_based() {
        let f = parse_search_filter("dir:node_modules report size:>1GB ext:zip");
        let ranks: Vec<u8> = f.iter().map(|x| filter_cost_rank(&x.kind)).collect();
        let mut sorted = ranks.clone();
        sorted.sort_unstable();
        assert_eq!(ranks, sorted, "条件必须按求值成本升序排列，实际 {ranks:?}");
        // size 是 O(1)，必须排在最前面；dir 是整条路径扫描，必须排在文件名级条件之后
        assert!(matches!(&f[0].kind, SearchFilterKind::Size { .. }));
        let dir_pos = f.iter().position(|x| matches!(&x.kind, SearchFilterKind::Dir(_))).unwrap();
        let ext_pos = f.iter().position(|x| matches!(&x.kind, SearchFilterKind::Ext(_))).unwrap();
        assert!(ext_pos < dir_pos);
    }

    /// 重排不得改变匹配结果：同一组条件，打乱顺序后对同一批条目必须给出相同判定。
    #[test]
    fn test_filter_order_does_not_change_matching() {
        let a = parse_search_filter("report ext:zip size:>1GB dir:Users");
        let mut b = a.clone();
        b.reverse();
        let now = chrono::Utc::now().timestamp();
        let samples = [
            ("report.zip", "C:/Users/me/report.zip", 2i64 * 1024 * 1024 * 1024, false),
            ("report.txt", "C:/Users/me/report.txt", 2 * 1024 * 1024 * 1024, false),
            ("data.zip", "C:/Users/me/data.zip", 2 * 1024 * 1024 * 1024, false),
            ("report.zip", "C:/Temp/report.zip", 2 * 1024 * 1024 * 1024, false),
            ("report.zip", "C:/Users/me/report.zip", 1024, false),
        ];
        for (name, path, size, is_dir) in samples {
            let lower = name.to_lowercase();
            let entry = IndexEntry::new(path.to_string(), lower.into(), size, is_dir, 0);
            assert_eq!(
                apply_filters_at(&entry, &a, now),
                apply_filters_at(&entry, &b, now),
                "条件顺序变化后判定不一致: {path}"
            );
        }
    }
    #[test]
    fn test_parse_search_filter_wildcard() {
        let filters = parse_search_filter("*.pdf");
        assert_eq!(filters.len(), 1);
        assert!(matches!(&filters[0].kind, SearchFilterKind::Ext(e) if e == "pdf"));

        let filters = parse_search_filter(".pdf");
        assert_eq!(filters.len(), 1);
        assert!(matches!(&filters[0].kind, SearchFilterKind::Ext(e) if e == "pdf"));

        let filters = parse_search_filter("report*");
        assert_eq!(filters.len(), 1);
        assert!(matches!(&filters[0].kind, SearchFilterKind::Prefix(p) if p == "report"));

        let filters = parse_search_filter("*2024");
        assert_eq!(filters.len(), 1);
        assert!(matches!(&filters[0].kind, SearchFilterKind::Suffix(s) if s == "2024"));

        let filters = parse_search_filter("NOT *.tmp");
        assert_eq!(filters.len(), 1);
        assert!(matches!(&filters[0].kind, SearchFilterKind::Ext(e) if e == "tmp" && filters[0].negate));
    }

    #[test]
    fn test_parse_search_filter_size() {
        let filters = parse_search_filter("size:>100MB");
        assert_eq!(filters.len(), 1);
        assert!(
            matches!(&filters[0].kind, SearchFilterKind::Size { op, bytes } if matches!(op, FilterOp::Gt) && *bytes == 100 * 1024 * 1024)
        );
    }

    #[test]
    fn test_parse_search_filter_mtime_and_dir() {
        let filters = parse_search_filter("dir:\"Program Files\" mtime:>7d");
        assert_eq!(filters.len(), 2);
        assert!(filters.iter().any(|f| matches!(&f.kind, SearchFilterKind::Dir(d) if d == "program files")));
        assert!(filters.iter().any(|f| matches!(&f.kind, SearchFilterKind::Mtime { op, seconds } if matches!(op, FilterOp::Gt) && *seconds == 7 * 24 * 60 * 60)));
    }

    #[test]
    fn test_bang_prefix_negation() {
        // `!tmp` 必须解析为"否定 Text(tmp)"，而不是字面量 "!tmp"
        let f = parse_search_filter("!tmp");
        assert_eq!(f.len(), 1);
        assert!(f[0].negate);
        assert!(matches!(&f[0].kind, SearchFilterKind::Text(t) if t == "tmp"));

        // 与 NOT 等价
        let g = parse_search_filter("NOT tmp");
        assert_eq!(g.len(), 1);
        assert!(g[0].negate);

        // 组合：ext:zip !tmp
        let h = parse_search_filter("ext:zip !tmp");
        assert_eq!(h.len(), 2);
        assert!(!h[0].negate);
        assert!(h[1].negate);
        assert!(item_matches_filters("a.zip", "C:/x/a.zip", 10, false, 0, &h));
        assert!(!item_matches_filters("a.tmp", "C:/x/a.tmp", 10, false, 0, &h));

        // 单独的 `!` 不做否定（保持字面量，避免误吞）
        let k = parse_search_filter("!");
        assert_eq!(k.len(), 1);
        assert!(!k[0].negate);
    }

    #[test]
    fn test_parse_search_filter_negate() {
        let filters = parse_search_filter("NOT .tmp");
        assert_eq!(filters.len(), 1);
        assert!(matches!(&filters[0].kind, SearchFilterKind::Ext(e) if e == "tmp"));
        assert!(filters[0].negate);
    }

    #[test]
    fn test_apply_filters() {
        let entry = IndexEntry::new(
            "C:/docs/report.pdf".to_string(),
            "report.pdf".into(),
            1024 * 1024,
            false,
            0,
        );
        let filters = vec![
            SearchFilter::new(SearchFilterKind::Text("report".to_string()), false),
            SearchFilter::new(SearchFilterKind::Ext("pdf".to_string()), false),
        ];
        assert!(apply_filters(&entry, &filters));

        let neg = vec![SearchFilter::new(SearchFilterKind::Ext("zip".to_string()), true)];
        assert!(apply_filters(&entry, &neg));
    }

    #[test]
    fn test_apply_filters_wildcard() {
        let entry = IndexEntry::new(
            "C:/docs/report_2024.pdf".to_string(),
            "report_2024.pdf".into(),
            1024,
            false,
            0,
        );

        assert!(apply_filters(
            &entry,
            &[SearchFilter::new(SearchFilterKind::Ext("pdf".to_string()), false)]
        ));
        assert!(!apply_filters(
            &entry,
            &[SearchFilter::new(SearchFilterKind::Ext("zip".to_string()), false)]
        ));
        assert!(apply_filters(
            &entry,
            &[SearchFilter::new(SearchFilterKind::Prefix("report".to_string()), false)]
        ));
        assert!(apply_filters(
            &entry,
            &[SearchFilter::new(SearchFilterKind::Suffix("2024.pdf".to_string()), false)]
        ));
        assert!(!apply_filters(
            &entry,
            &[SearchFilter::new(SearchFilterKind::Suffix("2023.pdf".to_string()), false)]
        ));

        // NOT *.tmp 应排除该文件
        assert!(apply_filters(
            &entry,
            &[SearchFilter::new(SearchFilterKind::Ext("tmp".to_string()), true)]
        ));
    }

    /// 分页 + 命中总数：前端"查看更多"依赖这两个能力
    #[test]
    fn test_search_paging_and_total_count() {
        let idx = empty_instance_for_test();
        for i in 0..25 {
            let name = format!("report_{:02}.pdf", i);
            idx.upsert(IndexEntry::new(
                format!("C:/docs/{}", name),
                name.to_lowercase().into(),
                1024 + i as i64,
                false,
                0,
            ));
        }
        for i in 0..5 {
            let name = format!("other_{}.txt", i);
            idx.upsert(IndexEntry::new(
                format!("C:/docs/{}", name),
                name.to_lowercase().into(),
                10,
                false,
                0,
            ));
        }

        let (page1, total1) = idx.search_with_filter_paged("report", 10, 0);
        assert_eq!(total1, 25, "命中总数应为 25（与 limit 无关）");
        assert_eq!(page1.len(), 10);

        let (page2, total2) = idx.search_with_filter_paged("report", 10, 10);
        assert_eq!(total2, 25);
        assert_eq!(page2.len(), 10);

        let (page3, _) = idx.search_with_filter_paged("report", 10, 20);
        assert_eq!(page3.len(), 5, "最后一页只剩 5 条");

        // 页间不重复
        let p1: Vec<&str> = page1.iter().map(|e| e.path.as_str()).collect();
        let p2: Vec<&str> = page2.iter().map(|e| e.path.as_str()).collect();
        assert!(p1.iter().all(|p| !p2.contains(p)), "分页结果不应重叠");

        // 越界返回空
        let (empty, total4) = idx.search_with_filter_paged("report", 10, 100);
        assert!(empty.is_empty());
        assert_eq!(total4, 25);

        // 单页便捷接口仍可用
        assert_eq!(idx.search_with_filter("report", 10).len(), 10);
    }

    #[test]
    fn test_search_with_filter_suffix_syntax() {
        let idx = empty_instance_for_test();
        for name in ["report_2024.pdf", "report_2023.pdf", "notes.txt", "archive.zip"] {
            idx.upsert(IndexEntry::new(
                format!("C:/docs/{}", name),
                name.into(),
                1024,
                false,
                0,
            ));
        }

        let r = idx.search_with_filter("*.pdf", 10);
        assert_eq!(r.len(), 2);
        assert!(r.iter().all(|e| e.path.ends_with(".pdf")));

        let r = idx.search_with_filter("*2024.pdf", 10);
        assert_eq!(r.len(), 1);
        assert!(r[0].path.ends_with("report_2024.pdf"));

        let r = idx.search_with_filter("report*", 10);
        assert_eq!(r.len(), 2);
        assert!(r.iter().all(|e| e.name_lower.starts_with("report")));

        let r = idx.search_with_filter("NOT *.pdf", 10);
        assert_eq!(r.len(), 2);
        assert!(r.iter().all(|e| !e.path.ends_with(".pdf")));
    }

    #[test]
    fn test_global_index_upsert_and_search() {
        let idx = empty_instance_for_test();
        idx.upsert(IndexEntry::new(
            "C:/a.txt".to_string(),
            "a.txt".into(),
            100,
            false,
            0,
        ));
        idx.upsert(IndexEntry::new(
            "C:/ab.txt".to_string(),
            "ab.txt".into(),
            200,
            false,
            0,
        ));
        let r = idx.search_with_filter("a", 10);
        assert_eq!(r.len(), 2);
        // ab.txt 是前缀匹配，相关性高于 a.txt 的包含匹配
        assert!(r[0].path.ends_with("ab.txt"));

        idx.remove_by_path("C:/a.txt");
        let r2 = idx.search_with_filter("a", 10);
        assert_eq!(r2.len(), 1);
    }

    /// P2 内存局部性**上限断言**：`name_lower` 从 `String` 换成 `CompactString`
    /// 之后 `size_of::<IndexEntry>()` 不得变大。
    ///
    /// 72B 是改造前实测值：两个 24B 堆字符串 + `size`/`mtime` 两个 i64 +
    /// `is_dir`/`path_ascii` 两个 bool（共用填充）。`CompactString` 也是 24B，
    /// 因此 arena 不该膨胀；一旦超限，说明"省一次堆分配"的收益被每条多出的
    /// arena 字节吃掉了，必须重新评估值不值得。
    #[test]
    fn test_index_entry_size_not_increased_by_compact_name_lower() {
        assert_eq!(
            std::mem::size_of::<crate::scan::CompactString>(),
            std::mem::size_of::<String>(),
            "CompactString 必须与 String 同宽（24B），否则 name_lower 会撑大 arena"
        );
        const BEFORE_LIMIT: usize = 72;
        let actual = std::mem::size_of::<IndexEntry>();
        assert!(
            actual <= BEFORE_LIMIT,
            "size_of::<IndexEntry>() = {actual}B 超过了改造前的 {BEFORE_LIMIT}B：内联收益被 arena 膨胀抵消"
        );
    }

    /// P2：`name_lower` 改成内联 `CompactString` 后，**读取路径的语义必须逐条不变**。
    ///
    /// 覆盖 Text/Name 包含、Prefix/Suffix、`ext:`、`dir:`、NOT、非 ASCII 名，
    /// 以及两种存储表示：≤23B 内联（无堆块）与 >23B 堆块。断言的是**命中集合 + 顺序**
    /// （相关性分数降序 → name_lower 升序 → path 升序），而不是内部结构。
    #[test]
    fn test_name_lower_compact_keeps_search_semantics() {
        // (path, name_lower)：前 4 条 ≤23B → 内联；后 2 条 >23B → 堆块
        let cases: [(&str, &str); 6] = [
            ("C:/docs/report.txt", "report.txt"),
            ("C:/docs/Report_Final.PDF", "report_final.pdf"),
            ("C:/src/node_modules", "node_modules"),
            ("C:/数据/文件.日志", "文件.日志"),
            (
                "C:/docs/a_rather_long_report_name_2024.pdf",
                "a_rather_long_report_name_2024.pdf",
            ),
            (
                "C:/docs/another_very_long_name_here.txt",
                "another_very_long_name_here.txt",
            ),
        ];
        assert_eq!(
            cases.iter().filter(|(_, n)| n.len() <= 23).count(),
            4,
            "这条测试必须同时覆盖内联与堆块两种表示，别把数据改成清一色"
        );

        let idx = empty_instance_for_test();
        for (path, name_lower) in cases {
            let nl: crate::scan::CompactString = name_lower.into();
            // 内联判据就是"≤23 字节"，顺带把两种表示真的钉住
            assert_eq!(
                nl.is_inline(),
                name_lower.len() <= 23,
                "内联判据必须恰好是 ≤23 字节: {name_lower:?} ({}B)",
                name_lower.len()
            );
            idx.upsert(IndexEntry::new(path.to_string(), nl, 10, false, 0));
        }

        // 结果 → cases 下标；下标即"期望命中集合 + 顺序"的紧凑表达
        let hits = |q: &str| -> Vec<usize> {
            idx.search_with_filter(q, 10)
                .iter()
                .map(|e| {
                    cases
                        .iter()
                        .position(|(p, _)| *p == e.path)
                        .unwrap_or_else(|| panic!("结果里出现了没构造过的条目: {}", e.path))
                })
                .collect()
        };

        // 表示覆盖：6 条全回来，其中 4 条内联（省掉堆块）
        let all = idx.search_with_filter("size:>0", 10);
        assert_eq!(all.len(), cases.len());
        assert_eq!(
            all.iter().filter(|e| e.name_lower.is_inline()).count(),
            4,
            "≤23B 的 4 条必须内联；>23B 的 2 条走堆块"
        );
        // 同分同长时按 name_lower 升序（末位是中文名，UTF-8 字节序排在 ASCII 之后）
        assert_eq!(hits("size:>0"), vec![4, 5, 2, 0, 1, 3]);

        // Text 包含 + 相关性：以 "report" 开头的高于仅包含的
        assert_eq!(hits("report"), vec![0, 1, 4]);
        // Name 域包含（含大小写折叠：索引里存的是小写，查询也被折成小写）
        assert_eq!(hits("name:NODE_MODULES"), vec![2]);
        // Prefix：走"首字符桶"快路径
        assert_eq!(hits("report*"), vec![0, 1]);
        // Suffix（*.pdf → 后缀过滤），含 >23B 的那条
        assert_eq!(hits("*.txt"), vec![5, 0]);
        // ext: 现算（从 name_lower 的最后一个 '.' 之后取）
        assert_eq!(hits("ext:pdf"), vec![4, 1]);
        // dir: 走路径包含
        assert_eq!(hits("dir:docs"), vec![4, 5, 0, 1]);
        // NOT
        assert_eq!(hits("NOT *.pdf"), vec![5, 2, 0, 3]);
        // 非 ASCII 名（多字节但 ≤23B → 内联）
        assert_eq!(hits("文件"), vec![3]);
        assert_eq!(hits("ext:日志"), vec![3]);

        // 返回内容本身：path / size / isDir / mtime 原样，name_lower 逐字节相等
        let one = idx.search_with_filter("name:report.txt", 10);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].path, "C:/docs/report.txt");
        assert_eq!(one[0].name_lower, "report.txt");
        assert_eq!(one[0].size, 10);
        assert!(!one[0].is_dir);
        assert_eq!(one[0].mtime, 0);
    }

    /// 真实数据基准：从 ~/.flashdir/cache_v2.db 加载持久化索引（百万级），
    /// 测量索引构建与各类查询语法下的延迟。
    /// 运行：cargo test --release --lib -- --ignored --nocapture bench_real_global_search
    #[test]
    #[ignore = "benchmark: 依赖本机持久化索引"]
    fn bench_real_global_search() {
        use std::time::Instant;

        let entries = match crate::disk_cache::DiskCache::instance().load_global_index() {
            Ok(e) if !e.is_empty() => e,
            other => {
                eprintln!("[bench] 无法加载持久化索引: {:?}", other.map(|e| e.len()));
                return;
            }
        };
        eprintln!("[bench] SQLite 读出索引条目: {}", entries.len());

        let idx = GlobalIndex::new();
        let t = Instant::now();
        idx.upsert_batch_internal(entries);
        eprintln!("[bench] 构建内存索引(HashMap+首字符桶): {:?}", t.elapsed());

        let queries = [
            "report",       // 长文本 → 首字符桶
            "a",            // 短文本(<=2) → 全量并行扫描
            "ab",
            "*.pdf",        // 纯 filter → 全量扫描
            "size:>1GB",    // 纯 filter
            "NOT *.tmp",    // 纯否定 → 全量
            "node_modules",
            "ext:zip size:>10MB",
            "dir:windows",
            "readme.md",
        ];
        for _round in 0..2 {
            for q in queries {
                let t = Instant::now();
                let r = idx.search_with_filter(q, 500);
                eprintln!(
                    "[bench] 查询 {:<22} 命中 {:>6}  耗时 {:?}",
                    q,
                    r.len(),
                    t.elapsed()
                );
            }
        }
    }

    /// 索引常驻内存成本基线（P2 内存局部性优化的 before 依据）。
    ///
    /// **口径**：`name_lower` 已改为 `CompactString`（`SmartString<Compact>`，≤23B 内联）。
    /// 它的 `.capacity()` 对内联串**恒返回 `MAX_INLINE`(23)**，直接求和会把"零分配"
    /// 记成 23B/条，与 `String` 的 `capacity` 不可比。因此这里以
    /// `HeapStr::heap_bytes()`（**堆分配字节数**：无堆块记 0，否则 capacity + 每块约 16B
    /// 分配器元数据）为主口径；裸 capacity 仍打印，供与旧报告（`path 350.8MB /
    /// name_lower 76.0MB`，两者当时都是 `String`）对齐。
    /// 运行：cargo test --release --lib -- --ignored --nocapture bench_index_memory
    #[test]
    #[ignore = "benchmark: 依赖本机持久化索引"]
    fn bench_index_memory() {
        /// mimalloc 每块分配的近似元数据开销（旧报告里引用的 16B/块）。
        const ALLOC_HEADER: usize = 16;

        /// 把不同字符串类型如实换算到同一"堆分配字节数"口径，before/after 才可比。
        trait HeapStr {
            /// 堆分配字节数：无堆块记 0，否则 `capacity + ALLOC_HEADER`。
            fn heap_bytes(&self) -> usize;
            /// 裸 `capacity()`（`String` = 堆块大小；内联 `CompactString` = MAX_INLINE）。
            fn raw_capacity(&self) -> usize;
            /// true = 字面量全部存在行内，没有堆块。
            fn no_heap(&self) -> bool;
        }
        impl HeapStr for String {
            fn heap_bytes(&self) -> usize {
                if self.capacity() == 0 {
                    0
                } else {
                    self.capacity() + ALLOC_HEADER
                }
            }
            fn raw_capacity(&self) -> usize {
                self.capacity()
            }
            fn no_heap(&self) -> bool {
                self.capacity() == 0
            }
        }
        impl HeapStr for crate::scan::CompactString {
            fn heap_bytes(&self) -> usize {
                if self.is_inline() {
                    0
                } else {
                    self.capacity() + ALLOC_HEADER
                }
            }
            fn raw_capacity(&self) -> usize {
                self.capacity()
            }
            fn no_heap(&self) -> bool {
                self.is_inline()
            }
        }

        let entries = match crate::disk_cache::DiskCache::instance().load_global_index() {
            Ok(e) if !e.is_empty() => e,
            other => {
                eprintln!("[bench] 无持久化索引，跳过: {:?}", other.map(|e| e.len()));
                return;
            }
        };
        let n = entries.len();
        let mb = |b: usize| b as f64 / 1048576.0;
        let struct_bytes = std::mem::size_of::<IndexEntry>() * n;
        let path_bytes: usize = entries.iter().map(|e| e.path.raw_capacity()).sum();
        let name_bytes: usize = entries.iter().map(|e| e.name_lower.raw_capacity()).sum();
        let path_heap: usize = entries.iter().map(|e| e.path.heap_bytes()).sum();
        let name_heap: usize = entries.iter().map(|e| e.name_lower.heap_bytes()).sum();
        let name_inline = entries.iter().filter(|e| e.name_lower.no_heap()).count();
        let name_heap_cap: usize = entries
            .iter()
            .filter(|e| !e.name_lower.no_heap())
            .map(|e| e.name_lower.raw_capacity())
            .sum();
        // ⑤ path 是否也值得改 CompactString：内联阈值 23B 命中率 + `String` 的容量冗余决定答案
        let path_len: usize = entries.iter().map(|e| e.path.len()).sum();
        let path_short = entries.iter().filter(|e| e.path.len() <= 23).count();
        let ascii = entries.iter().filter(|e| e.path_ascii).count();
        let logical = struct_bytes + path_bytes + name_bytes;
        eprintln!(
            "[bench] 索引内存 条目{n} size_of={}B/条 | arena {:.1}MB + path {:.1}MB + name_lower {:.1}MB = 逻辑 {:.1}MB（{:.0}B/条）",
            std::mem::size_of::<IndexEntry>(),
            mb(struct_bytes),
            mb(path_bytes),
            mb(name_bytes),
            mb(logical),
            logical as f64 / n as f64
        );
        let logical_heap = struct_bytes + path_heap + name_heap;
        eprintln!(
            "[bench] 堆分配口径(含16B/块) | arena {:.1}MB + path {:.1}MB + name_lower {:.1}MB = {:.1}MB（{:.0}B/条）",
            mb(struct_bytes),
            mb(path_heap),
            mb(name_heap),
            mb(logical_heap),
            logical_heap as f64 / n as f64
        );
        eprintln!(
            "[bench] name_lower 无堆块 {}/{}（{:.1}%）→ 这部分省掉的正是堆块 + 16B 分配器头",
            name_inline,
            n,
            name_inline as f64 * 100.0 / n as f64
        );
        eprintln!(
            "[bench] name_lower 有堆块的那部分 capacity 合计 {:.1}MB（{:.0}B/堆块条，篇幅 >23B 的长名）",
            mb(name_heap_cap),
            name_heap_cap as f64 / (n - name_inline).max(1) as f64
        );
        eprintln!(
            "[bench] path 实际长度 {:.1}MB vs capacity {:.1}MB（冗余 {:.1}%）；≤23B 可内联的只有 {}/{}（{:.3}%）",
            mb(path_len),
            mb(path_bytes),
            (path_bytes as f64 - path_len as f64) * 100.0 / path_bytes as f64,
            path_short,
            n,
            path_short as f64 * 100.0 / n as f64
        );
        eprintln!(
            "[bench] 非 ASCII 路径 {}/{}（{:.1}%）→ 这部分必须保留 Unicode 折叠回退",
            n - ascii,
            n,
            (n - ascii) as f64 * 100.0 / n as f64
        );
        // 剩下的可优化空间：name_lower 仍有堆块的部分必然来自 >23B 的长文件名。
        // 再往下降只能改成"按需从 path 派生（每次查询重算）"，但它是 Text/Name 过滤的热路径。
        eprintln!(
            "[bench] name_lower 剩余堆占用 {:.1}MB（{:.0}B/条，全来自 >23B 的长文件名）；再降只能改为按需派生",
            mb(name_heap),
            name_heap as f64 / n as f64
        );
    }

    /// 检索延迟与"翻页"代价基准（依赖本机持久化索引）。
    ///
    /// 关注点：offset 分页每次都要**重跑整个 top-K** 并 `clone(limit+offset)` 再丢弃
    /// 前 offset 条，因此"滚动加载更多"是随页数超线性变贵的。这里把它量化出来，
    /// 作为后续"缓存有序结果集 / 游标分页"改造的依据。
    ///
    /// 运行：cargo test --release --lib -- --ignored --nocapture bench_search_pagination
    #[test]
    #[ignore = "benchmark: 依赖本机持久化索引"]
    fn bench_search_pagination() {
        use std::time::Instant;

        let entries = match crate::disk_cache::DiskCache::instance().load_global_index() {
            Ok(e) if !e.is_empty() => e,
            other => {
                eprintln!("[bench] 无持久化索引，跳过: {:?}", other.map(|e| e.len()));
                return;
            }
        };
        eprintln!("[bench] 索引条目: {}", entries.len());
        let idx = GlobalIndex::new();
        idx.upsert_batch_internal(entries);

        // 全量扫描的"地板价"：条件永不命中，但仍需遍历并求值全部条目。
        // 注意单位只支持 B/KB/MB/GB/TB：早期这里写的是 "1PB"，未知单位被当成 1 字节，
        // 于是"永不命中"的查询实际上匹配了全部条目，测到的根本不是地板。
        for _ in 0..2 {
            let t = Instant::now();
            let r = idx.search_with_filter("size:>999TB", 500);
            eprintln!("[bench] 全量扫描地板(无命中)      命中{:>5}  {:?}", r.len(), t.elapsed());
        }

        // K 敏感性：K（top-K 堆大小）直接决定"命中数百万条"时的成本，
        // 也是分页策略最容易踩的坑（为后续页预先放大 K 会让首屏变慢一个数量级）。
        for k in [500usize, 5_000, 50_000] {
            let t = Instant::now();
            let r = idx.search_with_filter("size:>1", k);
            eprintln!("[bench] K 敏感性 size:>1 K={:<6} 命中{:>6}  {:?}", k, r.len(), t.elapsed());
        }

        // 前缀快路径（首字符分桶）vs 包含匹配（全量并行）
        for q in ["report*", "report", "size:>1GB", "mtime:>7d"] {
            let t = Instant::now();
            let r = idx.search_with_filter(q, 500);
            eprintln!("[bench] 查询 {:<14} 命中{:>6}  {:?}", q, r.len(), t.elapsed());
        }

        // 单页取数：offset 越大越贵（自身重跑 + clone 丢弃）
        for off in [0usize, 1_000, 50_000, 200_000] {
            let t = Instant::now();
            let (r, total) = idx.search_with_filter_paged("report", 1_000, off);
            eprintln!(
                "[bench] 分页 offset={:<7} 返回{:>5} 总命中{:<7} {:?}",
                off,
                r.len(),
                total,
                t.elapsed()
            );
        }

        // P1-2 对照：同一索引上"旧实现（每条目分配一份小写路径）"vs"新实现（零分配）"。
        // 即使索引里没有中文路径，旧实现也要为 310 万条各分配一次 String。
        {
            let needle = "文档";
            let entries = idx.entries.read();
            let t = Instant::now();
            let old = entries
                .iter()
                .filter(|e| e.path.to_lowercase().contains(needle))
                .count();
            let old_ms = t.elapsed();
            let t = Instant::now();
            let new = entries
                .iter()
                .filter(|e| contains_ignore_case(&e.path, needle))
                .count();
            let new_ms = t.elapsed();
            assert_eq!(old, new, "两种实现结果必须一致");
            eprintln!(
                "[bench] CJK 包含匹配 旧(逐条 to_lowercase) 命中{old} {:?}  →  新(零分配) 命中{new} {:?}",
                old_ms, new_ms
            );
        }

        // P1-2b 对照：ASCII needle 的"路径包含"匹配（`dir:` / `PathText` 的热点）。
        // 三段：① 纯窗口扫描（理论上限速）；② 旧 `contains_ignore_case`（窗口未命中后还要
        // 对每条路径做一次 `is_ascii()`，纯 ASCII 路径才需要它）；③ 新的带标记快路径
        // （`is_ascii` 的结果来自构造期的 `entry.path_ascii`，不再逐条扫描）。
        // 4 个变体交替跑 3 轮取最小值（单轮会被并行编译/页缓存抖动放大）；
        // ①②③ 的命中数必须完全一致。
        {
            let needle = "windows";
            let n = needle.as_bytes();
            let entries = idx.entries.read();

            // 先量化"标记覆盖到什么程度"：只有 ASCII 路径才吃得到免扫收益。
            // 顺带在全量真实索引上验证 `path_ascii` 与 `path.is_ascii()` 完全一致
            // （任何构造点漏算都会在这里被打出来）。
            let t = Instant::now();
            let ascii_scan = entries.iter().filter(|e| e.path.is_ascii()).count();
            let ascii_scan_ms = t.elapsed();
            let ascii_paths = entries.iter().filter(|e| e.path_ascii).count();
            assert_eq!(
                ascii_scan, ascii_paths,
                "path_ascii 标记与 path.is_ascii() 不一致（有构造点漏算）"
            );
            eprintln!(
                "[bench] 路径 ASCII 分布: ascii={} ({:.1}%) 非ascii={}  |  单独 is_ascii() 全量扫描(冷数据) {:?}",
                ascii_paths,
                100.0 * ascii_paths as f64 / entries.len().max(1) as f64,
                entries.len() - ascii_paths,
                ascii_scan_ms
            );

            let floor_scan = || {
                entries
                    .iter()
                    .filter(|e| {
                        e.path
                            .as_bytes()
                            .windows(n.len())
                            .any(|w| w.eq_ignore_ascii_case(n))
                    })
                    .count()
            };
            // 拆解用：错误地把所有路径都当成 ASCII（非 ASCII 路径不再回退），
            // 语义上不完整，仅用于量出"窗口扫描 + 每条目 has_cased_char(needle)"的成本。
            let ascii_only_scan = || {
                entries
                    .iter()
                    .filter(|e| contains_ignore_case_known_ascii(&e.path, needle, true))
                    .count()
            };
            let flagged_scan = || {
                entries
                    .iter()
                    .filter(|e| contains_ignore_case_known_ascii(&e.path, needle, e.path_ascii))
                    .count()
            };
            let legacy_scan =
                || entries.iter().filter(|e| contains_ignore_case(&e.path, needle)).count();

            let run = |f: &dyn Fn() -> usize| {
                let t = Instant::now();
                let count = f();
                (count, t.elapsed())
            };
            let mut floor = (0usize, std::time::Duration::MAX);
            let mut ascii_only = (0usize, std::time::Duration::MAX);
            let mut flagged = (0usize, std::time::Duration::MAX);
            let mut legacy = (0usize, std::time::Duration::MAX);
            for _round in 0..3 {
                let r = run(&floor_scan);
                if r.1 < floor.1 {
                    floor = r;
                }
                let r = run(&ascii_only_scan);
                if r.1 < ascii_only.1 {
                    ascii_only = r;
                }
                let r = run(&flagged_scan);
                if r.1 < flagged.1 {
                    flagged = r;
                }
                let r = run(&legacy_scan);
                if r.1 < legacy.1 {
                    legacy = r;
                }
            }
            assert_eq!(floor.0, legacy.0, "窗口扫描与完整实现命中数必须一致");
            assert_eq!(floor.0, flagged.0, "带标记快路径与窗口扫描命中数必须一致");
            eprintln!(
                "[bench] ASCII 路径包含 纯窗口扫描(下限) 命中{} {:?}  |  旧 contains_ignore_case 命中{} {:?}  |  新 带标记快路径 命中{} {:?}",
                floor.0, floor.1, legacy.0, legacy.1, flagged.0, flagged.1
            );
            eprintln!(
                "[bench] 成本拆解(仅下限+has_cased_char/needle，无回退) 命中{} {:?}  + 非ASCII回退({}条, 含 to_lowercase 分配) ≈ {:?}",
                ascii_only.0,
                ascii_only.1,
                entries.len() - ascii_paths,
                flagged.1.saturating_sub(ascii_only.1)
            );
        }

        // 前端"触底加载更多"的真实模式：连续取 10 页
        let t_all = Instant::now();
        let mut acc = 0usize;
        for p in 0..10usize {
            let (r, _) = idx.search_with_filter_paged("report", 1_000, p * 1_000);
            acc += r.len();
        }
        eprintln!("[bench] 连续加载 10 页(每页1000) 共{acc} 条  {:?}", t_all.elapsed());
    }

    /// 回归：`contains_ignore_case` 的零分配快路径不得改变匹配语义。
    ///
    /// 关键是"折叠不可能改变结果"这一判断必须成立：CJK/数字/标点没有大小写，
    /// 而西里尔/希腊文/德语 ß 等必须仍然走小写副本回退。这里既做定点断言，
    /// 也与"旧实现"（无条件 to_lowercase 后 contains）逐条对拍。
    #[test]
    fn contains_ignore_case_semantics_unchanged_by_fast_paths() {
        assert!(contains_ignore_case("C:/Windows/System32", "windows"));
        assert!(!contains_ignore_case("C:/Windows/System32", "linux"));
        assert!(contains_ignore_case("C:/用户/文档", "文档"));
        assert!(!contains_ignore_case("C:/用户/文档", "图片"));
        // CJK 路径 + 需要折叠的 ASCII needle
        assert!(contains_ignore_case("C:/用户/ABC", "abc"));
        // 真正涉及 Unicode 折叠的场景必须仍然命中（靠回退分支）
        assert!(contains_ignore_case("C:/ПАПКА/файл", "папка"));

        for (h, n) in [
            ("C:/Windows", "windows"),
            ("C:/WINDOWS", "windows"),
            ("C:/用户/ABC", "abc"),
            ("C:/ПАПКА", "папка"),
            ("C:/文档", "文档"),
            ("C:/文档", "abc"),
            ("C:/straße", "straße"),
            ("C:/STRASSE", "strasse"),
            ("", "a"),
            ("abc", ""),
            ("C:/a", "a"),
        ] {
            assert_eq!(
                contains_ignore_case(h, n),
                h.to_lowercase().contains(n),
                "包含匹配与旧实现不一致: haystack={h:?} needle={n:?}"
            );
        }

        for (h, n) in [("C:/ПАПКА/x", "папка"), ("C:/文档/x", "文档"), ("C:/A", "a"), ("C:/文档", "abc")] {
            assert_eq!(
                starts_with_ignore_case_ci(h, n),
                h.to_lowercase().starts_with(n),
                "前缀匹配与旧实现不一致: haystack={h:?} needle={n:?}"
            );
        }
        for (h, n) in [("C:/x/ПАПКА", "папка"), ("C:/x/文档", "文档"), ("C:/A.PDF", "pdf"), ("C:/文档", "abc")] {
            assert_eq!(
                ends_with_ignore_case_ci(h, n),
                h.to_lowercase().ends_with(n),
                "后缀匹配与旧实现不一致: haystack={h:?} needle={n:?}"
            );
        }

        // 纯 ASCII haystack + 未命中：字节窗口比较已是最终结论，直接 false
        // （这条曾经退化成"每次未命中都 to_lowercase() 分配一份路径副本"）
        assert!(!contains_ignore_case("C:/foo/bar.txt", "windows"));
        assert!(!contains_ignore_case("c:/windows", "linux"));
        assert!(!contains_ignore_case("C:/Windows", "windows7"));
    }

    /// 回归：带标记快路径（`contains_ignore_case_known_ascii`）必须与完整实现逐条一致。
    ///
    /// 它用构造期算好的 `path_ascii` 替掉热路径上那次全串 `is_ascii()` 扫描，
    /// 因此"标记为 ASCII 时字节窗口比较已是最终结论"这条前提必须成立：
    /// - needle 带 ASCII 大小写字符 → ASCII 折叠全覆盖，窗口未命中即 false；
    /// - needle 含非 ASCII 字节 → ASCII 串里不可能出现这些字节，同样未命中即 false。
    /// 非 ASCII 路径（西里尔/İ/ß）一律回退完整实现，语义不受影响。
    #[test]
    fn contains_ignore_case_known_ascii_matches_full_impl() {
        let needles = [
            "windows", "i", "x.dll", "c:/", "文档", "папка", "ß", "strasse", "",
        ];
        let haystacks = [
            "C:/Windows/System32/x.dll",
            "c:/windows",
            "C:/用户/文档/a.txt",
            "C:/ПАПКА/файл.txt",
            "C:/straße/a.txt",
            "C:/İstanbul/a.txt",
            "C:/MiXeD/ÄÖÜ.txt",
            "İ",
            "",
        ];
        for h in haystacks {
            let ascii = h.is_ascii();
            for n in needles {
                let flagged = contains_ignore_case_known_ascii(h, n, ascii);
                assert_eq!(
                    flagged,
                    contains_ignore_case(h, n),
                    "带标记快路径与完整实现不一致: h={h:?} n={n:?} ascii={ascii}"
                );
                // 参考实现（旧语义）：小写化后包含
                assert_eq!(
                    flagged,
                    h.to_lowercase().contains(n),
                    "带标记快路径与旧语义不一致: h={h:?} n={n:?}"
                );
            }
        }
        // 非 ASCII 路径（标记为 false）必须原样回退到完整实现
        assert!(contains_ignore_case_known_ascii("C:/ПАПКА", "папка", false));
        assert!(contains_ignore_case_known_ascii("C:/İstanbul", "i", false));
    }

    /// 契约：响应是对象且 results 为数组、字段为 camelCase（前端据此渲染列表）
    #[test]
    fn contract_global_search_response_shape() {
        let resp = GlobalSearchResponse {
            ready: true,
            state: IndexState::NotLoaded,
            results: Vec::new(),
            total: 42,
            truncated: false,
            total_capped: false,
            index_size: Some(42),
            sample_names: Some(vec!["a.txt".to_string()]),
        };
        let json = serde_json::to_value(&resp).expect("序列化失败");
        assert_eq!(json["ready"], serde_json::json!(true));
        assert!(json["results"].is_array(), "results 必须是数组");
        assert_eq!(json["total"], serde_json::json!(42), "命中总数必须返回");
        assert_eq!(json["truncated"], serde_json::json!(false));
        assert_eq!(json["indexSize"], serde_json::json!(42));
        assert!(json["sampleNames"].is_array());
    }

    #[test]
    fn test_is_same_or_child() {
        assert!(is_same_or_child("C:/foo", "C:/foo"));
        assert!(is_same_or_child("C:/foo", "C:/foo/bar"));
        assert!(is_same_or_child("C:/foo", "c:/FOO/BAR"));
        assert!(!is_same_or_child("C:/foo", "C:/foobar"));
        assert!(!is_same_or_child("C:/foo", "C:/bar"));
        assert!(is_same_or_child("C:/", "C:/Windows"));
        assert!(is_same_or_child("C:/", "C:/"));
    }

    /// 回归：查询缓存只能用"入口捕获的代次"打标，代次已变时必须拒写。
    ///
    /// 旧实现算完再 generation.load() 一次给缓存打标：扫描期间若发生 USN 增量同步，
    /// 这批基于旧内容算出的结果会被标成**新代次**，之后所有翻页都命中它，
    /// 直到索引下一次变化 —— 表现就是搜索长期陈旧，且没有任何自愈机会。
    #[test]
    fn query_cache_uses_entry_snapshot_generation() {
        let idx = empty_instance_for_test();
        idx.upsert(IndexEntry::new(
            "C:/docs/a.pdf".to_string(),
            "a.pdf".into(),
            10,
            false,
            0,
        ));
        let snapshot = idx.generation.load(Ordering::Acquire);
        // 扫描期间的"现在"：这批结果对应快照代次的内容
        let stale = idx.search_with_filter("pdf", 10);
        assert_eq!(stale.len(), 1);

        // 扫描结束后、写缓存之前，索引被增量同步改动了
        idx.upsert(IndexEntry::new(
            "C:/docs/b.pdf".to_string(),
            "b.pdf".into(),
            20,
            false,
            0,
        ));
        assert_ne!(idx.generation.load(Ordering::Acquire), snapshot);

        assert!(
            !idx.cache_query_page(snapshot, "pdf", stale, 1),
            "代次已变时必须拒绝写缓存（否则旧结果会被标成新代次）"
        );
        // 缓存里仍是快照代次那一份，绝不会被改成"当前代次"
        {
            let cache = idx.query_cache.lock();
            let cache = cache.as_ref().expect("快照代次那次查询应当已经写入了缓存");
            assert_eq!(cache.generation, snapshot, "缓存代次被改成了写入时刻的代次");
            assert_eq!(cache.total, 1, "旧快照的结果被当成了当前代次的结果");
        }

        // 代次一致时正常写入，且标的是传入的快照值
        let now = idx.generation.load(Ordering::Acquire);
        let (fresh_entries, fresh_total) = idx.search_internal("pdf", 100);
        assert!(idx.cache_query_page(now, "pdf", fresh_entries, fresh_total));
        assert_eq!(
            idx.query_cache.lock().as_ref().map(|c| c.generation),
            Some(now)
        );

        // 对外行为：代次前进后必须重算，不能把旧缓存喂给调用方
        let (page, total) = idx.search_with_filter_paged("pdf", 10, 0);
        assert_eq!(total, 2, "缓存未随代次失效，仍返回旧结果集");
        assert_eq!(page.len(), 2);
    }

    /// 回归：代次必须在**数据落定之后**前进，否则搜索会在"代次已预支、数据还没变"
    /// 的空档里用旧内容算完，把旧结果标成新代次（见上一个测试）。
    ///
    /// 这里用"主线程占住 entries 读锁 + 写线程在 upsert 里阻塞"稳定复现那个空档：
    /// 写者拿到写锁才允许推进代次，所以读锁未释放前代次必须纹丝不动。
    /// 旧实现（upsert 开头就 +1）会在这个窗口里看到代次已经前进。
    #[test]
    fn generation_never_advances_before_data_is_visible() {
        use std::time::Duration;

        for _round in 0..10 {
            let idx = empty_instance_for_test();
            idx.upsert(IndexEntry::new(
                "C:/seed.txt".to_string(),
                "seed.txt".into(),
                1,
                false,
                0,
            ));
            let before = idx.generation.load(Ordering::Acquire);
            let (started_tx, started_rx) = mpsc::channel::<()>();

            let guard = idx.entries.read(); // 占住读锁：写线程会停在 entries.write()
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    started_tx.send(()).ok();
                    idx.upsert(IndexEntry::new(
                        "C:/new.txt".to_string(),
                        "new.txt".into(),
                        2,
                        false,
                        0,
                    ));
                });
                started_rx.recv().expect("写线程没起来");
                std::thread::sleep(Duration::from_millis(15));
                assert_eq!(
                    idx.generation.load(Ordering::Acquire),
                    before,
                    "写者还没拿到写锁（数据不可见），代次就已经前进了"
                );
                drop(guard);
            });
            // 数据落定后恰好 +1
            assert_eq!(idx.generation.load(Ordering::Acquire), before + 1);
        }
    }

    /// 回归：构建锁的夺取判据只能是"pid 已不存在"。
    ///
    /// 旧判据 !alive || !fresh 会在构建超过 BUILD_LOCK_STALE_SECS 后把仍在跑的构建的锁
    /// 抢走（慢盘全盘构建超过 30 分钟是常态），两个实例并发构建、峰值内存翻倍。
    #[test]
    fn build_lock_takeover_policy_is_pid_based() {
        // pid 还活着：无论锁文件多旧都不夺
        assert!(!may_take_over(true, true, false));
        assert!(
            !may_take_over(true, true, true),
            "长构建（锁文件超时但进程存活）不该被夺锁"
        );
        // pid 已不存在：可以接管残留锁
        assert!(may_take_over(true, false, false));
        assert!(may_take_over(true, false, true));
        // 读不出 pid（写了一半 / 损坏）：必须同时超时，避免抢走刚 create 的活锁
        assert!(!may_take_over(false, false, false));
        assert!(may_take_over(false, false, true));
    }

    /// 回归：构建超过 STALE 时限但持有进程仍存活时，第二个实例必须被拒绝，
    /// 且**不能**动别人的锁文件（旧实现会删掉它再重建）。
    #[test]
    fn build_lock_is_not_stolen_from_live_process_when_stale() {
        use std::time::Duration;

        let lock = std::env::temp_dir().join(format!(
            "flashdir-build-lock-live-{}-{}.lock",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_file(&lock);
        // 模拟"另一个在跑的实例"：pid 是本进程（必然存活），token 不是我们的
        std::fs::write(
            &lock,
            format!("{}\n{}\nforeign-token\n", std::process::id(), 1),
        )
        .unwrap();
        // 把 mtime 拨到 STALE 之前 1 分钟以上：旧实现只看 freshness
        let old = std::time::SystemTime::now() - Duration::from_secs(BUILD_LOCK_STALE_SECS + 60);
        std::fs::File::options()
            .write(true)
            .open(&lock)
            .unwrap()
            .set_modified(old)
            .unwrap();

        let err = acquire_build_lock_at(&lock)
            .expect_err("活进程持锁时必须拒绝（哪怕锁文件已超时）");
        assert!(err.contains("正在构建索引"), "实际: {err}");
        // 别人的锁文件必须原样保留
        let text = std::fs::read_to_string(&lock).expect("锁文件不该被删掉");
        let info = BuildLockInfo::parse(&text).expect("锁文件应仍可解析");
        assert_eq!(info.token, "foreign-token", "活进程的锁被改写/夺走了");
        let _ = std::fs::remove_file(&lock);
    }

    /// 回归：Drop 只能删自己写的锁文件。
    ///
    /// 旧实现无条件 remove_file：构建被接管后，原实例退出时会删掉**接管者**的锁，
    /// 第三个实例随即也能拿到锁（并发构建）。
    #[test]
    fn build_lock_drop_only_removes_own_lock() {
        let idx = empty_instance_for_test();
        let lock = std::env::temp_dir().join(format!(
            "flashdir-build-lock-drop-{}-{}.lock",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_file(&lock);

        // 1) 自己写的锁：正常删除
        let (path, token) = acquire_build_lock_at(&lock).expect("空路径应当能拿到锁");
        drop(IndexBuildGuard {
            index: &idx,
            lock_path: Some(path),
            token,
        });
        assert!(!lock.exists(), "自己写的锁应当在 Drop 时删除");

        // 2) 锁已被别的实例接管（token 变了）：绝不能删
        let (path, token) = acquire_build_lock_at(&lock).expect("锁已被删，应当能重新拿到");
        let taken_over = format!("{}\n{}\ntaker-token\n", std::process::id(), 2);
        std::fs::write(&lock, taken_over).unwrap();
        drop(IndexBuildGuard {
            index: &idx,
            lock_path: Some(path),
            token,
        });
        assert!(
            lock.exists(),
            "接管者的锁被原实例删掉了（第三个实例会趁机并发构建）"
        );
        let _ = std::fs::remove_file(&lock);
    }

    // ─── 写侧（快照 / USN delta）──────────────────────────
    //
    // 这一组是仓库里最大的缺口：USN 写入链路（DeltaSink → disk_cache）此前没有任何
    // 直接测试，只有"未配对就 stale"这类旁证。全部用临时缓存库，绝不碰用户真实的
    // cache_v2.db（global_search 的生产入口走 DiskCache::instance()）。

    /// 独立临时缓存库：返回实例与它所在的目录（收尾连同文件一起删）。
    fn temp_cache(tag: &str) -> (crate::disk_cache::DiskCache, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "flashdir-gs-{tag}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let cache = crate::disk_cache::DiskCache::open(dir.join("cache_v2.db")).expect("打开测试库");
        (cache, dir)
    }

    fn cleanup_cache(dir: &std::path::Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 造一条索引条目（name_lower 按生产不变式从 path 末段派生）。
    fn entry(path: &str, size: i64, is_dir: bool) -> IndexEntry {
        let name_lower = path.rsplit('/').next().unwrap_or(path).to_lowercase();
        IndexEntry::new(path.to_string(), name_lower.into(), size, is_dir, 0)
    }

    /// `DeltaSink::flush` 的顺序契约：**先删后插**。
    ///
    /// 同一路径既在 `removals` 又在 `upserts` 里是正常现象（`repath_subtree` 会同时
    /// 登记"旧路径删除 + 新路径写入"，文件"删了又建"同理）。倒过来执行会把刚写进去
    /// 的条目再删掉 —— 磁盘索引上这条路径永久缺失，只有重建索引能恢复。
    #[test]
    fn delta_sink_flush_applies_removals_before_upserts() {
        let (cache, dir) = temp_cache("delta-order");
        let old = [
            entry("C:/keep.txt", 10, false),
            entry("C:/gone.txt", 20, false),
            entry("C:/both.txt", 30, false),
        ];
        cache.upsert_global_index_entries(&old).unwrap();

        let mut sink = DeltaSink::default();
        sink.removals.push(String::from("C:/gone.txt"));
        sink.removals.push(String::from("C:/both.txt"));
        sink.upserts.push(entry("C:/both.txt", 99, false));
        sink.upserts.push(entry("C:/new.txt", 50, false));
        sink.flush_to(&cache);

        let after: HashMap<String, (i64, bool)> = cache
            .load_global_index()
            .unwrap()
            .into_iter()
            .map(|e| (e.path, (e.size, e.is_dir)))
            .collect();
        assert_eq!(
            after.len(),
            3,
            "keep + both（重写） + new，gone 必须消失: {after:?}"
        );
        assert_eq!(
            after.get("C:/both.txt"),
            Some(&(99, false)),
            "先插后删会把刚写进去的条目删掉（重挂/删了又建都会踩到）"
        );
        assert!(!after.contains_key("C:/gone.txt"), "删除必须生效");
        assert!(after.contains_key("C:/keep.txt"), "无关条目不能被牵连");
        assert!(after.contains_key("C:/new.txt"), "新增必须落库");

        // 内存侧按同一顺序重放（sync_usn 里内存是即时更新的，落库只是重放这批操作）：
        // 最终 entries 必须与磁盘一致，且同一路径以"插"为准。
        let idx = empty_instance_for_test();
        for e in &old {
            idx.upsert(e.clone());
        }
        for path in &sink.removals {
            idx.remove_by_path(path);
        }
        for e in &sink.upserts {
            idx.upsert(e.clone());
        }
        let mem: HashMap<String, (i64, bool)> = idx
            .entries
            .read()
            .iter()
            .map(|e| (e.path.clone(), (e.size, e.is_dir)))
            .collect();
        assert_eq!(mem, after, "内存与磁盘的最终状态必须一致");
        assert_eq!(
            idx.search_with_filter("both.txt", 10)
                .first()
                .map(|e| e.size),
            Some(99),
            "同一路径既删又插时以插为准"
        );
        cleanup_cache(&dir);
    }

    /// 空 sink 的 flush 必须是 no-op：`sync_usn` 每个盘都会 flush 一次，
    /// 没有变更时不该产生任何 SQL（尤其不能整表清空）。
    #[test]
    fn empty_delta_sink_flush_is_noop() {
        let (cache, dir) = temp_cache("delta-empty");
        cache
            .upsert_global_index_entries(&[entry("C:/seed.txt", 1, false)])
            .unwrap();

        let sink = DeltaSink::default();
        assert!(
            sink.removals.is_empty() && sink.upserts.is_empty() && sink.dir_prefixes.is_empty(),
            "前置条件：空 sink"
        );
        sink.flush_to(&cache);

        let after = cache.load_global_index().unwrap();
        assert_eq!(after.len(), 1, "空 sink 的 flush 不能动磁盘索引");
        assert_eq!(after[0].path, "C:/seed.txt");
        cleanup_cache(&dir);
    }

    /// `dir_prefixes` 必须在 flush **之前**展开成确切路径（`sync_usn` 里的顺序）。
    ///
    /// 前缀本身永远不进 `removals`（`DELETE ... LIKE` 是整表扫描），所以展开这一步
    /// 漏掉的话：内存里子树删了、磁盘上却还在 —— 下次启动索引里全是不存在的路径。
    #[test]
    fn dir_prefixes_are_expanded_to_concrete_removals_before_flush() {
        let (cache, dir) = temp_cache("delta-prefix");
        let rows = [
            ("C:/old", true),
            ("C:/old/a.txt", false),
            ("C:/old/sub", true),
            ("C:/old/sub/b.txt", false),
            ("C:/keep.txt", false),
        ];
        let idx = empty_instance_for_test();
        let mut disk = Vec::new();
        for (path, is_dir) in rows {
            let e = entry(path, 1, is_dir);
            idx.upsert(e.clone());
            disk.push(e);
        }
        cache.upsert_global_index_entries(&disk).unwrap();

        let mut sink = DeltaSink::default();
        let mut report = UsnSyncReport::default();
        sink.dir_prefixes.push(String::from("C:/old"));
        // 与 sync_usn 完全同一顺序：先按前缀批量移除（展开成确切路径），再 flush
        let prefixes = sink.dir_prefixes.clone();
        idx.remove_prefixes_batch(&prefixes, &mut sink, &mut report);

        assert_eq!(idx.entries_len(), 1, "子树必须整体从内存索引消失");
        assert_eq!(report.removals, 4, "命中 4 条：目录本身 + 两级子路径");
        // 前缀在这里被**展开**成确切路径再交给落库：目录本身也是确切路径之一。
        // flush 只认 `removals`，`dir_prefixes` 不参与落库（前缀 DELETE 是整表扫描）。
        assert_eq!(sink.removals.len(), 4, "每条命中路径都要登记确切删除");
        for path in ["C:/old", "C:/old/a.txt", "C:/old/sub", "C:/old/sub/b.txt"] {
            assert!(
                sink.removals.iter().any(|p| p == path),
                "缺少确切删除 {path}（实际: {:?}）",
                sink.removals
            );
        }
        assert_eq!(sink.dir_prefixes, vec![String::from("C:/old")], "前缀仍留在 sink 上（不参与落库）");

        sink.flush_to(&cache);
        let after: Vec<String> = cache
            .load_global_index()
            .unwrap()
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert_eq!(
            after,
            vec![String::from("C:/keep.txt")],
            "磁盘上旧前缀下的条目必须全部消失"
        );
        cleanup_cache(&dir);
    }

    /// 流式载入（`load_from_cache_chunked`）的端到端断言：entries 顺序 == 磁盘顺序，
    /// 计数与状态与"一次性整批载入"等价。
    ///
    /// 分页与 top-K 的确定性依赖"entries 顺序 == 磁盘顺序"，所以这里用 1/2/3 条一块
    /// 把多块路径跑起来，再与 `load_global_index` 的整表顺序逐条比对；同时钉住
    /// 文件/目录计数（Ready 状态下前端直接展示这两个数）。
    #[test]
    fn load_from_cache_keeps_disk_order_across_chunks() {
        let (cache, dir) = temp_cache("load-order");
        // 插入顺序与字典序相反：SQLite 走 path 主键索引扫描，顺序断言才有牙
        let disk_rows: Vec<IndexEntry> = (0..23i64)
            .rev()
            .map(|i| entry(&format!("C:/load/{i:03}.bin"), i, i % 4 == 0))
            .collect();
        cache.upsert_global_index_entries(&disk_rows).unwrap();
        let expected: Vec<(String, i64, bool)> = cache
            .load_global_index()
            .unwrap()
            .into_iter()
            .map(|e| (e.path, e.size, e.is_dir))
            .collect();
        let dirs = 6; // i % 4 == 0 且 i < 23：0/4/8/12/16/20
        let files = 23 - dirs;

        for chunk in [1usize, 2, 3, 100] {
            let idx = empty_instance_for_test();
            idx.load_from_cache_chunked(&cache, chunk);
            let got: Vec<(String, i64, bool)> = idx
                .entries
                .read()
                .iter()
                .map(|e| (e.path.clone(), e.size, e.is_dir))
                .collect();
            assert_eq!(got, expected, "块大小 {chunk}：entries 顺序必须与磁盘顺序一致");
            assert_eq!(idx.by_path.read().len(), disk_rows.len(), "by_path 必须一条不少");
            assert_eq!(
                idx.name_index
                    .read()
                    .values()
                    .map(|bucket| bucket.len())
                    .sum::<usize>(),
                disk_rows.len(),
                "分桶必须覆盖全部条目（漏桶会让前缀快路径查不到）"
            );
            // 前缀快路径依赖 name_index 分桶：收尾建表漏了桶就会恒 0 命中
            assert!(
                idx.search_with_filter("021*", 10)
                    .iter()
                    .any(|e| e.path == "C:/load/021.bin"),
                "前缀查询必须命中（name_index 分桶在收尾建成）"
            );
            assert_eq!(idx.file_count.load(Ordering::Relaxed), files);
            assert_eq!(idx.dir_count.load(Ordering::Relaxed), dirs);
            match idx.state() {
                IndexState::Ready(data) => {
                    assert_eq!(data.file_count, files);
                    assert_eq!(data.dir_count, dirs);
                }
                other => panic!("载入完成后状态必须是 Ready，实际 {other:?}"),
            }
            // 重复载入必须被状态挡住（不会把同一条路径再插一遍）
            idx.load_from_cache_chunked(&cache, chunk);
            assert_eq!(idx.entries_len(), disk_rows.len(), "重复载入不能产生重复条目");
        }
        cleanup_cache(&dir);
    }

    /// 畸形路径修复必须在**建内存索引之前**完成（不是"先整表读进 Vec、修复后再重读"）。
    ///
    /// 旧实现的第二次整表载入是纯浪费（310 万条约 2.5s）；改成"先修复、再流式建索引"
    /// 后，进内存的仍然是修好的数据，脏路径不会出现在搜索结果里。
    #[test]
    fn load_repairs_corrupt_paths_before_building_index() {
        let (cache, dir) = temp_cache("load-repair");
        let corrupt = r"C:\root/C:/root/x.txt";
        let fixed = "C:/root/x.txt";
        cache
            .upsert_global_index_entries(&[entry(corrupt, 7, false)])
            .unwrap();

        let idx = empty_instance_for_test();
        idx.load_from_cache(&cache);
        let paths: Vec<String> = idx.entries.read().iter().map(|e| e.path.clone()).collect();
        assert_eq!(paths, vec![String::from(fixed)], "脏路径必须修复后才进索引");
        assert!(
            idx.meta.read().path_repair_done,
            "修复过一次要记下来，否则每次启动都要重扫整表"
        );
        let rows: Vec<String> = cache
            .load_global_index()
            .unwrap()
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert_eq!(rows, vec![String::from(fixed)], "库里也只应留下正确行");
        cleanup_cache(&dir);
    }
    /// 基准：分块载入的索引构建阶段 vs "整表读成 Vec 再一次性 upsert"（旧形状）。
    ///
    /// 关注点只有一个：分块消费不能把并行构建（perf.md 2.1：310 万条 0.66s）拖回
    /// 逐条串行插入（2.27s）。峰值内存差异是结构性的（中间 Vec 每条 72B×capacity
    /// 加一次并行哈希向量 vs 一块 10 万条的缓冲），不在这里测。
    ///
    /// 跑法：cargo test --lib -- --ignored --nocapture bench_chunked_load_build
    /// （debug 下绝对值比 release 慢数倍，只看 A/B 的相对关系；机器上不要同时跑别的重活）
    #[test]
    #[ignore = "benchmark: 合成数据集，验证分块构建没有退化成串行插入"]
    fn bench_chunked_load_build() {
        use std::time::Instant;

        const N: usize = 500_000;
        let items: Vec<IndexEntry> = (0..N)
            .map(|i| {
                let path = format!(
                    "C:/Users/me/AppData/Local/Vendor{:02}/Cache/{:06}/file_{:07}.bin",
                    i % 40,
                    i % 4096,
                    i
                );
                IndexEntry::new(path, format!("file_{i:07}.bin").into(), i as i64, i % 7 == 0, 0)
            })
            .collect();
        let avg_path = items.iter().map(|e| e.path.len()).sum::<usize>() / N;
        eprintln!(
            "[bench] {N} 条合成条目，平均 path {avg_path}B，size_of::<IndexEntry>()={}B",
            std::mem::size_of::<IndexEntry>()
        );

        // A：旧形状 —— 整份 Vec 一次性 upsert（一次性建表，走并行分支）
        let t = Instant::now();
        let old_idx = empty_instance_for_test();
        old_idx.upsert_batch_internal(items.clone());
        let a = t.elapsed();
        let cap_a = old_idx.entries.read().capacity();

        // B：新形状 —— 按 LOAD_CHUNK_ITEMS 分块只追加 arena，收尾一次性建表 + 收缩
        let t = Instant::now();
        let new_idx = empty_instance_for_test();
        for chunk in items.chunks(LOAD_CHUNK_ITEMS) {
            new_idx.append_loaded_chunk(chunk.to_vec());
        }
        let cap_before = new_idx.entries.read().capacity();
        assert!(new_idx.finish_loaded_stream(), "合成数据不应出现重复路径");
        let slack = cap_before.saturating_sub(new_idx.entries_len());
        new_idx.shrink_after_load();
        let b = t.elapsed();
        let cap_after = new_idx.entries.read().capacity();

        assert_eq!(old_idx.entries_len(), new_idx.entries_len());
        assert_eq!(old_idx.by_path.read().len(), new_idx.by_path.read().len());
        assert_eq!(old_idx.name_index.read().len(), new_idx.name_index.read().len());
        eprintln!(
            "[bench] A 一次性整批 {a:?}（arena capacity {cap_a}）| B 分块 {}k/块 + 收尾建表 {b:?}",
            LOAD_CHUNK_ITEMS / 1000
        );
        let per = std::mem::size_of::<IndexEntry>();
        eprintln!(
            "[bench] B arena capacity {cap_before} → {cap_after}（尾部冗余 {slack} 项 × {per}B = {:.1} MB，shrink 后归还）",
            (slack * per) as f64 / 1048576.0
        );
    }
    /// 载入收尾的退回分支：arena 里出现重复路径时（只可能来自历史脏路径被
    /// `repair_entry_path` 归一化，或载入期间的并发 upsert）必须退回逐条插入，
    /// 而不是留下"一个路径两个槽位"（那样 `by_path.len() != entries.len()`，
    /// 之后的删除/改名会漏掉其中一条）。
    #[test]
    fn finish_loaded_stream_falls_back_on_duplicate_paths() {
        let idx = empty_instance_for_test();
        // 反斜杠路径会被 repair_entry_path 归一化成与第二条相同的路径
        idx.append_loaded_chunk(vec![entry(r"C:\dup\x.txt", 10, false)]);
        idx.append_loaded_chunk(vec![entry("C:/dup/x.txt", 20, false)]);
        assert_eq!(idx.entries_len(), 2, "前置条件：arena 里此时有两条");

        assert!(!idx.finish_loaded_stream(), "重复路径必须走退回分支");
        assert_eq!(idx.entries_len(), 1, "退回后同一路径只保留一个槽位");
        assert_eq!(idx.by_path.read().len(), 1, "by_path 不能多于 arena");
        assert_eq!(
            idx.name_index
                .read()
                .values()
                .map(|bucket| bucket.len())
                .sum::<usize>(),
            1,
            "分桶也不能留两条（否则前缀查询会返回两次）"
        );
        let hit = idx.search_with_filter("x.txt", 10);
        assert_eq!(hit.len(), 1, "搜索结果不能有重复条目");
        assert_eq!(hit[0].path, "C:/dup/x.txt");
        assert_eq!(hit[0].size, 20, "同一路径以最后一次写入为准（与 upsert 语义一致）");
        // 计数必须按 arena 重算，不能因为退回而叠加
        assert_eq!(idx.file_count.load(Ordering::Relaxed), 1);
        assert_eq!(idx.dir_count.load(Ordering::Relaxed), 0);

        // 正常数据（无重复）必须走并行分支，且重复载入不会重复建表
        let clean = empty_instance_for_test();
        clean.append_loaded_chunk(vec![entry("C:/a.txt", 1, false), entry("C:/b.txt", 2, true)]);
        assert!(clean.finish_loaded_stream(), "无重复时不该走退回分支");
        assert_eq!(clean.entries_len(), 2);
        assert_eq!(clean.by_path.read().len(), 2);
    }
    /// 真实索引上的端到端校验（手动跑）：流式载入的条数/顺序必须与整份载入逐条一致，
    /// 并给出两条读路径的耗时与 arena 尾部冗余。
    ///
    /// 依赖本机 `~/.flashdir/cache_v2.db`（310 万行）。与 `bench_index_memory` 一样走
    /// `DiskCache::instance()`：打开时的那点维护（清理过期目录缓存）与桌面端启动时完全一致。
    ///
    /// 跑法：cargo test --lib -- --ignored --nocapture bench_stream_load_matches_whole
    #[test]
    #[ignore = "benchmark: 依赖本机持久化索引（310 万行）"]
    fn bench_stream_load_matches_whole() {
        use std::time::Instant;

        type Row = (String, i64, bool);
        /// 序列指纹：路径 + size + is_dir 逐条滚动 FNV-1a，外加首末两条。
        fn digest(iter: impl Iterator<Item = Row>) -> (u64, usize, Option<Row>, Option<Row>) {
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            let mut n = 0usize;
            let mut first = None;
            let mut last = None;
            for row in iter {
                for b in row.0.as_bytes() {
                    h ^= *b as u64;
                    h = h.wrapping_mul(0x100_0000_01b3);
                }
                h ^= row.1 as u64;
                h = h.wrapping_mul(0x100_0000_01b3);
                h ^= row.2 as u64;
                h = h.wrapping_mul(0x100_0000_01b3);
                if first.is_none() {
                    first = Some(row.clone());
                }
                last = Some(row);
                n += 1;
            }
            (h, n, first, last)
        }

        let cache = crate::disk_cache::DiskCache::instance();

        // A：旧形状 = 整表读成 Vec + 一次性 upsert（含中间 Vec 的峰值）
        let t = Instant::now();
        let t_read = Instant::now();
        let whole = match cache.load_global_index() {
            Ok(v) if !v.is_empty() => v,
            _ => {
                eprintln!("[bench] 无持久化索引，跳过");
                return;
            }
        };
        let read_time = t_read.elapsed();
        let want = digest(whole.iter().map(|e| (e.path.clone(), e.size, e.is_dir)));
        let old_idx = empty_instance_for_test();
        old_idx.upsert_batch_internal(whole);
        let whole_time = t.elapsed();
        drop(old_idx);
        eprintln!(
            "[bench] A 整份（读 {read_time:?} + 建表）{} 条 {whole_time:?}",
            want.1
        );

        // B：新形状 = 边读边建 arena + 收尾一次性建表
        let t = Instant::now();
        let idx = empty_instance_for_test();
        idx.load_from_cache_chunked(&cache, LOAD_CHUNK_ITEMS);
        let stream_time = t.elapsed();
        let got = digest(
            idx.entries
                .read()
                .iter()
                .map(|e| (e.path.clone(), e.size, e.is_dir)),
        );
        eprintln!(
            "[bench] 流式载入 {} 条 {stream_time:?}（{}k/块）",
            got.1,
            LOAD_CHUNK_ITEMS / 1000
        );
        assert_eq!(got.1, want.1, "条数必须与整份载入一致");
        assert_eq!(got.0, want.0, "顺序/内容指纹必须一致");
        assert_eq!(got.2, want.2, "首条不一致");
        assert_eq!(got.3, want.3, "末条不一致");
        assert!(matches!(idx.state(), IndexState::Ready(_)), "载入后状态必须是 Ready");
        let (cap, len) = {
            let entries = idx.entries.read();
            (entries.capacity(), entries.len())
        };
        eprintln!(
            "[bench] arena capacity {cap} / len {len}（尾部冗余 {:.1} MB，已 shrink）| by_path {} | 分桶 {} 个",
            ((cap - len) * std::mem::size_of::<IndexEntry>()) as f64 / 1048576.0,
            idx.by_path.read().len(),
            idx.name_index.read().len()
        );
    }
    /// 回归：未配对的目录改名不能当成"删除"静默吞掉。
    ///
    /// 旧实现把还挂着 OLD_NAME 的目录按前缀删除：子树在索引里消失，而随后的
    /// repath_subtree 因为"旧目录已不在索引"直接返回 true，新目录连自己都不写入 ——
    /// 整棵目录树凭空消失且界面上没有任何提示。
    #[test]
    fn unpaired_dir_rename_marks_stale_and_new_dir_still_gets_written() {
        // 部分索引（meta.full_build == false，或该目录从未被扫进索引）：
        // 旧目录本身不在索引里，正是 repath_subtree 的 known 检查为 false 的那条分支
        let idx = empty_instance_for_test();
        let mut sink = DeltaSink::default();
        let mut report = UsnSyncReport::default();
        let mut pending: HashMap<u64, String> = HashMap::new();
        pending.insert(7, String::from("C:/old"));

        idx.flush_pending_dir_renames('C', &mut pending, &mut sink, &mut report);

        assert_eq!(
            report.stale,
            vec!['C'],
            "未配对的目录改名必须把该盘标成 stale（否则子树静默消失）"
        );
        assert!(
            sink.dir_prefixes.iter().any(|p| p == "C:/old"),
            "失效的旧前缀仍要清理（它确实已经不存在了）"
        );

        // 之后到达的 NEW_NAME：旧目录已不在索引 → 必须返回 false，
        // 让 apply_one_change 继续把新目录本身写进索引（旧实现返回 true，就此收工）
        let handled = idx.repath_subtree('C', "C:/old", "C:/new", &mut sink, &mut report);
        assert!(
            !handled,
            "没有子树可重挂时必须返回 false，引出新目录自身的 upsert"
        );
        if !handled {
            idx.upsert(IndexEntry::new(
                "C:/new".to_string(),
                "new".into(),
                0,
                true,
                0,
            ));
        }
        assert!(
            idx.search_with_filter("new", 10)
                .iter()
                .any(|e| e.path == "C:/new"),
            "目录改名后新目录本身没有写进索引（子树静默消失的一部分）"
        );
    }

    /// 对照：配对成功的目录改名仍走原来的重挂路径（整棵子树搬家）。
    #[test]
    fn paired_dir_rename_still_moves_subtree() {
        let idx = empty_instance_for_test();
        for (path, is_dir) in [
            ("C:/old", true),
            ("C:/old/a.txt", false),
            ("C:/old/sub/b.txt", false),
        ] {
            let name = path.rsplit('/').next().unwrap_or(path);
            idx.upsert(IndexEntry::new(
                path.to_string(),
                name.to_lowercase().into(),
                0,
                is_dir,
                0,
            ));
        }
        let mut sink = DeltaSink::default();
        let mut report = UsnSyncReport::default();

        assert!(
            idx.repath_subtree('C', "C:/old", "C:/new", &mut sink, &mut report),
            "已知旧目录的重挂必须成功"
        );
        assert_eq!(report.repathed, 3, "目录 + 两个子条目都应重挂");
        let hits = idx.search_with_filter("dir:c:/new", 10);
        for path in ["C:/new", "C:/new/a.txt", "C:/new/sub/b.txt"] {
            assert!(
                hits.iter().any(|e| e.path == path),
                "重挂后缺少条目: {path}（实际: {:?}）",
                hits.iter().map(|e| e.path.clone()).collect::<Vec<_>>()
            );
        }
        assert!(
            idx.search_with_filter("old*", 10).is_empty(),
            "重挂后旧前缀不该还有条目"
        );
        // 上面那条只查文件名桶（"old*" 匹配 name_lower 前缀）；这里补 path 级断言：
        // 旧前缀本身与它的每一条子路径都必须从 arena 消失，否则 `dir:` 类查询仍会命中。
        assert!(
            idx.entries
                .read()
                .iter()
                .all(|e| !is_same_or_child("C:/old", &e.path)),
            "重挂后 arena 里还留着旧前缀下的条目: {:?}",
            idx.entries
                .read()
                .iter()
                .map(|e| e.path.clone())
                .collect::<Vec<_>>()
        );
        // 重挂同时是"旧路径逐条删除 + 新路径逐条写入"（落库顺序由 flush 保证，
        // 见 delta_sink_flush_applies_removals_before_upserts）。
        assert_eq!(sink.removals.len(), 3, "旧路径必须逐条登记删除: {:?}", sink.removals);
        assert_eq!(sink.upserts.len(), 3, "新路径必须逐条登记写入");
        assert!(sink.removals.iter().all(|p| is_same_or_child("C:/old", p)));
        assert!(sink.upserts.iter().all(|e| is_same_or_child("C:/new", &e.path)));
    }

    /// 回归：FILETIME 兜底 mtime 少了 1601→1970 的偏移（369 年），会被算成未来时间。
    #[test]
    fn filetime_fallback_mtime_uses_1601_to_1970_offset() {
        // 1970-01-01T00:00:00Z 的 FILETIME
        assert_eq!(filetime_to_unix_secs(116_444_736_000_000_000), 0);
        // 2024-01-01T00:00:00Z = 1704067200；FILETIME = (1704067200 + 11644473600) * 1e7
        assert_eq!(filetime_to_unix_secs(133_485_408_000_000_000), 1_704_067_200);
    }

    /// 回归：被跳过的 USN 记录必须可见。
    ///
    /// 旧实现把"路径解析失败"的变更也算进 applied，于是同步摘要显示"应用 N 条"，
    /// 而实际有变更永久丢失且没有任何痕迹。
    #[test]
    fn skipped_usn_records_are_not_reported_as_up_to_date() {
        let skipped = UsnSyncReport {
            skipped: 2,
            ..Default::default()
        };
        let text = skipped.summary();
        assert!(
            !text.contains("已是最新"),
            "有跳过记录时不能说索引已是最新: {text}"
        );
        assert!(text.contains("跳过 2 条"), "摘要必须包含跳过条数: {text}");
        assert!(
            UsnSyncReport::default().summary().contains("已是最新"),
            "什么都没发生时才允许报已是最新"
        );
    }


    /// `dir:` 查询的成本拆解：现有"全量窗口扫描" vs "逐条 8B 二元组位图预过滤"。
    ///
    /// 背景：`dir:S` = 整条路径大小写不敏感包含，必须遍历全部条目。本基准量化在
    /// `IndexEntry` 里再存 8B/条的**字节二元组位图**（ASCII 折叠）能否把扫描压下来：
    /// 位图命中只说明"可能有"，未命中的路径连 `path` 字符串都不必读 —— 而正是
    /// 每次读 `path`（350MB 分散堆内存）构成了全量扫描的主要成本。
    ///
    /// 运行：cargo test --release --lib -- --ignored --nocapture bench_dir_query_cost
    #[test]
    #[ignore = "benchmark: 依赖本机持久化索引"]
    fn bench_dir_query_cost() {
        use rayon::prelude::*;
        use std::time::Instant;

        let loaded = match crate::disk_cache::DiskCache::instance().load_global_index() {
            Ok(e) if !e.is_empty() => e,
            other => {
                eprintln!("[bench] 无法加载持久化索引: {:?}", other.map(|e| e.len()));
                return;
            }
        };
        eprintln!("[bench] 索引条目: {}", loaded.len());
        let idx = GlobalIndex::new();
        idx.upsert_batch_internal(loaded);

        // 1) 查询级（公共 API：parse + 并行扫描 + top-K + 结果缓存判定）。
        //    单查询结果缓存只保留最近一条，交替两个不同查询即可强制每次都真扫
        //    （否则第二次是缓存切片，测的是缓存不是扫描）。
        for round in 0..3 {
            for q in ["dir:windows", "dir:windowz"] {
                let t = Instant::now();
                let r = idx.search_with_filter(q, 500);
                eprintln!(
                    "[bench] round{round} 查询级 {:<14} 命中{:>6} {:?}",
                    q,
                    r.len(),
                    t.elapsed()
                );
            }
        }

        let entries = idx.entries.read();
        let n = entries.len();

        // 二元组位图：ASCII 折叠后的相邻**字节**对 → 掩码中的一位。
        // 哈希必须做足雪崩混合：直接 `key.wrapping_mul(C) >> 26` 只用到 key 的高字节
        // （ASCII 文本里 ≈30 个取值），实测位图只点亮 ~30 个位置、假阳性率被抬到 32%，
        // 收益从 ~7x 掉到 2.1x —— 位图的成本在**构建期**（并行、一次性），所以这里
        // 用完整 splitmix 收敛，热路径只剩几条位测试。
        #[inline]
        fn fold(b: u8) -> u8 {
            if b.is_ascii_uppercase() {
                b + 32
            } else {
                b
            }
        }
        #[inline]
        fn mix(key: u16) -> u32 {
            let mut h = (key as u32).wrapping_mul(0x9E37_79B1);
            h ^= h >> 15;
            h = h.wrapping_mul(0x85EB_CA6B);
            h ^= h >> 13;
            h
        }
        #[inline]
        fn bits_of<const W: u32>(bytes: &[u8]) -> u64 {
            let mut bits = 0u64;
            for w in bytes.windows(2) {
                let key = ((fold(w[0]) as u16) << 8) | fold(w[1]) as u16;
                bits |= 1u64 << (mix(key) & (W - 1));
            }
            bits
        }
        /// 变体：折叠后的**字节**集合（64 位，一位一个字节值）。
        /// 构建更便宜（每字节 3 条指令、不用配对），且 1 字符查询也能用。
        #[inline]
        fn char_bits(bytes: &[u8]) -> u64 {
            let mut bits = 0u64;
            for b in bytes {
                bits |= 1u64 << (fold(*b) & 63);
            }
            bits
        }
        // 非 ASCII 路径一律全 1（全候选）：Unicode 折叠能把一个非 ASCII 字符
        // 变成 ≥2 个 ASCII 字节（ﬀ→ff、İ→i̇、K(U+212A)→k），按字节判会**漏结果**，
        // 这部分路径必须排除在预过滤之外（本机占 5.3%）。
        let blooms64: Vec<u64> = entries
            .par_iter()
            .map(|e| {
                if e.path_ascii {
                    bits_of::<64>(e.path.as_bytes())
                } else {
                    u64::MAX
                }
            })
            .collect();
        let blooms32: Vec<u64> = entries
            .par_iter()
            .map(|e| {
                if e.path_ascii {
                    bits_of::<32>(e.path.as_bytes())
                } else {
                    u32::MAX as u64
                }
            })
            .collect();
        let charsets: Vec<u64> = entries
            .par_iter()
            .map(|e| {
                if e.path_ascii {
                    char_bits(e.path.as_bytes())
                } else {
                    u64::MAX
                }
            })
            .collect();
        // 构建成本：`IndexEntry::new` 里逐条算（串行，等于索引构建/载入路径上的新增开销）
        let t = Instant::now();
        let serial_masks: usize = entries
            .iter()
            .map(|e| {
                if e.path_ascii {
                    char_bits(e.path.as_bytes()) as usize
                } else {
                    0
                }
            })
            .fold(0usize, |a, b| a ^ b);
        let serial_cost = t.elapsed();
        let t = Instant::now();
        let gram_bits_cost = entries
            .par_iter()
            .map(|e| bits_of::<64>(e.path.as_bytes()) as usize)
            .sum::<usize>();
        let par_gram_cost = t.elapsed();
        eprintln!(
            "[bench] 掩码计算成本：字节集合(串行,等价于 new() 里逐条算) {serial_cost:?}（xor={serial_masks:x}）；二元组(并行8线程) {par_gram_cost:?}（sum={gram_bits_cost:x}）"
        );
        let avg_bits = |b: &[u64]| {
            b.iter().filter(|x| **x != u64::MAX).map(|x| x.count_ones() as f64).sum::<f64>()
                / b.len() as f64
        };
        eprintln!(
            "[bench] 位图饱和度：8B 二元组 {:.1}/64 位，4B 二元组 {:.1}/32 位，8B 字节集合 {:.1}/64 位；额外常驻 4B={:.1}MB / 8B={:.1}MB",
            avg_bits(&blooms64),
            avg_bits(&blooms32),
            avg_bits(&charsets),
            (n * 4) as f64 / 1048576.0,
            (n * 8) as f64 / 1048576.0
        );

        // 段倒排索引方案的真实规模：不同（折叠后）段名数量 + 总 postings 数
        {
            use std::collections::HashSet;
            let t = Instant::now();
            let mut distinct: HashSet<u64> = HashSet::new();
            let mut postings = 0usize;
            for e in entries.iter() {
                let mut start = 0usize;
                let b = e.path.as_bytes();
                for i in 0..=b.len() {
                    if i == b.len() || b[i] == b'/' {
                        if i > start {
                            let seg = &b[start..i];
                            let mut h = 0u64;
                            for c in seg {
                                h = h.wrapping_mul(0x100_0000_01b3) ^ fold(*c) as u64;
                            }
                            distinct.insert(h);
                            postings += 1;
                        }
                        start = i + 1;
                    }
                }
            }
            eprintln!(
                "[bench] 段倒排规模：不同段名 {:.2}M，总 postings {:.2}M → 仅 postings 数组(u32) {:.0}MB + 段名字典(HashMap+字符串) 另计；构建 {:?}",
                distinct.len() as f64 / 1e6,
                postings as f64 / 1e6,
                postings as f64 * 4.0 / 1048576.0,
                t.elapsed()
            );
        }

        fn best(mut f: impl FnMut() -> usize) -> (usize, std::time::Duration) {
            let mut best = (0usize, std::time::Duration::MAX);
            for _ in 0..3 {
                let t = Instant::now();
                let c = f();
                let d = t.elapsed();
                if d < best.1 {
                    best = (c, d);
                }
            }
            best
        }

        for needle in ["windows", "projects", "appdata/local/temp", "n"] {
            let need32 = bits_of::<32>(needle.as_bytes());
            let need64 = bits_of::<64>(needle.as_bytes());
            let need_ch = char_bits(needle.as_bytes());
            let usable = needle.is_ascii() && needle.len() >= 2;
            let cand32 = blooms32.iter().filter(|b| **b & need32 == need32).count();
            let cand64 = blooms64.iter().filter(|b| **b & need64 == need64).count();
            let cand_ch = charsets.iter().filter(|b| **b & need_ch == need_ch).count();

            let hit = |e: &IndexEntry| {
                contains_ignore_case_known_ascii(&e.path, needle, e.path_ascii)
            };
            let floor = best(|| entries.iter().filter(|e| hit(e)).count());
            let pre32 = best(|| {
                entries
                    .iter()
                    .zip(blooms32.iter())
                    .filter(|(e, b)| (**b & need32) == need32 && hit(e))
                    .count()
            });
            let pre64 = best(|| {
                entries
                    .iter()
                    .zip(blooms64.iter())
                    .filter(|(e, b)| (**b & need64) == need64 && hit(e))
                    .count()
            });
            let pre_ch = best(|| {
                entries
                    .iter()
                    .zip(charsets.iter())
                    .filter(|(e, b)| (**b & need_ch) == need_ch && hit(e))
                    .count()
            });
            let par_floor = best(|| entries.par_iter().filter(|e| hit(e)).count());
            let par32 = best(|| {
                entries
                    .par_iter()
                    .zip(blooms32.par_iter())
                    .filter(|(e, b)| (**b & need32) == need32 && hit(e))
                    .count()
            });
            let par64 = best(|| {
                entries
                    .par_iter()
                    .zip(blooms64.par_iter())
                    .filter(|(e, b)| (**b & need64) == need64 && hit(e))
                    .count()
            });
            let par_ch = best(|| {
                entries
                    .par_iter()
                    .zip(charsets.par_iter())
                    .filter(|(e, b)| (**b & need_ch) == need_ch && hit(e))
                    .count()
            });
            for (label, got) in [
                ("4B", pre32.0),
                ("4B/par", par32.0),
                ("8B二元组", pre64.0),
                ("8B字节集", pre_ch.0),
                ("par", par_ch.0),
            ] {
                assert_eq!(floor.0, got, "预过滤改变了命中数（漏/多结果）: {needle} {label}");
            }
            eprintln!(
                "[bench] dir:{:<19} 二元组可用={:<5} 命中率{:>5.2}% | 候选率 4B {:>5.2}% / 8B二元组 {:>5.2}% / 8B字节集 {:>5.2}% | 串行 全扫 {:?} → 8B二元组 {:?} ({:.1}x) / 8B字节集 {:?} ({:.1}x) | 并行 全扫 {:?} → 8B二元组 {:?} ({:.1}x) / 8B字节集 {:?} ({:.1}x)",
                needle,
                usable,
                100.0 * floor.0 as f64 / n as f64,
                100.0 * cand32 as f64 / n as f64,
                100.0 * cand64 as f64 / n as f64,
                100.0 * cand_ch as f64 / n as f64,
                floor.1,
                pre64.1,
                floor.1.as_secs_f64() / pre64.1.as_secs_f64().max(1e-9),
                pre_ch.1,
                floor.1.as_secs_f64() / pre_ch.1.as_secs_f64().max(1e-9),
                par_floor.1,
                par64.1,
                par_floor.1.as_secs_f64() / par64.1.as_secs_f64().max(1e-9),
                par_ch.1,
                par_floor.1.as_secs_f64() / par_ch.1.as_secs_f64().max(1e-9),
            );
        }
    }
}
