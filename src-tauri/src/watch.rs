// 目录实时监听（dir-changes 事件）
//
// 为什么不复用 scan::try_usn_incremental_update：那条链路每次校验都会重写
// blob 缓存并整块落盘（还要做目录聚合/排序），按秒级频率跑会把磁盘和 CPU 打满；
// 监听只需要"知道有变化、大概是什么变化"，因此这里走一条**只读**的轻量链路：
//
// - 管理员 + NTFS：启动时打开一次 MftScanner 与 USN Journal，记住起始 next_usn，
//   每轮读 USN 增量，只对关心的 reason 位解析路径（FRN → 路径要随机读 MFT，
//   是整条链路里最贵的一步），按被监听子树过滤后分类计数；
// - 非管理员（或卷/MFT 不可用）：退化为对被监听目录做"mtime + 子项数"轮询，
//   只能报"可能有变更"（payload 里 fallback=true），由前端提示用户。
//
// 硬约束：**不推进全局 USN 检查点文件**。扫描侧用"该目录已校验到哪个 USN"
// 判断下次能否走增量；监听若把检查点往前推，扫描侧就会以为目录还是最新的，
// 从而永久跳过监听期间发生的变更。这里只在 watcher 内部维护自己的 next_usn。

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tauri::{AppHandle, Emitter};

use crate::fs::{
    check_mft_available, extract_drive_letter, get_checkpoint, is_admin, read_incremental_changes,
    MftScanner, UsnChangeRecord, UsnCheckpoint, UsnJournal, USN_REASON_BASIC_INFO_CHANGE,
    USN_REASON_DATA_EXTEND, USN_REASON_DATA_OVERWRITE, USN_REASON_DATA_TRUNCATION,
    USN_REASON_FILE_CREATE, USN_REASON_FILE_DELETE, USN_REASON_RENAME_NEW_NAME,
    USN_REASON_RENAME_OLD_NAME,
};

// ─── 常量 ──────────────────────────────────────────────────

/// 事件名（前端契约，不能改）
pub const DIR_CHANGES_EVENT: &str = "dir-changes";

/// 默认监听间隔（秒）
const DEFAULT_INTERVAL_SECS: u64 = 5;

/// 最小监听间隔：每轮至少一次 USN 查询或一次目录遍历，再小只是空转
const MIN_INTERVAL_SECS: u64 = 2;

/// 覆盖默认间隔的环境变量（与 main.rs 的 FLASHDIR_USN_SYNC_SECS 同一套习惯）
const INTERVAL_ENV: &str = "FLASHDIR_WATCH_SECS";

/// 单轮最多逐条解析的变更数。
///
/// 每条变更要随机读一次 MFT（跨目录时约 5-8ms），5000 条已经能让一轮跑到数秒；
/// 监听线程只有一条，卡住就再也追不上 Journal 的写入速度。超过上限时放弃精确分类，
/// 只报"有变更"。
pub const MAX_CHANGES_PER_ROUND: usize = 5000;

/// 单轮内缓存的"父目录 FRN → 路径"上限（一次增量里同一目录往往有多条记录，
/// 每条都沿父链走一遍会慢一个数量级；上限防止异常增量把内存撑大）
const MAX_PARENT_CACHE: usize = 4096;

/// 需要解析路径并推送的 reason 位；其余位（如 CLOSE）直接跳过，不浪费随机读
const RELEVANT_REASON_MASK: u32 = USN_REASON_FILE_CREATE
    | USN_REASON_FILE_DELETE
    | USN_REASON_DATA_OVERWRITE
    | USN_REASON_DATA_EXTEND
    | USN_REASON_DATA_TRUNCATION
    | USN_REASON_BASIC_INFO_CHANGE
    | USN_REASON_RENAME_NEW_NAME
    | USN_REASON_RENAME_OLD_NAME;

/// 归类为"修改"的 reason 位。
///
/// 改名不在这里：rename 的 OLD/NEW 两条记录要先配对成 moved，单独一条既说不出
/// "从哪来"也说不出"到哪去"，混进 modified 会让前端把一次改名当成两次修改。
const MODIFIED_REASON_MASK: u32 = USN_REASON_DATA_OVERWRITE
    | USN_REASON_DATA_EXTEND
    | USN_REASON_DATA_TRUNCATION
    | USN_REASON_BASIC_INFO_CHANGE;

/// 变更流水（有界环形缓冲）的最大条数。
///
/// 为什么是 500：单个事件最多推 MAX_CHANGES_PER_EVENT=200 条，500 条 ≈ 2.5 个
/// 事件的量，足以在"上一批还没推完"时接住新变更；每条约 200 字节，整条流水常驻
/// 内存不到 100KB，长时间监听也不会随写入次数增长。
pub const MAX_CHANGE_LOG_RECORDS: usize = 500;

/// 单个 dir-changes 事件最多携带的 changes 条数。
///
/// 大目录里一轮增量可能是几千条，一次 IPC 全塞给前端会卡住主线程；超出的部分
/// 留在流水里下一轮继续推 —— 是分批，不是截断（信息不会丢）。
pub const MAX_CHANGES_PER_EVENT: usize = 200;

/// 跨轮 rename 配对的暂存上限（见 PendingRenames）：异常情况下宁可漏一次配对，
/// 也不让这张表无限增长。
const MAX_PENDING_RENAMES: usize = 256;

// ─── 单条变更的分类（纯函数） ──────────────────────────────

/// 单条 USN 记录的归类（kind 字段按 camelCase 之外的惯例全小写推给前端）
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeKind {
    /// 新建
    Added,
    /// 删除
    Removed,
    /// 内容 / 属性变化
    Modified,
    /// 改名 / 移动（from=旧路径，path=新路径）
    Moved,
    /// 与目录内容无关（例如只有 CLOSE 位）；永远不会进 payload
    Ignored,
}

impl ChangeKind {
    /// 同一路径多条记录合并时的保留优先级：added > moved > removed > modified。
    ///
    /// 为什么必须定一个全序：同一轮里一个文件常命中多条 USN 记录
    /// （CREATE + DATA_EXTEND + CLOSE），逐条推送会把"新增 1 个文件"变成 3 条；
    /// 有了全序才能稳定地只留一条，且留下的是最能说明这件事的那条。
    fn merge_priority(self) -> u8 {
        match self {
            ChangeKind::Added => 3,
            ChangeKind::Moved => 2,
            ChangeKind::Removed => 1,
            ChangeKind::Modified | ChangeKind::Ignored => 0,
        }
    }
}

/// 该 reason 是否值得解析路径（其余位解析了也不会推送）
pub fn reason_is_relevant(reason: u32) -> bool {
    reason & RELEVANT_REASON_MASK != 0
}

/// 归类单条 USN 记录（不看 OLD/NEW 配对，配对在 collect_round_changes 里做）。
///
/// 优先级：改名 > 删除 > 新建 > 修改。
/// - 改名最高：RENAME_OLD/NEW 单条只能表达"改名意图"，真正的新旧路径要等两条
///   记录配对后才说得出来，所以先归到 Moved 而不是 Modified；
/// - 删除次之：CREATE|DELETE（同一条记录里建了又删）如果按新建算，会把已经
///   不存在的文件报成"新增"，前端据此刷新会看到更少的项，属于误导；
/// - 单独出现 RENAME_OLD_NAME 记录时也返回 Moved：它表示的是一次移动的前半段，
///   由配对逻辑决定最终是否成一条 moved（配不上则按 removed 收尾）。
pub fn classify_reason(reason: u32) -> ChangeKind {
    if reason & (USN_REASON_RENAME_OLD_NAME | USN_REASON_RENAME_NEW_NAME) != 0 {
        ChangeKind::Moved
    } else if reason & USN_REASON_FILE_DELETE != 0 {
        ChangeKind::Removed
    } else if reason & USN_REASON_FILE_CREATE != 0 {
        ChangeKind::Added
    } else if reason & MODIFIED_REASON_MASK != 0 {
        ChangeKind::Modified
    } else {
        ChangeKind::Ignored
    }
}

/// 一轮变更的计数（口径是 USN 记录条数，不是去重后的文件数：同一文件被多次写入
/// 会产生多条记录，这对"有变化"的提示来说更准确）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChangeCounts {
    pub added: u64,
    pub removed: u64,
    pub modified: u64,
}

impl ChangeCounts {
    pub fn is_empty(&self) -> bool {
        self.added == 0 && self.removed == 0 && self.modified == 0
    }

