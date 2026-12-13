<script setup>
import { ref, reactive, computed, watch, watchEffect, onMounted, onUnmounted, nextTick } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

import CommandBar from './components/CommandBar.vue'
import SettingsPanel from './components/SettingsPanel.vue'
import IconRail from './components/IconRail.vue'
import DirTree from './components/DirTree.vue'
import FileTable from './components/FileTable.vue'
import GrowthView from './components/GrowthView.vue'
import ReclaimView from './components/ReclaimView.vue'
import RightPanel from './components/RightPanel.vue'
import StatusBar from './components/StatusBar.vue'
import Treemap from './components/Treemap.vue'
import SearchResults from './components/SearchResults.vue'
import CommandPalette from './components/CommandPalette.vue'
import ContextMenu from './components/ContextMenu.vue'
import UiModal from './components/UiModal.vue'
import Toasts from './components/Toasts.vue'
import Icon from './components/Icon.vue'
import ChangeStream from './components/ChangeStream.vue'

import { useTheme } from './composables/useTheme.js'
import { useToasts } from './composables/useToasts.js'
import { useGlobalSearch } from './composables/useGlobalSearch.js'
import { settings } from './composables/useSettings.js'
import { checkUpdate, currentVersion, updateState } from './utils/updateCheck.js'
import { formatSize, formatDateTime, formatRelative, formatError, getParentPath, normalizePath, accessTimeReliable } from './utils/format.js'
import { searchGlobal } from './utils/globalSearchApi.js'

/* ── 状态 ───────────────────────────────────────────────── */
const currentPath = ref('')
const items = ref([])
const totalItems = ref(0)
const totalSize = ref(0)
const fileCount = ref(0)
const dirCount = ref(0)
const topFiles = ref([])
const scanTime = ref(0)
const cacheSource = ref('')
const mftAvailable = ref(false)
const isAdmin = ref(false)
const loading = ref(false)
const filter = ref('')
/* 排序 / 分页的初始值来自用户设置（设置面板可改，见 useSettings.js） */
const SORT_MAP = {
  'size-desc': { column: 'size', direction: 'desc' },
  'size-asc': { column: 'size', direction: 'asc' },
  'name-asc': { column: 'name', direction: 'asc' },
  'mtime-desc': { column: 'mtime', direction: 'desc' },
}
const sortFromSettings = () => SORT_MAP[settings.files.sort] || SORT_MAP['size-desc']
const sortConfig = ref(sortFromSettings())
const page = ref(1)
const pageSize = ref(settings.files.pageSize)

/** 设置 → DOM 属性（图标颜色 / 行密度）+ 分页、排序联动 */
watchEffect(() => {
  const root = document.documentElement
  root.dataset.icons = settings.appearance.icons
  root.dataset.density = settings.appearance.density
})
watch(() => settings.files.pageSize, (n) => {
  pageSize.value = n
  page.value = 1
  if (currentPath.value) loadPage()
})
watch(() => settings.files.sort, () => {
  sortConfig.value = sortFromSettings()
  page.value = 1
  if (currentPath.value) loadPage()
})

/** 文件视图内部的显示方式（list / map）：热图已降级到这里，不再与主视图平级 */
const view = ref('list')
/** 主视图：files = 文件表，growth = 增长，reclaim = 可回收。
 *  最左侧 IconRail 控制它（Ctrl+1/2/3）；view 只描述"文件视图里怎么画"。 */
const mainView = ref('files')
/** 右栏当前标签：检查 / 大文件 / 增长 / 重复 / 快照 / 开发 */
const panelTab = ref('item')
const selectedItem = ref(null)
const treeVisible = ref(true)
/** 右栏（六标签工作区）是否展开；折叠后列宽 0，列表占满 */
const panelVisible = ref(true)
const paletteOpen = ref(false)
const diagnosticsOpen = ref(false)
const diagnosticsText = ref('')
const aboutOpen = ref(false)
/** 关闭主窗口的确认框：后端按 ui-prefs 决定「询问」，它会发 close-requested 让这里弹选择 */
const closeAskOpen = ref(false)
/** 勾选后写入后端偏好，下次关闭不再询问 */
const closeRemember = ref(false)
const closeBusy = ref(false)
const snapshotCount = ref(0)
const scanPhase = ref({ phase: '', message: '' })
const history = ref([])
const navStack = ref([])
const navIndex = ref(-1)

const ctx = reactive({ open: false, x: 0, y: 0, items: [], target: null })

/* ── 全局搜索（工具栏回车 / 命令面板 / 右键"全局搜索同名文件"） ── */
const searchQuery = ref('')
const searchResults = ref([])
const searching = ref(false)
const searchElapsed = ref(0)
const searchTotal = ref(0)
const searchTruncated = ref(false)
/** 命中总数被后端封顶（显示「N+」而不是精确值） */
const searchTotalCapped = ref(false)
const searchLoadingMore = ref(false)
const searchExporting = ref(false)
/* MCP（AI 客户端接入）状态与配置 */
const mcpStatus = ref(null)
const mcpConfigOpen = ref(false)
const settingsOpen = ref(false)
const mcpSettings = ref(null)
const mcpPortDraft = ref(47821)
const mcpApplying = ref(false)
const mcpConfigHttp = ref('')
const mcpConfigStdio = ref('')
const mcpUrl = ref('')
const paletteSeed = ref('')

/** 每页加载条数（"加载更多"步长） */
const SEARCH_PAGE = 1000
/** 导出上限：避免一次性把几十万条塞进内存/CSV */
const SEARCH_EXPORT_MAX = 50000

/** 搜索请求序号：只接受"最新一次"请求的响应（写法同 CommandPalette.vue 的 seq）。
 *  旧实现没有守卫：先搜 A 再搜 B 时，A 的慢响应回来会覆盖 B 的结果；
 *  "加载更多"与会话中新的基础搜索交错时，旧查询的下一页还会被拼到新结果后面。 */
let searchSeq = 0

async function runGlobalSearch(q, { append = false } = {}) {
  const query = (q || '').trim()
  if (!query) {
    toasts.warn('请输入搜索关键字')
    return
  }
  if (!append) {
    // 搜索结果画在文件视图里：从增长/可回收发起全盘搜索时必须先切回去，
    // 否则结果写进了 view 却没有任何区域渲染它。
    mainView.value = 'files'
    view.value = 'search'
    searchQuery.value = query
    searchResults.value = []
    searchTotal.value = 0
    searchTruncated.value = false
  searchTotalCapped.value = false
  }
  // 序号必须发请求前自增并留住：响应回来时才发现不是最新，整份丢弃
  const my = ++searchSeq
  // offset 固化在"发起时"：等响应回来再读 results.length，期间可能已被别的请求改写
  const offset = append ? searchResults.value.length : 0
  if (append) {
    searchLoadingMore.value = true
  } else {
    // 新的基础搜索结果与在飞的"加载更多"无关：那条请求已被 seq 作废、不会再自己收尾，
    // 这里顺手清掉它的 loading 标志，避免列表在"正在搜索"的同时还挂着分页 spinner
    searchLoadingMore.value = false
    searching.value = true
  }

  const t0 = performance.now()
  try {
    const res = await searchGlobal(query, { limit: SEARCH_PAGE, offset })
    // 过期响应连提示都不能弹：旧查询的"索引未就绪/无匹配"会盖掉新查询的结论
    if (my !== searchSeq) return
    // 用户设置：是否包含目录、结果排序（相关度沿用后端打分）
    const rows = (res.results || []).filter((r) => settings.search.includeDirs || !r.isDir)
    if (!append) {
      if (settings.search.sort === 'size') rows.sort((a, b) => b.size - a.size)
      else if (settings.search.sort === 'name') rows.sort((a, b) => a.name.localeCompare(b.name))
    }
    if (append) searchResults.value = searchResults.value.concat(rows)
    else searchResults.value = rows
    searchTotal.value = res.total
    searchTruncated.value = res.truncated
    searchTotalCapped.value = !!res.totalCapped
    searchElapsed.value = Math.round(performance.now() - t0)

    if (!res.ready) {
      toasts.warn('全局索引尚未就绪，正在后台构建，稍后重试')
      gs.ensureIndex().catch(() => {})
    } else if (!append && !res.results.length && res.indexSize) {
      toasts.info('索引中有 ' + res.indexSize.toLocaleString() + ' 项，但没有匹配“' + query + '”；'
        + '索引是构建时的快照，新建的文件需重建索引或先扫描其所在目录')
    }
  } catch (e) {
    if (my !== searchSeq) return
    const msg = formatError(e)
    toasts.err('搜索失败：' + msg)
    if (/索引|index/i.test(msg)) gs.ensureIndex().catch(() => {})
  } finally {
    // 只有最新请求能收起 loading：否则旧请求结束会把新请求的"正在搜索"提前灭掉
    if (my === searchSeq) {
      searching.value = false
      searchLoadingMore.value = false
    }
  }
}

/** 加载下一页搜索结果 */
function loadMoreSearch() {
  if (searchLoadingMore.value || !searchTruncated.value) return
  runGlobalSearch(searchQuery.value, { append: true })
}

/** 导出全部命中（上限 5 万条）为 CSV */
async function exportSearchCsv() {
  const query = searchQuery.value
  if (!query) return
  searchExporting.value = true
  try {
    const want = Math.min(searchTotal.value || SEARCH_EXPORT_MAX, SEARCH_EXPORT_MAX)
    const res = await searchGlobal(query, { limit: Math.max(1, want), offset: 0 })
    const rows = res.results
    if (!rows.length) {
      toasts.warn('没有可导出的结果')
      return
    }
    const esc = (v) => `"${String(v ?? '').replace(/"/g, '""')}"`
    const lines = ['名称,大小(字节),类型,修改时间,完整路径']
    for (const r of rows) {
      lines.push([esc(r.name), r.size, r.isDir ? '目录' : '文件', esc(formatDateTime(r.mtime)), esc(r.path)].join(','))
    }
    const blob = new Blob(['\ufeff' + lines.join('\r\n')], { type: 'text/csv;charset=utf-8' })

    const a = document.createElement('a')
    const url = URL.createObjectURL(blob)
    a.href = url
    a.download = `flashdir-search-${Date.now()}.csv`
    a.click()
    // 旧实现在 a.click() 后立刻 revokeObjectURL：下载线程可能还没把 blob 读完，
    // 大文件会被截断。延迟释放（且释放 createObjectURL 的原始 url，而非 a.href 的规范化结果）。
    setTimeout(() => URL.revokeObjectURL(url), 60_000)
    toasts.ok(
      '已导出 ' + rows.length.toLocaleString() + ' 条' +
      (res.total > rows.length ? '（共 ' + res.total.toLocaleString() + ' 条，已达上限 ' + SEARCH_EXPORT_MAX.toLocaleString() + '）' : '')
    )
  } catch (e) {
    toasts.err('导出失败：' + formatError(e))
  } finally {
    searchExporting.value = false
  }
}

