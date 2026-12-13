<script setup>
import { ref, computed, watch, onMounted } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import Icon from './Icon.vue'
import Sparkline from './Sparkline.vue'
import { formatSize, formatSizeCompact, formatDateTime, formatError, normalizePath } from '../utils/format.js'
import { useToasts } from '../composables/useToasts.js'
import { settings } from '../composables/useSettings.js'

/* 主区域的"增长"视图：目录级时间轴。
   上一轮这里是文件级 diff（新增/删除/修改的文件）。但"这一个月里哪些文件夹变大了"的答案，
   要用户自己在几百行文件明细里心算聚合，主区域反而被明细占满。所以主视觉换成目录级：
   同一范围内最早一份与最新一份目录快照做 dir_history_diff，先给目录变化榜，
   文件级明细降级成右栏底部可展开的次要信息（原有的快照对比能力仍然保留）。 */
const props = defineProps({
  currentPath: { type: String, default: '' },
  /** 当前目录总量（与快照 totalSize 同口径），只在快照本身拿不到总量时兜底 */
  totalSize: { type: Number, default: 0 },
  /** 当前目录条目数（状态栏同源），只用于兜底副标题 */
  itemCount: { type: Number, default: 0 },
})
const emit = defineEmits(['refresh', 'navigate'])
const toasts = useToasts()

const RANGE_PRESETS = [7, 30, 90]
const DEFAULT_RANGE_DAYS = 30
/** 后端 limit 默认 200、上限 1000；"加载更多"直接跳到上限，避免用户点四次 */
const DIFF_LIMIT_DEFAULT = 200
const DIFF_LIMIT_MAX = 1000
/** 目录级快照的保留期：后端默认按 30 天清理，界面用它解释"为什么没有数据" */
const RETENTION_NOTE = '目录级快照默认保留 30 天'

/* ── 时间范围 ─────────────────────────────────────────────
   dir_history_list 只接受"天数"，所以"自定义"落成一个天数输入，而不是假日期选择器：
   契约里没有日期两端，界面就不能承诺一个后端给不出的范围。 */
const rangeMode = ref(String(settings.growth.range))
const customInput = ref(DEFAULT_RANGE_DAYS)
const customApplied = ref(DEFAULT_RANGE_DAYS)
const isCustom = computed(() => rangeMode.value === 'custom')
const rangeDays = computed(() => {
  if (!isCustom.value) return Number(rangeMode.value)
  const n = Math.floor(Number(customApplied.value) || 0)
  // 0/负数在后端会退化成"不过期"，和"自定义 0 天"的预期相反，这里夹到 1..3650
  return Math.min(3650, Math.max(1, n))
})

/* ── 数据 ───────────────────────────────────────────────── */
const snaps = ref([])
const allSnaps = ref([])
const diff = ref(null)
const loading = ref(false)
const diffing = ref(false)
const capturing = ref(false)
const listError = ref('')
const diffError = ref('')
const limit = ref(DIFF_LIMIT_DEFAULT)
/** 目录榜方向：grown / shrunk（两个方向分开看，合在一起排序会互相挤掉） */
const listDir = ref('grown')
/** 下钻后的"对比根"（绝对路径）；空 = 用当前根 */
const drillRoot = ref('')
const addedOpen = ref(true)
const removedOpen = ref(true)
/** 请求序号：切目录/切范围时旧响应必须整份丢弃，否则会把上一个范围的结果画上去 */
let loadSeq = 0

const fromSnap = computed(() => snaps.value[0] || null)
const toSnap = computed(() => (snaps.value.length > 1 ? snaps.value[snaps.value.length - 1] : null))
const pairReady = computed(() => !!fromSnap.value && !!toSnap.value)
const newestStored = computed(() => allSnaps.value[allSnaps.value.length - 1] || null)
const singleSnap = computed(() => (snaps.value.length === 1 ? snaps.value[0] : null))

const netChange = computed(() => diff.value?.netChange ?? 0)
const netPercent = computed(() => {
  const base = diff.value?.fromTotalSize || fromSnap.value?.totalSize || 0
  return base > 0 ? (netChange.value / base) * 100 : 0
})
const dirCountDelta = computed(
  () => (diff.value?.dirCountTo ?? toSnap.value?.dirCount ?? 0) - (diff.value?.dirCountFrom ?? fromSnap.value?.dirCount ?? 0)
)

const signed = (n) => (n > 0 ? '+' : n < 0 ? '-' : '') + formatSize(Math.abs(n || 0))
const signedCompact = (n) => (n > 0 ? '+' : n < 0 ? '-' : '') + formatSizeCompact(Math.abs(n || 0))

