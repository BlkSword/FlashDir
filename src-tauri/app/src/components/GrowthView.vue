<script setup>
import { ref, computed, watch, onMounted } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import Icon from './Icon.vue'
import { formatSize, formatSizeCompact, formatDateTime, formatError, normalizePath } from '../utils/format.js'
import { useToasts } from '../composables/useToasts.js'

// 增长视图（主区域大版）。
// 右栏的 GrowthPanel 只有 300px：一列上下堆叠、按钮换行、没有横向空间放"趋势 + 增长目录"。
// 主区域有 ~900px，所以这里重排成「KPI 四联 + 左列（趋势 / Top 增长目录）+ 右列（变更明细）」，
// 而不是把 300px 的样式拉宽——那样只是留白变大，信息关系反而更散。
const props = defineProps({
  currentPath: { type: String, default: '' },
  /** 当前目录总量（与快照 totalSize 同口径），用于"上次快照 vs 现在"的即时比较 */
  totalSize: { type: Number, default: 0 },
  /** 当前目录条目数（状态栏同源），只用于 KPI 副标题 */
  itemCount: { type: Number, default: 0 },
})
const emit = defineEmits(['refresh', 'navigate'])

const toasts = useToasts()

/** formatSize/formatSizeCompact 只处理非负数（负数会落进"<1024 → 原样带 B"分支，
 *  把 -16MB 显示成 -16777216B）。增量的正负号必须由这里补上。 */
const signed = (n) => `${n > 0 ? '+' : n < 0 ? '-' : ''}${formatSize(Math.abs(n || 0))}`
const signedCompact = (n) => `${n > 0 ? '+' : n < 0 ? '-' : ''}${formatSizeCompact(Math.abs(n || 0))}`

const snapshots = ref([])
const diff = ref(null)
/** 当前 diff 的口径：current = 上次快照 ↔ 现在，pair = 最近两份快照之间的历史对比 */
const diffMode = ref('')
const loading = ref(false)
const comparing = ref(false)
const saving = ref(false)
/** 对比失败的一句话原因（内存缓存被淘汰时后端会报错，界面要能说清为什么没有数字） */
const diffNote = ref('')

const lastSnapshot = computed(() => snapshots.value[0] || null)

/** 趋势柱：按扫描时间升序，柱高按本区间归一化（真实数值以标签为准） */
const trend = computed(() => {
  const list = snapshots.value.slice().sort((a, b) => a.scanTime - b.scanTime)
  if (!list.length) return []
  const sizes = list.map((s) => s.totalSize || 0)
  const min = Math.min(...sizes)
  const max = Math.max(...sizes)
  return list.map((s, i) => {
    const prev = i > 0 ? sizes[i - 1] : null
    const ratio = max > min ? (s.totalSize - min) / (max - min) : 1
    return { ...s, delta: prev === null ? null : s.totalSize - prev, height: 22 + ratio * 78 }
  })
})

const counts = computed(() => ({
  added: diff.value?.summary?.addedCount ?? diff.value?.added?.length ?? 0,
  removed: diff.value?.summary?.removedCount ?? diff.value?.removed?.length ?? 0,
  modified: diff.value?.summary?.modifiedCount ?? diff.value?.modified?.length ?? 0,
}))

/** 净增：优先用后端 diff（口径自洽 net = 新增 − 删除 + 修改差值）；
 *  diff 拿不到时退回"现在 − 上次快照"，并在 KPI 里标注这是估算。 */
const netChange = computed(() => {
  if (diff.value) return diff.value.netChange ?? 0
  if (lastSnapshot.value) return (props.totalSize || 0) - (lastSnapshot.value.totalSize || 0)
  return 0
})
const netEstimated = computed(() => !diff.value && !!lastSnapshot.value)
const growthPercent = computed(() => {
  const base = lastSnapshot.value?.totalSize || 0
  if (!base) return 0
  return (netChange.value / base) * 100
})