function openSearchResult(path) {
  invoke('open_path', { path }).catch((e) => toasts.err('打开失败：' + formatError(e)))
}

const { mode: themeMode, cycle: cycleTheme } = useTheme()
const toasts = useToasts()
const gs = useGlobalSearch()

const volumes = ref([])
const currentDrive = computed(() => {
  const m = (currentPath.value || '').match(/^([A-Za-z]):/)
  return m ? m[1].toUpperCase() : ''
})
/** 只有走 USN 增量校验过的结果才算"USN 已校验"。
 *  'scan' 是全新全量扫描（管理员下的 MFT 直读也算这条）：它的缓存还没有已校验 USN，
 *  刷新仍依赖 mtime，把 'scan' 算进来会让管理员+目录遍历也亮绿点、误导用户。 */
const USN_VERIFIED_SOURCES = ['usn', 'usn-disk', 'usn-unchanged']
const usnVerified = computed(() =>
  mftAvailable.value && USN_VERIFIED_SOURCES.includes(cacheSource.value)
)
const parentTotal = computed(() => totalSize.value)
const scopeLabel = computed(() => (currentDrive.value ? currentDrive.value + ': ' : ''))
// 访问时间是否可信：与 FileTable 用同一个判定函数，避免两个组件对同一份数据
// 给出矛盾结论（此前这里硬编码 true，检查器永远显示 atime，而文件表会标注"(未启用)"）。
const accessReliable = computed(() => accessTimeReliable(items.value))

/**
 * 是否已扫描过。
 * 没有扫描过时"MFT 直读 / 目录遍历"这两态没有结果可依据，状态栏必须按**能力**显示，
 * 否则管理员一启动就会被标成"目录遍历"（旧实现只看上次扫描结果，未扫描即 false）。
 */
const hasScanned = computed(() => items.value.length > 0 || !!currentPath.value)

async function loadMcpStatus() {
  try {
    mcpStatus.value = await invoke('get_mcp_status')
  } catch (e) {
    mcpStatus.value = null // 未编译 MCP 特性时静默隐藏
  }
}

async function openSettings() {
  settingsOpen.value = true
  try {
    const st = await invoke('get_mcp_settings')
    mcpSettings.value = st
    mcpPortDraft.value = st.port
  } catch (e) {
    toasts.err('读取设置失败：' + formatError(e))
  }
}

async function applyMcpSettings(patch = {}) {
  mcpApplying.value = true
  try {
    const enabled = patch.enabled !== undefined ? patch.enabled : !!mcpSettings.value?.enabled
    const port = patch.port !== undefined ? patch.port : Number(mcpPortDraft.value)
    const st = await invoke('set_mcp_settings', { enabled, port })
    mcpSettings.value = st
    mcpPortDraft.value = st.port
    await loadMcpStatus()
    toasts.ok(enabled ? `MCP 端点已启用（端口 ${st.port}）` : 'MCP 端点已关闭')
  } catch (e) {
    toasts.err('应用设置失败：' + formatError(e))
  } finally {
    mcpApplying.value = false
  }
}

async function openMcpConfig() {
  mcpConfigOpen.value = true
  mcpConfigHttp.value = '正在获取…'
  try {
    const cfg = await invoke('get_mcp_config')
    mcpConfigHttp.value = cfg.configHttp || ''
    mcpConfigStdio.value = cfg.configStdio || ''
    mcpUrl.value = cfg.url || ''
  } catch (e) {
    mcpConfigHttp.value = '获取失败：' + formatError(e)
  }
}

/* ── 卷信息 ─────────────────────────────────────────────── */
async function refreshVolumes() {
  try {
    volumes.value = (await invoke('get_volumes')) || []
  } catch (e) {
    volumes.value = []
  }
}

/* ── 扫描 / 分页 ─────────────────────────────────────────── */
/** 扫描请求序号：只接受最新一次请求的响应。快速导航 / 连点翻页 / 排序都会并发多次
 *  scan_directory_paged，先发的慢请求若后到，会把旧目录的条目写进新目录的界面。 */
let pageSeq = 0

async function loadPage({ record = false, force = false } = {}) {
  if (!currentPath.value) return
  const my = ++pageSeq
  // 发起时的路径：响应回来时用它判断"这次的 items 属于哪个目录"
  const requestedPath = normalizePath(currentPath.value)
  loading.value = true
  const t0 = performance.now()
  try {
    const res = await invoke('scan_directory_paged', {
      path: currentPath.value,
      forceRefresh: force,
      page: page.value,
      pageSize: pageSize.value,
      sortColumn: sortConfig.value.column,
      sortDirection: sortConfig.value.direction,
      filter: filter.value.trim(),
      recordHistory: record,
    })
    // 期间又发起了新的导航/翻页：本次结果对应旧目录或旧页码，整份丢弃
    if (my !== pageSeq) return
    // 后端把 path 规范化过（大小写、结尾斜杠、联接点/符号链接都可能与输入不同），
    // items 属于这个真实路径：回填 currentPath，让列表/目录树/状态栏描述同一个目录。
    const resPath = normalizePath(res.path || '')
    if (resPath && resPath !== currentPath.value && normalizePath(currentPath.value) === requestedPath) {
      currentPath.value = resPath
    }
    items.value = res.items || []
    totalItems.value = res.totalItems || 0
    totalSize.value = res.totalSize || 0
    fileCount.value = res.fileCount || 0
    dirCount.value = res.dirCount || 0
    topFiles.value = res.topFiles || []
    cacheSource.value = res.cacheSource || 'scan'
    mftAvailable.value = !!res.mftAvailable
    scanTime.value = parseFloat(((performance.now() - t0) / 1000).toFixed(2))
    if (!items.value.some((i) => i.path === selectedItem.value?.path)) selectedItem.value = null
  } catch (e) {
    if (my !== pageSeq) return
    toasts.err('扫描失败：' + formatError(e))
    items.value = []
    totalItems.value = 0
  } finally {
    // 同上：旧请求不得收起新请求的 loading
    if (my === pageSeq) loading.value = false
  }
}

/* ── 目录级变化（默认 30 天）─────────────────────────────────
   文件表的「变化」列来自目录级快照：dir_history_list 取范围内最早 / 最新两份，
   dir_history_diff 拿 grown / shrunk / added / removed（都带绝对路径）。
   只在切目录与刷新时拉一次；不足两份快照或失败时整列留空，不弹错。 */
const DELTA_DAYS = 30
const deltaMap = ref({})
let deltaSeq = 0
async function loadDeltas(path) {
  const my = ++deltaSeq
  deltaMap.value = {}
  if (!path) return
  try {
    const list = await invoke('dir_history_list', { path, days: DELTA_DAYS })
    if (my !== deltaSeq) return
    const snaps = (list || []).slice().sort((a, b) => (a.scanTime || 0) - (b.scanTime || 0))
    if (snaps.length < 2) return
    const diff = await invoke('dir_history_diff', {
      path,
      fromId: snaps[0].id,
      toId: snaps[snaps.length - 1].id,
      limit: 500,
    })
    if (my !== deltaSeq) return
    const map = {}
    for (const d of diff?.grown || []) map[d.path] = d.delta
    for (const d of diff?.shrunk || []) map[d.path] = d.delta
    for (const d of diff?.added || []) map[d.path] = d.toSize || d.delta
    for (const d of diff?.removed || []) map[d.path] = -Math.abs(d.fromSize || d.delta || 0)
    deltaMap.value = map
  } catch (e) {
    if (my === deltaSeq) deltaMap.value = {}
  }
}

async function scanPath(path, { force = false, record = true } = {}) {
  const p = normalizePath((path || '').trim())
  if (!p) {
    toasts.warn('请输入有效路径')
    return
  }
  if (record) {
    navStack.value = navStack.value.slice(0, navIndex.value + 1)
    navStack.value.push(p)
    navIndex.value = navStack.value.length - 1
  }
  currentPath.value = p
  page.value = 1
  selectedItem.value = null
  scanPhase.value = { phase: '', message: '' }
  await loadPage({ record, force })
  loadDeltas(p)
  refreshVolumes()
  loadSnapshotCount()
  addScanToIndex(p, { force })
}

/** 全局索引的增量追加（后台 fire-and-forget）。
 *  每次追加都要把该目录整份条目 upsert 进索引：快速导航 A→B→A 时同一目录的上一次
 *  追加往往还在飞（大目录尤其慢），再排一遍纯属重复写。只去重"在飞中"的同一路径，
 *  不影响之后的新追加；强制重扫说明数据可能变了，必须放行。 */
const indexAddInFlight = new Set()
function addScanToIndex(path, { force = false } = {}) {
  if (!path || (!force && indexAddInFlight.has(path))) return
  indexAddInFlight.add(path)
  invoke('global_search_add_scan_from_cache', { path })
    .catch(() => {}) // 内存缓存已被淘汰 / 索引未就绪：少一次增量，不影响界面
    .finally(() => indexAddInFlight.delete(path))
}