/** 路径拆成"可截断的前缀 + 不截断的末段"：交给 CSS 只压缩前缀，末段永远完整。
 *  纯 CSS 的 ellipsis 只会砍结尾，而路径的结尾恰恰是"是哪个文件夹"。 */
function splitRel(rel) {
  const s = String(rel || '')
  const i = s.lastIndexOf('/')
  if (i < 0) return { head: '', tail: s }
  return { head: s.slice(0, i + 1), tail: s.slice(i + 1) }
}

/** 用于单行摘要（对比根、事件路径）的中间省略：保留头部定位 + 尾部识别 */
function midEllipsis(s, max = 66) {
  const str = String(s || '')
  if (str.length <= max) return str
  const head = Math.max(10, Math.floor(max * 0.32))
  const tail = Math.max(10, max - head - 1)
  return str.slice(0, head) + '…' + str.slice(str.length - tail)
}

const baseRoot = computed(() => normalizePath(drillRoot.value || props.currentPath || '').replace(/\/+$/, ''))
function underBase(p, base) {
  if (!base) return true
  const lp = p.toLowerCase()
  const lb = base.toLowerCase()
  return lp === lb || lp.startsWith(lb + '/')
}
function relTo(p, base) {
  if (!base) return p
  const lp = p.toLowerCase()
  const lb = base.toLowerCase()
  if (lp === lb) return '.'
  if (lp.startsWith(lb + '/')) return p.slice(base.length + 1)
  return p
}
function scopeRows(list) {
  const base = baseRoot.value
  const out = []
  for (const d of list || []) {
    const p = normalizePath(d.path || '')
    if (!p) continue
    // 对比根自身不算"变化项"：它就是基准，混进榜单会让第一名永远是它自己
    if (!underBase(p, base) || (base && p.toLowerCase() === base.toLowerCase())) continue
    const rel = relTo(p, base)
    out.push({ ...d, p, rel, ...splitRel(rel) })
  }
  return out
}

const rankSource = computed(() => (listDir.value === 'grown' ? diff.value?.grown : diff.value?.shrunk) || [])
const rankRows = computed(() => scopeRows(rankSource.value))
const rankMax = computed(() => rankRows.value.reduce((m, d) => Math.max(m, Math.abs(d.delta || 0)), 0) || 1)
const addedRows = computed(() => applyLevelMode(scopeRows(diff.value?.added)))
const removedRows = computed(() => applyLevelMode(scopeRows(diff.value?.removed)))
const grownTotal = computed(() => (diff.value?.grown || []).length)
const shrunkTotal = computed(() => (diff.value?.shrunk || []).length)
/** KPI 的"新增 / 消失"是全量口径：下钻只改变榜单视图，不该让总量跟着变成 0 */
const addedTotal = computed(() => (diff.value?.added || []).length)
const removedTotal = computed(() => (diff.value?.removed || []).length)
const canLoadMore = computed(() => limit.value < DIFF_LIMIT_MAX && (grownTotal.value >= limit.value || shrunkTotal.value >= limit.value))

function drillInto(row) {
  if (!row?.p) return
  drillRoot.value = row.p
}
function resetDrill() {
  drillRoot.value = ''
}
function gotoDrill() {
  const p = drillRoot.value || props.currentPath
  if (p) emit('navigate', p)
}
function applyCustom() {
  const n = Math.floor(Number(customInput.value) || 0)
  const v = Math.min(3650, Math.max(1, n || DEFAULT_RANGE_DAYS))
  customInput.value = v
  customApplied.value = v
  // 数值没变时 watch(rangeDays) 不会触发，这里补一次，让"应用"永远有反馈
  if (v === rangeDays.value) loadAll()
}
/** 范围里一份都没有、但库里其实有更早的快照：给一个"按全部历史"的一步入口 */
function useAllHistory() {
  rangeMode.value = 'custom'
  customInput.value = 3650
  customApplied.value = 3650
}

