<script setup>
import { ref, computed, watch, onMounted } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import Icon from './Icon.vue'
import { formatSize, formatSizeCompact, formatDateTime, formatError, normalizePath } from '../utils/format.js'
import { useToasts } from '../composables/useToasts.js'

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
const rangeMode = ref(String(DEFAULT_RANGE_DAYS))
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
const addedRows = computed(() => scopeRows(diff.value?.added))
const removedRows = computed(() => scopeRows(diff.value?.removed))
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
</script>

<template>
  <div class="gv">
    <div class="gv-head">
      <Icon name="up" :size="14" />
      <b>增长</b>
      <span class="section-note gv-path" :title="currentPath">{{ currentPath || '未选择目录' }}</span>

      <div class="seg gv-range" title="选范围内最早的一份与最新的一份做目录对比">
        <button v-for="d in RANGE_PRESETS" :key="d" :class="{ on: rangeMode === String(d) }" @click="rangeMode = String(d)">
          {{ d }} 天
        </button>
        <button :class="{ on: isCustom }" @click="rangeMode = 'custom'">自定义</button>
      </div>
      <span v-if="isCustom" class="gv-custom">
        <input
          class="mono"
          type="number"
          min="1"
          max="3650"
          v-model.number="customInput"
          title="1-3650 天"
          @keydown.enter.prevent="applyCustom"
          @blur="applyCustom"
        />
        <span class="section-note">天</span>
        <button class="btn ghost gv-mini" @click="applyCustom">应用</button>
      </span>

      <span class="spacer" />
      <button
        class="btn primary"
        :disabled="capturing || !currentPath"
        title="手动记录一份目录级快照（dir_history_capture），下一次记录/扫描就能对比出目录变化"
        @click="captureNow"
      >
        <span v-if="capturing" class="spinner" />记录一次快照
      </button>
      <button class="btn" :disabled="loading || diffing || !currentPath" title="重新读取目录快照并对比" @click="reload">
        <span v-if="loading" class="spinner" />刷新
      </button>
      <span class="section-note gv-meta">
        <template v-if="snaps.length">范围内 {{ snaps.length }} 份快照</template>
        <template v-else-if="allSnaps.length">范围内无快照 · 最近一份 {{ formatDateTime(newestStored?.scanTime) }}</template>
        <template v-else>暂无目录快照</template>
      </span>
    </div>

    <div v-if="!currentPath" class="gv-empty">
      <Icon name="folder" :size="26" />
      <div class="t">先扫描一个目录</div>
      <div class="hint">增长视图拿"历史快照"和"现在的扫描结果"做对比，所以要先有目录的结果。</div>
    </div>

    <div v-else-if="loading" class="gv-loading">
      <span class="spinner" /><span class="section-note">正在读取目录快照…</span>
    </div>

    <div v-else-if="listError" class="gv-empty">
      <Icon name="warn" :size="26" />
      <div class="t">读取目录快照失败</div>
      <div class="hint">{{ listError }}</div>
      <div class="gv-empty-actions">
        <button class="btn" @click="reload">重试</button>
        <button class="btn ghost" @click="captureNow">立即记录</button>
      </div>
    </div>

    <!-- 0 份：讲清楚为什么没有，并给"立即记录" -->
    <div v-else-if="!snaps.length" class="gv-empty">
      <Icon name="clock" :size="26" />
      <div class="t">{{ newestStored ? '最近 ' + rangeDays + ' 天没有目录快照' : '这个目录还没有目录快照' }}</div>
      <div class="hint">
        <template v-if="newestStored">
          这个目录有 {{ allSnaps.length }} 份快照，但都在所选时间范围之外（最近一份 {{ formatDateTime(newestStored.scanTime) }}）。
          {{ RETENTION_NOTE }}；把范围放宽，或记录一份新的。
        </template>
        <template v-else>
          没有可对比的记录，通常是：这个目录还没扫描/记录过，或者快照已经超出保留期被清理。
          先记录一份，之后每次扫描或记录都能比出「哪些目录变大了、哪些消失了」。
        </template>
      </div>
      <div class="gv-empty-actions">
        <button class="btn primary" :disabled="capturing" @click="captureNow">
          <span v-if="capturing" class="spinner" />立即记录
        </button>
        <button v-if="newestStored" class="btn" title="把时间范围放宽到 3650 天（全部历史）" @click="useAllHistory">按全部历史对比</button>
        <button class="btn ghost" @click="emit('refresh')">重新扫描</button>
      </div>
      <div v-if="newestStored" class="section-note">范围：{{ rangeDays }} 天 · 库里最后一份：{{ formatSize(newestStored.totalSize) }}</div>
    </div>

    <!-- 1 份：差一次记录就能对比 -->
    <div v-else-if="!pairReady" class="gv-empty">
      <Icon name="clock" :size="26" />
      <div class="t">只有 1 份快照，还不能对比</div>
      <div class="hint">
        目录级对比要"范围内起点 + 终点"两份：再跑一次扫描，或现在记录一份，就能看到这段时间里
        哪些目录变大了、哪些变小了、哪些是新出现的。
      </div>
      <div class="gv-empty-actions">
        <button class="btn primary" :disabled="capturing" @click="captureNow">
          <span v-if="capturing" class="spinner" />记录一次快照
        </button>
        <button class="btn" @click="emit('refresh')">重新扫描</button>
      </div>
      <dl class="kv gv-snapinfo">
        <dt>这份记录于</dt>
        <dd>{{ formatDateTime(singleSnap?.scanTime) }}</dd>
        <dt>总量</dt>
        <dd>{{ formatSize(singleSnap?.totalSize || 0) }}</dd>
        <dt>目录 / 文件</dt>
        <dd>{{ (singleSnap?.dirCount || 0).toLocaleString() }} / {{ (singleSnap?.fileCount || 0).toLocaleString() }}</dd>
      </dl>
    </div>

    <template v-else>
      <div class="gv-kpis">
        <div class="kpi">
          <div class="lbl">起点快照</div>
          <div class="v mono">{{ formatSize(diff?.fromTotalSize ?? fromSnap?.totalSize ?? 0) }}</div>
          <div class="sub">{{ formatDateTime(diff?.fromTime ?? fromSnap?.scanTime) }} · {{ (diff?.dirCountFrom ?? fromSnap?.dirCount ?? 0).toLocaleString() }} 个目录</div>
        </div>
        <div class="kpi">
          <div class="lbl">终点快照</div>
          <div class="v mono">{{ formatSize(diff?.toTotalSize ?? toSnap?.totalSize ?? 0) }}</div>
          <div class="sub">{{ formatDateTime(diff?.toTime ?? toSnap?.scanTime) }} · {{ (diff?.dirCountTo ?? toSnap?.dirCount ?? 0).toLocaleString() }} 个目录</div>
        </div>
        <div class="kpi net" :class="{ up: netChange > 0, down: netChange < 0 }">
          <div class="lbl">净变化 · {{ rangeDays }} 天</div>
          <div class="v mono">{{ signed(netChange) }}</div>
          <div class="sub">{{ netPercent > 0 ? '+' : '' }}{{ netPercent.toFixed(1) }}%</div>
        </div>
        <div class="kpi">
          <div class="lbl">目录数变化</div>
          <div class="v mono">{{ dirCountDelta > 0 ? '+' : '' }}{{ dirCountDelta.toLocaleString() }}</div>
          <div class="sub"><span class="c-bad">+{{ addedTotal }}</span> 新增 · <span class="c-ok">-{{ removedTotal }}</span> 消失</div>
        </div>
      </div>

      <div v-if="diffError" class="gv-note">
        <Icon name="warn" :size="12" />
        <span>没能做目录对比：{{ diffError }}</span>
      </div>

      <div v-if="diffing && !diff" class="gv-loading"><span class="spinner" /><span class="section-note">正在对比这两份快照…</span></div>

      <div v-else-if="diff" class="gv-grid">
        <div class="card gv-rank">
          <div class="gv-rank-head">
            <h4>目录变化榜</h4>
            <div class="seg gv-dirseg">
              <button :class="{ on: listDir === 'grown' }" @click="listDir = 'grown'">变大 {{ grownTotal }}</button>
              <button :class="{ on: listDir === 'shrunk' }" @click="listDir = 'shrunk'">变小 {{ shrunkTotal }}</button>
            </div>
            <span class="section-note gv-rank-note">{{ drillRoot ? '对比根：' + midEllipsis(drillRoot, 44) : '相对当前根 · 按 |Δ| 降序' }}</span>
            <span class="spacer" />
            <template v-if="drillRoot">
              <button class="btn ghost gv-mini" title="在当前根下扫描这个目录" @click="gotoDrill">跳到该目录</button>
              <button class="btn ghost gv-mini" @click="resetDrill">返回全量</button>
            </template>
          </div>

          <div class="rank-body">
            <div v-if="!rankRows.length" class="section-note rank-empty">
              <template v-if="drillRoot">
                这个目录下没有{{ listDir === 'grown' ? '变大' : '变小' }}的条目：变化可能落在它的子目录之外，点「返回全量」看看。
              </template>
              <template v-else-if="listDir === 'grown'">
                这段时间没有目录变大——变化可能都发生在文件上（展开右侧「文件级明细」按文件看）。
              </template>
              <template v-else>这段时间没有目录变小。</template>
            </div>
            <div v-else class="rank-rows">
              <div v-for="d in rankRows" :key="d.p" class="rankrow" :title="d.p + '\n点击：把这里设为新的对比根'" @click="drillInto(d)">
                <Icon name="folder" :size="12" />
                <span class="rel mono" :title="d.rel"><span class="head">{{ d.head }}</span><span class="tail">{{ d.tail }}</span></span>
                <span class="badge mono" :class="d.delta > 0 ? 'bad' : 'ok'">{{ signedCompact(d.delta) }}</span>
                <span class="track"><i :class="listDir" :style="{ width: (Math.abs(d.delta) / rankMax) * 100 + '%' }" /></span>
                <span class="sizes mono">{{ formatSizeCompact(d.fromSize) }} → {{ formatSizeCompact(d.toSize) }}</span>
              </div>
            </div>
          </div>

          <div class="rank-foot">
            <span class="section-note">
              <template v-if="drillRoot">对比根内 {{ rankRows.length }} 条（共 {{ listDir === 'grown' ? grownTotal : shrunkTotal }} 条）</template>
              <template v-else>共 {{ listDir === 'grown' ? grownTotal : shrunkTotal }} 条</template>
              · 上限 {{ limit }}
            </span>
            <span class="spacer" />
            <button v-if="canLoadMore" class="btn ghost gv-mini" :disabled="diffing" @click="loadMore">
              加载更多（到 {{ DIFF_LIMIT_MAX }}）
            </button>
          </div>
        </div>

        <div class="gv-side">
          <div class="card gv-coll">
            <div class="gv-coll-head" @click="addedOpen = !addedOpen">
              <Icon :name="addedOpen ? 'down' : 'right'" :size="10" />
              <b>新增目录</b>
              <span class="badge bad">{{ addedRows.length }}</span>
              <span class="section-note">这次才出现</span>
            </div>
            <div v-if="addedOpen" class="coll-body">
              <div v-if="!addedRows.length" class="section-note coll-empty">这段时间没有新出现的目录。</div>
              <div v-for="d in addedRows" :key="'a' + d.p" class="side-row" :title="d.p + '\n点击：把这里设为新的对比根'" @click="drillInto(d)">
                <span class="k c-bad mono">+{{ formatSizeCompact(d.toSize || d.delta) }}</span>
                <Icon name="folder" :size="11" />
                <span class="rel mono" :title="d.rel"><span class="head">{{ d.head }}</span><span class="tail">{{ d.tail }}</span></span>
              </div>
            </div>
          </div>

          <div class="card gv-coll">
            <div class="gv-coll-head" @click="removedOpen = !removedOpen">
              <Icon :name="removedOpen ? 'down' : 'right'" :size="10" />
              <b>消失目录</b>
              <span class="badge ok">{{ removedRows.length }}</span>
              <span class="section-note">这次不见了</span>
            </div>
            <div v-if="removedOpen" class="coll-body">
              <div v-if="!removedRows.length" class="section-note coll-empty">这段时间没有消失的目录。</div>
              <div v-for="d in removedRows" :key="'r' + d.p" class="side-row" :title="d.p + '（已不存在）'" @click="drillInto(d)">
                <span class="k c-ok mono">-{{ formatSizeCompact(d.fromSize || d.delta) }}</span>
                <Icon name="folder" :size="11" />
                <span class="rel mono" :title="d.rel"><span class="head">{{ d.head }}</span><span class="tail">{{ d.tail }}</span></span>
              </div>
            </div>
          </div>

          <div class="card gv-coll gv-file">
            <div class="gv-coll-head" @click="openFileDetail">
              <Icon :name="detailOpen ? 'down' : 'right'" :size="10" />
              <b>文件级明细</b>
              <span class="section-note">{{ fileDiffLabel || '按文件看变化（次要）' }}</span>
            </div>

            <div v-if="detailOpen" class="coll-body file-body">
              <!-- 上一轮的三个入口原样保留，只是从"主视觉"降到这里：保存/立即对比/对比最近两次 -->
              <div class="file-tools">
                <button class="btn ghost gv-mini" :disabled="fileSaving" title="保存一份文件级快照（原有能力）" @click="saveFileSnapshot">
                  <span v-if="fileSaving" class="spinner" />保存当前快照
                </button>
                <button class="btn ghost gv-mini" :disabled="fileComparing" title="用上次快照对比现在的扫描结果" @click="compareFileNow">
                  <span v-if="fileComparing" class="spinner" />立即对比
                </button>
                <button class="btn ghost gv-mini" :disabled="fileComparing || fileSnaps.length < 2" @click="compareFilePair">对比最近两次</button>
              </div>
              <div class="section-note file-meta">
                <template v-if="fileLoading">正在读取…</template>
                <template v-else-if="fileSnaps.length">文件级快照 {{ fileSnaps.length }} 份 · 最新 {{ formatDateTime(fileSnaps[0].scanTime) }}</template>
                <template v-else>还没有文件级快照</template>
              </div>

              <div v-if="fileNote" class="gv-note">
                <Icon name="warn" :size="12" />
                <span>没能和快照对比：{{ fileNote }}</span>
              </div>

              <div v-if="!fileDiff" class="section-note">还没有对比结果。</div>
              <div v-else-if="fileNoChange" class="section-note">与上次快照相比没有新增、删除或大小变化。</div>
              <div v-else class="file-groups">
                <div class="dgroup">
                  <div class="dh"><span class="c-bad">新增</span><span class="cnt">{{ fileCounts.added }} 项 · +{{ formatSize(fileDiff.addedTotalSize || 0) }}</span></div>
                  <div v-for="i in fileDetail.added" :key="'a' + i.path" class="drow" :title="i.path" @click="openPath(i.path)">
                    <span class="k c-bad mono">+{{ formatSizeCompact(i.size) }}</span>
                    <Icon :name="i.isDir ? 'folder' : 'file'" :size="11" />
                    <span class="p">{{ i.name }}</span>
                  </div>
                  <div v-if="!fileDetail.added.length" class="section-note">没有新增项。</div>
                </div>
                <div class="dgroup">
                  <div class="dh"><span class="c-ok">删除</span><span class="cnt">{{ fileCounts.removed }} 项 · -{{ formatSize(fileDiff.removedTotalSize || 0) }}</span></div>
                  <div v-for="i in fileDetail.removed" :key="'r' + i.path" class="drow" :title="i.path + '（已不存在）'">
                    <span class="k c-ok mono">-{{ formatSizeCompact(i.size) }}</span>
                    <Icon :name="i.isDir ? 'folder' : 'file'" :size="11" />
                    <span class="p">{{ i.name }}</span>
                  </div>
                  <div v-if="!fileDetail.removed.length" class="section-note">没有删除项。</div>
                </div>
                <div class="dgroup">
                  <div class="dh"><span class="c-warn">修改</span><span class="cnt">{{ fileCounts.modified }} 项 · {{ signed(fileDiff.modifiedDelta || 0) }}</span></div>
                  <div v-for="i in fileDetail.modified" :key="'m' + i.path" class="drow" :title="i.path" @click="openPath(i.path)">
                    <span class="k mono" :class="i.delta > 0 ? 'c-bad' : 'c-ok'">{{ signedCompact(i.delta) }}</span>
                    <Icon :name="i.isDir ? 'folder' : 'file'" :size="11" />
                    <span class="p">{{ i.name }}</span>
                  </div>
                  <div v-if="!fileDetail.modified.length" class="section-note">没有修改项。</div>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>

      <div v-else class="gv-empty">
        <Icon name="warn" :size="26" />
        <div class="t">这两份快照对比不出结果</div>
        <div class="hint">{{ diffError || '后端返回了空的差异结果；可能其中一份已经超出保留期被清理。' }}</div>
        <div class="gv-empty-actions">
          <button class="btn" @click="reload">重试</button>
          <button class="btn primary" :disabled="capturing" @click="captureNow">再记录一份</button>
        </div>
      </div>
    </template>
  </div>