function navigate(path) {
  if (!path) return
  if (normalizePath(path) === currentPath.value && !loading.value) return
  scanPath(path)
}
function goUp() {
  const parent = getParentPath(currentPath.value)
  if (parent && parent !== currentPath.value) navigate(parent)
}
function goBack() {
  if (navIndex.value > 0) {
    navIndex.value -= 1
    scanPath(navStack.value[navIndex.value], { record: false })
  }
}
function goForward() {
  if (navIndex.value < navStack.value.length - 1) {
    navIndex.value += 1
    scanPath(navStack.value[navIndex.value], { record: false })
  }
}
function refresh() {
  // 刷新（F5 / 工具栏）同样把当前目录重扫了一遍：流水到此为止，与 applyWatchRefresh 保持一致
  if (watchStream.value.length) clearWatchStream()
  loadPage({ force: false })
  loadDeltas(currentPath.value)
}
function forceRescan() {
  if (watchStream.value.length) clearWatchStream()
  loadPage({ force: true })
  loadDeltas(currentPath.value)
}
async function cancelScan() {
  try {
    await invoke('cancel_scan')
    toasts.info('正在取消扫描…')
  } catch (e) {
    toasts.err('取消失败：' + formatError(e))
  }
}

/* ── 目录实时监听 ─────────────────────────────────────────
   后端契约：invoke('watch_start', { path, intervalSecs }) / invoke('watch_stop')，
   事件 'dir-changes' → { path, added, removed, modified, at, fallback }。
   设计的核心约束：事件只用来"提示"，绝不自动重扫——大目录上每次重扫都是几十万条
   IPC，盯目录变化时最贵的动作恰恰是这个。 */
/** 监听轮询间隔来自用户设置（settings.watch.intervalSecs，秒） */
const watchOn = ref(false)
const watchBusy = ref(false)
/** 正在监听的目录（后端给的事件可能来自上一个目录，必须按它过滤） */
const watchDir = ref('')
/** 最近一轮待刷新的变更；null = 没有待处理提示 */
const watchChanges = ref(null)
let unlistenChanges = null

/* ── 变更流水（dir-changes 的 changes 数组） ────────────────
   事件只推"这一轮的新增/删除/修改/移动"，前端必须自己累积成一条时间线；
   500 条上限是"能翻回最近一段历史"与"内存/渲染都不失控"之间的折中。 */
const WATCH_STREAM_MAX = 500
const watchStream = ref([])
/** 流水是浮层：默认收起，展开不改变下方列表的布局 */
const watchPanelOpen = ref(false)

function clearWatchStream() {
  watchStream.value = []
  watchPanelOpen.value = false
}

/** 流水行的"打开位置"：ChangeStream 已经把"已删除条目退回父目录"算好再抛上来 */
function openWatchChange(target) {
  invoke('open_path', { path: target }).catch((e) => toasts.err('打开失败：' + formatError(e)))
}

/** 路径比较统一走"正斜杠 + 去尾斜杠 + 小写"：后端可能回大小写不同的写法 */
const pathKey = (p) => normalizePath(p || '').replace(/\/+$/, '').toLowerCase()

const watchPending = computed(() => {
  const c = watchChanges.value
  if (!c) return 0
  // 累计计数可能为 0 而 fallback=true（后端那一轮只知道"可能变了"）：用 1 表示"有"
  return c.added + c.removed + c.modified || (c.fallback ? 1 : 0)
})

const watchAtLabel = computed(() => {
  const at = watchChanges.value?.at
  if (!at) return ''
  // at 可能是秒也可能是毫秒：按数量级判断，避免显示成 1970 年
  return formatRelative(at > 10_000_000_000 ? Math.floor(at / 1000) : at)
})

function resetWatchChanges() {
  watchChanges.value = null
}

async function startWatch() {
  if (!currentPath.value) {
    toasts.warn('请先扫描一个目录再开启监听')
    return
  }
  if (watchBusy.value || watchOn.value) return
  watchBusy.value = true
  try {
    await invoke('watch_start', { path: currentPath.value, intervalSecs: settings.watch.intervalSecs })
    watchOn.value = true
    watchDir.value = currentPath.value
    syncTrayWatch()
    resetWatchChanges()
    // 流水属于"这一次监听"：重新开启就是重新开始记，不带上一次会话的残留
    clearWatchStream()
    toasts.ok('已开始监听当前目录（只提示变更，不会自动重扫）')
  } catch (e) {
    watchOn.value = false
    watchDir.value = ''
    toasts.err('开启监听失败：' + formatError(e))
  } finally {
    watchBusy.value = false
  }
}

async function stopWatch({ silent = false } = {}) {
  if (!watchOn.value) return
  watchOn.value = false
  watchDir.value = ''
  syncTrayWatch()
  resetWatchChanges()
  // 关掉监听就没有事件源了：留着旧流水会让人以为还在收
  clearWatchStream()
  try {
    await invoke('watch_stop')
  } catch (e) {
    // 关闭失败要能看见：否则后端 daemon 还在跑，用户以为已经停了
    if (!silent) toasts.err('关闭监听失败：' + formatError(e))
  }
}

/** 把监听状态同步给托盘（图标 / tooltip / 菜单状态行都由后端一处刷新） */
function syncTrayWatch() {
  invoke('tray_set_watch_state', { watching: watchOn.value, path: watchOn.value ? watchDir.value : null })
    .catch(() => {})
}

/** 关闭确认框的两种选择；勾了"记住"就写进后端偏好 */
async function answerClose(action) {
  if (closeBusy.value) return
  closeBusy.value = true
  try {
    if (closeRemember.value) {
      const prefs = await invoke('set_close_action', { action })
      applyUiPrefs(prefs)
    }
    closeAskOpen.value = false
    if (action === 'quit') { await invoke('quit_app') } else { await invoke('hide_to_tray') }
  } catch (e) {
    toasts.err('操作失败：' + formatError(e))
  } finally {
    closeBusy.value = false
  }
}

/** 后端偏好 → 界面镜像（设置面板与这里共用同一份状态） */
function applyUiPrefs(prefs) {
  if (!prefs) return
  if (prefs.closeAction) settings.shell.closeAction = prefs.closeAction
  if (typeof prefs.trayWatchIndicator === 'boolean') settings.shell.trayWatchIndicator = prefs.trayWatchIndicator
}

async function loadUiPrefs() {
  try { applyUiPrefs(await invoke('get_ui_prefs')) } catch (e) { /* 首次运行/旧版本：保持默认 */ }
}

function toggleWatch() {
  if (watchBusy.value) return
  if (watchOn.value) stopWatch()
  else startWatch()
}

/** 收到变更只更新角标，不触发任何扫描。
 *  后端每一轮只推"这一轮的增量"（计数是 USN 记录条数），所以必须累加：
 *  否则用户隔几轮才看一次，就只剩最后一轮的几条，"待刷新"的规模被严重低估。 */
function onDirChanges(payload) {
  if (!watchOn.value) return
  const ev = payload || {}
  const evPath = pathKey(ev.path)
  // 切目录后后端可能还有一轮在飞的旧事件：按监听目录过滤掉
  if (evPath && watchDir.value && evPath !== pathKey(watchDir.value)) return
  const prev = watchChanges.value || { added: 0, removed: 0, modified: 0, fallback: false, at: 0 }
  watchChanges.value = {
    added: prev.added + (Number(ev.added) || 0),
    removed: prev.removed + (Number(ev.removed) || 0),
    modified: prev.modified + (Number(ev.modified) || 0),
    // 只要有一轮是"只知道可能变了"，这个提示就必须保留到刷新为止
    fallback: prev.fallback || !!ev.fallback,
    at: Number(ev.at) || Math.floor(Date.now() / 1000),
  }
  // changes：这一轮的全部条目。累积成流水并封顶，否则监听开一整天，
  // 数组会跟着事件数一起涨（每轮都可能是几百条，没人会去清理它）。
  const list = Array.isArray(ev.changes) ? ev.changes : []
  if (list.length) {
    const evAt = Number(ev.at) || Math.floor(Date.now() / 1000)
    const batch = list
      .map((c) => ({
        path: normalizePath(c?.path || ''),
        kind: c?.kind === 'removed' || c?.kind === 'modified' || c?.kind === 'moved' ? c.kind : 'added',
        from: c?.from ? normalizePath(c.from) : null,
        at: Number(c?.at) || evAt,
      }))
      .filter((c) => !!c.path)
    if (batch.length) {
      // 最新在最上面：同一轮内仍按 at 降序（后端给的顺序不保证），再接在旧记录之前
      watchStream.value = batch
        .concat(watchStream.value)
        .sort((a, b) => b.at - a.at)
        .slice(0, WATCH_STREAM_MAX)
    }
  }
}

/** 用户点"刷新"才回顾一次：这里才是唯一的重扫入口。
 *  流水同时在此时清空：它记录的是"还没被这次重扫吸收"的变更，重扫之后就已经进结果了。 */
function applyWatchRefresh() {
  resetWatchChanges()
  clearWatchStream()
  loadPage()
}

/** 忽略提示：只清角标，不重扫（用户可能正在别处操作） */
function dismissWatchChanges() {
  resetWatchChanges()
}

/** 切目录/离开目录时关掉监听：后端是按单个路径监听的，留着只会收到上一个目录的事件 */
watch(
  () => pathKey(currentPath.value),
  (p) => {
    // 切目录先清流水：不管监听开没开，旧目录的事件都不该继续显示在新目录下
    if (watchStream.value.length) clearWatchStream()
    if (!watchOn.value) return
    if (watchDir.value && pathKey(watchDir.value) === p) return
    stopWatch({ silent: true })
    toasts.info('目录已切换，监听已关闭')
  }
)

/* ── 排序 / 过滤 ─────────────────────────────────────────── */
function onSort(column) {
  if (sortConfig.value.column === column) {
    sortConfig.value.direction = sortConfig.value.direction === 'desc' ? 'asc' : 'desc'
  } else {
    sortConfig.value.column = column
    sortConfig.value.direction = column === 'name' ? 'asc' : 'desc'
  }
  page.value = 1
  loadPage()
}
let filterTimer = null
function onFilterInput(v) {
  filter.value = v
  clearTimeout(filterTimer)
  filterTimer = setTimeout(() => {
    page.value = 1
    loadPage()
  }, settings.search.debounceMs)
}
function changePage(p) {
  page.value = p
  loadPage()
}
function changePageSize(n) {
  pageSize.value = n
  page.value = 1
  loadPage()
}
function searchHere(path) {
  const name = normalizePath(path || '').split('/').filter(Boolean).pop()
  if (!name) return
  filter.value = `dir:${name}`
  page.value = 1
  loadPage()
}