/* ── 载入与对比 ─────────────────────────────────────────── */
async function loadAll({ silent = false } = {}) {
  if (!props.currentPath) {
    snaps.value = []
    allSnaps.value = []
    diff.value = null
    listError.value = ''
    diffError.value = ''
    return
  }
  const my = ++loadSeq
  loading.value = true
  listError.value = ''
  diffError.value = ''
  limit.value = DIFF_LIMIT_DEFAULT
  try {
    const list = await invoke('dir_history_list', { path: props.currentPath, days: rangeDays.value })
    if (my !== loadSeq) return
    snaps.value = (list || []).slice().sort((a, b) => (a.scanTime || 0) - (b.scanTime || 0))
    allSnaps.value = []
    if (snaps.value.length < 2) {
      // 少于两份时再取一次全量：只有区分"从没记录过"和"记录都在所选范围外"，空态才说得清原因
      try {
        const all = await invoke('dir_history_list', { path: props.currentPath, days: null })
        if (my !== loadSeq) return
        allSnaps.value = (all || []).slice().sort((a, b) => (a.scanTime || 0) - (b.scanTime || 0))
      } catch (e) {
        allSnaps.value = []
      }
    }
  } catch (e) {
    if (my !== loadSeq) return
    snaps.value = []
    allSnaps.value = []
    diff.value = null
    listError.value = formatError(e)
    if (!silent) toasts.err('读取目录快照失败：' + formatError(e))
  } finally {
    if (my === loadSeq) loading.value = false
  }
  if (my !== loadSeq) return
  await loadDiff({ silent })
}

async function loadDiff({ silent = true } = {}) {
  diff.value = null
  diffError.value = ''
  if (!pairReady.value) return
  const my = loadSeq
  diffing.value = true
  try {
    const d = await invoke('dir_history_diff', {
      path: props.currentPath,
      fromId: fromSnap.value.id,
      toId: toSnap.value.id,
      limit: limit.value,
    })
    if (my !== loadSeq) return
    diff.value = d || null
    if (!d) diffError.value = '后端没有返回差异结果'
  } catch (e) {
    if (my !== loadSeq) return
    diff.value = null
    diffError.value = formatError(e)
    if (!silent) toasts.err('目录对比失败：' + formatError(e))
  } finally {
    if (my === loadSeq) diffing.value = false
  }
}

async function reload() {
  if (!props.currentPath) {
    toasts.warn('请先扫描一个目录')
    return
  }
  await loadAll({ silent: false })
  if (diff.value) toasts.ok('已重新对比目录变化')
}

function loadMore() {
  if (diffing.value) return
  limit.value = DIFF_LIMIT_MAX
  loadDiff({ silent: false })
}

async function captureNow() {
  if (!props.currentPath) {
    toasts.warn('请先扫描一个目录')
    return
  }
  capturing.value = true
  try {
    const id = await invoke('dir_history_capture', { path: props.currentPath })
    toasts.ok('已记录一份目录快照' + (typeof id === 'number' ? '（#' + id + '）' : ''))
    await loadAll({ silent: true })
  } catch (e) {
    toasts.err('记录失败：' + formatError(e))
  } finally {
    capturing.value = false
  }
}

onMounted(loadAll)
watch(
  () => normalizePath(props.currentPath),
  (np, op) => {
    if (np !== op) drillRoot.value = ''
    loadAll()
  }
)
watch(rangeDays, () => {
  drillRoot.value = ''
  loadAll()
})

/* ── 文件级明细（上一轮的能力，降级为可展开的次要信息） ──── */
const detailOpen = ref(false)
const fileSnaps = ref([])
const fileDiff = ref(null)
const fileDiffMode = ref('')
const fileLoading = ref(false)
const fileComparing = ref(false)
const fileSaving = ref(false)
const fileNote = ref('')
const fileLoaded = ref(false)

const fileCounts = computed(() => ({
  added: fileDiff.value?.summary?.addedCount ?? fileDiff.value?.added?.length ?? 0,
  removed: fileDiff.value?.summary?.removedCount ?? fileDiff.value?.removed?.length ?? 0,
  modified: fileDiff.value?.summary?.modifiedCount ?? fileDiff.value?.modified?.length ?? 0,
}))
const fileNoChange = computed(
  () => !!fileDiff.value && fileCounts.value.added + fileCounts.value.removed + fileCounts.value.modified === 0
)
const fileDiffLabel = computed(() =>
  fileDiffMode.value === 'pair' ? '最近两份快照之间' : fileDiffMode.value === 'current' ? '上次快照 ↔ 现在' : ''
)
const fileDetail = computed(() => {
  const d = fileDiff.value || {}
  return {
    added: (d.added || []).slice().sort((a, b) => b.size - a.size).slice(0, 8),
    removed: (d.removed || []).slice().sort((a, b) => b.size - a.size).slice(0, 8),
    modified: (d.modified || []).slice().sort((a, b) => Math.abs(b.delta) - Math.abs(a.delta)).slice(0, 8),
  }
})