/** Top 增长目录：把新增项与"变大"的修改项按相对路径的第一段聚合成目录榜 */
const topDirs = computed(() => {
  const base = normalizePath(props.currentPath || '').replace(/\/+$/, '')
  if (!base) return []
  const map = new Map()
  const bump = (path, delta) => {
    const p = normalizePath(path || '')
    if (!p.toLowerCase().startsWith(base.toLowerCase())) return
    const rel = p.slice(base.length).replace(/^\/+/, '')
    const seg = rel.split('/')[0]
    // 直接落在当前目录下的文件不进目录榜：它们本身就是一行明细，混进来会让两处重复计数
    if (!seg || !rel.includes('/')) return
    const cur = map.get(seg) || { name: seg, size: 0, count: 0 }
    cur.size += delta
    cur.count += 1
    map.set(seg, cur)
  }
  for (const i of diff.value?.added || []) bump(i.path, i.size || 0)
  for (const i of diff.value?.modified || []) if ((i.delta || 0) > 0) bump(i.path, i.delta)
  return [...map.values()].sort((a, b) => b.size - a.size).slice(0, 10)
})
const maxDir = computed(() => topDirs.value.reduce((m, d) => Math.max(m, d.size), 0) || 1)

const detail = computed(() => {
  const d = diff.value || {}
  return {
    added: (d.added || []).slice().sort((a, b) => b.size - a.size).slice(0, 8),
    removed: (d.removed || []).slice().sort((a, b) => b.size - a.size).slice(0, 8),
    modified: (d.modified || []).slice().sort((a, b) => Math.abs(b.delta) - Math.abs(a.delta)).slice(0, 8),
  }
})
const noChange = computed(() => !!diff.value && counts.value.added + counts.value.removed + counts.value.modified === 0)

const diffModeLabel = computed(() =>
  diffMode.value === 'pair' ? '最近两份快照之间' : diffMode.value === 'current' ? '上次快照 ↔ 现在' : ''
)

async function loadSnapshots() {
  if (!props.currentPath) {
    snapshots.value = []
    diff.value = null
    diffNote.value = ''
    return
  }
  loading.value = true
  try {
    const list = await invoke('list_snapshots', { path: props.currentPath })
    snapshots.value = (list || []).slice().sort((a, b) => b.scanTime - a.scanTime)
  } catch (e) {
    snapshots.value = []
  } finally {
    loading.value = false
  }
}

async function loadDiff({ silent = true } = {}) {
  if (!props.currentPath || !snapshots.value.length) return
  comparing.value = true
  try {
    const d = await invoke('compare_with_latest_snapshot_from_cache', { path: props.currentPath })
    diff.value = d || null
    diffMode.value = d ? 'current' : ''
    diffNote.value = d ? '' : '后端没有返回差异结果'
    if (!d && !silent) toasts.warn('后端没有返回差异结果')
  } catch (e) {
    diff.value = null
    diffMode.value = ''
    diffNote.value = formatError(e)
    if (!silent) toasts.err('对比失败：' + formatError(e))
  } finally {
    comparing.value = false
  }
}

/** 进视图就自动对比一次"上次快照 ↔ 现在"：这一步只读内存缓存做 diff，不重扫磁盘 */
async function reload() {
  await loadSnapshots()
  if (snapshots.value.length) await loadDiff()
}

onMounted(reload)
watch(() => normalizePath(props.currentPath), () => {
  diff.value = null
  diffMode.value = ''
  diffNote.value = ''
  reload()
})

async function saveSnapshot() {
  if (!props.currentPath) {
    toasts.warn('请先扫描一个目录')
    return
  }
  saving.value = true
  try {
    await invoke('save_snapshot_from_cache', { path: props.currentPath })
    toasts.ok('已保存当前快照')
    await reload()
    emit('refresh')
  } catch (e) {
    toasts.err('保存快照失败：' + formatError(e))
  } finally {
    saving.value = false
  }
}

async function compareNow() {
  if (!snapshots.value.length) {
    toasts.warn('还没有快照，先保存一份')
    return
  }
  await loadDiff({ silent: false })
  if (diff.value) toasts.ok('已对比：上次快照 ↔ 现在')
}

async function comparePair() {
  if (snapshots.value.length < 2) {
    toasts.warn('至少需要两份快照才能对比历史')
    return
  }
  comparing.value = true
  try {
    diff.value = await invoke('compare_snapshots', {
      oldId: snapshots.value[1].id,
      newId: snapshots.value[0].id,
    })
    diffMode.value = 'pair'
    diffNote.value = ''
  } catch (e) {
    toasts.err('对比失败：' + formatError(e))
  } finally {
    comparing.value = false
  }
}