/** 右键"在此目录内过滤"：目标是该条目所在目录。
 *  文件表里条目都是 currentPath 的直接子项，父目录即 currentPath，行为与原来一致；
 *  搜索视图下 currentPath 还停在搜索前的浏览目录，必须以命中项的父目录为准，
 *  并切回文件表视图，否则过滤结果不可见。 */
function searchHereInDir(path) {
  const p = normalizePath(path || '')
  const name = p.split('/').filter(Boolean).pop()
  if (!name) return
  const parent = getParentPath(p)
  filter.value = `dir:${name}`
  mainView.value = 'files'
  view.value = 'list'
  if (parent && parent !== currentPath.value) scanPath(parent)
  else {
    page.value = 1
    loadPage()
  }
}

/* ── 条目操作（只读：跳转 / 复制 / 打开） ─────────────────── */
async function openItem(item) {
  try {
    await invoke('open_path', { path: item.path })
  } catch (e) {
    toasts.err('打开失败：' + formatError(e))
  }
}
async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text)
    toasts.ok('已复制：' + (text.length > 60 ? text.slice(0, 60) + '…' : text))
  } catch (e) {
    toasts.err('复制失败：' + formatError(e))
  }
}
function exportCsv() {
  if (!items.value.length) {
    toasts.warn('当前页没有可导出的数据')
    return
  }
  const esc = (s) => `"${String(s ?? '').replace(/"/g, '""')}"`
  const lines = ['名称,大小(字节),类型,修改时间,访问时间,完整路径']
  for (const it of items.value) {
    lines.push([
      esc(it.name), it.size, it.isDir ? '目录' : '文件',
      esc(formatDateTime(it.mtime)), esc(formatDateTime(it.atime)), esc(it.path),
    ].join(','))
  }
  const blob = new Blob(['\ufeff' + lines.join('\r\n')], { type: 'text/csv;charset=utf-8' })
  const a = document.createElement('a')
  const url = URL.createObjectURL(blob)
  a.href = url
  a.download = `flashdir-${(currentPath.value.split('/').pop() || 'export')}-p${page.value}.csv`
  a.click()
  // 同上：立即 revoke 可能截断下载，改为延迟释放并释放原始 url
  setTimeout(() => URL.revokeObjectURL(url), 60_000)
  toasts.ok(`已导出当前页 ${items.value.length} 行`)
}

/* ── 右键菜单 ───────────────────────────────────────────── */
function openContext({ item, event }) {
  ctx.target = item
  ctx.items = [
    { id: 'open', label: '打开所在位置', icon: 'folder-open' },
    { id: 'copy', label: '复制完整路径', icon: 'copy' },
    { id: 'copyName', label: '复制文件名', icon: 'copy' },
    { sep: true },
    { id: 'searchHere', label: '在此目录内过滤', icon: 'filter', disabled: !item.isDir },
    { id: 'globalSearch', label: '全局搜索同名文件', icon: 'search' },
    { id: 'dupes', label: '检测重复文件', icon: 'dupes', disabled: item.isDir },
    { sep: true },
    { id: 'snapshot', label: '保存目录快照', icon: 'clock', disabled: !item.isDir },
  ]
  ctx.x = event.clientX
  ctx.y = event.clientY
  ctx.open = true
}
function onContextPick(id) {
  const item = ctx.target
  if (!item) return
  if (id === 'open') openItem(item)
  else if (id === 'copy') copyText(item.path)
  else if (id === 'copyName') copyText(item.name)
  else if (id === 'searchHere') searchHereInDir(item.path)
  else if (id === 'globalSearch') { paletteSeed.value = item.name; paletteOpen.value = true }
  else if (id === 'dupes') { mainView.value = 'reclaim' }
  // 快照目标必须跟着右键的那一项：搜索结果可能根本不在当前浏览目录里，
  // 用 currentPath 会静默保存成「另一个目录的快照」，用户完全察觉不到。
  else if (id === 'snapshot')
    saveSnapshot(item.isDir ? item.path : getParentPath(item.path) || currentPath.value)
}

/** 关闭命令面板并清空预填词。paletteSeed 只应由右键「全局搜索同名文件」写入，
 *  用完必须清掉，否则之后每次 Ctrl+K 都会带着上次的文件名并自动发起搜索。 */
/** 状态栏点了「有新版本」：直接打开关于页，那里有版本对比与发布页入口 */
function openUpdate() {
  aboutOpen.value = true
}

async function openReleasePage() {
  try { await invoke('open_path', { path: updateState.value.url }) } catch (e) { toasts.err('打开失败：' + formatError(e)) }
}

function openPalette() {
  paletteSeed.value = ''
  paletteOpen.value = true
}

/** 目录选择器：Tauri dialog 插件（withGlobalTauri 注入） */
async function browse() {
  const dialog = window.__TAURI__?.dialog
  if (!dialog?.open) return
  try {
    const picked = await dialog.open({ directory: true, multiple: false, title: '选择要扫描的目录' })
    if (picked) scanPath(typeof picked === 'string' ? picked : picked.path)
  } catch (e) {
    /* 用户取消或权限不足：静默 */
  }
}

function closePalette() {
  paletteOpen.value = false
  paletteSeed.value = ''
}

/* ── 快照 / 诊断 / 管理员 ───────────────────────────────── */
async function loadSnapshotCount() {
  try {
    const list = await invoke('list_snapshots', { path: currentPath.value })
    snapshotCount.value = (list || []).length
  } catch (e) {
    snapshotCount.value = 0
  }
}
async function saveSnapshot(path) {
  try {
    await invoke('save_snapshot_from_cache', { path })
    toasts.ok('已保存快照')
    loadSnapshotCount()
  } catch (e) {
    toasts.err('保存快照失败：' + formatError(e))
  }
}
async function showDiagnostics() {
  diagnosticsOpen.value = true
  diagnosticsText.value = '正在获取诊断信息…'
  try {
    const backend = await invoke('get_diagnostics')
    // 把 main.js 收集到的界面级错误也带进诊断：生产构建 esbuild.drop 会移除
    // console.*，这些错误只能在页面里收集，不读出来就永远看不到。
    const uiErrors = Array.isArray(window.__FLASHDIR_UI_ERRORS__) ? window.__FLASHDIR_UI_ERRORS__ : []
    let payload = backend
    if (uiErrors.length) {
      payload = (backend && typeof backend === 'object' && !Array.isArray(backend))
        ? { ...backend, uiErrors }
        : { backend, uiErrors }
    }
    diagnosticsText.value = JSON.stringify(payload, null, 2)
  } catch (e) {
    diagnosticsText.value = '获取失败：' + formatError(e)
  }
}
async function restartAsAdmin() {
  try {
    await invoke('restart_as_admin')
  } catch (e) {
    toasts.err('重启失败：' + formatError(e))
  }
}
async function cancelIndexBuild() {
  try {
    await invoke('global_search_cancel_build')
    toasts.info('已请求取消：正在跑的 MFT 扫描会在下一批检查点退出')
  } catch (e) {
    toasts.err('取消失败：' + formatError(e))
  }
}
async function indexAction() {
  if (gs.loading.value) {
    toasts.warn('索引正在构建中，请等当前任务完成')
    return
  }
  try {
    if (gs.ready.value) await gs.refreshIndex()
    else await gs.ensureIndex()
    toasts.ok('已触发索引构建/刷新')
  } catch (e) {
    toasts.err('索引操作失败：' + formatError(e))
  }
}

/** 右下角进度卡：构建/载入中显示进度；就绪后若某盘增量窗口失效则提示重建 */
const indexBusy = computed(() => gs.loading.value)
const indexStaleDrives = computed(() => gs.usnStaleDrives.value || [])

/** 索引年龄的可读文案：自动重建只看得到「重建中」，用户需要知道之前的索引有多旧 */
const indexAgeLabel = computed(() => {
  const secs = gs.indexAgeSecs.value || 0
  if (!secs) return ''
  if (secs < 3600) return Math.max(1, Math.round(secs / 60)) + ' 分钟前'
  if (secs < 86400) return Math.round(secs / 3600) + ' 小时前'
  return Math.round(secs / 86400) + ' 天前'
})
/** 索引是否已经旧到会漏搜（增量失效 + 超过 6 小时） */
const indexLooksStale = computed(
  () => indexStaleDrives.value.length > 0 && (gs.indexAgeSecs.value || 0) > 6 * 3600
)

/**
 * 索引构建已用时长（秒）。
 * 构建期间 indexCount 仍是 0，状态栏原本只会显示"未建立"，整个等待过程没有任何
 * "正在进行"的反馈。这里计时并把秒数带进状态栏与进度卡，让等待可见。
 */
const indexElapsed = ref(0)
let indexBusyTimer = null
watch(
  () => gs.loading.value,
  (busy) => {
    if (indexBusyTimer) {
      clearInterval(indexBusyTimer)
      indexBusyTimer = null
    }
    if (!busy) {
      indexElapsed.value = 0
      return
    }
    const startedAt = Date.now()
    indexElapsed.value = 0
    indexBusyTimer = setInterval(() => {
      indexElapsed.value = Math.floor((Date.now() - startedAt) / 1000)
    }, 1000)
  },
  { immediate: true }
)

/** 构建中的简短阶段名（状态栏空间有限，细节放 title） */
const indexPhaseLabel = computed(() =>
  gs.state.progress?.phase === 'loading-persisted' ? '载入缓存' : '扫描中'
)

/** 状态栏里的索引进度文案，例如"扫描中 · 12s" */
const indexBusyLabel = computed(() => {
  if (!gs.loading.value) return ''
  return indexElapsed.value > 0
    ? `${indexPhaseLabel.value} · ${indexElapsed.value}s`
    : indexPhaseLabel.value
})