async function loadFileSnapshots() {
  if (!props.currentPath) {
    fileSnaps.value = []
    return
  }
  fileLoading.value = true
  try {
    const list = await invoke('list_snapshots', { path: props.currentPath })
    fileSnaps.value = (list || []).slice().sort((a, b) => b.scanTime - a.scanTime)
  } catch (e) {
    fileSnaps.value = []
  } finally {
    fileLoading.value = false
  }
}

async function loadFileDiff({ silent = true } = {}) {
  if (!props.currentPath || !fileSnaps.value.length) return
  fileComparing.value = true
  try {
    const d = await invoke('compare_with_latest_snapshot_from_cache', { path: props.currentPath })
    fileDiff.value = d || null
    fileDiffMode.value = d ? 'current' : ''
    fileNote.value = d ? '' : '后端没有返回差异结果'
    if (!d && !silent) toasts.warn('后端没有返回差异结果')
  } catch (e) {
    fileDiff.value = null
    fileDiffMode.value = ''
    fileNote.value = formatError(e)
    if (!silent) toasts.err('对比失败：' + formatError(e))
  } finally {
    fileComparing.value = false
  }
}

/** 展开时才去读文件级快照：默认收起，就不该为它付一次 IPC */
async function openFileDetail() {
  detailOpen.value = !detailOpen.value
  if (!detailOpen.value || fileLoaded.value) return
  fileLoaded.value = true
  await loadFileSnapshots()
  if (fileSnaps.value.length) await loadFileDiff()
}

async function saveFileSnapshot() {
  if (!props.currentPath) {
    toasts.warn('请先扫描一个目录')
    return
  }
  fileSaving.value = true
  try {
    await invoke('save_snapshot_from_cache', { path: props.currentPath })
    toasts.ok('已保存当前快照')
    fileLoaded.value = true
    detailOpen.value = true
    await loadFileSnapshots()
    await loadFileDiff({ silent: true })
    emit('refresh')
  } catch (e) {
    toasts.err('保存快照失败：' + formatError(e))
  } finally {
    fileSaving.value = false
  }
}

async function compareFileNow() {
  fileLoaded.value = true
  detailOpen.value = true
  if (!fileSnaps.value.length) await loadFileSnapshots()
  if (!fileSnaps.value.length) {
    toasts.warn('还没有文件级快照，先保存一份')
    return
  }
  await loadFileDiff({ silent: false })
  if (fileDiff.value) toasts.ok('已对比：上次快照 ↔ 现在')
}

async function compareFilePair() {
  if (fileSnaps.value.length < 2) {
    toasts.warn('至少需要两份快照才能对比历史')
    return
  }
  fileComparing.value = true
  try {
    fileDiff.value = await invoke('compare_snapshots', {
      oldId: fileSnaps.value[1].id,
      newId: fileSnaps.value[0].id,
    })
    fileDiffMode.value = 'pair'
    fileNote.value = ''
  } catch (e) {
    toasts.err('对比失败：' + formatError(e))
  } finally {
    fileComparing.value = false
  }
}

async function openPath(p) {
  try {
    await invoke('open_path', { path: p })
  } catch (e) {
    toasts.err('打开失败：' + formatError(e))
  }
}

/* ── 视图层派生值（不改逻辑）：两段榜同屏显示 + 趋势线 ─────────────── */
/** 层级模式：top = 只留最上层（父目录已上榜时不再重复列子目录）；all = 原样全显示 */
const levelMode = ref('top')

/**
 * 层级收敛：把「A 是最大、B 是 A 的子目录排第二」这类重复表示去掉。
 *
 * 规则：按层级从浅到深遍历，只要某行的**祖先**已经保留，就丢弃这一行。
 * 这样榜单里任意两行的路径不再存在包含关系，一个目录的涨跌只出现一次。
 * 注意它只影响展示，不改变后端返回的数据与总数统计。
 */
function collapseToTopLevel(rows) {
  const kept = []
  const byDepth = rows
    .slice()
    .sort((a, b) => a.rel.split('/').length - b.rel.split('/').length || Math.abs(b.delta || 0) - Math.abs(a.delta || 0))
  for (const r of byDepth) {
    const lp = r.rel.toLowerCase()
    if (kept.some((k) => lp.startsWith(k.rel.toLowerCase() + '/'))) continue
    kept.push(r)
  }
  // 恢复「按变化量降序」的展示顺序
  return kept.sort((a, b) => Math.abs(b.delta || 0) - Math.abs(a.delta || 0))
}

/** 按当前层级模式收敛一组榜单 */
function applyLevelMode(rows) {
  return levelMode.value === 'top' ? collapseToTopLevel(rows) : rows
}

