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

use std::collections::HashMap;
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

/// 归类为"修改"的 reason 位
const MODIFIED_REASON_MASK: u32 = USN_REASON_DATA_OVERWRITE
    | USN_REASON_DATA_EXTEND
    | USN_REASON_DATA_TRUNCATION
    | USN_REASON_BASIC_INFO_CHANGE
    | USN_REASON_RENAME_NEW_NAME;

// ─── 单条变更的分类（纯函数） ──────────────────────────────

/// 单条 USN 记录的归类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// 新建
    Added,
    /// 删除
    Removed,
    /// 内容 / 属性 / 改名
    Modified,
    /// 与目录内容无关（例如只有 CLOSE 位）
    Ignored,
}

/// 该 reason 是否值得解析路径（其余位解析了也不会推送）
pub fn reason_is_relevant(reason: u32) -> bool {
    reason & RELEVANT_REASON_MASK != 0
}

/// 归类单条 USN 记录。
///
/// 优先级：删除 > 新建 > 修改。
/// - 删除最高：CREATE|DELETE（同一条记录里建了又删）如果按新建算，会把已经
///   不存在的文件报成"新增"，前端据此刷新会看到更少的项，属于误导；
/// - RENAME_OLD_NAME 单独出现时不算修改：同目录改名会同时带 OLD/NEW 两位，
///   再按 OLD 计一次就重复了；"移出被监听目录"的情况由父目录解析不到而落到
///   跳过分支，不会产生错误计数。
pub fn classify_reason(reason: u32) -> ChangeKind {
    if reason & USN_REASON_FILE_DELETE != 0 {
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
            ChangeKind::Modified => self.modified += 1,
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

// ─── 单轮增量的汇总（纯函数） ──────────────────────────────

/// 单轮 USN 增量的处理结果
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RoundSummary {
    /// 子树内的分类计数
    pub counts: ChangeCounts,
    /// 本轮记录数超过上限：不再逐条解析，只报"有变更"（降级）
    pub degraded: bool,
    /// 本轮真正命中了关心 reason 位的记录数（用于日志/诊断）
    pub examined: usize,
}

/// 把一轮 USN 记录汇总成计数。
///
/// resolve 负责把一条记录映射成**已规范化的绝对路径**（生产实现见
/// resolve_record_path，单测里用假映射）。抽成纯函数有两个目的：
/// 1. 分类/过滤/上限逻辑不依赖真实卷，可以单测；
/// 2. 生产实现只需要关心"怎么把 FRN 变成路径"这一件事。
pub fn summarize_round<F>(
    records: &[UsnChangeRecord],
    root_norm: &str,
    mut resolve: F,
) -> RoundSummary
where
    F: FnMut(&UsnChangeRecord) -> Option<String>,
{
    if records.len() > MAX_CHANGES_PER_ROUND {
        // 超过上限时放弃精确分类：逐条解析会把这一轮拖到秒级，而监听线程只有一条，
        // 卡住之后就再也追不上 Journal。这里只保留"有变更"这一个信息。
        return RoundSummary {
            counts: ChangeCounts::default(),
            degraded: true,
            examined: records.len(),
        };
    }

    let mut summary = RoundSummary::default();
    for record in records {
        // 先按 reason 位粗筛：不关心的记录（例如只有 CLOSE 位）不必花一次随机读
        if !reason_is_relevant(record.reason) {
            continue;
        }
        summary.examined += 1;
        let Some(path) = resolve(record) else {
            continue;
        };
        if path_scope(root_norm, &normalize_watch_path(&path)) == PathScope::Outside {
            continue;
        }
        summary.counts.record(classify_reason(record.reason));
    }
    summary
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

/// dir-changes 的 payload —— 字段名与类型是前端契约，不能增删改名。
#[derive(Debug, Clone, serde::Serialize)]
struct DirChangesPayload {
    path: String,
    added: u64,
    removed: u64,
    modified: u64,
    at: i64,
    fallback: bool,
}

impl DirChangesPayload {
    fn new(path: &str, counts: ChangeCounts, fallback: bool) -> Self {
        Self {
            path: path.to_string(),
            added: counts.added,
            removed: counts.removed,
            modified: counts.modified,
            // Unix 秒：前端只用来展示"最近一次变化时间"
            at: chrono::Utc::now().timestamp(),
            fallback,
        }
    }
}

fn emit_changes(app: &AppHandle, path: &str, counts: ChangeCounts, fallback: bool) {
    let payload = DirChangesPayload::new(path, counts, fallback);
    if let Err(e) = app.emit(DIR_CHANGES_EVENT, payload) {
        crate::diag::log_line(&format!("[watch] dir-changes 推送失败: {e}"));
    }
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

/// 一轮 MFT 增量：读 USN → 解析路径 → 过滤子树 → 推送。
fn mft_round(app: &AppHandle, display_root: &str, root_norm: &str, mft: &mut MftWatch) {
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
        return;
    }

    let scanner = &mft.scanner;
    let drive = mft.drive;
    let mut parent_paths: HashMap<u64, Option<String>> = HashMap::new();
    let summary = summarize_round(&delta.changes, root_norm, |record| {
        resolve_record_path(record, drive, scanner, &mut parent_paths)
    });

    if summary.degraded {
        crate::diag::log_line(&format!(
            "[watch] 单轮变更超过 {MAX_CHANGES_PER_ROUND} 条，只报有变更（不精确分类）"
        ));
        emit_changes(app, display_root, ChangeCounts::default(), true);
        return;
    }
    if !summary.counts.is_empty() {
        emit_changes(app, display_root, summary.counts, false);
    }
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
        // 回退模式只知道"可能变了"，说不出改了什么：计数保持 0，
        // 由前端按 fallback 提示用户"可能有变更"
        emit_changes(app, display_root, ChangeCounts::default(), true);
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
        }
    }

    fn round(&mut self) {
        if let Some(mft) = self.mft.as_mut() {
            mft_round(&self.app, &self.display_root, &self.root_norm, mft);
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

    #[test]
    fn classify_reason_maps_usn_bits_to_three_buckets() {
        assert_eq!(classify_reason(USN_REASON_FILE_CREATE), ChangeKind::Added);
        assert_eq!(classify_reason(USN_REASON_FILE_DELETE), ChangeKind::Removed);
        assert_eq!(classify_reason(USN_REASON_DATA_OVERWRITE), ChangeKind::Modified);
        assert_eq!(classify_reason(USN_REASON_DATA_EXTEND), ChangeKind::Modified);
        assert_eq!(classify_reason(USN_REASON_DATA_TRUNCATION), ChangeKind::Modified);
        assert_eq!(classify_reason(USN_REASON_BASIC_INFO_CHANGE), ChangeKind::Modified);
        assert_eq!(classify_reason(USN_REASON_RENAME_NEW_NAME), ChangeKind::Modified);

        // 实际写入通常是 DATA_*|CLOSE：高位不影响分类
        assert_eq!(
            classify_reason(USN_REASON_DATA_EXTEND | crate::fs::USN_REASON_CLOSE),
            ChangeKind::Modified
        );
        // 建了又删：按删除计，不能把已不存在的文件报成新增
        assert_eq!(
            classify_reason(USN_REASON_FILE_CREATE | USN_REASON_FILE_DELETE),
            ChangeKind::Removed
        );
        // 只有旧名位：同目录改名会同时带 NEW 位，单独出现时忽略以免重复计数
        assert_eq!(classify_reason(USN_REASON_RENAME_OLD_NAME), ChangeKind::Ignored);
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
    fn summarize_round_counts_only_paths_inside_watched_root() {
        let root = normalize_watch_path(&win("C:/work/app"));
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

        let summary = summarize_round(&records, &root, |record| {
            parent_path_of(record.parent_ref)
                .map(|parent| format!("{parent}/{}", record.name))
        });

        assert_eq!(
            summary.counts,
            ChangeCounts {
                added: 1,
                removed: 1,
                modified: 1
            }
        );
        // 6 条里 5 条命中关心位（CLOSE-only 被过滤）
        assert_eq!(summary.examined, 5);
        assert!(!summary.degraded);
    }

    #[test]
    fn summarize_round_reports_change_only_above_round_cap() {
        let root = normalize_watch_path(&win("C:/work/app"));
        let make = |count: usize| -> Vec<UsnChangeRecord> {
            (0..count)
                .map(|i| usn_record("a.txt", 100, i as u64 + 1, USN_REASON_FILE_CREATE))
                .collect()
        };

        // 恰好等于上限：仍然精确分类
        let at_cap = summarize_round(&make(MAX_CHANGES_PER_ROUND), &root, |record| {
            Some(format!("C:/work/app/{}", record.name))
        });
        assert!(!at_cap.degraded);
        assert_eq!(at_cap.counts.added, MAX_CHANGES_PER_ROUND as u64);

        // 超过上限：只报"有变更"，计数清零且不再逐条解析路径（panic 即证明没解析）
        let over_cap = summarize_round(&make(MAX_CHANGES_PER_ROUND + 1), &root, |_| {
            panic!("超过上限时不应再逐条解析路径");
        });
        assert!(over_cap.degraded);
        assert_eq!(over_cap.counts, ChangeCounts::default());
        assert_eq!(over_cap.examined, MAX_CHANGES_PER_ROUND + 1);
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
            true,
        );
        let value = serde_json::to_value(&payload).expect("payload 必须可序列化");
        let object = value.as_object().expect("payload 必须是 JSON 对象");

        // 字段名/数量是前端契约：多一个少一个都会让前端读到 undefined
        let mut keys: Vec<&str> = object.keys().map(|key| key.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec!["added", "at", "fallback", "modified", "path", "removed"]
        );

        assert_eq!(object["path"].as_str(), Some("C:/work/app"));
        assert_eq!(object["added"].as_u64(), Some(2));
        assert_eq!(object["removed"].as_u64(), Some(1));
        assert_eq!(object["modified"].as_u64(), Some(3));
        assert_eq!(object["fallback"].as_bool(), Some(true));
        // at 是 Unix 秒（现在必然晚于 2020 年）
        assert!(object["at"].as_i64().unwrap_or(0) > 1_577_836_800);
        assert_eq!(DIR_CHANGES_EVENT, "dir-changes");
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