const indexProgressText = computed(() => {
  if (!gs.loading.value) return ''
  const progress = gs.state.progress
  let base
  if (progress?.phase === 'loading-persisted') {
    const loadedCount = progress?.scanned || gs.state.index?.data?.scanned || 0
    base = loadedCount > 0 ? '正在载入索引缓存 · 已读 ' + loadedCount.toLocaleString() + ' 条' : '正在载入索引缓存…'
  } else {
    const drive = progress?.drive || gs.state.index?.data?.drive || ''
    const scanned = progress?.scanned || gs.state.index?.data?.scanned || 0
    base = '正在扫描 ' + (drive || '…') + ' · ' + scanned.toLocaleString() + ' 项'
  }
  return indexElapsed.value > 0 ? base + ' · 已用 ' + indexElapsed.value + 's' : base
})

/**
 * "索引可能不完整"提示可被关闭：记录用户已关闭时对应的盘集合。
 * 盘集合一旦变化（问题解决后又被标记、或换了一批盘）就会重新提示 —— 既不顽固常驻，
 * 也不会把真实问题永久藏掉。
 */
const staleDismissed = ref('')
const staleKey = computed(() => indexStaleDrives.value.slice().sort().join(','))
const showIndexCard = computed(
  () =>
    indexBusy.value ||
    (indexStaleDrives.value.length > 0 && staleKey.value !== staleDismissed.value)
)
function dismissIndexCard() {
  staleDismissed.value = staleKey.value
}

async function syncIndexNow() {
  if (gs.loading.value) {
    toasts.warn('索引正在构建中，请等当前任务完成')
    return
  }
  try {
    const summary = await gs.syncNow()
    if (summary) toasts.ok(summary)
  } catch (e) {
    toasts.err('增量同步失败：' + formatError(e))
  }
}

/* ── 命令面板 ───────────────────────────────────────────── */
const commands = computed(() => [
  { id: 'scan', label: '扫描当前目录（强制刷新）', icon: 'scan', keywords: 'scan rescan', shortcut: 'Enter' },
  { id: 'refresh', label: '刷新（USN 快路径）', icon: 'refresh', keywords: 'refresh usn', shortcut: 'F5' },
  { id: 'force', label: '强制全量重扫（忽略缓存）', icon: 'zap', keywords: 'force full', shortcut: 'Ctrl+Shift+R' },
  { id: 'cancel', label: '取消当前扫描', icon: 'xc', keywords: 'cancel stop', shortcut: 'Esc' },
  { id: 'up', label: '上一级目录', icon: 'up', keywords: 'up parent', shortcut: 'Backspace' },
  { id: 'index', label: gs.ready.value ? '刷新全局索引' : '建立全局索引', icon: 'search', keywords: 'index global' },
  { id: 'search-global', label: '用当前关键字做全局搜索', icon: 'search', keywords: 'search global find', shortcut: 'Enter' },
    { id: 'index-sync', label: '增量同步索引（USN）', icon: 'refresh', keywords: 'usn sync 同步 索引', shortcut: '' },
  { id: 'snapshot', label: '保存当前目录快照', icon: 'clock', keywords: 'snapshot save' },
  { id: 'dupes', label: '可回收视图：重复文件', icon: 'dupes', keywords: 'duplicate same 重复' },
  { id: 'dev', label: '可回收视图：开发缓存', icon: 'dev', keywords: 'node_modules target cache 开发' },
    { id: 'panel-dir', label: '检查器：目录走势与快照', icon: 'folder', keywords: 'panel dir 目录 快照' },
    { id: 'index-cancel', label: '取消索引构建', icon: 'xc', keywords: 'cancel index 取消 索引' },
  { id: 'view-files', label: '主视图：文件', icon: 'folder', keywords: 'view files 文件' },
  { id: 'view-growth', label: '主视图：增长', icon: 'up', keywords: 'view growth 增长' },
  { id: 'view-reclaim', label: '主视图：可回收', icon: 'tray', keywords: 'view reclaim 可回收 清理' },
  { id: 'map', label: '文件视图：切换列表 / 热图', icon: 'grid', keywords: 'treemap map 热图' },
  { id: 'watch', label: '开启 / 关闭当前目录的实时监听', icon: 'clock', keywords: 'watch monitor live 监听' },
  { id: 'export', label: '导出当前页 CSV', icon: 'tray', keywords: 'export csv' },
  { id: 'theme', label: '切换主题（跟随系统 / 深色 / 浅色）', icon: 'sun', keywords: 'theme dark light' },
  { id: 'diagnostics', label: '运行诊断', icon: 'info', keywords: 'diagnostics debug' },
  { id: 'mcp-config', label: 'MCP：复制 AI 客户端配置（Claude Desktop / Cursor）', icon: 'dev', keywords: 'mcp ai claude cursor config' },
  { id: 'settings', label: '设置：外观 / 文件 / 搜索 / 可回收 / MCP', icon: 'settings', keywords: 'settings 设置 theme icon density page sort search reclaim mcp port' },
  { id: 'admin', label: '以管理员重启（启用 MFT / USN）', icon: 'shield', keywords: 'admin elevate mft' },
  { id: 'about', label: '关于 FlashDir', icon: 'info', keywords: 'about version' },
])
function runCommand(id) {
  const map = {
    scan: () => loadPage({ record: true, force: true }),
    refresh: () => refresh(),
    force: () => forceRescan(),
    cancel: () => cancelScan(),
    up: () => goUp(),
    index: () => indexAction(),
    'search-global': () => runGlobalSearch(filter.value),
        'index-sync': () => syncIndexNow(),
    snapshot: () => saveSnapshot(currentPath.value),
    dupes: () => { mainView.value = 'reclaim' },
    dev: () => { mainView.value = 'reclaim' },
    'panel-dir': () => { panelVisible.value = true; panelTab.value = 'dir' },
    'index-cancel': () => { invoke('global_search_cancel_build').catch(() => {}); toasts.info('已请求取消索引构建') },
    'view-files': () => { mainView.value = 'files' },
    'view-growth': () => { mainView.value = 'growth' },
    'view-reclaim': () => { mainView.value = 'reclaim' },
    // 热图是文件视图内部的显示方式：从别的主视图按它，先切回文件视图再切热图，
    // 否则命令"跑成功"但屏幕上什么都没变。
    map: () => {
      mainView.value = 'files'
      view.value = view.value === 'map' ? 'list' : 'map'
    },
    watch: () => toggleWatch(),
    export: () => exportCsv(),
    theme: () => cycleTheme(),
    diagnostics: () => showDiagnostics(),
    'mcp-config': () => openMcpConfig(),
    settings: () => openSettings(),
    admin: () => restartAsAdmin(),
    about: () => { aboutOpen.value = true },
  }
  map[id]?.()
}

/* ── 键盘 ───────────────────────────────────────────────── */
const panelTabs = ['item', 'dir']
/** rail 上的三个主视图，顺序与 Ctrl+1/2/3 一致 */
const MAIN_VIEW_KEYS = ['files', 'growth', 'reclaim']
function onKeydown(e) {
  const mod = e.ctrlKey || e.metaKey
  const inInput = ['INPUT', 'TEXTAREA', 'SELECT'].includes(document.activeElement?.tagName)

  if (mod && (e.key === 'k' || e.key === 'K')) { e.preventDefault(); paletteOpen.value = true; return }
  if (e.key === 'Escape') {
    // 浮层关闭优先级最高：命令面板可以叠在任意模态之上（Ctrl+K），所以排最前；
    // 其后是 UiModal 模态，最后才是右键菜单。
    if (paletteOpen.value) { closePalette(); return }
    if (diagnosticsOpen.value) { diagnosticsOpen.value = false; return }
    if (aboutOpen.value) { aboutOpen.value = false; return }
    // 设置 / MCP 配置同样是 UiModal（标题栏按钮写着"关闭（Esc）"）。漏掉这两个分支时，
    // Esc 会落到下面的输入框失焦 / 取消扫描分支上，模态看起来"关不掉"。
    if (settingsOpen.value) { settingsOpen.value = false; return }
    if (mcpConfigOpen.value) { mcpConfigOpen.value = false; return }
    if (ctx.open) { ctx.open = false; return }
    // 旧实现把 inInput 判断放在整个 Escape 分支之后：在过滤框/路径输入框里按 Esc
    // 会直接落到下面的 cancelScan()，误取消正在进行的扫描。输入态下只让输入框失焦。
    if (inInput) { document.activeElement?.blur(); return }
    // 流水浮层盖在主区域上：Esc 先收它，别让下面的"取消扫描"抢走
    if (watchPanelOpen.value) { watchPanelOpen.value = false; return }
    if (loading.value) { cancelScan(); return }
    return
  }
  if (inInput) return

  if (mod && e.shiftKey && (e.key === 'R' || e.key === 'r')) { e.preventDefault(); forceRescan(); return }
  if (e.key === 'F5') { e.preventDefault(); refresh(); return }
  if (mod && (e.key === 'f' || e.key === 'F')) {
    e.preventDefault()
    document.querySelector('.omni input')?.focus()
    return
  }
  // Ctrl+B 收右栏（原洞察坞的位置由右栏接管），Ctrl+J 收目录树：洞察坞没了以后，
  // 这两个键是唯一还能一键腾出横向空间的入口。
  if (mod && (e.key === 'b' || e.key === 'B')) { e.preventDefault(); panelVisible.value = !panelVisible.value; return }
  if (mod && (e.key === 'j' || e.key === 'J')) { e.preventDefault(); treeVisible.value = !treeVisible.value; return }
  // Ctrl+I 直取"检查"标签：旧习惯是按它看选中项详情，标签多了以后不该再靠翻
  if (mod && (e.key === 'i' || e.key === 'I')) { e.preventDefault(); panelVisible.value = true; panelTab.value = 'item'; return }
  // Ctrl+1/2/3 = 点 rail 上的三个主视图；右栏六个标签改挂 Ctrl+Shift+1..6
  // （1..3 已归主视图；右栏标签另有 Ctrl+I 直达"检查"，不会因此失去入口）。
  // Shift+数字在多数布局下 e.key 会变成 !@#，只按 key 匹配会漏，所以同时认 e.code。
  const digit = e.key >= '1' && e.key <= '6'
    ? Number(e.key)
    : (/^Digit[1-6]$/.test(e.code) ? Number(e.code.slice(5)) : 0)
  if (mod && digit) {
    e.preventDefault()
    if (e.shiftKey) {
      // 1 检查 / 2 目录 / 5 目录（快照）打开检查器；3 可回收 / 4 重复 / 6 开发 切到可回收主视图
      if (digit === 1) { panelVisible.value = true; panelTab.value = 'item' }
      else if (digit === 2 || digit === 5) { panelVisible.value = true; panelTab.value = 'dir' }
      else { mainView.value = 'reclaim' }
    } else if (digit <= MAIN_VIEW_KEYS.length) {
      mainView.value = MAIN_VIEW_KEYS[digit - 1]
    }
    return
  }
}