    fn record(&mut self, kind: ChangeKind) {
        match kind {
            ChangeKind::Added => self.added += 1,
            ChangeKind::Removed => self.removed += 1,
            // 改名对索引来说同样是"已有条目变了"，计入 modified；到底是从哪改到哪
            // 由 changes 里的 kind=moved + from 说清楚
            ChangeKind::Modified | ChangeKind::Moved => self.modified += 1,
            ChangeKind::Ignored => {}
        }
    }
}

// ─── 路径归属判断（纯函数） ────────────────────────────────

/// 被监听根与被检查路径的关系
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathScope {
    /// 就是被监听的根自身
    Root,
    /// 落在被监听子树内
    Descendant,
    /// 不在子树内
    Outside,
}

/// 规范化路径：统一正斜杠、去掉 canonicalize 产生的 verbatim 前缀（//?/）、
/// 去掉尾部斜杠。
///
/// 事件 payload 里的 path 仍用调用方传入的原始路径（前端按它匹配自己发起的监听），
/// 这里只用于比较。盘符根（C:/ 或 C:）会被规范化成 C:，前缀判断时再补分隔符。
pub fn normalize_watch_path(path: &str) -> String {
    let normalized = path.trim().replace('\\', "/");
    let stripped = normalized.strip_prefix("//?/").unwrap_or(&normalized);
    let trimmed = stripped.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 大小写不敏感前缀比较（Windows 路径大小写不敏感）。
///
/// 与 scan.rs 里的同名函数语义一致，但这里独立实现：监听侧不该为了复用一行比较
/// 去改动扫描模块（两边各自演进时互不牵连）。
fn starts_with_ignore_case(path: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    if path
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    {
        return true;
    }
    if path.is_ascii() && prefix.is_ascii() {
        return false;
    }
    path.to_lowercase().starts_with(&prefix.to_lowercase())
}

/// 判断某条路径是否落在被监听子树内。输入需先经 normalize_watch_path 规范化。
///
/// 必须带分隔符边界：监听 D:/work/app 时，兄弟目录 D:/work/app-old 是一个
/// 纯字符串前缀匹配会命中的"前缀相似路径"，但它显然不属于被监听子树。
pub fn path_scope(root_norm: &str, candidate_norm: &str) -> PathScope {
    // 同长度 + 大小写不敏感前缀 = 相等：复用同一个比较函数，非 ASCII 路径
    // （中文用户名等）也能走小写回退，而不是只认 ASCII 大小写
    if candidate_norm.len() == root_norm.len()
        && starts_with_ignore_case(candidate_norm, root_norm)
    {
        return PathScope::Root;
    }
    let mut prefix = String::with_capacity(root_norm.len() + 1);
    prefix.push_str(root_norm);
    if !prefix.ends_with('/') {
        prefix.push('/');
    }
    if starts_with_ignore_case(candidate_norm, &prefix) {
        PathScope::Descendant
    } else {
        PathScope::Outside
    }
}

// ─── 变更流水（单条记录 / 跨轮配对 / 环形缓冲） ────────────

/// 一条可推送的变更流水记录（payload.changes 的元素）。
///
/// path/from 一律是**绝对路径**（正斜杠），前端可以直接展示和下钻，
/// 不必再拼一次监听根。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ChangeRecord {
    /// 变更后的路径
    pub path: String,
    pub kind: ChangeKind,
    /// 仅 kind=moved 有值：改名 / 移动前的旧路径
    pub from: Option<String>,
    /// Unix 秒（与 payload.at 同口径）
    pub at: i64,
}

/// 跨轮 rename 配对的暂存。
///
/// 为什么需要：一次改名在 Journal 里是 OLD、NEW 两条记录，而单轮读取有上限
/// （MAX_CHANGES_PER_ROUND），极端情况下两条会被切到相邻两轮；只在本轮内配对
/// 会让这次改名既不报 moved 也不留痕迹。这里暂存一轮，等 NEW 到了再配。
///
/// 到期仍未配上的（跨卷移动时新卷上的记录不会出现在本卷 Journal 里、或配对记录
/// 的路径解析失败）按"原路径消失"报 removed —— 文件确实已经不在旧路径上了。
#[derive(Debug, Default)]
pub struct PendingRenames {
    /// file_ref → (旧绝对路径, 记下的轮次)
    olds: HashMap<u64, (String, u64)>,
    round: u64,
}

impl PendingRenames {
    fn begin_round(&mut self) -> u64 {
        self.round += 1;
        self.round
    }

    /// 取出上一轮记下、本轮仍未配上的旧路径（本轮刚记下的不算过期）
    fn take_expired(&mut self) -> Vec<String> {
        let current = self.round;
        let mut expired = Vec::new();
        self.olds.retain(|_, (path, round)| {
            if *round >= current {
                true
            } else {
                expired.push(std::mem::take(path));
                false
            }
        });
        expired
    }
}

/// 单轮 USN 增量的处理结果（已配对、已去重）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoundChanges {
    /// 可推送的变更记录，按本轮首次出现的顺序
    pub records: Vec<ChangeRecord>,
    /// 与 records 一一对应的计数（moved 计入 modified）
    pub counts: ChangeCounts,
    /// 本轮记录数超过上限：不再逐条解析，只报"有变更"（降级）
    pub degraded: bool,
    /// 本轮真正命中了关心 reason 位的记录数（用于日志/诊断）
    pub examined: usize,
}

/// 把一轮 USN 记录整理成"可推送的变更流水"。
///
/// resolve 负责把一条记录映射成**绝对路径**（生产实现见 resolve_record_path，
/// 单测里用假映射）。抽成纯函数有三个目的：
/// 1. 分类 / 配对 / 去重 / 上限逻辑不依赖真实卷，可以单测；
/// 2. 生产实现只需要关心"怎么把 FRN 变成路径"这一件事；
/// 3. 顺序与边界（移出监听根、OLD/NEW 跨轮）都能用假映射固定下来。
pub fn collect_round_changes<F>(
    records: &[UsnChangeRecord],
    root_norm: &str,
    pending: &mut PendingRenames,
    mut resolve: F,
) -> RoundChanges
where
    F: FnMut(&UsnChangeRecord) -> Option<String>,
{
    let mut result = RoundChanges::default();
    if records.len() > MAX_CHANGES_PER_ROUND {
        // 超过上限时放弃精确分类：逐条解析会把这一轮拖到秒级，而监听线程只有一条，
        // 卡住之后就再也追不上 Journal。这里只保留"有变更"这一个信息。
        result.degraded = true;
        result.examined = records.len();
        return result;
    }

    let round = pending.begin_round();
    let at = chrono::Utc::now().timestamp();

    /// 本轮的原始命中：先都解析出来，配对之后再决定范围
    enum Hit {
        Plain(String, ChangeKind),
        RenameOld(u64, String),
        RenameNew(u64, String),
    }

    // 不能边解析边按子树过滤：rename 的两条记录可能一条在根内、一条在根外
    // （移入 / 移出），提前滤掉任何一条都配不成 moved
    let mut hits: Vec<Hit> = Vec::new();
    for record in records {
        // 先按 reason 位粗筛：不关心的记录（例如只有 CLOSE 位）不必花一次随机读
        if !reason_is_relevant(record.reason) {
            continue;
        }
        result.examined += 1;
        let Some(raw) = resolve(record) else {
            continue;
        };
        let path = normalize_watch_path(&raw);
        let is_rename =
            record.reason & (USN_REASON_RENAME_OLD_NAME | USN_REASON_RENAME_NEW_NAME) != 0;
        if is_rename {
            // 一条记录同时带 OLD|NEW 两位时两条都留：下面会按 file_ref 配对，
            // 同名的情况（只剩最新名字）最终会退化成 from=None 的 moved
            if record.reason & USN_REASON_RENAME_OLD_NAME != 0 {
                hits.push(Hit::RenameOld(record.file_ref, path.clone()));
            }
            if record.reason & USN_REASON_RENAME_NEW_NAME != 0 {
                hits.push(Hit::RenameNew(record.file_ref, path));
            }
        } else if path_scope(root_norm, &path) != PathScope::Outside {
            let kind = classify_reason(record.reason);
            if kind != ChangeKind::Ignored {
                hits.push(Hit::Plain(path, kind));
            }
        }
    }

    // rename 的两条记录共用 file_ref：先建索引，配对就不依赖两条记录的先后顺序
    let mut old_by_ref: HashMap<u64, String> = HashMap::new();
    let mut new_by_ref: HashMap<u64, String> = HashMap::new();
    for hit in &hits {
        match hit {
            Hit::RenameOld(file_ref, path) => {
                old_by_ref
                    .entry(*file_ref)
                    .or_insert_with(|| path.clone());
            }
            Hit::RenameNew(file_ref, path) => {
                new_by_ref
                    .entry(*file_ref)
                    .or_insert_with(|| path.clone());
            }
            Hit::Plain(..) => {}
        }
    }

    let mut merged = MergedRecords::default();
    for hit in hits {
        match hit {
            Hit::Plain(path, kind) => merged.insert(ChangeRecord {
                path,
                kind,
                from: None,
                at,
            }),
            // 有对应 NEW 的旧名由 NEW 统一产出，这里不重复报
            Hit::RenameOld(file_ref, path) => {
                if !new_by_ref.contains_key(&file_ref) {
                    pending.olds.insert(file_ref, (path, round));
                }
            }
            Hit::RenameNew(file_ref, path) => {
                let from = old_by_ref
                    .get(&file_ref)
                    .cloned()
                    .or_else(|| pending.olds.remove(&file_ref).map(|(old, _)| old))
                    // 新旧同名：一条记录同时带 OLD|NEW 位时只能看到最新名字，
                    // 说得出"改名了"但说不出从哪来，宁可给 null 也不要给假路径
                    .filter(|old| *old != path);
                // 移出监听根时 path 在根外、from 在根内，仍算一次 moved；
                // 只有两头都在根外（卷上别处的改名）才丢弃
                let inside = path_scope(root_norm, &path) != PathScope::Outside
                    || from
                        .as_deref()
                        .is_some_and(|old| path_scope(root_norm, old) != PathScope::Outside);
                if inside {
                    merged.insert(ChangeRecord {
                        path,
                        kind: ChangeKind::Moved,
                        from,
                        at,
                    });
                }
            }
        }
    }

    // 暂存表只用于兜底，异常时直接清空：漏掉一次跨轮配对远好于内存无界增长
    if pending.olds.len() > MAX_PENDING_RENAMES {
        pending.olds.clear();
    }

    // 到期仍未配上的旧名：旧路径已经不存在、也没见到新路径（跨卷移动 / 配对记录
    // 解析失败）。报一条 removed，比让这次变化彻底沉默更接近事实。
    for old in pending.take_expired() {
        if path_scope(root_norm, &old) != PathScope::Outside {
            merged.insert(ChangeRecord {
                path: old,
                kind: ChangeKind::Removed,
                from: None,
                at,
            });
        }
    }

    result.records = merged.into_records();
    for record in &result.records {
        result.counts.record(record.kind);
    }
    result
}