/** 目录行点了跳进去（比 open_path 弹资源管理器更贴合"继续看增长"的意图） */
function enterDir(name) {
  const base = normalizePath(props.currentPath || '').replace(/\/+$/, '')
  if (!base) return
  emit('navigate', base + '/' + name)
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
      <span class="spacer" />
      <button class="btn primary" :disabled="saving || !currentPath" @click="saveSnapshot">
        <span v-if="saving" class="spinner" />保存当前快照
      </button>
      <button class="btn" :disabled="comparing || !snapshots.length" title="用上次快照对比现在的扫描结果" @click="compareNow">
        <span v-if="comparing" class="spinner" />立即对比
      </button>
      <button class="btn ghost" :disabled="comparing || snapshots.length < 2" title="最近两份历史快照之间的差异" @click="comparePair">
        对比最近两次
      </button>
      <span class="section-note gv-meta">
        <template v-if="snapshots.length">共 {{ snapshots.length }} 份快照 · 最新 {{ formatDateTime(lastSnapshot?.scanTime) }}</template>
        <template v-else>暂无快照</template>
      </span>
    </div>

    <div v-if="!currentPath" class="gv-empty">
      <Icon name="folder" :size="26" />
      <div class="t">先扫描一个目录</div>
      <div class="hint">增长视图拿"历史快照"和"现在的扫描结果"做对比，所以要先有目录的结果。</div>
    </div>

    <div v-else-if="loading" class="gv-loading"><span class="spinner" /><span class="section-note">正在读取快照…</span></div>

    <!-- 没有快照：给明确空态 + 一步到位的"保存当前快照" -->
    <div v-else-if="!snapshots.length" class="gv-empty">
      <Icon name="clock" :size="26" />
      <div class="t">这个目录还没有快照</div>
      <div class="hint">
        保存一份现在的快照，之后每次扫描都能和它比出「净增 / Top 增长目录 / 变更明细」；存两份以上还能看到趋势柱。
        快照只写本地缓存库，保留 30 天。
      </div>
      <button class="btn primary" :disabled="saving" @click="saveSnapshot">
        <span v-if="saving" class="spinner" />保存当前快照
      </button>
    </div>

    <template v-else>
      <div class="gv-kpis">
        <div class="kpi">
          <div class="lbl">现在</div>
          <div class="v mono">{{ formatSize(totalSize) }}</div>
          <div class="sub">本次扫描<template v-if="itemCount"> · {{ itemCount.toLocaleString() }} 项</template></div>
        </div>
        <div class="kpi">
          <div class="lbl">上次快照</div>
          <div class="v mono">{{ formatSize(lastSnapshot?.totalSize || 0) }}</div>
          <div class="sub">{{ formatDateTime(lastSnapshot?.scanTime) }}</div>
        </div>
        <div class="kpi net" :class="{ up: netChange > 0, down: netChange < 0 }">
          <div class="lbl">净增（上次快照 → 现在）{{ netEstimated ? ' · 估算' : '' }}</div>
          <div class="v mono">{{ signed(netChange) }}</div>
          <div class="sub">{{ growthPercent > 0 ? '+' : '' }}{{ growthPercent.toFixed(1) }}%</div>
        </div>
        <div class="kpi">
          <div class="lbl">变更项</div>
          <div class="v mono">{{ (counts.added + counts.removed + counts.modified).toLocaleString() }}</div>
          <div class="sub"><span class="c-bad">+{{ counts.added }}</span> · <span class="c-ok">-{{ counts.removed }}</span> · <span class="c-warn">~{{ counts.modified }}</span></div>
        </div>
      </div>

      <div v-if="diffNote" class="gv-note">
        <Icon name="warn" :size="12" />
        <span>没能和快照对比：{{ diffNote }}（上面的净增按总量差估算）</span>
      </div>

      <div class="gv-grid">
        <div class="gv-col">
          <div class="card">
            <h4>快照趋势<span class="section-note">柱高按区间归一化，数值以标签为准</span></h4>
            <div class="trend">
              <div
                v-for="s in trend"
                :key="s.id"
                class="bar-wrap"
                :title="formatDateTime(s.scanTime) + ' · ' + formatSize(s.totalSize) + ' · ' + (s.itemCount || 0).toLocaleString() + ' 项'"
              >
                <div class="bar" :style="{ height: s.height + '%' }" />
                <div class="val mono">{{ formatSizeCompact(s.totalSize) }}</div>
                <div class="time mono">{{ formatDateTime(s.scanTime) }}</div>
                <div class="delta mono" :class="{ up: s.delta > 0, down: s.delta < 0 }">
                  <template v-if="s.delta === null">—</template>
                  <template v-else>{{ signedCompact(s.delta) }}</template>
                </div>
              </div>
            </div>
          </div>

          <div class="card">
            <h4>Top 增长目录<span class="section-note">{{ diffModeLabel || '尚无对比结果' }}</span></h4>
            <div v-if="!topDirs.length" class="section-note">
              <template v-if="!diff">还没有对比结果，点上方「立即对比」。</template>
              <template v-else>变化集中在当前目录的直接子项上，没有可聚合的子目录增长（见右侧明细）。</template>
            </div>
            <div v-else class="dirs">
              <div
                v-for="d in topDirs"
                :key="d.name"
                class="dirrow"
                :title="currentPath + '/' + d.name"
                @click="enterDir(d.name)"
              >
                <Icon name="folder" :size="12" />
                <span class="nm">{{ d.name }}</span>
                <span class="pct mono">{{ d.count }} 项</span>
                <span class="track"><i :style="{ width: (d.size / maxDir) * 100 + '%' }" /></span>
                <span class="sz mono">+{{ formatSizeCompact(d.size) }}</span>
              </div>
            </div>
          </div>
        </div>

        <div class="card gv-detail">
          <h4>变更明细<span class="section-note">{{ diffModeLabel }}</span></h4>
          <div v-if="!diff" class="section-note">还没有对比结果。</div>
          <div v-else-if="noChange" class="section-note">与上次快照相比没有新增、删除或大小变化。</div>
          <div v-else class="gv-detail-body">
            <div class="dgroup">
              <div class="dh"><span class="c-bad">新增</span><span class="cnt">{{ counts.added }} 项 · +{{ formatSize(diff.addedTotalSize || 0) }}</span></div>
              <div v-for="i in detail.added" :key="'a' + i.path" class="drow" :title="i.path" @click="openPath(i.path)">
                <span class="k c-bad mono">+{{ formatSizeCompact(i.size) }}</span>
                <Icon :name="i.isDir ? 'folder' : 'file'" :size="11" />
                <span class="p">{{ i.name }}</span>
              </div>
              <div v-if="!detail.added.length" class="section-note">没有新增项。</div>
            </div>
            <div class="dgroup">
              <div class="dh"><span class="c-ok">删除</span><span class="cnt">{{ counts.removed }} 项 · -{{ formatSize(diff.removedTotalSize || 0) }}</span></div>
              <div v-for="i in detail.removed" :key="'r' + i.path" class="drow" :title="i.path + '（已不存在）'">
                <span class="k c-ok mono">-{{ formatSizeCompact(i.size) }}</span>
                <Icon :name="i.isDir ? 'folder' : 'file'" :size="11" />
                <span class="p">{{ i.name }}</span>
              </div>
              <div v-if="!detail.removed.length" class="section-note">没有删除项。</div>
            </div>
            <div class="dgroup">
              <div class="dh"><span class="c-warn">修改</span><span class="cnt">{{ counts.modified }} 项 · {{ signed(diff.modifiedDelta || 0) }}</span></div>
              <div v-for="i in detail.modified" :key="'m' + i.path" class="drow" :title="i.path" @click="openPath(i.path)">
                <span class="k mono" :class="i.delta > 0 ? 'c-bad' : 'c-ok'">{{ signedCompact(i.delta) }}</span>
                <Icon :name="i.isDir ? 'folder' : 'file'" :size="11" />
                <span class="p">{{ i.name }}</span>
              </div>
              <div v-if="!detail.modified.length" class="section-note">没有修改项。</div>
            </div>
          </div>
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
.gv-path { max-width: 360px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); }
.gv-head .spacer { flex: 1; }
.gv-meta { white-space: nowrap; }