/* ── 生命周期 ───────────────────────────────────────────── */
/** 托盘菜单动作：托盘只负责"叫出窗口 + 说做什么"，具体执行复用命令面板那套，
 *  这样"当前目录 / 索引状态"的判断只存在于界面一处。 */
function onTrayAction(id) {
  if (id === 'watch') { toggleWatch(); return }
  const known = ['scan', 'refresh', 'snapshot', 'index', 'index-sync', 'dupes', 'dev', 'diagnostics', 'mcp-config', 'about']
  if (known.includes(id)) runCommand(id)
}

let unlistenPhase = null
let unlistenTray = null
let unlistenClose = null
let mcpTimer = null
async function loadHistory() {
  try { history.value = (await invoke('get_history_summary')) || [] } catch (e) { history.value = [] }
}

/** MCP 状态轮询：旧实现无条件每 3 秒 invoke 一次，窗口切到后台也照跑，
 *  等于常驻后台 IPC。这里隐藏时停表，恢复可见立即补一次。 */
function startMcpPolling() {
  if (mcpTimer) return
  if (document.visibilityState === 'hidden') return
  mcpTimer = setInterval(loadMcpStatus, 3000)
}
function stopMcpPolling() {
  if (mcpTimer) {
    clearInterval(mcpTimer)
    mcpTimer = null
  }
}
function onVisibilityChange() {
  if (document.visibilityState === 'visible') {
    loadMcpStatus()
    startMcpPolling()
  } else {
    stopMcpPolling()
  }
}

onMounted(async () => {
  document.addEventListener('keydown', onKeydown)
  try {
    unlistenPhase = await listen('scan-phase', (ev) => {
      scanPhase.value = ev.payload || { phase: '', message: '' }
    })
  } catch (e) {
    // 非 Tauri 环境或事件系统异常：不影响其余初始化
    unlistenPhase = null
  }
  try {
    // 订阅一次即可：事件是否生效由 watchOn 决定，避免每次开关都重建订阅
    unlistenChanges = await listen('dir-changes', (ev) => onDirChanges(ev.payload))
  } catch (e) {
    unlistenChanges = null // 非 Tauri 环境：监听开关点了会走 invoke 报错，界面不额外崩
  }
  try {
    unlistenTray = await listen('tray-action', (ev) => onTrayAction(String(ev.payload || '')))
    unlistenClose = await listen('close-requested', () => { closeRemember.value = false; closeAskOpen.value = true })
  } catch (e) {
    unlistenTray = null
  }
  refreshVolumes()
  loadHistory()
  loadMcpStatus()
  startMcpPolling()
  document.addEventListener('visibilitychange', onVisibilityChange)
  try { isAdmin.value = await invoke('is_admin') } catch (e) { isAdmin.value = false }
  await loadUiPrefs()
  // 启动后延迟检查更新：不阻塞任何启动路径，也不在失败时打扰用户（只有手动检查才提示错误）
  setTimeout(() => { checkUpdate().catch(() => {}) }, 4000)
  syncTrayWatch()
})

onUnmounted(() => {
  stopMcpPolling()
  if (indexBusyTimer) {
    clearInterval(indexBusyTimer)
    indexBusyTimer = null
  }
  document.removeEventListener('visibilitychange', onVisibilityChange)
  document.removeEventListener('keydown', onKeydown)
  if (unlistenPhase) unlistenPhase()
  if (unlistenChanges) {
    unlistenChanges()
    unlistenChanges = null
  }
  if (unlistenTray) {
    unlistenTray()
    unlistenTray = null
  }
  if (unlistenClose) {
    unlistenClose()
    unlistenClose = null
  }
  // 卸载后进程里可能还留着 watch daemon：显式收尾，别让监听泄漏到下一次启动
  if (watchOn.value) {
    watchOn.value = false
    invoke('watch_stop').catch(() => {})
  }
})

