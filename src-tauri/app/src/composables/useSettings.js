import { reactive, watch } from 'vue'

/* ==========================================================================
   用户设置：单一持久化源（localStorage），组件只读 settings、写入走 updateSettings。
   所有选项都有真实行为（见各消费点），不提供"看起来能调但实际无效"的开关。
   ========================================================================== */

export const SETTINGS_KEY = 'flashdir.settings.v1'

export const DEFAULTS = {
  appearance: {
    icons: 'green',        // green | neutral —— 图标颜色（默认绿色）
    density: 'comfortable', // comfortable(30px) | compact(26px)
    hintPills: true,       // 文件表行内提示胶囊
  },
  files: {
    pageSize: 200,         // 100 / 200 / 500 / 1000
    sort: 'size-desc',     // size-desc | size-asc | name-asc | mtime-desc
    showDelta: true,       // 「30 天变化」列
  },
  search: {
    limit: 60,             // 命令面板单次结果上限 20–500
    sort: 'size',          // relevance | size | name
    includeDirs: true,     // 结果里包含目录
    debounceMs: 160,       // 输入防抖 0–1000
  },
  reclaim: {
    minDupMB: 1,           // 重复文件检测的最小体积
    minCatMB: 0,           // 隐藏小于该体积的开发缓存类别
    minWastedMB: 0,        // 隐藏可回收小于该体积的重复组
    customPatterns: [],    // 额外视为开发缓存的名称/通配（每行一条）
    excludePatterns: [],   // 从自定义匹配 / 开发缓存 Top / 整组重复里排除的名称
  },
  growth: {
    range: 30,             // 默认时间范围 7 / 30 / 90
  },
  watch: {
    intervalSecs: 3,       // 目录监听轮询间隔 2–60
  },
  /** 窗口与托盘：这两项的真相在后端（~/.flashdir/ui-prefs.json），这里是界面镜像 */
  shell: {
    closeAction: 'ask',    // ask | tray | quit —— 关闭主窗口时怎么处理
    trayWatchIndicator: true, // 托盘用「监听中」图标与提示
  },
}

/** 模式数组：只留非空字符串，去重、限长（旧设置里缺字段时给空数组） */
const strArray = (v) => {
  if (!Array.isArray(v)) return []
  const seen = new Set()
  const out = []
  for (const raw of v) {
    if (typeof raw !== 'string') continue
    const p = raw.trim().slice(0, 64)
    if (!p) continue
    const key = p.toLowerCase()
    if (seen.has(key)) continue
    seen.add(key)
    out.push(p)
    if (out.length >= 40) break
  }
  return out
}

const clamp = (v, min, max, fallback) => {
  const n = Number(v)
  if (!Number.isFinite(n)) return fallback
  return Math.min(max, Math.max(min, Math.round(n)))
}

/** 把任意来源的数据收敛到已知字段与合法取值（旧版本设置、手改 localStorage 都安全） */
function normalize(raw) {
  const r = raw && typeof raw === 'object' ? raw : {}
  const pick = (v, list, fallback) => (list.includes(v) ? v : fallback)
  const g = (obj, key) => (obj && typeof obj === 'object' ? obj[key] : undefined)
  return {
    appearance: {
      icons: pick(g(r.appearance, 'icons'), ['green', 'neutral'], DEFAULTS.appearance.icons),
      density: pick(g(r.appearance, 'density'), ['comfortable', 'compact'], DEFAULTS.appearance.density),
      hintPills: typeof g(r.appearance, 'hintPills') === 'boolean' ? g(r.appearance, 'hintPills') : DEFAULTS.appearance.hintPills,
    },
    files: {
      pageSize: pick(Number(g(r.files, 'pageSize')), [100, 200, 500, 1000], DEFAULTS.files.pageSize),
      sort: pick(g(r.files, 'sort'), ['size-desc', 'size-asc', 'name-asc', 'mtime-desc'], DEFAULTS.files.sort),
      showDelta: typeof g(r.files, 'showDelta') === 'boolean' ? g(r.files, 'showDelta') : DEFAULTS.files.showDelta,
    },
    search: {
      limit: clamp(g(r.search, 'limit'), 20, 500, DEFAULTS.search.limit),
      sort: pick(g(r.search, 'sort'), ['relevance', 'size', 'name'], DEFAULTS.search.sort),
      includeDirs: typeof g(r.search, 'includeDirs') === 'boolean' ? g(r.search, 'includeDirs') : DEFAULTS.search.includeDirs,
      debounceMs: clamp(g(r.search, 'debounceMs'), 0, 1000, DEFAULTS.search.debounceMs),
    },
    reclaim: {
      minDupMB: clamp(g(r.reclaim, 'minDupMB'), 0, 1024, DEFAULTS.reclaim.minDupMB),
      minCatMB: clamp(g(r.reclaim, 'minCatMB'), 0, 1024, DEFAULTS.reclaim.minCatMB),
      minWastedMB: clamp(g(r.reclaim, 'minWastedMB'), 0, 1024, DEFAULTS.reclaim.minWastedMB),
      customPatterns: strArray(g(r.reclaim, 'customPatterns')),
      excludePatterns: strArray(g(r.reclaim, 'excludePatterns')),
    },
    growth: {
      range: pick(Number(g(r.growth, 'range')), [7, 30, 90], DEFAULTS.growth.range),
    },
    watch: {
      intervalSecs: clamp(g(r.watch, 'intervalSecs'), 2, 60, DEFAULTS.watch.intervalSecs),
    },
    shell: {
      closeAction: pick(g(r.shell, 'closeAction'), ['ask', 'tray', 'quit'], DEFAULTS.shell.closeAction),
      trayWatchIndicator: typeof g(r.shell, 'trayWatchIndicator') === 'boolean' ? g(r.shell, 'trayWatchIndicator') : DEFAULTS.shell.trayWatchIndicator,
    },
  }
}

function load() {
  try {
    const raw = localStorage.getItem(SETTINGS_KEY)
    if (!raw) return normalize(null)
    return normalize(JSON.parse(raw))
  } catch (e) {
    return normalize(null)
  }
}

export const settings = reactive(load())

let timer = null
function persist() {
  clearTimeout(timer)
  timer = setTimeout(() => {
    try { localStorage.setItem(SETTINGS_KEY, JSON.stringify(settings)) } catch (e) { /* 存储满/隐私模式：忽略 */ }
  }, 120)
}
watch(settings, persist, { deep: true })

/** 局部更新：只写需要改的字段 */
export function updateSettings(patch) {
  for (const section of Object.keys(patch || {})) {
    if (!(section in settings)) continue
    Object.assign(settings[section], patch[section])
  }
  persist()
}

/** 恢复默认（MCP 端点设置不在这里，它由后端持久化） */
export function resetSettings() {
  const d = normalize(null)
  for (const section of Object.keys(d)) {
    for (const key of Object.keys(d[section])) settings[section][key] = d[section][key]
  }
  persist()
}

export function useSettings() {
  return { settings, updateSettings, resetSettings }
}