// 同名目录探测：同一份榜单里出现多个同名末段时，行下方补一行完整相对路径
const dupNames = computed(() => {
  const counts = new Map()
  for (const d of grownRows.value.concat(shrunkRows.value)) {
    const n = (d.tail || '').toLowerCase()
    counts.set(n, (counts.get(n) || 0) + 1)
  }
  const dup = new Set()
  for (const [n, c] of counts) if (c > 1) dup.add(n)
  return dup
})
function needPath(d) {
  return dupNames.value.has((d.tail || '').toLowerCase())
}

/**
 * 同名时显示的「详细地址」：取父目录的绝对路径。
 *
 * 为什么不是相对路径：同名目录（比如两个 node_modules）的相对路径末段完全相同，
 * 只有父目录不同才能区分；而相对路径在顶层目录下往往就等于目录名本身，等于没写。
 */
function subPath(d) {
  const full = d.p || d.rel || ''
  const i = full.lastIndexOf('/')
  return i > 0 ? full.slice(0, i) : full
}
const grownRows = computed(() => applyLevelMode(scopeRows(diff.value?.grown)))
const shrunkRows = computed(() => applyLevelMode(scopeRows(diff.value?.shrunk)))
const rankMaxAll = computed(
  () => grownRows.value.concat(shrunkRows.value).reduce((m, d) => Math.max(m, Math.abs(d.delta || 0)), 0) || 1
)
const trendValues = computed(() => snaps.value.map((s) => s.totalSize))
function fmtDay(ts) {
  if (!ts) return '—'
  const d = new Date(ts * 1000)
  return (d.getMonth() + 1) + '月' + d.getDate() + '日'
}
</script>