watch(loading, (v) => { if (!v) scanPhase.value = { phase: '', message: '' } })
</script>
<template>
  <svg style="display:none" aria-hidden="true" focusable="false">
    <symbol id="i-mark" viewBox="0 0 24 24"><path d="M13.32 8.15L10 8.15L8.4 6.35L3 6.35L3 19.35A2 2 0 0 0 5 21.35L19 21.35A2 2 0 0 0 21 19.35L21 12.55L19.82 11.37"/><path d="M17.93 2.65L13.66 10.09L16.37 9.86L15.91 15.48L20.28 7.71L17.57 7.94Z"/></symbol>
    <symbol id="i-left" viewBox="0 0 16 16"><path d="M6 3.5L10.5 8 6 12.5"/></symbol>
    <symbol id="i-right" viewBox="0 0 16 16"><path d="M10 3.5L5.5 8 10 12.5"/></symbol>
    <symbol id="i-up" viewBox="0 0 16 16"><path d="M3.5 10L8 5.5 12.5 10"/></symbol>
    <symbol id="i-down" viewBox="0 0 16 16"><path d="M3.5 6L8 10.5 12.5 6"/></symbol>
    <symbol id="i-folder" viewBox="0 0 16 16"><path d="M1.5 3.5h4l1.2 1.5h7.8v7.5h-13z"/></symbol>
    <symbol id="i-folder-open" viewBox="0 0 16 16"><path d="M1.5 3.5h4l1.2 1.5h6.8v2"/><path d="M1.5 5.5h13l-1.6 7h-11.4z"/></symbol>
    <symbol id="i-file" viewBox="0 0 16 16"><path d="M3.5 1.5h6l3 3v10h-9z"/><path d="M9.5 1.5v3h3"/></symbol>
    <symbol id="i-search" viewBox="0 0 16 16"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L14 14"/></symbol>
    <symbol id="i-filter" viewBox="0 0 16 16"><path d="M2 4h12M4.5 8h7M6.5 12h3"/></symbol>
    <symbol id="i-scan" viewBox="0 0 16 16"><path d="M2 8a6 6 0 0 1 12 0"/><path d="M8 8l3.5-3.5"/><circle cx="8" cy="8" r="1"/></symbol>
    <symbol id="i-refresh" viewBox="0 0 16 16"><path d="M13.5 8a5.5 5.5 0 1 1-1.8-4.1"/><path d="M13.5 2v3.5H10"/></symbol>
    <symbol id="i-zap" viewBox="0 0 16 16"><path d="M9 1.5L3.5 9h4L7 14.5 12.5 7h-4z"/></symbol>
    <symbol id="i-dots" viewBox="0 0 16 16"><circle cx="3.5" cy="8" r=".9" fill="currentColor" stroke="none"/><circle cx="8" cy="8" r=".9" fill="currentColor" stroke="none"/><circle cx="12.5" cy="8" r=".9" fill="currentColor" stroke="none"/></symbol>
    <symbol id="i-list" viewBox="0 0 16 16"><path d="M2.5 4h11M2.5 8h11M2.5 12h11"/></symbol>
    <symbol id="i-grid" viewBox="0 0 16 16"><rect x="2" y="2" width="5" height="5"/><rect x="9" y="2" width="5" height="3"/><rect x="2" y="9" width="5" height="5"/><rect x="9" y="7" width="5" height="7"/></symbol>
    <symbol id="i-trend" viewBox="0 0 16 16"><path d="M2 12.2l3.6-3.9 2.5 2.2L14 4.4"/><path d="M10.4 4.4H14v3.6"/></symbol>
    <symbol id="i-recycle" viewBox="0 0 16 16"><path d="M3.2 9.5a4.9 4.9 0 0 1 8.3-4.1"/><path d="M12.8 6.5a4.9 4.9 0 0 1-8.3 4.1"/><path d="M11.6 2.9v3.6H8"/><path d="M4.4 13.1V9.5H8"/></symbol>
    <symbol id="i-eye" viewBox="0 0 16 16"><path d="M1.5 8s2.4-4.5 6.5-4.5S14.5 8 14.5 8s-2.4 4.5-6.5 4.5S1.5 8 1.5 8z"/><circle cx="8" cy="8" r="2"/></symbol>
    <symbol id="i-tree" viewBox="0 0 16 16"><path d="M3 3h5M3 3v9h5M6 7.5h4M6 12h4"/></symbol>
    <symbol id="i-panel" viewBox="0 0 16 16"><rect x="2" y="3" width="12" height="10"/><path d="M10 3v10"/></symbol>
    <symbol id="i-sun" viewBox="0 0 16 16"><circle cx="8" cy="8" r="3"/><path d="M8 1.5v1.6M8 12.9v1.6M1.5 8h1.6M12.9 8h1.6M3.5 3.5l1.1 1.1M11.4 11.4l1.1 1.1M12.5 3.5l-1.1 1.1M4.6 11.4l-1.1 1.1"/></symbol>
    <symbol id="i-moon" viewBox="0 0 16 16"><path d="M13 10.5A5.5 5.5 0 0 1 5.5 3a5.5 5.5 0 1 0 7.5 7.5z"/></symbol>
    <symbol id="i-auto" viewBox="0 0 16 16"><circle cx="8" cy="8" r="6"/><path d="M8 2v12"/><path d="M8 2a6 6 0 0 1 0 12z" fill="currentColor" stroke="none"/></symbol>
    <symbol id="i-settings" viewBox="0 0 16 16"><path d="M2 5h5M11.4 5H14M2 11h2.6M9 11h5"/><circle cx="9.2" cy="5" r="1.7"/><circle cx="6.8" cy="11" r="1.7"/></symbol>
    <symbol id="i-info" viewBox="0 0 16 16"><circle cx="8" cy="8" r="6"/><path d="M8 7v4M8 5.2v.6"/></symbol>
    <symbol id="i-warn" viewBox="0 0 16 16"><path d="M8 2.5l6 11H2z"/><path d="M8 6.5v3.5M8 11.6v.4"/></symbol>
    <symbol id="i-copy" viewBox="0 0 16 16"><rect x="5.5" y="5.5" width="8" height="8"/><path d="M2.5 10.5v-8h8"/></symbol>
    <symbol id="i-pencil" viewBox="0 0 16 16"><path d="M11 2.5l2.5 2.5L6 12.5 2.5 13.5 3.5 10z"/></symbol>
    <symbol id="i-external" viewBox="0 0 16 16"><path d="M9.5 2.5h4v4M13.5 2.5L7 9M12 9.5v4h-9.5v-9.5h4"/></symbol>
    <symbol id="i-clock" viewBox="0 0 16 16"><circle cx="8" cy="8" r="6"/><path d="M8 4.5V8l2.5 1.5"/></symbol>
    <symbol id="i-diff" viewBox="0 0 16 16"><path d="M4 2.5v11M12 2.5v11M4 6h3M9 10h3"/></symbol>
            <symbol id="i-dupes" viewBox="0 0 16 16"><rect x="2.5" y="2.5" width="8" height="8"/><path d="M5.5 13.5h8v-8"/></symbol>
    <symbol id="i-dev" viewBox="0 0 16 16"><path d="M6 3.5L2.5 8 6 12.5M10 3.5L13.5 8 10 12.5"/></symbol>
    <symbol id="i-shield" viewBox="0 0 16 16"><path d="M8 1.8l5 2v4c0 3-2.2 5.4-5 6.4-2.8-1-5-3.4-5-6.4v-4z"/></symbol>
    <symbol id="i-check" viewBox="0 0 16 16"><path d="M3 8.5l3.5 3.5L13 5"/></symbol>
    <symbol id="i-x" viewBox="0 0 16 16"><path d="M4 4l8 8M12 4l-8 8"/></symbol>
    <symbol id="i-xc" viewBox="0 0 16 16"><circle cx="8" cy="8" r="6"/><path d="M5.8 5.8l4.4 4.4M10.2 5.8l-4.4 4.4"/></symbol>
    <symbol id="i-history" viewBox="0 0 16 16"><path d="M2.5 8a5.5 5.5 0 1 0 1.6-3.9"/><path d="M2.5 2v3h3"/><path d="M8 5v3l2 1.2"/></symbol>
    <symbol id="i-tray" viewBox="0 0 16 16"><path d="M8 2v7.5M5 6.5L8 9.5l3-3M2.5 13.5h11"/></symbol>
  </svg>

  <div class="fd-app">
    <CommandBar
      :path="currentPath"
      :total-items="totalItems"
      :loading="loading"
      :filter="filter"
      :hits="totalItems"
      :view="view"
      :main-view="mainView"
      :theme="themeMode"
      :can-back="navIndex > 0"
      :can-forward="navIndex < navStack.length - 1"
      :can-up="!!currentPath && getParentPath(currentPath) !== currentPath"
      @navigate="navigate"
      @scan="scanPath($event)"
      @force-scan="forceRescan"
      @cancel-scan="cancelScan"
      @refresh="refresh"
      @update:filter="onFilterInput"
      @update:view="view = $event === 'search' ? 'list' : $event"
      @search-global="runGlobalSearch"
      @command="openPalette"
      @export="exportCsv"
      @up="goUp"
      @back="goBack"
      @forward="goForward"
      @browse="browse"
      @snapshot="saveSnapshot(currentPath)"
      @settings="openSettings"
      @mcp-config="openMcpConfig"
      @diagnostics="showDiagnostics"
      @about="aboutOpen = true"
      @admin="restartAsAdmin"
      @cycle-theme="cycleTheme"
    />

    <div v-if="loading && (scanPhase.message || scanPhase.phase)" class="scan-strip">
      <span class="dot warn" />
      <span>{{ scanPhase.message || scanPhase.phase }}</span>
      <span class="track">
        <i
          :class="{ indet: typeof scanPhase.progress !== 'number' }"
          :style="typeof scanPhase.progress === 'number' ? { width: Math.min(100, Math.max(2, scanPhase.progress * 100)) + '%' } : {}"
        />
      </span>
      <button class="btn ghost sm" @click="cancelScan">取消</button>
    </div>

    <div class="fd-body" :class="{ 'no-tree': !treeVisible, 'no-panel': !panelVisible }">
      <IconRail
        :main-view="mainView"
        :watching="watchOn"
        :watch-busy="watchBusy"
        :watch-pending="watchPending"
        :tree-visible="treeVisible"
        :panel-visible="panelVisible"
        :theme="themeMode"
        @update:main-view="mainView = $event"
        @toggle-watch="toggleWatch"
        @toggle-tree="treeVisible = !treeVisible"
        @toggle-panel="panelVisible = !panelVisible"
        @cycle-theme="cycleTheme"
        @settings="openSettings"
      />

      <DirTree
        v-if="treeVisible"
        :root-path="currentPath"
        :selected-path="currentPath"
        :volumes="volumes"
        :history="history"
        :current-drive="currentDrive"
        @navigate="navigate"
        @error="toasts.err($event)"
      />

      <div class="main-col">
        <div v-if="watchChanges || watchStream.length" class="watch-strip">
          <span class="dot warn" />
          <b>{{ watchChanges ? (watchChanges.fallback ? '可能有变更' : '目录有变更') : '监听流水' }}</b>
          <span v-if="watchChanges && watchChanges.added + watchChanges.removed + watchChanges.modified" class="mono">
            新增 {{ watchChanges.added }} · 删除 {{ watchChanges.removed }} · 修改 {{ watchChanges.modified }}
          </span>
          <span v-if="watchChanges && watchChanges.fallback" class="section-note">
            有一轮变更只能判定「可能变了」（非管理员回退为 mtime 轮询）
          </span>
          <span v-if="watchChanges && watchAtLabel" class="section-note">{{ watchAtLabel }}</span>
          <span class="spacer" />
          <button
            v-if="watchStream.length"
            class="btn ghost sm"
            :class="{ on: watchPanelOpen }"
            :title="watchPanelOpen ? '收起变更流水（Esc）' : '展开变更流水：最近 ' + watchStream.length + ' 条'"
            @click="watchPanelOpen = !watchPanelOpen"
          >
            <Icon name="diff" :size="12" />变更流水<span class="badge warn">{{ watchStream.length }}</span>
          </button>
          <button v-if="watchChanges" class="btn sm" title="重新读取当前目录（只有点这里才会重扫）" @click="applyWatchRefresh">刷新</button>
          <button v-if="watchChanges" class="btn ghost sm" title="只忽略这条提示，不重新扫描" @click="dismissWatchChanges">忽略</button>
        </div>

        <ChangeStream
          :open="watchPanelOpen && watchStream.length > 0"
          :changes="watchStream"
          :dir="watchDir"
          :max="WATCH_STREAM_MAX"
          @close="watchPanelOpen = false"
          @clear="clearWatchStream"
          @open="openWatchChange"
          @copy="copyText"
          @navigate="navigate"
        />

        <template v-if="mainView === 'files'">
          <SearchResults
            v-if="view === 'search'"
            :query="searchQuery"
            :results="searchResults"
            :total="searchTotal"
            :truncated="searchTruncated"
            :total-capped="searchTotalCapped"
            :loading="searching"
            :loading-more="searchLoadingMore"
            :exporting="searchExporting"
            :elapsed-ms="searchElapsed"
            :index-count="gs.indexMeta.value ? (gs.indexMeta.value.fileCount || 0) + (gs.indexMeta.value.dirCount || 0) : 0"
            :index-partial="!!gs.indexMeta.value?.partial"
            :index-stale="indexLooksStale"
            :scope="scopeLabel"
            @open="openSearchResult"
            @navigate="navigate"
            @back="view = 'list'"
            @retry="runGlobalSearch(searchQuery)"
            @context="openContext"
            @more="loadMoreSearch"
            @export-all="exportSearchCsv"
          />

          <FileTable
            v-else-if="view === 'list'"
            :items="items"
            :total-size="totalSize"
            :parent-total="parentTotal"
            :total-items="totalItems"
            :loading="loading"
            :mft-available="mftAvailable"
            :sort-config="sortConfig"
            :page="page"
            :page-size="pageSize"
            :filter="filter"
            :selected-path="selectedItem?.path || ''"
            :delta-map="deltaMap"
            :delta-days="DELTA_DAYS"
            :show-hints="settings.appearance.hintPills"
            :show-delta="settings.files.showDelta"
            @sort="onSort"
            @select="selectedItem = $event"
            @open="openItem"
            @context="openContext"
            @page-change="changePage"
            @page-size-change="changePageSize"
            @up="goUp"
          />

          <div v-else style="flex:1;min-height:0;display:flex;flex-direction:column">
            <Treemap :items="items" :total="totalSize" @navigate="navigate" />
          </div>
        </template>

        <GrowthView
          v-else-if="mainView === 'growth'"
          :current-path="currentPath"
          :total-size="totalSize"
          :item-count="totalItems"
          @refresh="loadPage"
          @navigate="navigate"
        />

        <ReclaimView
          v-else
          :current-path="currentPath"
          :items="items"
          :total-size="totalSize"
        />
      </div>

      <RightPanel
        v-if="panelVisible"
        :tab="panelTab"
        :item="selectedItem"
        :parent-path="currentPath"
        :parent-total="parentTotal"
        :top-files="topFiles"
        :access-reliable="accessReliable"
        :cache-source="cacheSource"
        :mft-available="mftAvailable"
        :snapshot-count="snapshotCount"
        :items="items"
        :total-size="totalSize"
        :total-items="totalItems"
        :file-count="fileCount"
        :dir-count="dirCount"
        :current-path="currentPath"
        @update:tab="panelTab = $event"
        @close="panelVisible = false"
        @open="openItem"
        @copy="copyText"
        @search-here="searchHere"
        @duplicates="mainView = 'reclaim'"
        @snapshot="saveSnapshot"
        @refresh="loadPage"
      />
    </div>

    <StatusBar
      :path="currentPath"
      :total-items="totalItems"
      :total-size="totalSize"
      :file-count="fileCount"
      :dir-count="dirCount"
      :scan-time="scanTime"
      :cache-source="cacheSource"
      :mft-available="mftAvailable"
      :is-admin="isAdmin"
      :has-scanned="hasScanned"
      :index-count="gs.indexMeta.value ? (gs.indexMeta.value.fileCount || 0) + (gs.indexMeta.value.dirCount || 0) : 0"
      :index-busy="indexBusy"
      :index-busy-label="indexBusyLabel"
      :index-partial="!!gs.indexMeta.value?.partial"
      :usn-verified="usnVerified"
      :filter="filter"
      :selected="selectedItem"
      :mcp="mcpStatus && mcpStatus.enabled === false ? null : mcpStatus"
      @mcp-config="openMcpConfig"
      @restart-admin="restartAsAdmin"
      :version="currentVersion"
      :update="updateState"
      @open-update="openUpdate"
      @index-action="indexAction"
      @diagnostics="showDiagnostics"
    />

    <CommandPalette
      :open="paletteOpen"
      :seed="paletteSeed"
      :commands="commands"
      :index-count="gs.indexMeta.value ? (gs.indexMeta.value.fileCount || 0) + (gs.indexMeta.value.dirCount || 0) : 0"
      :index-partial="!!gs.indexMeta.value?.partial"
      :scope="scopeLabel"
      @close="closePalette"
      @run="runCommand"
      @open-full="runGlobalSearch($event)"
      @open-path="(p) => invoke('open_path', { path: p }).catch((e) => toasts.err('打开失败：' + formatError(e)))"
      @navigate="navigate"
    />

    <ContextMenu :open="ctx.open" :x="ctx.x" :y="ctx.y" :items="ctx.items" @close="ctx.open = false" @pick="onContextPick" />

    <UiModal :open="diagnosticsOpen" title="运行诊断" width="820px" @close="diagnosticsOpen = false">
      <pre class="mono-block">{{ diagnosticsText }}</pre>
    </UiModal>

    <UiModal :open="closeAskOpen" title="关闭 FlashDir" width="520px" @close="closeAskOpen = false">
      <div class="section-note" style="margin-bottom:var(--s-4);line-height:1.8">
        关闭主窗口后要怎么做？选「最小化到托盘」后，监听、索引与 MCP 端点都会继续运行，
        图标留在任务栏右下角；只有选「直接退出」才会真正结束进程。
      </div>
      <div class="chips" style="margin:0 0 var(--s-4)">
        <button class="btn primary" :disabled="closeBusy" @click="answerClose('tray')">
          <Icon name="panel" :size="14" />最小化到托盘
        </button>
        <button class="btn" :disabled="closeBusy" @click="answerClose('quit')">
          <Icon name="x" :size="14" />直接退出
        </button>
      </div>
      <button class="opt-check" :class="{ on: closeRemember }" :aria-pressed="closeRemember" @click="closeRemember = !closeRemember">
        <span class="box" aria-hidden="true" />
        记住我的选择（之后可在「设置 → 启动与窗口」里修改）
      </button>
    </UiModal>
    <UiModal :open="aboutOpen" title="关于 FlashDir" width="620px" @close="aboutOpen = false">
      <div style="display:flex;gap:14px;align-items:flex-start">
        <span style="color:var(--accent-text);flex:0 0 auto"><Icon name="mark" :size="30" /></span>
        <div style="min-width:0">
          <div style="font-weight:600;font-size:var(--fs-md);margin-bottom:2px">磁盘可观测性工具</div>
          <div class="section-note" style="margin-bottom:8px">FlashDir v{{ currentVersion }} · Windows x64</div>
          <div class="chips" style="margin:0 0 10px">
            <span v-if="updateState.hasUpdate" class="pill up">有新版本 v{{ updateState.latest }}</span>
            <span v-else-if="updateState.checked && !updateState.error" class="pill down">已是最新</span>
            <span v-else-if="updateState.error" class="pill neutral" :title="updateState.error">检查失败</span>
            <button class="chip" :disabled="updateState.loading" @click="checkUpdate({ force: true })">
              <span v-if="updateState.loading" class="spinner" />{{ updateState.loading ? '检查中…' : '检查更新' }}
            </button>
            <button v-if="updateState.hasUpdate" class="chip" @click="openReleasePage">
              <Icon name="external" :size="13" />打开发布页
            </button>
          </div>
          <p class="section-note" style="margin:0 0 8px">
            NTFS MFT 直读扫描、USN 增量刷新、目录级历史（这段时间哪些文件夹变大 / 变小）、
            实时变更监听（落到具体文件）、跨盘全局搜索、文件级快照对比、重复文件检测、
            18 类开发缓存识别（可在设置里追加自定义匹配），以及给 AI 客户端用的 MCP 端点。
          </p>
          <p class="section-note" style="margin:0 0 8px">
            扫描与索引全程只读，不修改、不删除任何文件；所有数据只存在本机 ~/.flashdir，无遥测、无上传。
          </p>
          <p class="section-note" style="margin:0 0 8px">
            设置（图标栏底部齿轮）可切换主题、图标颜色、行密度、分页与排序、搜索排序与上限、
            可回收阈值与自定义匹配、增长默认范围、监听间隔，以及 MCP 端点。
          </p>
          <div class="section-note" style="margin-bottom:8px">
            快捷键：<kbd>Ctrl</kbd>+<kbd>K</kbd> 命令与文件搜索 ·
            <kbd>Ctrl</kbd>+<kbd>F</kbd> 过滤 ·
            <kbd>F5</kbd> 增量刷新 ·
            <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>R</kbd> 强制全量 ·
            <kbd>Ctrl</kbd>+<kbd>B</kbd> 检查器 · <kbd>Ctrl</kbd>+<kbd>J</kbd> 目录树 · <kbd>Ctrl</kbd>+<kbd>I</kbd> 检查 ·
            <kbd>Ctrl</kbd>+<kbd>1..3</kbd> 主视图 · <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>1..6</kbd> 检查器 / 视图
          </div>
          <div class="section-note" style="opacity:.85">
            FlashDir — a Windows disk observability tool: NTFS MFT/USN scanning, directory-level history and
            snapshot diffing, live change watching, cross-volume search, duplicate and dev-cache analysis,
            and a built-in MCP server for AI clients.
          </div>
        </div>
      </div>
    </UiModal>

    <UiModal :open="settingsOpen" title="设置" width="860px" @close="settingsOpen = false">
  <SettingsPanel
    @open-mcp-config="settingsOpen = false; openMcpConfig()"
    @copy="copyText"
    @mcp-changed="loadMcpStatus"
  />