</template>

<style scoped>
/* 主区域容器：自己滚动，不挤压右栏和目录树 */
.gv { flex: 1; min-height: 0; overflow: auto; padding: 10px 12px 14px; display: flex; flex-direction: column; gap: 10px; }
.gv-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.gv-head svg { color: var(--accent); }
.gv-head b { font-size: 12.5px; color: var(--tx-0); }
.gv-path { max-width: 300px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); }
.gv-head .spacer { flex: 1; }
.gv-meta { white-space: nowrap; }
.gv-custom { display: inline-flex; align-items: center; gap: 5px; }
.gv-custom input {
  width: 62px; height: 22px; padding: 0 6px; background: var(--bg-0);
  border: 1px solid var(--bd-0); border-radius: var(--r); color: var(--tx-0); font: 11.5px var(--font-mono);
}
.gv-custom input:focus { outline: none; border-color: var(--accent); }
.gv-mini { height: 20px; padding: 0 7px; font-size: 11px; }
.gv-range button { padding: 4px 8px; }

.gv-loading { display: flex; align-items: center; gap: 8px; padding: 16px 2px; }

/* 空态：主区域中央一块，和文件表的 .empty-state 同一种语汇 */
.gv-empty {
  flex: 1; min-height: 220px; display: flex; flex-direction: column; align-items: center; justify-content: center;
  gap: 9px; color: var(--tx-2); padding: 30px 20px;
}
.gv-empty svg { width: 26px; height: 26px; color: var(--tx-3); }
.gv-empty .t { color: var(--tx-1); font-size: 13px; }
.gv-empty .hint { font-size: 11.5px; color: var(--tx-3); max-width: 560px; text-align: center; line-height: 1.9; }
.gv-empty-actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; justify-content: center; }
.gv-snapinfo {
  margin-top: 6px; padding: 8px 10px; background: var(--bg-1);
  border: 1px solid var(--bd-0); border-radius: var(--r); min-width: 320px;
}