/// 同路径记录合并：保留优先级最高的一条，输出顺序按首次出现。
///
/// 键用小写：Windows 路径大小写不敏感，同一次变更可能被报成两种写法；
/// 但输出仍用**首次出现的原始写法**，前端拿到的路径不至于忽大忽小。
#[derive(Debug, Default)]
struct MergedRecords {
    index: HashMap<String, usize>,
    order: Vec<ChangeRecord>,
}

impl MergedRecords {
    fn insert(&mut self, record: ChangeRecord) {
        let key = record.path.to_lowercase();
        if let Some(&slot) = self.index.get(&key) {
            let existing = &mut self.order[slot];
            if record.kind.merge_priority() > existing.kind.merge_priority() {
                existing.kind = record.kind;
                existing.from = record.from;
            }
            return;
        }
        self.index.insert(key, self.order.len());
        self.order.push(record);
    }

    fn into_records(self) -> Vec<ChangeRecord> {
        self.order
    }
}

// ─── 环形缓冲 + 推送游标 ──────────────────────────────────

/// 变更流水：有界环形缓冲 + "已推送到哪儿"的游标。
///
/// 为什么要游标而不是每次清空：一轮 500 条、事件只带 200 条时，清空会把其余
/// 300 条丢掉；保留 + 游标既能下一轮继续推，又不会重复推同一批。
///
/// 不变量：records 恰好是绝对序号区间 [cursor, pushed) 这一段连续记录。
/// push 只从头部淘汰、take_batch 只从头部取走，所以这个区间不会被"掏空"。
#[derive(Debug, Default)]
pub struct ChangeLog {
    records: VecDeque<ChangeRecord>,
    /// 累计写入条数（同时是下一条记录的绝对序号）
    pushed: u64,
    /// 已推送到的绝对序号（不含）
    cursor: u64,
}

impl ChangeLog {
    /// 追加一条记录；超过上限时从头部淘汰最老的
    pub fn push(&mut self, record: ChangeRecord) {
        if self.records.len() == MAX_CHANGE_LOG_RECORDS {
            self.records.pop_front();
        }
        self.records.push_back(record);
        self.pushed += 1;
        // 头部被淘汰后游标必须跟着前移：被淘汰的是最老、可能还没推的记录，
        // 不前移的话待推条数会永远大于缓冲实际存量（前端收到的"剩余"是假的）
        self.cursor = self.cursor.max(self.pushed - self.records.len() as u64);
    }

    /// 还没推送的条数
    pub fn pending(&self) -> usize {
        (self.pushed - self.cursor) as usize
    }

    /// 取下一批待推送记录（最多 MAX_CHANGES_PER_EVENT 条）并推进游标。
    ///
    /// 取走的记录同时从缓冲里移除，缓冲不会因为"推过但没淘汰"而占满。
    pub fn take_batch(&mut self) -> Vec<ChangeRecord> {
        // 兜底：游标之前的记录一律先丢掉（正常情况下这两者相等）
        let stale = (self.cursor - (self.pushed - self.records.len() as u64)) as usize;
        if stale > 0 {
            self.records.drain(..stale);
        }
        let take = self.records.len().min(MAX_CHANGES_PER_EVENT);
        if take == 0 {
            return Vec::new();
        }
        let batch: Vec<ChangeRecord> = self.records.drain(..take).collect();
        self.cursor += batch.len() as u64;
        batch
    }
}

// ─── 回退路径的目录指纹（纯函数） ──────────────────────────

/// 被监听目录的"变化指纹"：目录自身 mtime + 子项数 + 子项 mtime/大小之和。
///
/// 回退模式拿不到 USN，只能靠它判断"可能变了"：子项被增删会改目录自身 mtime，
/// 子项被改写会改它自己的 mtime/大小（更深层的新建文件也会抬升其父目录的 mtime）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PollFingerprint {
    pub root_mtime: i64,
    pub entries: u64,
    pub mtime_sum: i64,
    pub size_sum: u64,
}

/// 由目录 mtime 与子项的 (mtime, size) 折叠出指纹。抽成纯函数便于单测：
/// 真实目录在测试里既不稳定也不免权限问题。
pub fn fold_poll_fingerprint<I>(root_mtime: i64, items: I) -> PollFingerprint
where
    I: IntoIterator<Item = (i64, u64)>,
{
    let mut fingerprint = PollFingerprint {
        root_mtime,
        ..PollFingerprint::default()
    };
    for (mtime, size) in items {
        fingerprint.entries += 1;
        // 和值只用于比较，溢出没有意义：wrapping 比 panic / 饱和更合适
        fingerprint.mtime_sum = fingerprint.mtime_sum.wrapping_add(mtime);
        fingerprint.size_sum = fingerprint.size_sum.wrapping_add(size);
    }
    fingerprint
}

// ─── 事件 payload ─────────────────────────────────────────

/// dir-changes 的 payload —— 字段名与类型是前端契约。
///
/// 原有 6 个字段（path/added/removed/modified/at/fallback）一个都不能删、不能改名：
/// 前端已经在 accumulate 它们。changes 是本轮新增的明细 —— 上一轮只有计数，
/// 说不出"到底是哪些文件变了"。changes 缺失时前端应退回只看计数。
#[derive(Debug, Clone, serde::Serialize)]
struct DirChangesPayload {
    path: String,
    added: u64,
    removed: u64,
    modified: u64,
    at: i64,
    fallback: bool,
    changes: Vec<ChangeRecord>,
}