</UiModal>

    <UiModal :open="mcpConfigOpen" title="MCP：让 AI 客户端接入 FlashDir" width="760px" @close="mcpConfigOpen = false">
      <div class="section-note" style="line-height:1.9">
        加到 <b>Claude Desktop</b>（<span class="mono">%APPDATA%\Claude\claude_desktop_config.json</span>）
        或 <b>Cursor</b>（<span class="mono">~/.cursor/mcp.json</span>）后重启客户端。
        两种方式都复用桌面端的索引与扫描缓存，并继承它的管理员权限（MFT 直读）。
      </div>

      <div class="label" style="margin:var(--s-4) 0 var(--s-2)">方式一：HTTP 地址（推荐 · 端口固定，配置跨机器一致）</div>
      <pre class="mono-block" style="max-height:150px">{{ mcpConfigHttp }}</pre>
      <div class="chips">
        <button class="chip" @click="copyText(mcpConfigHttp)"><Icon name="copy" :size="13" />复制 HTTP 配置</button>
        <button class="chip" @click="copyText(mcpUrl)"><Icon name="copy" :size="13" />只复制地址</button>
      </div>

      <div class="label" style="margin:var(--s-4) 0 var(--s-2)">方式二：stdio 命令（兼容只支持 command 的 Host）</div>
      <pre class="mono-block" style="max-height:170px">{{ mcpConfigStdio }}</pre>
      <div class="chips">
        <button class="chip" @click="copyText(mcpConfigStdio)"><Icon name="copy" :size="13" />复制 stdio 配置</button>
        <button class="chip" @click="mcpConfigOpen = false">关闭</button>
      </div>

      <div class="section-note" style="margin-top:var(--s-3)">
        13 个工具：list_volumes · search_files · scan_directory · list_directory ·
        find_large_files · find_duplicates · analyze_dev_cache · list_snapshots ·
        compare_snapshots · disk_usage_trend · cache_stats · diagnostics（以上只读）·
        save_snapshot（写入本应用快照库，不修改用户文件）
        <template v-if="mcpStatus && mcpStatus.endpoint">
          <br />当前端点：<span class="mono">127.0.0.1:{{ mcpStatus.endpoint.port }}</span>
          （PID {{ mcpStatus.endpoint.pid }}）· 客户端：{{ mcpStatus.client || '未连接' }}
          · 累计调用 {{ mcpStatus.calls }} 次
        </template>
      </div>
    </UiModal>

    <div v-if="showIndexCard" class="idx-card">
      <template v-if="indexBusy">
        <div class="idx-row"><span class="dot warn" /><b>索引构建中</b><span class="idx-dim">{{ indexProgressText }}</span></div>
        <div class="idx-track"><i /></div>
        <div class="idx-dim">构建期间搜索仍可用（结果为已索引部分）</div>
        <div class="idx-actions"><button class="btn ghost sm" @click="cancelIndexBuild">取消构建</button></div>
      </template>
      <template v-else>
        <div class="idx-row">
          <span class="dot warn" />
          <b>{{ indexLooksStale ? '索引已陈旧' : '索引可能不完整' }}</b>
          <span v-if="indexAgeLabel" class="idx-dim">· 上次构建 {{ indexAgeLabel }}</span>
        </div>
        <div class="idx-dim">{{ indexStaleDrives.join('、') }} 盘的 USN 增量已失效，新建/改名的文件可能搜不到（正在自动重建）</div>
        <div class="idx-actions">
          <button class="btn sm" @click="indexAction">重建索引</button>
          <button class="btn ghost sm" @click="syncIndexNow">立即同步</button>
          <button class="btn ghost sm" @click="dismissIndexCard">关闭</button>
        </div>
      </template>
    </div>

    <Toasts />
  </div>
</template>
