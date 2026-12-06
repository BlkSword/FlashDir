<script setup>
import { ref, computed, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import Icon from './Icon.vue'
import { formatSize, formatSizeCompact, formatDateTime, formatError } from '../utils/format.js'
import { useToasts } from '../composables/useToasts.js'
import { settings } from '../composables/useSettings.js'
import { matchName } from '../utils/pattern.js'

// 可回收视图（主区域大版）。
// 右栏里"开发缓存"和"重复文件"是两个互不相干的标签，用户要自己心算两处数字才能回答
// "这台机器能腾出多少"。这里把两种来源并排放在一起，顶部只留一个合计大数字。
const props = defineProps({
  currentPath: { type: String, default: '' },
  items: { type: Array, default: () => [] },
  totalSize: { type: Number, default: 0 },
})
const toasts = useToasts()

const dev = ref(null)
const dup = ref(null)
const devLoading = ref(false)
const dupLoading = ref(false)
const expandedCat = ref('')
const expandedGroup = ref('')
const minSizeMB = ref(settings.reclaim.minDupMB)
/** 后端没有缓存/用户还没扫描时的一句话提示（比只弹 toast 更持久） */
const hint = ref('')

const devTotal = computed(() => dev.value?.devTotalSize || 0)
const dupTotal = computed(() => dup.value?.totalWastedBytes || 0)
const total = computed(() => devTotalAll.value + dupTotal.value)
const shareOfDir = computed(() => (props.totalSize ? (total.value / props.totalSize) * 100 : 0))
const hasData = computed(() => !!dev.value || !!dup.value || customMatches.value.length > 0)
const anyLoading = computed(() => devLoading.value || dupLoading.value)
const MB = 1024 * 1024
const backendCategories = computed(() => (dev.value?.categories || []).filter((c) => c.totalSize >= settings.reclaim.minCatMB * MB))

/** 自定义匹配：只在「当前目录的直接子项」里找；跳过后端已识别的同名项与忽略项 */
const customMatches = computed(() => {
  const inc = settings.reclaim.customPatterns
  if (!inc.length || !props.items.length) return []
  const exc = settings.reclaim.excludePatterns
  const known = new Set()
  for (const c of backendCategories.value) for (const t of c.topItems || []) known.add(t.name + '|' + t.size)
  return props.items.filter((i) => matchName(i.name, inc) && !matchName(i.name, exc) && !known.has(i.name + '|' + i.size))
})
const customCategory = computed(() => {
  const list = customMatches.value
  if (!list.length) return null
  const totalSize = list.reduce((s, i) => s + i.size, 0)
  return {
    category: 'custom',
    label: '自定义匹配',
    icon: '📦',
    description: '来自设置「可回收 → 额外视为开发缓存」的名称 / 通配匹配',
    itemCount: list.length,
    fileCount: list.filter((i) => !i.isDir).length,
    dirCount: list.filter((i) => i.isDir).length,
    totalSize,
    totalSizeFormatted: formatSize(totalSize),
    percentOfDev: 0,
    percentOfTotal: props.totalSize ? +(totalSize / props.totalSize * 100).toFixed(1) : 0,
    topItems: list.slice().sort((a, b) => b.size - a.size).slice(0, 5).map((i) => ({ name: i.name, size: i.size, sizeFormatted: formatSize(i.size) })),
  }
})
const allCategories = computed(() => (customCategory.value ? [customCategory.value].concat(backendCategories.value) : backendCategories.value))
/** 开发缓存合计按「实际列出的类别」求和：自定义匹配并入，被体积阈值滤掉的类别不计入 */
const devTotalAll = computed(() => allCategories.value.reduce((s, c) => s + c.totalSize, 0))
const maxCat = computed(() => allCategories.value.reduce((m, c) => Math.max(m, c.totalSize), 0) || 1)

/** 忽略项：开发缓存类别的 Top 项里不显示 */
function visibleTopItems(c) {
  const exc = settings.reclaim.excludePatterns
  return (c.topItems || []).filter((t) => !matchName(t.name, exc))
}

const groups = computed(() => (dup.value?.groups || [])
  .filter((g) => g.wastedBytes >= settings.reclaim.minWastedMB * MB)
  .filter((g) => {
    const files = g.files || []
    if (!files.length) return true
    // 整组文件名都命中「忽略名称」时才隐藏：只命中一部分的组仍保留，避免漏掉真实重复
    return !files.every((f) => matchName(f.name, settings.reclaim.excludePatterns))
  }))
const topGroups = computed(() => groups.value.slice().sort((a, b) => b.wastedBytes - a.wastedBytes).slice(0, 20))

async function analyzeDev({ quiet = false } = {}) {
  if (!props.currentPath) {
    if (!quiet) toasts.warn('请先选择目录')
    return
  }
  devLoading.value = true
  try {
    const res = await invoke('analyze_dev_disk', { path: props.currentPath })
    dev.value = res || null
    hint.value = res ? '' : '后端内存缓存里没有该目录的结果：先在「文件」视图扫描一次再回来分析'
    if (!res && !quiet) toasts.warn('没有可分析的扫描结果，请先扫描该目录')
    if (res) expandedCat.value = res.categories?.[0]?.category || ''
  } catch (e) {
    dev.value = null
    hint.value = formatError(e)
    if (!quiet) toasts.err('开发缓存分析失败：' + formatError(e))
  } finally {
    devLoading.value = false
  }
}

async function scanDup({ quiet = false } = {}) {
  if (!props.currentPath) {
    if (!quiet) toasts.warn('请先选择目录')
    return
  }
  dupLoading.value = true
  try {
    const minSize = Math.max(0, Math.round((minSizeMB.value || 0) * 1024 * 1024))
    dup.value = await invoke('find_duplicates', { path: props.currentPath, minSize })
    hint.value = ''
    expandedGroup.value = dup.value?.groups?.[0]?.files?.[0]?.path || ''
  } catch (e) {
    dup.value = null
    hint.value = formatError(e)
    if (!quiet) toasts.err('重复文件检测失败：' + formatError(e))
  } finally {
    dupLoading.value = false
  }
}

/** 一键跑两种分析：顺序执行，避免同时做哈希与全量分类抢 CPU */
async function analyzeAll() {
  await analyzeDev({ quiet: true })
  await scanDup({ quiet: true })
  if (hasData.value) toasts.ok('分析完成')
}

function reset() {
  dev.value = null
  dup.value = null
  hint.value = ''
  expandedCat.value = ''
  expandedGroup.value = ''
}
watch(() => props.currentPath, reset)
watch(() => settings.reclaim.minDupMB, (n) => { minSizeMB.value = n })

const toggleCat = (c) => { expandedCat.value = expandedCat.value === c.category ? '' : c.category }
const toggleGroup = (g) => { expandedGroup.value = expandedGroup.value === g.files[0]?.path ? '' : g.files[0]?.path }

/** 开发类 Top 项只有名字没有路径：按名字 + 大小在当前页条目里反查 */
const pathOf = (t) => {
  const hit = props.items.find((i) => i.name === t.name && i.size === t.size)
  return hit ? hit.path : null
}
function openTop(t) {
  const p = pathOf(t)
  if (p) openPath(p)
}
async function openPath(p) {
  try { await invoke('open_path', { path: p }) } catch (e) { toasts.err('打开失败：' + formatError(e)) }
}

/* 视图层小工具：主数字拆成「数值 + 单位」两个字号 */
const fmtParts = (b) => {
  const s = formatSize(b || 0)
  const i = s.lastIndexOf(' ')
  return { v: s.slice(0, i), u: s.slice(i + 1) }
}
</script>

<template>
  <div class="view rc">
    <div class="scroll-view">
      <div class="view-head">
        <h2>可回收</h2>
        <span class="path" :title="currentPath">{{ currentPath || '未选择目录' }}</span>
        <span class="sp"></span>
        <span class="trust"><Icon name="shield" :size="14" />统计只读，不会删除任何文件</span>
        <label class="field" style="flex:0 0 136px" title="只比较大于该体积的文件">
          <span class="section-note">最小</span>
          <input type="number" min="0" max="102400" v-model.number="minSizeMB" style="width:48px" />
          <span class="section-note">MB</span>
        </label>
        <button class="btn primary" :disabled="anyLoading || !currentPath" @click="analyzeAll">
          <span v-if="anyLoading" class="spinner" /><Icon v-else name="scan" :size="14" />一键分析
        </button>
      </div>

      <div v-if="hint" class="note warn"><Icon name="warn" :size="14" /><span>{{ hint }}</span></div>

      <div v-if="!hasData && !anyLoading" class="empty">
        <Icon name="recycle" :size="26" />
        <span class="t">还没有可回收空间的统计</span>
        <span class="hint">
          可回收空间由两部分组成：<b>开发缓存</b>（node_modules / target / 包管理器缓存等）与
          <b>重复文件</b>（内容相同、多出来的副本）。两者都从当前目录的扫描结果里算，所以先确认目录已扫描，再运行分析。
        </span>
        <div class="chips">
          <button class="btn primary" :disabled="!currentPath" @click="analyzeAll"><span v-if="anyLoading" class="spinner" />一键分析</button>
          <button class="btn" :disabled="devLoading || !currentPath" @click="analyzeDev()">分析开发缓存</button>
          <button class="btn" :disabled="dupLoading || !currentPath" @click="scanDup()">扫描重复文件</button>
        </div>
      </div>

      <template v-else>
        <div class="hero-card">
          <div>
            <div class="label">可腾出</div>
            <div class="hero-num" style="margin-top:8px"><b>{{ fmtParts(total).v }}</b><i>{{ fmtParts(total).u }}</i></div>
            <div class="sub">占当前目录 <b>{{ shareOfDir.toFixed(1) }}%</b> · 统计只读，不会删除任何文件</div>
          </div>
          <div style="min-width:0">
            <div class="comp">
              <i class="dev" :style="{ width: total ? (devTotalAll / total * 100) + '%' : '0%' }" />
              <i class="dup" :style="{ width: total ? (dupTotal / total * 100) + '%' : '0%' }" />
            </div>
            <div class="legend">
              <div class="legend-row">
                <span class="sw" style="background:var(--dev)" /><span>开发缓存</span><span class="sp"></span>
                <b>{{ formatSize(devTotalAll) }}</b>
                <span class="muted">{{ allCategories.length ? allCategories.length + ' 类' : '未分析' }}</span>
              </div>
              <div class="legend-row">
                <span class="sw" style="background:var(--warn)" /><span>重复副本</span><span class="sp"></span>
                <b>{{ formatSize(dupTotal) }}</b>
                <span class="muted">{{ dup ? dup.totalGroups + ' 组 / ' + dup.totalFiles + ' 个文件' : '未扫描' }}</span>
              </div>
            </div>
          </div>
        </div>

        <div class="rc-grid">
          <div class="card">
            <div class="card-head">
              <h3>开发缓存</h3>
              <span class="pill dev">{{ formatSize(devTotalAll) }}</span>
              <span class="sp"></span>
              <span class="muted" style="font-size:var(--fs-sm)">删除后可由构建 / 安装重新生成</span>
              <button class="btn ghost sm" :disabled="devLoading || !currentPath" @click="analyzeDev()">
                <span v-if="devLoading" class="spinner" />{{ dev ? '重新分析' : '分析' }}
              </button>
            </div>
            <div v-if="devLoading" class="section-note">正在分类当前目录的开发类目录…</div>
            <div v-else-if="!dev" class="section-note">还没有分析结果，点右上角「分析」。</div>
            <div v-else-if="!allCategories.length" class="section-note">当前目录没有识别到开发类缓存。</div>
            <template v-else>
              <div v-for="c in allCategories" :key="c.category" class="cat">
                <button class="cat-row" @click="toggleCat(c)">
                  <span class="lbl"><span class="tw"><Icon :name="expandedCat === c.category ? 'down' : 'right'" :size="10" /></span>{{ c.label }}</span>
                  <span class="cnt">{{ c.fileCount.toLocaleString() }} 文件</span>
                  <span class="track"><i :style="{ width: (c.totalSize / maxCat) * 100 + '%' }" /></span>
                  <span class="sz">{{ formatSize(c.totalSize) }}</span>
                  <span class="pct">{{ (c.percentOfDev || 0).toFixed(0) }}%</span>
                </button>
                <div v-if="expandedCat === c.category" class="cat-detail">
                  <div class="desc">{{ c.description }}</div>
                  <div v-for="t in visibleTopItems(c)" :key="t.name + t.size" class="drow" :title="pathOf(t) || t.name" @click="openTop(t)">
                    <span class="k">{{ formatSizeCompact(t.size) }}</span>
                    <span class="p">{{ t.name }}</span>
                    <span v-if="pathOf(t)" class="muted">打开</span>
                  </div>
                  <div v-if="!visibleTopItems(c).length" class="section-note">该类别下没有可列出的具体项。</div>
                </div>
              </div>
            </template>
          </div>

          <div class="card">
            <div class="card-head">
              <h3>重复文件</h3>
              <span class="pill warn">{{ formatSize(dupTotal) }}</span>
              <span class="sp"></span>
              <span class="muted" style="font-size:var(--fs-sm)">按内容逐字节确认</span>
              <button class="btn ghost sm" :disabled="dupLoading || !currentPath" @click="scanDup()">
                <span v-if="dupLoading" class="spinner" />{{ dup ? '重新扫描' : '扫描' }}
              </button>
            </div>
            <div v-if="dupLoading" class="section-note">正在按大小分组后逐块比内容（大目录可能需要几秒）…</div>
            <div v-else-if="!dup" class="section-note">还没有扫描结果，点右上角「扫描」。</div>
            <div v-else-if="!groups.length" class="section-note">没有发现重复文件。</div>
            <template v-else>
              <div v-if="dup.hardlinkNote" class="section-note" style="margin-bottom:var(--s-2)">{{ dup.hardlinkNote }}</div>
              <div v-for="g in topGroups" :key="g.files[0]?.path" class="cat">
                <button class="cat-row dup-row" @click="toggleGroup(g)">
                  <span class="lbl"><span class="tw"><Icon :name="expandedGroup === g.files[0]?.path ? 'down' : 'right'" :size="10" /></span>{{ g.files[0]?.name }}</span>
                  <span class="cnt">× {{ g.fileCount }}</span>
                  <span class="track"><i :style="{ width: (g.wastedBytes / (topGroups[0]?.wastedBytes || 1)) * 100 + '%' }" /></span>
                  <span class="sz">{{ g.wastedFormatted || formatSize(g.wastedBytes) }}</span>
                  <span class="pct"></span>
                </button>
                <div v-if="expandedGroup === g.files[0]?.path" class="cat-detail">
                  <div v-for="f in g.files" :key="f.path" class="drow" :title="f.path" @click="openPath(f.path)">
                    <span class="k">{{ formatDateTime(f.mtime) }}</span>
                    <span class="p">{{ f.path }}</span>
                    <span class="muted">{{ f.hardlink ? '硬链接' : '打开' }}</span>
                  </div>
                </div>
              </div>
              <div v-if="groups.length > topGroups.length" class="section-note">只列可回收空间最大的 {{ topGroups.length }} 组（共 {{ groups.length }} 组）。</div>
            </template>
          </div>
        </div>
      </template>
    </div>
  </div>
</template>