impl DirChangesPayload {
    fn new(
        path: &str,
        counts: ChangeCounts,
        fallback: bool,
        changes: Vec<ChangeRecord>,
    ) -> Self {
        Self {
            path: path.to_string(),
            added: counts.added,
            removed: counts.removed,
            modified: counts.modified,
            // Unix 秒：前端只用来展示"最近一次变化时间"
            at: chrono::Utc::now().timestamp(),
            // 回退模式（非管理员）根本拿不到路径，传进来的记录一定是错的：
            // 这里直接丢掉，保证"fallback=true ⇒ changes 为空"这条契约不被破坏
            changes: if fallback { Vec::new() } else { changes },
            fallback,
        }
    }
}

fn emit_changes(
    app: &AppHandle,
    path: &str,
    counts: ChangeCounts,
    fallback: bool,
    changes: Vec<ChangeRecord>,
) {
    let payload = DirChangesPayload::new(path, counts, fallback, changes);
    if let Err(e) = app.emit(DIR_CHANGES_EVENT, payload) {
        crate::diag::log_line(&format!("[watch] dir-changes 推送失败: {e}"));
    }
}

/// 把流水里没推完的记录补推一批（上一轮超过单次上限时剩下的）。
///
/// 计数固定报 0：那批记录已经在上一轮的 added/removed/modified 里算过了，
/// 这里再算一次会让前端角标翻倍；changes 是明细，追加不会重复计数。
fn flush_change_log(app: &AppHandle, display_root: &str, log: &mut ChangeLog) {
    if log.pending() == 0 {
        return;
    }
    let batch = log.take_batch();
    emit_changes(app, display_root, ChangeCounts::default(), false, batch);
}

// ─── 间隔解析 ─────────────────────────────────────────────

/// 实际生效的间隔（秒）：显式参数 > 环境变量 > 默认值，且不小于下限。
///
/// 抽成纯函数是为了能单测优先级与钳制（直接读环境变量的函数在测试里既慢又脏）。
pub fn effective_interval_secs(param: Option<u64>, env_value: Option<&str>) -> u64 {
    param
        .or_else(|| env_value.and_then(|v| v.trim().parse::<u64>().ok()))
        .unwrap_or(DEFAULT_INTERVAL_SECS)
        .max(MIN_INTERVAL_SECS)
}

fn resolve_interval(param: Option<u64>) -> Duration {
    let env_value = std::env::var(INTERVAL_ENV).ok();
    Duration::from_secs(effective_interval_secs(param, env_value.as_deref()))
}

// ─── MFT / USN 模式 ───────────────────────────────────────

/// MFT 模式的状态：启动时打开一次，之后每轮只读增量。
struct MftWatch {
    drive: char,
    scanner: MftScanner,
    /// 常驻的 Journal 句柄：只用来查可读窗口（每轮的增量读取由
    /// read_incremental_changes 自己开卷，它还要顺带校验 Journal ID / 卷序列号）
    journal: UsnJournal,
    /// 只用于校验 Journal 未被重建、盘符未指向别的卷；**绝不写盘**
    checkpoint: UsnCheckpoint,
    /// watcher 自己的读取游标（全局检查点文件与本游标无关）
    next_usn: i64,
}

impl MftWatch {
    fn open(root: &str) -> Option<Self> {
        if !is_admin() {
            crate::diag::log_line("[watch] 非管理员运行 → 目录监听退化为 mtime 轮询");
            return None;
        }
        if !check_mft_available(root) {
            crate::diag::log_line(
                "[watch] 卷不可直读（非 NTFS / 被占用 / 权限不足）→ 退化为 mtime 轮询",
            );
            return None;
        }
        let Some(drive) = extract_drive_letter(root) else {
            crate::diag::log_line("[watch] 无法从路径解析盘符 → 退化为 mtime 轮询");
            return None;
        };
        let scanner = match MftScanner::open(drive) {
            Ok(scanner) => scanner,
            Err(e) => {
                crate::diag::log_line(&format!("[watch] 打开 MFT 失败: {e} → 退化为 mtime 轮询"));
                return None;
            }
        };
        let journal = match UsnJournal::open(drive) {
            Ok(journal) => journal,
            Err(e) => {
                crate::diag::log_line(&format!(
                    "[watch] 打开 USN Journal 失败: {e} → 退化为 mtime 轮询"
                ));
                return None;
            }
        };
        let Some(checkpoint) = get_checkpoint(drive) else {
            crate::diag::log_line("[watch] 获取 USN 检查点失败 → 退化为 mtime 轮询");
            return None;
        };
        // 起点取 Journal 当前末尾：start() 之前发生的变更已经由一次正常扫描覆盖，
        // 监听只对"从此刻起"的变化负责，从更早的位置读会把历史变更重复报一遍。
        let next_usn = match journal.window() {
            Ok((lowest, next)) if next >= lowest => next,
            Ok((lowest, next)) => {
                crate::diag::log_line(&format!(
                    "[watch] USN 窗口异常（lowest={lowest}, next={next}），改用检查点位置 {}",
                    checkpoint.next_usn
                ));
                checkpoint.next_usn
            }
            Err(e) => {
                crate::diag::log_line(&format!(
                    "[watch] 查询 USN 窗口失败: {e}，改用检查点位置"
                ));
                checkpoint.next_usn
            }
        };
        crate::diag::log_line(&format!(
            "[watch] MFT 模式启动：盘符 {drive}，起始 USN {next_usn}（journal {}）",
            checkpoint.journal_id
        ));
        Some(Self {
            drive,
            scanner,
            journal,
            checkpoint,
            next_usn,
        })
    }
}

/// 把 volume-relative 路径（Users/a/b.txt，由 MFT 解析得到）补成绝对路径。
fn volume_relative_to_abs(drive: char, rel: &str) -> String {
    if rel.is_empty() {
        format!("{drive}:")
    } else {
        format!("{drive}:/{rel}")
    }
}

/// 一条 USN 记录 → 绝对路径。
///
/// 优先用"父目录 FRN + 记录里的文件名"而不是记录自己的 FRN：**删除**记录对应的
/// MFT 记录已经释放，按 file_ref 解析必然失败；而父目录通常还在、名字就在记录里，
/// 这样删除也能定位到路径。父目录也解析不出来时（整棵子树被删）退回按 file_ref
/// 解析，仍然失败就放弃这条记录（无法归属，不猜）。
fn resolve_record_path(
    record: &UsnChangeRecord,
    drive: char,
    scanner: &MftScanner,
    parent_paths: &mut HashMap<u64, Option<String>>,
) -> Option<String> {
    if parent_paths.len() > MAX_PARENT_CACHE {
        parent_paths.clear();
    }
    if !parent_paths.contains_key(&record.parent_ref) {
        parent_paths.insert(
            record.parent_ref,
            scanner.resolve_frn_path(record.parent_ref).ok().flatten(),
        );
    }
    let parent = parent_paths
        .get(&record.parent_ref)
        .and_then(|path| path.as_deref());

    match parent {
        Some(parent) if !parent.is_empty() => {
            let rel = format!("{parent}/{}", record.name);
            Some(volume_relative_to_abs(drive, &rel))
        }
        Some(_) => Some(volume_relative_to_abs(drive, &record.name)),
        None => scanner
            .resolve_frn_path(record.file_ref)
            .ok()
            .flatten()
            .map(|rel| volume_relative_to_abs(drive, &rel)),
    }
}