<template>
  <div class="view gv">
    <div class="scroll-view">
      <div class="view-head">
        <h2>增长</h2>
        <span class="path" :title="currentPath">{{ currentPath || '未选择目录' }}</span>
        <span class="sp"></span>
        <div class="seg" role="group" aria-label="时间范围">
          <button v-for="d in RANGE_PRESETS" :key="d" :class="{ on: rangeMode === String(d) }" @click="rangeMode = String(d)">{{ d }} 天</button>
          <button :class="{ on: isCustom }" @click="rangeMode = 'custom'">自定义</button>
        </div>
        <div class="seg" title="层级收敛：父目录上榜后不再重复列它下面的子目录">
          <button :class="{ on: levelMode === 'top' }" @click="levelMode = 'top'">仅顶层</button>
          <button :class="{ on: levelMode === 'all' }" @click="levelMode = 'all'">全部层级</button>
        </div>
        <span v-if="isCustom" class="gv-custom">
          <input type="number" min="1" max="3650" v-model.number="customInput" title="1–3650 天" @keydown.enter.prevent="applyCustom" @blur="applyCustom" />
          <span class="section-note">天</span>
          <button class="btn ghost sm" @click="applyCustom">应用</button>
        </span>
        <button class="btn primary" :disabled="capturing || !currentPath" title="手动记录一份目录级快照" @click="captureNow">
          <span v-if="capturing" class="spinner" /><Icon v-else name="clock" :size="14" />记录快照
        </button>
        <button class="ibtn" :disabled="loading || diffing || !currentPath" title="重新读取目录快照并对比" @click="reload"><Icon name="refresh" /></button>
      </div>

      <div v-if="!currentPath" class="empty">
        <Icon name="folder" :size="26" />
        <span class="t">先扫描一个目录</span>
        <span class="hint">增长视图拿「历史快照」和「现在的扫描结果」做对比，所以要先有目录的结果。</span>
      </div>

      <div v-else-if="loading" class="empty">
        <span class="spinner" /><span class="t">正在读取目录快照…</span>
      </div>

      <div v-else-if="listError" class="empty">
        <Icon name="warn" :size="26" />
        <span class="t">读取目录快照失败</span>
        <span class="hint">{{ listError }}</span>
        <div class="chips">
          <button class="btn" @click="reload">重试</button>
          <button class="btn ghost" @click="captureNow">立即记录</button>
        </div>
      </div>

      <div v-else-if="!snaps.length" class="empty">
        <Icon name="clock" :size="26" />
        <span class="t">{{ newestStored ? '最近 ' + rangeDays + ' 天没有目录快照' : '这个目录还没有目录快照' }}</span>
        <span class="hint">
          <template v-if="newestStored">
            这个目录有 {{ allSnaps.length }} 份快照，但都在所选范围之外（最近一份 {{ formatDateTime(newestStored.scanTime) }}）。
            {{ RETENTION_NOTE }}；把范围放宽，或记录一份新的。
          </template>
          <template v-else>
            没有可对比的记录。先记录一份，之后每次扫描或记录都能比出「哪些目录变大了、哪些消失了」。
          </template>
        </span>
        <div class="chips">
          <button class="btn primary" :disabled="capturing" @click="captureNow">
            <span v-if="capturing" class="spinner" />立即记录
          </button>
          <button v-if="newestStored" class="btn" title="把时间范围放宽到 3650 天（全部历史）" @click="useAllHistory">按全部历史对比</button>
          <button class="btn ghost" @click="emit('refresh')">重新扫描</button>
        </div>
        <div v-if="newestStored" class="section-note">范围：{{ rangeDays }} 天 · 库里最后一份：{{ formatSize(newestStored.totalSize) }}</div>
      </div>

      <div v-else-if="!pairReady" class="empty">
        <Icon name="clock" :size="26" />
        <span class="t">只有 1 份快照，还不能对比</span>
        <span class="hint">目录级对比要「范围内起点 + 终点」两份：再跑一次扫描，或现在记录一份，就能看到这段时间里哪些目录变大了、哪些变小了。</span>
        <div class="chips">
          <button class="btn primary" :disabled="capturing" @click="captureNow"><span v-if="capturing" class="spinner" />记录一次快照</button>
          <button class="btn" @click="emit('refresh')">重新扫描</button>
        </div>
        <dl class="kv" style="margin-top:var(--s-3);text-align:left">
          <dt>记录于</dt><dd>{{ formatDateTime(singleSnap?.scanTime) }}</dd>
          <dt>总量</dt><dd>{{ formatSize(singleSnap?.totalSize || 0) }}</dd>
          <dt>目录 / 文件</dt><dd>{{ (singleSnap?.dirCount || 0).toLocaleString() }} / {{ (singleSnap?.fileCount || 0).toLocaleString() }}</dd>
        </dl>
      </div>

      <template v-else>
        <div class="hero-card" :class="netChange >= 0 ? 'up' : 'down'">
          <div>
            <div class="label">净变化 · {{ rangeDays }} 天</div>
            <div class="hero-num" :class="netChange >= 0 ? 'up' : 'down'" style="margin-top:8px">
              <b>{{ signed(netChange) }}</b>
            </div>
            <div class="sub">
              {{ formatSize(diff?.fromTotalSize ?? fromSnap?.totalSize ?? 0) }} →
              {{ formatSize(diff?.toTotalSize ?? toSnap?.totalSize ?? 0) }}
              <span class="muted">· {{ netPercent > 0 ? '+' : '' }}{{ netPercent.toFixed(1) }}%</span>
            </div>
            <div class="stats">
              <div class="stat"><div class="k">目录数</div><div class="v">{{ dirCountDelta > 0 ? '+' : '' }}{{ dirCountDelta.toLocaleString() }}</div></div>
              <div class="stat"><div class="k">变大</div><div class="v up">{{ grownTotal }}</div></div>
              <div class="stat"><div class="k">变小</div><div class="v down">{{ shrunkTotal }}</div></div>
            </div>
          </div>
          <div style="min-width:0">
            <Sparkline :values="trendValues" tone="auto" mark :pad="18" />
            <div class="spark-axis">
              <span>{{ fmtDay(fromSnap?.scanTime) }}</span>
              <span>{{ fmtDay(toSnap?.scanTime) }}</span>
            </div>
          </div>
        </div>

        <div v-if="diffError" class="note warn"><Icon name="warn" :size="14" />没能做目录对比：{{ diffError }}</div>
        <div v-if="diffing && !diff" class="empty" style="min-height:120px"><span class="spinner" /><span class="t">正在对比这两份快照…</span></div>

        <div v-else-if="diff" class="gv-grid">
          <div class="card">
            <div class="rank-sec">
              <h4>
                <Icon name="trend" :size="14" />变大
                <span class="pill up">{{ grownTotal }}</span>
                <span class="sp"></span>
                <span class="section-note" v-if="drillRoot">对比根：{{ midEllipsis(drillRoot, 40) }}</span>
                <template v-if="drillRoot">
                  <button class="btn ghost sm" title="在当前根下扫描这个目录" @click="gotoDrill">跳到该目录</button>
                  <button class="btn ghost sm" @click="resetDrill">返回全量</button>
                </template>
              </h4>
              <div v-if="!grownRows.length" class="section-note" style="padding:2px 0">
                <template v-if="drillRoot">这个目录下没有变大的条目：变化可能落在它的子目录之外，点「返回全量」看看。</template>
                <template v-else>这段时间没有目录变大——变化可能都发生在文件上（展开右侧「文件级明细」按文件看）。</template>
              </div>
              <div
                v-for="d in grownRows"
                :key="'g' + d.p"
                class="rankrow"
                :title="d.p + '\n点击：把这里设为新的对比根'"
                @click="drillInto(d)"
              >
                <Icon name="folder" :size="14" />
                <span class="relwrap">
                  <span class="rel" :title="d.rel"><span class="head">{{ d.head }}</span><span class="tail">{{ d.tail }}</span></span>
                  <span v-if="needPath(d)" class="sub" :title="d.p">{{ subPath(d) }}</span>
                </span>
                <span class="dv"><i class="grown" :style="{ width: (Math.abs(d.delta) / rankMaxAll) * 50 + '%' }" /></span>
                <span class="d up">{{ signedCompact(d.delta) }}</span>
                <span class="sizes">{{ formatSize(d.fromSize) }} → {{ formatSize(d.toSize) }}</span>
              </div>
            </div>

            <div class="rank-sec">
              <h4><Icon name="recycle" :size="14" />变小 <span class="pill down">{{ shrunkTotal }}</span></h4>
              <div v-if="!shrunkRows.length" class="section-note" style="padding:2px 0">这段时间没有目录变小。</div>
              <div
                v-for="d in shrunkRows"
                :key="'s' + d.p"
                class="rankrow"
                :title="d.p + '\n点击：把这里设为新的对比根'"
                @click="drillInto(d)"
              >
                <Icon name="folder" :size="14" />
                <span class="relwrap">
                  <span class="rel" :title="d.rel"><span class="head">{{ d.head }}</span><span class="tail">{{ d.tail }}</span></span>
                  <span v-if="needPath(d)" class="sub" :title="d.p">{{ subPath(d) }}</span>
                </span>
                <span class="dv"><i class="shrunk" :style="{ width: (Math.abs(d.delta) / rankMaxAll) * 50 + '%' }" /></span>
                <span class="d down">{{ signedCompact(d.delta) }}</span>
                <span class="sizes">{{ formatSize(d.fromSize) }} → {{ formatSize(d.toSize) }}</span>
              </div>
            </div>

            <div class="tfoot" style="border-top:1px solid var(--line);margin-top:var(--s-3);padding-left:0;padding-right:0;height:28px">
              <span class="section-note">上限 {{ limit }} · 变大 {{ grownRows.length }} / {{ grownTotal }} · 变小 {{ shrunkRows.length }} / {{ shrunkTotal }}</span>
              <span class="spacer" />
              <button v-if="canLoadMore" class="btn ghost sm" :disabled="diffing" @click="loadMore">加载更多（到 {{ DIFF_LIMIT_MAX }}）</button>
            </div>
          </div>

          <div class="gv-side">
            <div class="card">
              <button class="coll-head" @click="addedOpen = !addedOpen">
                <Icon :name="addedOpen ? 'down' : 'right'" :size="12" /><span>新增目录</span><span class="sp"></span>
                <span class="pill up">{{ addedRows.length }}</span>
              </button>
              <div v-if="addedOpen" class="coll-body">
                <div v-if="!addedRows.length" class="section-note">这段时间没有新出现的目录。</div>
                <div v-for="d in addedRows" :key="'a' + d.p" class="side-row" :title="d.p" @click="drillInto(d)">
                  <span class="k up">+{{ formatSizeCompact(d.toSize || d.delta) }}</span>
                  <span class="relwrap">
                    <span class="rel"><span class="head">{{ d.head }}</span><span class="tail">{{ d.tail }}</span></span>
                    <span v-if="needPath(d)" class="sub" :title="d.p">{{ subPath(d) }}</span>
                  </span>
                </div>
              </div>
            </div>

            <div class="card">
              <button class="coll-head" @click="removedOpen = !removedOpen">
                <Icon :name="removedOpen ? 'down' : 'right'" :size="12" /><span>消失目录</span><span class="sp"></span>
                <span class="pill down">{{ removedRows.length }}</span>
              </button>
              <div v-if="removedOpen" class="coll-body">
                <div v-if="!removedRows.length" class="section-note">这段时间没有消失的目录。</div>
                <div v-for="d in removedRows" :key="'r' + d.p" class="side-row" :title="d.p + '（已不存在）'" @click="drillInto(d)">
                  <span class="k down">−{{ formatSizeCompact(d.fromSize || d.delta) }}</span>
                  <span class="relwrap">
                    <span class="rel"><span class="head">{{ d.head }}</span><span class="tail">{{ d.tail }}</span></span>
                    <span v-if="needPath(d)" class="sub" :title="d.p">{{ subPath(d) }}</span>
                  </span>
                </div>
              </div>
            </div>

            <div class="card">
              <button class="coll-head" @click="openFileDetail">
                <Icon :name="detailOpen ? 'down' : 'right'" :size="12" /><span>文件级明细</span><span class="sp"></span>
                <span class="pill neutral">{{ fileDiffLabel || '次要' }}</span>
              </button>
              <div v-if="detailOpen" class="coll-body">
                <div class="chips" style="margin:0 0 var(--s-2)">
                  <button class="chip" :disabled="fileSaving" title="保存一份文件级快照（原有能力）" @click="saveFileSnapshot"><span v-if="fileSaving" class="spinner" />保存当前快照</button>
                  <button class="chip" :disabled="fileComparing" title="用上次快照对比现在的扫描结果" @click="compareFileNow"><span v-if="fileComparing" class="spinner" />立即对比</button>
                  <button class="chip" :disabled="fileComparing || fileSnaps.length < 2" @click="compareFilePair">对比最近两次</button>
                </div>
                <div class="section-note" style="margin-bottom:var(--s-2)">
                  <template v-if="fileLoading">正在读取…</template>
                  <template v-else-if="fileSnaps.length">文件级快照 {{ fileSnaps.length }} 份 · 最新 {{ formatDateTime(fileSnaps[0].scanTime) }}</template>
                  <template v-else>还没有文件级快照</template>
                </div>

                <div v-if="fileNote" class="note warn"><Icon name="warn" :size="12" />没能和快照对比：{{ fileNote }}</div>
                <div v-if="!fileDiff" class="section-note">还没有对比结果。</div>
                <div v-else-if="fileNoChange" class="section-note">与上次快照相比没有新增、删除或大小变化。</div>
                <template v-else>
                  <div class="label" style="margin:var(--s-2) 0 2px">新增 <span class="muted">{{ fileCounts.added }} 项 · +{{ formatSize(fileDiff.addedTotalSize || 0) }}</span></div>
                  <div v-for="i in fileDetail.added" :key="'fa' + i.path" class="side-row" :title="i.path" @click="openPath(i.path)">
                    <span class="k up">+{{ formatSizeCompact(i.size) }}</span>
                    <span class="p">{{ i.name }}</span>
                  </div>
                  <div v-if="!fileDetail.added.length" class="section-note">没有新增项。</div>
                  <div class="label" style="margin:var(--s-3) 0 2px">删除 <span class="muted">{{ fileCounts.removed }} 项 · −{{ formatSize(fileDiff.removedTotalSize || 0) }}</span></div>
                  <div v-for="i in fileDetail.removed" :key="'fr' + i.path" class="side-row" :title="i.path + '（已不存在）'">
                    <span class="k down">−{{ formatSizeCompact(i.size) }}</span>
                    <span class="p">{{ i.name }}</span>
                  </div>
                  <div v-if="!fileDetail.removed.length" class="section-note">没有删除项。</div>
                  <div class="label" style="margin:var(--s-3) 0 2px">修改 <span class="muted">{{ fileCounts.modified }} 项 · {{ signed(fileDiff.modifiedDelta || 0) }}</span></div>
                  <div v-for="i in fileDetail.modified" :key="'fm' + i.path" class="side-row" :title="i.path" @click="openPath(i.path)">
                    <span class="k" :class="i.delta > 0 ? 'up' : 'down'">{{ signedCompact(i.delta) }}</span>
                    <span class="p">{{ i.name }}</span>
                  </div>
                  <div v-if="!fileDetail.modified.length" class="section-note">没有修改项。</div>
                </template>
              </div>
            </div>
          </div>
        </div>

        <div v-else class="empty">
          <Icon name="warn" :size="26" />
          <span class="t">这两份快照对比不出结果</span>
          <span class="hint">{{ diffError || '后端返回了空的差异结果；可能其中一份已经超出保留期被清理。' }}</span>
          <div class="chips">
            <button class="btn" @click="reload">重试</button>
            <button class="btn primary" :disabled="capturing" @click="captureNow">再记录一份</button>
          </div>
        </div>
      </template>
    </div>
  </div>
</template>

<style scoped>
.gv-custom { display: inline-flex; align-items: center; gap: 5px; }
.gv-custom input {
  width: 64px; height: 24px; padding: 0 6px;
  background: var(--bg-0); border: 1px solid var(--line); border-radius: var(--r-2);
  color: var(--tx-0); font: 12px var(--font-mono);
}
.gv-custom input:focus { outline: none; border-color: var(--accent-text); }
</style>