.gv-kpis { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 8px; }
.kpi { background: var(--bg-1); border: 1px solid var(--bd-0); border-radius: var(--r); padding: 7px 10px; min-width: 0; }
.kpi .lbl { font-size: 10.5px; color: var(--tx-3); letter-spacing: .4px; text-transform: uppercase; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.kpi .v { font-size: 17px; color: var(--tx-0); margin: 3px 0 1px; }
.kpi .sub { font-size: 10.5px; color: var(--tx-3); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.kpi.net.up .v { color: var(--bad); }
.kpi.net.down .v { color: var(--ok); }

.c-bad { color: var(--bad); }
.c-ok { color: var(--ok); }
.c-warn { color: var(--warn); }

.gv-note { display: flex; align-items: center; gap: 6px; color: var(--warn); font-size: 11.5px; }
.gv-note svg { flex: 0 0 12px; }

/* 主区域高度大：两栏撑满剩余高度，榜内自己滚动，否则内容少的目录会留一大片空背景 */
.gv-grid { display: grid; grid-template-columns: minmax(0, 1.35fr) minmax(0, 1fr); gap: 10px; align-items: stretch; flex: 1 1 auto; min-height: 0; }
.card { background: var(--bg-1); border: 1px solid var(--bd-0); border-radius: var(--r); padding: 8px 10px 10px; min-width: 0; }
.card h4 {
  margin: 0; font-size: 10.5px; font-weight: 600; color: var(--tx-3);
  letter-spacing: .6px; text-transform: uppercase; white-space: nowrap;
}

.gv-rank { display: flex; flex-direction: column; min-height: 0; }
.gv-rank-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding-bottom: 7px; }
.gv-rank-head .spacer { flex: 1; }
.gv-dirseg button { padding: 3px 8px; font-size: 11px; }
.gv-dirseg button.on { background: var(--accent-dim); color: var(--accent-tx); }
.gv-rank-note { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; text-transform: none; letter-spacing: 0; }
.rank-body { flex: 1 1 auto; min-height: 0; overflow: auto; }
.rank-empty { padding: 10px 2px; }
.rank-rows { display: flex; flex-direction: column; gap: 2px; }
.rankrow {
  display: flex; align-items: center; gap: 8px; height: 24px; padding: 0 3px;
  border-radius: 2px; cursor: pointer; color: var(--tx-1);
}
.rankrow:hover { background: var(--hover); color: var(--tx-0); }
.rankrow svg { color: var(--tx-3); flex: 0 0 12px; }
/* 路径：前缀可截断、末段不截断（视觉上就是"中间省略"），否则一律砍结尾时
   一屏里的行全变成同一个前缀，认不出是哪个文件夹 */
.rankrow .rel { flex: 1 1 auto; min-width: 0; display: flex; font-size: 11.5px; white-space: nowrap; }
.rankrow .rel .head { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
.rankrow .rel .tail { flex: 0 0 auto; }
.rankrow .badge { flex: 0 0 auto; min-width: 58px; justify-content: flex-end; }
.rankrow .track { flex: 0 0 86px; height: 7px; background: var(--bg-3); border-radius: 2px; overflow: hidden; }
.rankrow .track i { display: block; height: 100%; }
.rankrow .track i.grown { background: var(--heat-4); }
.rankrow .track i.shrunk { background: var(--heat-2); }
.rankrow .sizes { flex: 0 0 118px; text-align: right; color: var(--tx-3); font-size: 10.5px; white-space: nowrap; }
.rank-foot { flex: 0 0 auto; display: flex; align-items: center; gap: 8px; padding-top: 7px; margin-top: 4px; border-top: 1px solid var(--bd-0); }
.rank-foot .spacer { flex: 1; }

.gv-side { display: flex; flex-direction: column; gap: 10px; min-height: 0; overflow: auto; padding-right: 2px; }
.gv-coll { flex: 0 0 auto; }
.gv-coll-head { display: flex; align-items: center; gap: 7px; flex-wrap: wrap; row-gap: 4px; cursor: pointer; color: var(--tx-2); }
.gv-coll-head:hover { color: var(--tx-0); }
.gv-coll-head svg { color: var(--tx-3); flex: 0 0 10px; }
/* 标题不参与压缩：210px 宽的右栏里它一旦换行，"文件级明细"会断成两行 */
.gv-coll-head b { font-size: 11.5px; color: var(--tx-1); font-weight: 600; white-space: nowrap; flex: 0 0 auto; }
.gv-coll-head .btn { flex: 0 0 auto; }
.gv-coll-head .spacer { flex: 1; }
.gv-coll-head .section-note { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.coll-body { margin-top: 6px; max-height: 232px; overflow: auto; }
.coll-empty { padding: 2px 0 4px; }
.side-row {
  display: flex; align-items: center; gap: 7px; height: 21px; padding: 0 2px; border-radius: 2px;
  cursor: pointer; color: var(--tx-1);
}
.side-row:hover { background: var(--hover); color: var(--tx-0); }
.side-row svg { color: var(--tx-3); flex: 0 0 11px; }
.side-row .k { flex: 0 0 52px; text-align: right; font-size: 10.5px; }
.side-row .rel { flex: 1 1 auto; min-width: 0; display: flex; font-size: 11px; white-space: nowrap; }
.side-row .rel .head { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
.side-row .rel .tail { flex: 0 0 auto; }

.gv-file { display: flex; flex-direction: column; min-height: 0; }
.file-body { max-height: none; }
.file-tools { display: flex; align-items: center; gap: 6px; margin-bottom: 4px; flex-wrap: wrap; }
.file-meta { margin-bottom: 6px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.file-groups { display: flex; flex-direction: column; gap: 8px; }
.dgroup { border-top: 1px solid var(--bd-0); padding-top: 6px; }
.dgroup:first-child { border-top: 0; padding-top: 0; }
.dh { display: flex; align-items: baseline; gap: 8px; font-size: 11px; margin-bottom: 3px; }
.dh .cnt { color: var(--tx-3); font-size: 10.5px; }
.drow { display: flex; align-items: center; gap: 7px; height: 21px; padding: 0 2px; border-radius: 2px; cursor: pointer; color: var(--tx-1); }
.drow:hover { background: var(--hover); color: var(--tx-0); }
.drow svg { color: var(--tx-3); flex: 0 0 11px; }
.drow .k { flex: 0 0 62px; text-align: right; font-size: 10.5px; }
.drow .p { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); font-size: 11px; }

/* 断点顺序与整体一致：先让右栏收缩，主区域变窄后这里再改单列，不和顶栏抢宽度 */
@media (max-width: 1100px) {
  .gv-kpis { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .gv-grid { grid-template-columns: minmax(0, 1fr); flex: 0 0 auto; }
  .rank-body, .coll-body, .gv-side { overflow: visible; max-height: none; }
  .rankrow .sizes { flex: 0 0 auto; }
}
@media (max-width: 620px) {
  .rankrow .track { flex: 0 0 48px; }
  .rankrow .sizes { display: none; }
  .gv-path { max-width: 160px; }
}
</style>