/// 一轮 MFT 增量：读 USN → 解析路径 → 配对/去重 → 进流水 → 分批推送。
fn mft_round(
    app: &AppHandle,
    display_root: &str,
    root_norm: &str,
    mft: &mut MftWatch,
    log: &mut ChangeLog,
    pending: &mut PendingRenames,
) {
    // 每轮先校准游标：Journal 被回收/重建后旧位置不可读，继续用它会一直 Err。
    match mft.journal.window() {
        Ok((lowest, next)) => {
            if mft.next_usn < lowest || mft.next_usn > next {
                crate::diag::log_line(&format!(
                    "[watch] USN 游标 {} 越界（可读窗口 {lowest}..{next}），重置到 {next}",
                    mft.next_usn
                ));
                mft.next_usn = next;
            }
        }
        Err(e) => {
            crate::diag::log_line(&format!("[watch] 查询 USN Journal 失败: {e}"));
            return;
        }
    }

    // 多取 1 条用于识别"超过上限"：正好取满上限时无法区分是刚好还是更多
    let delta = match read_incremental_changes(
        mft.drive,
        &mft.checkpoint,
        mft.next_usn,
        MAX_CHANGES_PER_ROUND + 1,
    ) {
        Ok(delta) => delta,
        Err(e) => {
            // Journal 被重建 / 卷序列号变化 / 窗口失效：游标本轮不可信，重置到当前末尾。
            // 期间发生的变更已经取不到了，这里既不报"没有变更"也不虚报"有变更"，只留日志。
            crate::diag::log_line(&format!("[watch] USN 增量读取失败: {e}"));
            if let Ok((_, next)) = mft.journal.window() {
                mft.next_usn = next;
            }
            return;
        }
    };
    mft.next_usn = mft.next_usn.max(delta.next_usn);
    if delta.changes.is_empty() {
        // 本轮没有新变更，但上一轮可能还有超过单次上限没推完的记录：继续分批推
        flush_change_log(app, display_root, log);
        return;
    }

    let scanner = &mft.scanner;
    let drive = mft.drive;
    let mut parent_paths: HashMap<u64, Option<String>> = HashMap::new();
    let round = collect_round_changes(&delta.changes, root_norm, pending, |record| {
        resolve_record_path(record, drive, scanner, &mut parent_paths)
    });

    if round.degraded {
        crate::diag::log_line(&format!(
            "[watch] 单轮变更超过 {MAX_CHANGES_PER_ROUND} 条，只报有变更（不精确分类）"
        ));
        // 这一轮放弃了精确分类，拿不出可信的路径：changes 留空，
        // 流水里还没推完的记录留到下一轮，不和这个"降级事件"混在一起
        emit_changes(app, display_root, ChangeCounts::default(), true, Vec::new());
        return;
    }

    for record in round.records {
        log.push(record);
    }
    if round.counts.is_empty() && log.pending() == 0 {
        return;
    }
    // 本轮计数 + 一批明细：明细可能少于计数（超过 200 条的下一轮继续）
    let batch = log.take_batch();
    emit_changes(app, display_root, round.counts, false, batch);
}

// ─── 回退（非管理员）轮询模式 ──────────────────────────────

fn poll_fingerprint(root: &Path) -> Option<PollFingerprint> {
    let entries = crate::fs::read_dir_entries(root).ok()?;
    let root_mtime = std::fs::metadata(root)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    Some(fold_poll_fingerprint(
        root_mtime,
        entries.iter().map(|entry| (entry.mtime, entry.size)),
    ))
}

fn poll_round(app: &AppHandle, display_root: &str, last: &mut Option<PollFingerprint>) {
    // 目录暂时不可读（权限 / 被删 / 正在被独占）：跳过本轮，下一轮再试
    let Some(fingerprint) = poll_fingerprint(Path::new(display_root)) else {
        return;
    };
    let changed = (*last).is_some_and(|previous| previous != fingerprint);
    *last = Some(fingerprint);
    if changed {
        // 回退模式只知道"可能变了"，拿不到任何路径：计数保持 0、changes 空数组，
        // 由前端按 fallback 提示用户"可能有变更"
        emit_changes(app, display_root, ChangeCounts::default(), true, Vec::new());
    }
}

// ─── 监听线程 ─────────────────────────────────────────────

struct Watcher {
    app: AppHandle,
    /// 调用方传入的原始路径：payload 原样回传，前端据此匹配自己发起的监听
    display_root: String,
    /// 规范化后的被监听根，用于子树归属判断
    root_norm: String,
    /// Some = MFT 模式；None = mtime 轮询回退
    mft: Option<MftWatch>,
    /// 轮询模式的上一轮指纹（启动时先建立基线，变化才推事件）
    last_poll: Option<PollFingerprint>,
    /// 变更流水：说出"具体是哪些文件变了"；回退模式恒为空
    log: ChangeLog,
    /// 跨轮 rename 配对暂存（OLD/NEW 被读窗口切到相邻两轮时的兜底）
    pending_renames: PendingRenames,
}

impl Watcher {
    fn new(app: AppHandle, display_root: String, root_norm: String) -> Self {
        let mft = MftWatch::open(&display_root);
        // 基线在 start() 返回前建立：这样"启动后立刻发生的变更"不会被当成基线吞掉
        let last_poll = if mft.is_some() {
            None
        } else {
            poll_fingerprint(Path::new(&display_root))
        };
        Self {
            app,
            display_root,
            root_norm,
            mft,
            last_poll,
            log: ChangeLog::default(),
            pending_renames: PendingRenames::default(),
        }
    }

    fn round(&mut self) {
        if let Some(mft) = self.mft.as_mut() {
            mft_round(
                &self.app,
                &self.display_root,
                &self.root_norm,
                mft,
                &mut self.log,
                &mut self.pending_renames,
            );
            return;
        }
        poll_round(&self.app, &self.display_root, &mut self.last_poll);
    }
}

/// 等待一个间隔，返回 true 表示收到停止请求。
///
/// 用 park_timeout 而不是 sleep：stop() 可以 unpark 立刻唤醒等待中的线程，
/// 界面不必为一个 5s 的 sleep 干等（park 的唤醒令牌不会丢，先 unpark 后 park 也安全）。
fn wait_or_stop(stop: &AtomicBool, duration: Duration) -> bool {
    let started = Instant::now();
    loop {
        if stop.load(Ordering::SeqCst) {
            return true;
        }
        let remaining = duration.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return stop.load(Ordering::SeqCst);
        }
        std::thread::park_timeout(remaining);
    }
}

fn watch_loop(
    app: AppHandle,
    display_root: String,
    root_norm: String,
    interval: Duration,
    stop: Arc<AtomicBool>,
) {
    let mut watcher = Watcher::new(app, display_root, root_norm);
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        watcher.round();
        if wait_or_stop(&stop, interval) {
            break;
        }
    }
    crate::diag::log_line(&format!("[watch] 监听线程退出（{}）", watcher.display_root));
}

// ─── 生命周期管理 ─────────────────────────────────────────

struct ActiveWatch {
    stop: Arc<AtomicBool>,
    handle: std::thread::JoinHandle<()>,
    interval: Duration,
    root_norm: String,
}

static ACTIVE: Mutex<Option<ActiveWatch>> = Mutex::new(None);
/// 串行化 start/stop：并发 start 不能留下两个线程，stop 也不能和 start 交错
static CONTROL: Mutex<()> = Mutex::new(());

fn validate_root(root: &str) -> Result<(), String> {
    if root.is_empty() {
        return Err("监听路径不能为空".to_string());
    }
    let path = Path::new(root);
    // 相对路径的语义取决于进程当前目录，监听它没有意义（重启后可能指向别处）
    if !path.is_absolute() {
        return Err(format!("监听路径必须是绝对路径: {root}"));
    }
    // 分开报错：路径写错和"路径指向文件"是两类问题，提示要能区分
    if !path.exists() {
        return Err(format!("监听路径不存在: {root}"));
    }
    if !path.is_dir() {
        return Err(format!("监听路径不是目录: {root}"));
    }
    Ok(())
}

/// 停止并回收一个监听器：置位停止标志后最多等待一个间隔。
fn shutdown(active: ActiveWatch) {
    let ActiveWatch {
        stop,
        handle,
        interval,
        root_norm,
    } = active;
    stop.store(true, Ordering::SeqCst);
    // 唤醒可能正 park 在 wait_or_stop 里的线程，让"停止"立刻生效而不是等满一个间隔
    handle.thread().unpark();

    let deadline = Instant::now()
        .checked_add(interval + Duration::from_millis(250))
        .unwrap_or_else(Instant::now);
    while !handle.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    if handle.is_finished() {
        let _ = handle.join();
    } else {
        // 一轮 USN 解析还没结束：不再等（会把 IPC 线程钉住）。停止标志已置位，
        // 线程处理完当前轮就会自己退出。
        drop(handle);
    }
    crate::diag::log_line(&format!("[watch] 已停止监听 {root_norm}"));
}

/// 开始监听一个目录（同一时间只监听一个根目录；重复 start 会先停掉旧的）。
///
/// 间隔优先级：interval_secs > 环境变量 FLASHDIR_WATCH_SECS > 默认 5s，最小 2s。
pub fn start(app: AppHandle, root: String, interval_secs: Option<u64>) -> Result<(), String> {
    let display_root = root.trim().to_string();
    validate_root(&display_root)?;
    let interval = resolve_interval(interval_secs);
    let root_norm = normalize_watch_path(&display_root);

    let _control = CONTROL.lock();
    // 幂等：先停旧的。持有 CONTROL 期间最多阻塞一个间隔，避免并发 start 留下两个线程。
    if let Some(previous) = ACTIVE.lock().take() {
        shutdown(previous);
    }

    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let thread_app = app.clone();
    let thread_display = display_root.clone();
    let thread_root = root_norm.clone();
    let handle = std::thread::Builder::new()
        .name("flashdir-watch".to_string())
        .spawn(move || watch_loop(thread_app, thread_display, thread_root, interval, thread_stop))
        .map_err(|e| format!("创建目录监听线程失败: {e}"))?;

    *ACTIVE.lock() = Some(ActiveWatch {
        stop,
        handle,
        interval,
        root_norm,
    });
    crate::diag::log_line(&format!(
        "[watch] 开始监听 {display_root}（间隔 {}s）",
        interval.as_secs()
    ));
    Ok(())
}