.gv-loading { display: flex; align-items: center; gap: 8px; padding: 16px 2px; }

/* 空态：主区域中央一块，和文件表的 .empty-state 同一种语汇 */
.gv-empty {
  flex: 1; min-height: 220px; display: flex; flex-direction: column; align-items: center; justify-content: center;
  gap: 9px; color: var(--tx-2); padding: 30px 20px;
}
.gv-empty svg { width: 26px; height: 26px; color: var(--tx-3); }
.gv-empty .t { color: var(--tx-1); font-size: 13px; }
.gv-empty .hint { font-size: 11.5px; color: var(--tx-3); max-width: 520px; text-align: center; line-height: 1.9; }

.gv-kpis { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 8px; }
.kpi { background: var(--bg-1); border: 1px solid var(--bd-0); border-radius: var(--r); padding: 7px 10px; min-width: 0; }
.kpi .lbl { font-size: 10.5px; color: var(--tx-3); letter-spacing: .4px; text-transform: uppercase; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.kpi .v { font-size: 17px; color: var(--tx-0); margin: 3px 0 1px; }
.kpi .sub { font-size: 10.5px; color: var(--tx-3); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.kpi.net .v { color: var(--tx-0); }
.kpi.net.up .v { color: var(--bad); }
.kpi.net.down .v { color: var(--ok); }

.c-bad { color: var(--bad); }
.c-ok { color: var(--ok); }
.c-warn { color: var(--warn); }

.gv-note { display: flex; align-items: center; gap: 6px; color: var(--warn); font-size: 11.5px; }
.gv-note svg { flex: 0 0 12px; }

/* 主区域高度大：让两栏撑满剩余高度，右侧明细自己滚动，
   否则内容少的目录下面会留一大片空背景，看着像没加载完 */
.gv-grid { display: grid; grid-template-columns: minmax(0, 1.1fr) minmax(0, 1fr); gap: 10px; align-items: stretch; flex: 1 1 auto; min-height: 0; }
.gv-col { display: flex; flex-direction: column; gap: 10px; min-width: 0; min-height: 0; }
/* 左栏最后一张卡也撑到底：两列边框等高，视线不会被右侧长卡片拉歪 */
.gv-col .card:last-child { flex: 1 1 auto; min-height: 0; display: flex; flex-direction: column; }
.gv-col .card:last-child .dirs { overflow: auto; min-height: 0; }
.card { background: var(--bg-1); border: 1px solid var(--bd-0); border-radius: var(--r); padding: 8px 10px 10px; min-width: 0; }
.card h4 {
  margin: 0 0 7px; font-size: 10.5px; font-weight: 600; color: var(--tx-3);
  letter-spacing: .6px; text-transform: uppercase; display: flex; align-items: baseline; gap: 8px;
}
.card h4 .section-note { text-transform: none; letter-spacing: 0; font-weight: 400; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

.trend { display: flex; align-items: flex-end; gap: 6px; height: 108px; overflow-x: auto; padding-bottom: 2px; }
.bar-wrap { flex: 1 1 54px; min-width: 42px; display: flex; flex-direction: column; align-items: center; justify-content: flex-end; height: 100%; }
.bar { width: 100%; max-width: 54px; background: var(--heat-1); border-radius: 2px 2px 0 0; }
.bar-wrap:hover .bar { background: var(--accent); }
.trend .val { font-size: 10px; color: var(--tx-1); margin-top: 2px; }
.trend .time { font-size: 9.5px; color: var(--tx-3); white-space: nowrap; }
.trend .delta { font-size: 10px; color: var(--tx-2); }
.trend .delta.up { color: var(--bad); }
.trend .delta.down { color: var(--ok); }

/* 目录榜：主区域有横向空间，条形与数字可以同排，不必像右栏那样让位给文字 */
.dirs { display: flex; flex-direction: column; gap: 3px; }
.dirrow { display: flex; align-items: center; gap: 8px; height: 22px; padding: 0 2px; border-radius: 2px; cursor: pointer; color: var(--tx-1); }
.dirrow:hover { background: var(--hover); color: var(--tx-0); }
.dirrow svg { color: var(--tx-3); flex: 0 0 12px; }
.dirrow .nm { flex: 0 1 auto; max-width: 44%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); font-size: 11.5px; }
.dirrow .pct { flex: 0 0 auto; color: var(--tx-3); font-size: 10.5px; }
.dirrow .track { flex: 1 1 auto; height: 6px; background: var(--bg-3); border-radius: 2px; overflow: hidden; min-width: 40px; }
.dirrow .track i { display: block; height: 100%; background: var(--heat-4); }
.dirrow .sz { flex: 0 0 auto; color: var(--bad); font-size: 11px; }

.gv-detail { display: flex; flex-direction: column; min-height: 0; }
.gv-detail-body { display: flex; flex-direction: column; gap: 8px; overflow: auto; flex: 1 1 auto; min-height: 0; }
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
  .gv-detail-body { flex: 0 0 auto; overflow: visible; }
}
</style>