/// 停止监听（没有在跑时也返回 Ok，前端可以无条件调用）。
pub fn stop() -> Result<(), String> {
    let _control = CONTROL.lock();
    if let Some(active) = ACTIVE.lock().take() {
        shutdown(active);
    }
    Ok(())
}

/// 当前是否有监听在跑（诊断用）
pub fn is_running() -> bool {
    ACTIVE.lock().is_some()
}

// ─── 测试 ─────────────────────────────────────────────────
//
// 只测纯函数：真实卷上的事件延迟/权限依赖机器状态，不适合放进 cargo test。

#[cfg(test)]
mod tests {
    use super::*;

    fn usn_record(name: &str, parent_ref: u64, file_ref: u64, reason: u32) -> UsnChangeRecord {
        UsnChangeRecord {
            file_ref,
            parent_ref,
            name: name.to_string(),
            reason,
            usn: 0,
            timestamp: 0,
            attributes: 0,
        }
    }

    /// 测试里用正斜杠书写路径，再转成 Windows 的反斜杠写法，
    /// 免得每个用例都夹着一串转义
    fn win(path: &str) -> String {
        path.replace('/', "\\")
    }

    /// 模拟 MFT 解析结果：父目录 FRN → 绝对路径
    fn parent_path_of(parent_ref: u64) -> Option<&'static str> {
        match parent_ref {
            100 => Some("C:/work/app"),
            101 => Some("C:/work/app/src"),
            900 => Some("C:/work"),
            901 => Some("C:/work/app-old"),
            _ => None,
        }
    }

    /// 假解析：父目录 FRN → 绝对路径，再拼上记录里的名字（正斜杠，与 MFT 侧一致）
    fn fake_resolve(record: &UsnChangeRecord) -> Option<String> {
        parent_path_of(record.parent_ref).map(|parent| format!("{parent}/{}", record.name))
    }

    /// 断言用的形状：at 取的是当前时间，不参与比较
    fn shapes(round: &RoundChanges) -> Vec<(String, ChangeKind, Option<String>)> {
        round
            .records
            .iter()
            .map(|record| (record.path.clone(), record.kind, record.from.clone()))
            .collect()
    }

    fn pushed(path: &str, kind: ChangeKind) -> ChangeRecord {
        ChangeRecord {
            path: path.to_string(),
            kind,
            from: None,
            at: 0,
        }
    }

    #[test]
    fn classify_reason_maps_usn_bits_to_kinds() {
        assert_eq!(classify_reason(USN_REASON_FILE_CREATE), ChangeKind::Added);
        assert_eq!(classify_reason(USN_REASON_FILE_DELETE), ChangeKind::Removed);
        assert_eq!(classify_reason(USN_REASON_DATA_OVERWRITE), ChangeKind::Modified);
        assert_eq!(classify_reason(USN_REASON_DATA_EXTEND), ChangeKind::Modified);
        assert_eq!(classify_reason(USN_REASON_DATA_TRUNCATION), ChangeKind::Modified);
        assert_eq!(classify_reason(USN_REASON_BASIC_INFO_CHANGE), ChangeKind::Modified);
        // 改名单独成类：它既不是"新建"也不是"改内容"，要等 OLD/NEW 配对后才知道新旧路径
        assert_eq!(classify_reason(USN_REASON_RENAME_NEW_NAME), ChangeKind::Moved);
        assert_eq!(classify_reason(USN_REASON_RENAME_OLD_NAME), ChangeKind::Moved);

        // 实际写入通常是 DATA_*|CLOSE：高位不影响分类
        assert_eq!(
            classify_reason(USN_REASON_DATA_EXTEND | crate::fs::USN_REASON_CLOSE),
            ChangeKind::Modified
        );
        // 建了又删：单条记录内按删除计，不能把已不存在的文件报成新增
        assert_eq!(
            classify_reason(USN_REASON_FILE_CREATE | USN_REASON_FILE_DELETE),
            ChangeKind::Removed
        );
        assert_eq!(classify_reason(crate::fs::USN_REASON_CLOSE), ChangeKind::Ignored);
        assert_eq!(classify_reason(0), ChangeKind::Ignored);
    }

    #[test]
    fn reason_filter_skips_records_without_interesting_bits() {
        assert!(reason_is_relevant(USN_REASON_FILE_CREATE));
        assert!(reason_is_relevant(USN_REASON_FILE_DELETE | crate::fs::USN_REASON_CLOSE));
        assert!(reason_is_relevant(USN_REASON_RENAME_OLD_NAME));
        assert!(!reason_is_relevant(crate::fs::USN_REASON_CLOSE));
        assert!(!reason_is_relevant(0));
    }

    #[test]
    fn path_scope_is_three_state_and_respects_separator_boundary() {
        let root = normalize_watch_path(&win("C:/Users/me/Project/"));
        assert_eq!(root, "C:/Users/me/Project");

        // 三态：根自身 / 子目录 / 前缀相似的兄弟目录
        assert_eq!(
            path_scope(&root, &normalize_watch_path(&win("c:/users/ME/project"))),
            PathScope::Root
        );
        assert_eq!(
            path_scope(&root, &normalize_watch_path(&win("C:/Users/me/Project/src/a.rs"))),
            PathScope::Descendant
        );
        assert_eq!(
            path_scope(&root, &normalize_watch_path(&win("C:/Users/me/Project-old/a.rs"))),
            PathScope::Outside
        );
        // 只是字符串前缀相同，不是同一棵子树
        assert_eq!(
            path_scope(&root, &normalize_watch_path(&win("C:/Users/me/Pro"))),
            PathScope::Outside
        );
        assert_eq!(
            path_scope(&root, &normalize_watch_path(&win("C:/Users/me"))),
            PathScope::Outside
        );

        // 盘符根：自身是 Root，任意后代是 Descendant
        let drive_root = normalize_watch_path(&win("C:/"));
        assert_eq!(drive_root, "C:");
        assert_eq!(
            path_scope(&drive_root, &normalize_watch_path(&win("C:/"))),
            PathScope::Root
        );
        assert_eq!(
            path_scope(&drive_root, &normalize_watch_path(&win("C:/Windows/x.dll"))),
            PathScope::Descendant
        );

        // 非 ASCII 路径（大小写不敏感比较的回退分支）
        let cn_root = normalize_watch_path(&win("D:/项目/测试"));
        assert_eq!(
            path_scope(&cn_root, &normalize_watch_path(&win("d:/项目/测试/子/文件.txt"))),
            PathScope::Descendant
        );
    }

    #[test]
    fn collect_round_keeps_only_paths_inside_watched_root() {
        let root = normalize_watch_path(&win("C:/work/app"));
        let mut pending = PendingRenames::default();
        let records = vec![
            usn_record("new.txt", 100, 201, USN_REASON_FILE_CREATE),
            usn_record("old.txt", 100, 202, USN_REASON_FILE_DELETE),
            usn_record("data.bin", 101, 203, USN_REASON_DATA_EXTEND),
            // 前缀相似的兄弟目录：记录存在，但不属于被监听子树
            usn_record("sibling.txt", 900, 204, USN_REASON_FILE_CREATE),
            usn_record("app-old.txt", 901, 205, USN_REASON_FILE_CREATE),
            // 只有 CLOSE 位：不应触发路径解析
            usn_record("close-only.txt", 100, 206, crate::fs::USN_REASON_CLOSE),
        ];

        let round = collect_round_changes(&records, &root, &mut pending, fake_resolve);

        assert_eq!(
            round.counts,
            ChangeCounts {
                added: 1,
                removed: 1,
                modified: 1
            }
        );
        assert_eq!(
            shapes(&round),
            vec![
                ("C:/work/app/new.txt".to_string(), ChangeKind::Added, None),
                ("C:/work/app/old.txt".to_string(), ChangeKind::Removed, None),
                // data.bin 的父目录是 101（C:/work/app/src），路径用解析结果的绝对路径
                (
                    "C:/work/app/src/data.bin".to_string(),
                    ChangeKind::Modified,
                    None
                ),
            ]
        );
        // 6 条里 5 条命中关心位（CLOSE-only 被过滤）
        assert_eq!(round.examined, 5);
        assert!(!round.degraded);
    }

    #[test]
    fn collect_round_reports_change_only_above_round_cap() {
        let root = normalize_watch_path(&win("C:/work/app"));
        let mut pending = PendingRenames::default();
        let make = |count: usize| -> Vec<UsnChangeRecord> {
            (0..count)
                .map(|i| usn_record("a.txt", 100, i as u64 + 1, USN_REASON_FILE_CREATE))
                .collect()
        };

        // 恰好等于上限：仍然精确分类（同名只留一条，所以这里按条数校验 counts 前先看记录）
        let at_cap = collect_round_changes(
            &make(MAX_CHANGES_PER_ROUND),
            &root,
            &mut pending,
            |record| Some(format!("C:/work/app/{}-{}.bin", record.name, record.file_ref)),
        );
        assert!(!at_cap.degraded);
        assert_eq!(at_cap.records.len(), MAX_CHANGES_PER_ROUND);

        // 超过上限：只报"有变更"，不出记录且不再逐条解析路径（panic 即证明没解析）
        let over_cap = collect_round_changes(
            &make(MAX_CHANGES_PER_ROUND + 1),
            &root,
            &mut pending,
            |_| panic!("超过上限时不应再逐条解析路径"),
        );
        assert!(over_cap.degraded);
        assert_eq!(over_cap.counts, ChangeCounts::default());
        assert!(over_cap.records.is_empty());
        assert_eq!(over_cap.examined, MAX_CHANGES_PER_ROUND + 1);
    }

    #[test]
    fn same_path_records_in_one_round_merge_by_priority() {
        let root = normalize_watch_path(&win("C:/work/app"));
        let mut pending = PendingRenames::default();
        let records = vec![
            // 真实写入的典型形态：CREATE + DATA_EXTEND|CLOSE + 属性变化，三条同路径
            usn_record("a.txt", 100, 201, USN_REASON_FILE_CREATE),
            usn_record(
                "a.txt",
                100,
                201,
                USN_REASON_DATA_EXTEND | crate::fs::USN_REASON_CLOSE,
            ),
            usn_record("a.txt", 100, 201, USN_REASON_BASIC_INFO_CHANGE),
            // 先建后删：契约里的优先级是 added > removed，保留一条 added
            usn_record("b.txt", 100, 202, USN_REASON_FILE_CREATE),
            usn_record("b.txt", 100, 202, USN_REASON_FILE_DELETE),
            // 删除 + 修改：removed 优先
            usn_record("c.txt", 100, 203, USN_REASON_FILE_DELETE),
            usn_record("c.txt", 100, 203, USN_REASON_DATA_OVERWRITE),
        ];

        let round = collect_round_changes(&records, &root, &mut pending, fake_resolve);

        // 7 条记录 → 3 条（每个路径一条），不能把一个文件数成 3 条
        assert_eq!(
            shapes(&round),
            vec![
                ("C:/work/app/a.txt".to_string(), ChangeKind::Added, None),
                ("C:/work/app/b.txt".to_string(), ChangeKind::Added, None),
                ("C:/work/app/c.txt".to_string(), ChangeKind::Removed, None),
            ]
        );
        assert_eq!(
            round.counts,
            ChangeCounts {
                added: 2,
                removed: 1,
                modified: 0
            }
        );
    }

    #[test]
    fn rename_within_root_becomes_one_moved_record() {
        let root = normalize_watch_path(&win("C:/work/app"));
        let mut pending = PendingRenames::default();
        let records = vec![
            usn_record("old.txt", 100, 301, USN_REASON_RENAME_OLD_NAME),
            usn_record("new.txt", 100, 301, USN_REASON_RENAME_NEW_NAME),
        ];

        let round = collect_round_changes(&records, &root, &mut pending, fake_resolve);

        assert_eq!(
            shapes(&round),
            vec![(
                "C:/work/app/new.txt".to_string(),
                ChangeKind::Moved,
                Some("C:/work/app/old.txt".to_string()),
            )]
        );
        // 改名计入 modified：对索引来说"已有条目变了"，具体是从哪到哪看 changes
        assert_eq!(
            round.counts,
            ChangeCounts {
                added: 0,
                removed: 0,
                modified: 1
            }
        );
        assert!(pending.olds.is_empty(), "配对成功就不该留下暂存");
    }

    #[test]
    fn rename_into_root_reports_outside_source() {
        let root = normalize_watch_path(&win("C:/work/app"));
        let mut pending = PendingRenames::default();
        let records = vec![
            // 从 C:/work 移进被监听目录：旧路径在根外
            usn_record("doc.txt", 900, 302, USN_REASON_RENAME_OLD_NAME),
            usn_record("doc.txt", 100, 302, USN_REASON_RENAME_NEW_NAME),
        ];

        let round = collect_round_changes(&records, &root, &mut pending, fake_resolve);

        assert_eq!(
            shapes(&round),
            vec![(
                "C:/work/app/doc.txt".to_string(),
                ChangeKind::Moved,
                Some("C:/work/doc.txt".to_string()),
            )]
        );
    }

    #[test]
    fn rename_out_of_root_keeps_inside_source() {
        let root = normalize_watch_path(&win("C:/work/app"));
        let mut pending = PendingRenames::default();
        let records = vec![
            // 移出被监听目录：新路径在根外，但这是一次"根内的文件消失了"，
            // 必须报出来（path 在根外、from 指回根内的旧路径）
            usn_record("gone.txt", 100, 303, USN_REASON_RENAME_OLD_NAME),
            usn_record("gone.txt", 900, 303, USN_REASON_RENAME_NEW_NAME),
        ];

        let round = collect_round_changes(&records, &root, &mut pending, fake_resolve);

        assert_eq!(
            shapes(&round),
            vec![(
                "C:/work/gone.txt".to_string(),
                ChangeKind::Moved,
                Some("C:/work/app/gone.txt".to_string()),
            )]
        );
        assert_eq!(round.counts.modified, 1);
    }

    #[test]
    fn rename_entirely_outside_root_is_ignored() {
        let root = normalize_watch_path(&win("C:/work/app"));
        let mut pending = PendingRenames::default();
        let records = vec![
            // 卷上别处的改名（C:/work/app-old 与被监听根只是前缀相似）
            usn_record("x.txt", 901, 304, USN_REASON_RENAME_OLD_NAME),
            usn_record("y.txt", 901, 304, USN_REASON_RENAME_NEW_NAME),
        ];

        let round = collect_round_changes(&records, &root, &mut pending, fake_resolve);

        assert!(round.records.is_empty());
        assert!(round.counts.is_empty());
        assert!(pending.olds.is_empty(), "根外的旧名不该进暂存表");
    }

    #[test]
    fn rename_split_across_rounds_pairs_via_pending() {
        let root = normalize_watch_path(&win("C:/work/app"));
        let mut pending = PendingRenames::default();
        let only_old = vec![usn_record(
            "old.txt",
            100,
            401,
            USN_REASON_RENAME_OLD_NAME,
        )];

        // 只有 OLD：先暂存，不能凭空报一条（下一轮才配得上 NEW）
        let first = collect_round_changes(&only_old, &root, &mut pending, fake_resolve);
        assert!(first.records.is_empty());
        assert_eq!(pending.olds.len(), 1);

        // NEW 在下一轮到达：仍应配成一条 moved
        let only_new = vec![usn_record(
            "new.txt",
            100,
            401,
            USN_REASON_RENAME_NEW_NAME,
        )];
        let second = collect_round_changes(&only_new, &root, &mut pending, fake_resolve);
        assert_eq!(
            shapes(&second),
            vec![(
                "C:/work/app/new.txt".to_string(),
                ChangeKind::Moved,
                Some("C:/work/app/old.txt".to_string()),
            )]
        );
        assert!(pending.olds.is_empty());
    }

    #[test]
    fn unpaired_rename_old_name_becomes_removed_after_one_round() {
        let root = normalize_watch_path(&win("C:/work/app"));
        let mut pending = PendingRenames::default();
        let only_old = vec![usn_record(
            "moved-away.txt",
            100,
            402,
            USN_REASON_RENAME_OLD_NAME,
        )];
        let first = collect_round_changes(&only_old, &root, &mut pending, fake_resolve);
        assert!(first.records.is_empty());

        // 下一轮 NEW 没来（跨卷移动时新卷上的记录不会出现在本卷 Journal）：
        // 旧路径确实没了 → 报一条 removed，而不是让这次变化彻底沉默
        let second = collect_round_changes(&[], &root, &mut pending, fake_resolve);
        assert_eq!(
            shapes(&second),
            vec![(
                "C:/work/app/moved-away.txt".to_string(),
                ChangeKind::Removed,
                None,
            )]
        );
        assert!(pending.olds.is_empty(), "过期条目必须清掉，否则每轮重报");
    }

    #[test]
    fn payload_serializes_exact_frontend_contract() {
        let payload = DirChangesPayload::new(
            "C:/work/app",
            ChangeCounts {
                added: 2,
                removed: 1,
                modified: 3,
            },
            false,
            vec![
                ChangeRecord {
                    path: "C:/work/app/new.txt".to_string(),
                    kind: ChangeKind::Added,
                    from: None,
                    at: 1_700_000_000,
                },
                ChangeRecord {
                    path: "C:/work/app/renamed.txt".to_string(),
                    kind: ChangeKind::Moved,
                    from: Some("C:/work/app/old.txt".to_string()),
                    at: 1_700_000_001,
                },
            ],
        );
        let value = serde_json::to_value(&payload).expect("payload 必须可序列化");
        let object = value.as_object().expect("payload 必须是 JSON 对象");

        // 字段名/数量是前端契约：原有 6 个一个都不能少，新增的只有 changes
        let mut keys: Vec<&str> = object.keys().map(|key| key.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec!["added", "at", "changes", "fallback", "modified", "path", "removed"]
        );

        assert_eq!(object["path"].as_str(), Some("C:/work/app"));
        assert_eq!(object["added"].as_u64(), Some(2));
        assert_eq!(object["removed"].as_u64(), Some(1));
        assert_eq!(object["modified"].as_u64(), Some(3));
        assert_eq!(object["fallback"].as_bool(), Some(false));
        // at 是 Unix 秒（现在必然晚于 2020 年）
        assert!(object["at"].as_i64().unwrap_or(0) > 1_577_836_800);
        assert_eq!(DIR_CHANGES_EVENT, "dir-changes");

        // changes 里每条的字段集也固定：path / kind / from / at
        let changes = object["changes"].as_array().expect("changes 必须是数组");
        assert_eq!(changes.len(), 2);
        let mut change_keys: Vec<&str> = changes[0]
            .as_object()
            .expect("变更记录必须是对象")
            .keys()
            .map(|key| key.as_str())
            .collect();
        change_keys.sort_unstable();
        assert_eq!(change_keys, vec!["at", "from", "kind", "path"]);
        assert_eq!(changes[0]["kind"].as_str(), Some("added"));
        // 不是改名时 from 是 null（不是缺字段），前端判空只需看一个形态
        assert!(changes[0]["from"].is_null());
        assert_eq!(changes[1]["kind"].as_str(), Some("moved"));
        assert_eq!(changes[1]["from"].as_str(), Some("C:/work/app/old.txt"));
    }

    #[test]
    fn fallback_payload_always_has_empty_changes() {
        // 回退模式没有路径信息：即使调用方误传了记录，也必须清空，
        // 否则前端会把"猜的路径"当成真的展示出去
        let payload = DirChangesPayload::new(
            "C:/work/app",
            ChangeCounts::default(),
            true,
            vec![ChangeRecord {
                path: "C:/work/app/ghost.txt".to_string(),
                kind: ChangeKind::Added,
                from: None,
                at: 0,
            }],
        );
        let value = serde_json::to_value(&payload).expect("payload 必须可序列化");
        assert_eq!(
            value["changes"].as_array().map(|array| array.len()),
            Some(0)
        );
        assert_eq!(value["fallback"].as_bool(), Some(true));
    }

    #[test]
    fn change_log_evicts_oldest_beyond_capacity() {
        let mut log = ChangeLog::default();
        let total = MAX_CHANGE_LOG_RECORDS + 1;
        for i in 0..total {
            log.push(pushed(&format!("C:/work/app/f{i}.txt"), ChangeKind::Added));
        }

        assert_eq!(log.records.len(), MAX_CHANGE_LOG_RECORDS);
        assert_eq!(log.pending(), MAX_CHANGE_LOG_RECORDS);

        let mut drained = Vec::new();
        loop {
            let batch = log.take_batch();
            if batch.is_empty() {
                break;
            }
            drained.extend(batch);
        }
        assert_eq!(drained.len(), MAX_CHANGE_LOG_RECORDS);
        // 第 501 条把最老的 f0 挤出去了：流水从 f1 开始
        assert_eq!(drained[0].path, "C:/work/app/f1.txt");
        assert_eq!(
            drained.last().map(|record| record.path.as_str()),
            Some("C:/work/app/f500.txt")
        );
        assert_eq!(log.pending(), 0);
    }

    #[test]
    fn change_log_emits_200_then_the_rest() {
        let mut log = ChangeLog::default();
        for i in 0..220 {
            log.push(pushed(&format!("C:/work/app/f{i}.txt"), ChangeKind::Modified));
        }

        // 首轮最多 200 条
        let first = log.take_batch();
        assert_eq!(first.len(), MAX_CHANGES_PER_EVENT);
        assert_eq!(first[0].path, "C:/work/app/f0.txt");
        assert_eq!(first[199].path, "C:/work/app/f199.txt");
        assert_eq!(log.pending(), 20);

        // 剩下的留到下一轮：不丢、不重复
        let second = log.take_batch();
        assert_eq!(second.len(), 20);
        assert_eq!(second[0].path, "C:/work/app/f200.txt");
        assert_eq!(second[19].path, "C:/work/app/f219.txt");
        assert_eq!(log.pending(), 0);
        assert!(log.take_batch().is_empty());

        // 推过的记录不会因为"还在缓冲里"再被推一次
        log.push(pushed("C:/work/app/late.txt", ChangeKind::Added));
        assert_eq!(log.pending(), 1);
        assert_eq!(log.take_batch().len(), 1);
    }

    #[test]
    fn effective_interval_prefers_param_then_env_and_clamps() {
        assert_eq!(effective_interval_secs(None, None), DEFAULT_INTERVAL_SECS);
        assert_eq!(effective_interval_secs(Some(30), None), 30);
        assert_eq!(effective_interval_secs(None, Some("3")), 3);
        assert_eq!(effective_interval_secs(None, Some(" 3 ")), 3);
        // 下限 2s
        assert_eq!(effective_interval_secs(None, Some("1")), MIN_INTERVAL_SECS);
        assert_eq!(effective_interval_secs(Some(0), None), MIN_INTERVAL_SECS);
        // 参数优先于环境变量
        assert_eq!(effective_interval_secs(Some(7), Some("60")), 7);
        // 环境变量非法时回落到默认值，而不是 panic / 0
        assert_eq!(effective_interval_secs(None, Some("abc")), DEFAULT_INTERVAL_SECS);
        assert_eq!(effective_interval_secs(None, Some("  ")), DEFAULT_INTERVAL_SECS);
    }

    #[test]
    fn poll_fingerprint_detects_add_and_modify() {
        let baseline = fold_poll_fingerprint(100, [(10i64, 1u64), (10, 2), (10, 3)]);
        assert_eq!(baseline.root_mtime, 100);
        assert_eq!(baseline.entries, 3);
        assert_eq!(baseline.size_sum, 6);

        // 目录内容没变 → 指纹相同 → 不推事件
        assert_eq!(
            fold_poll_fingerprint(100, [(10, 1), (10, 2), (10, 3)]),
            baseline
        );
        // 新增 / 删除子项 → 条目数变化
        assert_ne!(fold_poll_fingerprint(100, [(10, 1), (10, 2)]), baseline);
        // 文件被改写 → 大小变化
        assert_ne!(fold_poll_fingerprint(100, [(10, 1), (10, 2), (10, 4)]), baseline);
        // 直接子项被增删 → 目录自身 mtime 变化
        assert_ne!(fold_poll_fingerprint(101, [(10, 1), (10, 2), (10, 3)]), baseline);
    }
}
