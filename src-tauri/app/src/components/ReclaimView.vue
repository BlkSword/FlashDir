<script setup>
import { ref, computed, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import Icon from './Icon.vue'
import { formatSize, formatSizeCompact, formatDateTime, formatError } from '../utils/format.js'
import { useToasts } from '../composables/useToasts.js'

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
const minSizeMB = ref(1)
/** 后端没有缓存/用户还没扫描时的一句话提示（比只弹 toast 更持久） */
const hint = ref('')

const devTotal = computed(() => dev.value?.devTotalSize || 0)
const dupTotal = computed(() => dup.value?.totalWastedBytes || 0)
const total = computed(() => devTotal.value + dupTotal.value)
const shareOfDir = computed(() => (props.totalSize ? (total.value / props.totalSize) * 100 : 0))
const hasData = computed(() => !!dev.value || !!dup.value)
const anyLoading = computed(() => devLoading.value || dupLoading.value)
const categories = computed(() => dev.value?.categories || [])
const maxCat = computed(() => categories.value.reduce((m, c) => Math.max(m, c.totalSize), 0) || 1)
const groups = computed(() => dup.value?.groups || [])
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
</script>

<template>
  <div class="rc">
    <div class="rc-head">
      <div class="rc-total">
        <div class="lbl">合计可回收</div>
        <div class="num mono" :class="{ zero: !total }">{{ total ? formatSize(total) : '—' }}</div>
        <div class="sub">
          <template v-if="total">
            占当前目录 <b class="mono">{{ shareOfDir.toFixed(1) }}</b>% · 开发缓存 <b class="mono">{{ formatSize(devTotal) }}</b> + 重复副本 <b class="mono">{{ formatSize(dupTotal) }}</b>
          </template>
          <template v-else>统计只读，不会删除任何文件</template>
        </div>
      </div>

      <div class="rc-legend">
        <span class="chip"><span class="sw dev" />开发缓存 {{ dev ? formatSize(devTotal) : '未分析' }}</span>
        <span class="chip"><span class="sw dup" />重复副本 {{ dup ? formatSize(dupTotal) : '未扫描' }}</span>
        <span class="chip dim">{{ currentPath || '未选择目录' }}</span>
      </div>

      <span class="spacer" />
      <div class="rc-actions">
        <button class="btn primary" :disabled="anyLoading || !currentPath" @click="analyzeAll">
          <span v-if="anyLoading" class="spinner" />一键分析
        </button>
        <button class="btn" :disabled="devLoading || !currentPath" @click="analyzeDev()">
          <span v-if="devLoading" class="spinner" />分析开发缓存
        </button>
        <label class="filter-box rc-min" title="只比较大于该体积的文件">
          <span class="section-note">最小</span>
          <input type="number" min="0" max="102400" v-model.number="minSizeMB" />
          <span class="section-note">MB</span>
        </label>
        <button class="btn" :disabled="dupLoading || !currentPath" @click="scanDup()">
          <span v-if="dupLoading" class="spinner" />扫描重复文件
        </button>
      </div>
    </div>

    <div v-if="hint" class="rc-hint"><Icon name="warn" :size="12" /><span>{{ hint }}</span></div>

    <!-- 空态：明确告诉用户"先扫描，再分析"，并把按钮摆在原地 -->
    <div v-if="!hasData && !anyLoading" class="rc-empty">
      <Icon name="tray" :size="26" />
      <div class="t">还没有可回收空间的统计</div>
      <div class="hint">
        可回收空间由两部分组成：<b>开发缓存</b>（node_modules / target / 包管理器缓存等）与
        <b>重复文件</b>（内容相同、多出来的副本）。两者都从当前目录的扫描结果里算，所以先确认
        目录已扫描，再运行分析。分析只读，不修改、不删除任何文件。
      </div>
      <div class="rc-empty-actions">
        <button class="btn primary" :disabled="!currentPath" @click="analyzeAll">
          <span v-if="anyLoading" class="spinner" />一键分析
        </button>
        <span class="section-note">也可以分别运行，先看其中一项</span>
      </div>
    </div>

    <div v-else class="rc-grid">
      <div class="card">
        <h4>
          <span>开发缓存</span>
          <span class="section-note">{{ dev ? formatSize(devTotal) + ' · ' + (dev.devItems || 0).toLocaleString() + ' 项 · 占全部 ' + (dev.devPercent || 0).toFixed(1) + '%' : '未分析' }}</span>
          <span class="spacer" />
          <button class="btn ghost" :disabled="devLoading || !currentPath" @click="analyzeDev()">
            <span v-if="devLoading" class="spinner" />{{ dev ? '重新分析' : '分析' }}
          </button>
        </h4>
        <div v-if="devLoading" class="section-note">正在分类当前目录的开发类目录…</div>
        <div v-else-if="!dev" class="section-note">还没有分析结果，点右上角「分析」。</div>
        <div v-else-if="!categories.length" class="section-note">当前目录没有识别到开发类缓存。</div>
        <div v-else class="cats">
          <div v-for="c in categories" :key="c.category" class="cat">
            <div class="cat-row" :class="{ open: expandedCat === c.category }" @click="toggleCat(c)">
              <Icon :name="expandedCat === c.category ? 'down' : 'right'" :size="11" />
              <span class="lbl">{{ c.label }}</span>
              <span class="cnt mono">{{ c.itemCount.toLocaleString() }} 项</span>
              <span class="track"><i :style="{ width: (c.totalSize / maxCat) * 100 + '%' }" /></span>
              <span class="sz mono">{{ formatSize(c.totalSize) }}</span>
              <span class="pct mono">{{ (c.percentOfDev || 0).toFixed(0) }}%</span>
            </div>
            <div v-if="expandedCat === c.category" class="cat-detail">
              <div class="section-note">{{ c.description }}</div>
              <div class="drows">
                <div
                  v-for="t in c.topItems" :key="t.name + t.size"
                  class="drow" :style="{ cursor: pathOf(t) ? 'pointer' : 'default' }"
                  :title="pathOf(t) || t.name"
                  @click="openTop(t)"
                >
                  <span class="k mono">{{ formatSizeCompact(t.size) }}</span>
                  <span class="p">{{ t.name }}</span>
                  <span v-if="pathOf(t)" class="tagline"><Icon name="folder-open" :size="12" />打开</span>
                </div>
                <div v-if="!c.topItems.length" class="section-note">该类别下没有可列出的具体项。</div>
              </div>
            </div>
          </div>
        </div>
      </div>

      <div class="card">
        <h4>
          <span>重复文件</span>
          <span class="section-note">{{ dup ? (dup.totalGroups || 0).toLocaleString() + ' 组 / ' + (dup.totalFiles || 0).toLocaleString() + ' 个文件 · 可回收 ' + formatSize(dupTotal) : '未扫描' }}</span>
          <span class="spacer" />
          <button class="btn ghost" :disabled="dupLoading || !currentPath" @click="scanDup()">
            <span v-if="dupLoading" class="spinner" />{{ dup ? '重新扫描' : '扫描' }}
          </button>
        </h4>
        <div v-if="dupLoading" class="section-note">正在按大小分组后逐块比内容（大目录可能需要几秒）…</div>
        <div v-else-if="!dup" class="section-note">还没有扫描结果，点右上角「扫描」。</div>
        <div v-else-if="!groups.length" class="section-note">没有发现重复文件。</div>
        <template v-else>
          <div v-if="dup.hardlinkNote" class="section-note" style="margin-bottom:4px">{{ dup.hardlinkNote }}</div>
          <div class="dups">
            <div v-for="g in topGroups" :key="g.files[0]?.path" class="dup">
              <div class="dup-row" @click="toggleGroup(g)">
                <Icon :name="expandedGroup === g.files[0]?.path ? 'down' : 'right'" :size="11" />
                <span class="sz mono">{{ g.sizeFormatted || formatSize(g.size) }}</span>
                <span class="cnt mono">× {{ g.fileCount }}</span>
                <span class="lbl">可回收 {{ g.wastedFormatted || formatSize(g.wastedBytes) }}</span>
                <span class="spacer" />
                <span class="tagline">{{ g.files[0]?.name }}</span>
              </div>
              <div v-if="expandedGroup === g.files[0]?.path" class="dup-files">
                <div v-for="f in g.files" :key="f.path" class="drow" :title="f.path" @click="openPath(f.path)">
                  <span class="k mono" style="width:auto">{{ formatDateTime(f.mtime) }}</span>
                  <span class="p">{{ f.path }}</span>
                  <span v-if="f.hardlink" class="tagline">硬链接</span>
                  <span class="tagline"><Icon name="folder-open" :size="12" />打开</span>
                </div>
              </div>
            </div>
          </div>
          <div v-if="groups.length > topGroups.length" class="section-note">只列可回收空间最大的 {{ topGroups.length }} 组（共 {{ groups.length }} 组）。</div>
        </template>
      </div>
    </div>
  </div>
</template>

<style scoped>
.rc { flex: 1; min-height: 0; overflow: auto; padding: 10px 12px 14px; display: flex; flex-direction: column; gap: 10px; }

.rc-head { display: flex; align-items: flex-start; gap: 14px; flex-wrap: wrap; }
.rc-total .lbl { font-size: 10.5px; color: var(--tx-3); letter-spacing: .8px; text-transform: uppercase; }
/* 这一屏只有一个数字需要"一眼看到"：给它字号，其余都退到 11px */
.rc-total .num { font-size: 34px; line-height: 1.15; color: var(--warn); margin: 2px 0 3px; }
.rc-total .num.zero { color: var(--tx-2); }
.rc-total .sub { font-size: 11px; color: var(--tx-3); }
.rc-total .sub b { color: var(--tx-1); }

.rc-legend { display: flex; flex-direction: column; gap: 4px; padding-top: 2px; }
.rc-legend .chip {
  display: inline-flex; align-items: center; gap: 6px; height: 20px; padding: 0 8px;
  background: var(--bg-1); border: 1px solid var(--bd-0); border-radius: var(--r);
  color: var(--tx-1); font-size: 11px; white-space: nowrap; max-width: 420px;
  overflow: hidden; text-overflow: ellipsis;
}
.rc-legend .chip.dim { color: var(--tx-3); font-family: var(--font-mono); }
.rc-legend .sw { width: 7px; height: 7px; border-radius: 2px; flex: 0 0 7px; }
.rc-legend .sw.dev { background: var(--heat-4); }
.rc-legend .sw.dup { background: var(--warn); }

.rc-head .spacer { flex: 1; }
.rc-actions { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.rc-min { flex: 0 0 auto; height: 24px; }
.rc-min input { width: 52px; }

.rc-hint { display: flex; align-items: center; gap: 6px; color: var(--warn); font-size: 11.5px; }
.rc-hint svg { flex: 0 0 12px; }

.rc-empty {
  flex: 1; min-height: 240px; display: flex; flex-direction: column; align-items: center; justify-content: center;
  gap: 9px; color: var(--tx-2); padding: 26px 20px;
}
.rc-empty svg { width: 26px; height: 26px; color: var(--tx-3); }
.rc-empty .t { color: var(--tx-1); font-size: 13px; }
.rc-empty .hint { font-size: 11.5px; color: var(--tx-3); max-width: 560px; text-align: center; line-height: 1.9; }
.rc-empty .hint b { color: var(--tx-1); }
.rc-empty-actions { display: flex; align-items: center; gap: 10px; margin-top: 2px; }

.rc-grid {
  display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  gap: 10px; align-items: stretch; flex: 1 1 auto; min-height: 0;
}
/* 卡片自己滚：两栏独立，撑满主区域高度而不是把空白留在下面 */
.rc-grid .card { display: flex; flex-direction: column; min-height: 0; }
.rc-grid .cats, .rc-grid .dups { overflow: auto; min-height: 0; }
.card { background: var(--bg-1); border: 1px solid var(--bd-0); border-radius: var(--r); padding: 8px 10px 10px; min-width: 0; }
.card h4 {
  margin: 0 0 7px; font-size: 10.5px; font-weight: 600; color: var(--tx-3);
  letter-spacing: .6px; text-transform: uppercase; display: flex; align-items: center; gap: 8px;
}
.card h4 .section-note { text-transform: none; letter-spacing: 0; font-weight: 400; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.card h4 .spacer { flex: 1; }
.card h4 .btn { height: 19px; font-size: 11px; padding: 0 7px; }

.cats, .dups { display: flex; flex-direction: column; }
.cat, .dup { border-bottom: 1px solid var(--bd-0); }
.cat:last-child, .dup:last-child { border-bottom: 0; }
/* 主区域宽度够：类别名、项数、条形、大小、百分比可以同排，条形不再隐藏 */
.cat-row { display: flex; align-items: center; gap: 8px; height: 24px; cursor: pointer; color: var(--tx-1); }
.cat-row:hover { background: var(--hover); }
.cat-row.open { color: var(--tx-0); }
.cat-row svg { color: var(--tx-3); flex: 0 0 11px; }
.cat-row .lbl { flex: 0 1 auto; max-width: 42%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.cat-row .cnt { flex: 0 0 auto; color: var(--tx-3); font-size: 10.5px; }
.cat-row .track { flex: 1 1 auto; min-width: 50px; height: 6px; background: var(--bg-3); border-radius: 2px; overflow: hidden; }
.cat-row .track i { display: block; height: 100%; background: var(--heat-4); }
.cat-row .sz { flex: 0 0 auto; color: var(--tx-0); font-size: 11px; }
.cat-row .pct { flex: 0 0 30px; text-align: right; color: var(--tx-3); font-size: 10.5px; }
.cat-detail { padding: 2px 0 8px 20px; }
.drows { display: flex; flex-direction: column; gap: 2px; }
.drow { display: flex; align-items: center; gap: 8px; height: 21px; padding: 0 2px; border-radius: 2px; color: var(--tx-1); }
.drow:hover { background: var(--hover); color: var(--tx-0); }
.drow .k { flex: 0 0 62px; text-align: right; font-size: 10.5px; color: var(--tx-0); }
.drow .p { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); font-size: 11px; }

.dup-row { display: flex; align-items: center; gap: 8px; height: 24px; cursor: pointer; color: var(--tx-1); }
.dup-row:hover { background: var(--hover); }
.dup-row svg { color: var(--tx-3); flex: 0 0 11px; }
.dup-row .sz { flex: 0 0 auto; color: var(--tx-0); font-size: 11px; }
.dup-row .cnt { flex: 0 0 auto; color: var(--tx-2); font-size: 10.5px; }
.dup-row .lbl { flex: 0 0 auto; color: var(--warn); font-size: 11px; }
.dup-row .spacer { flex: 1; }
.dup-row .tagline { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.dup-files { padding: 2px 0 6px 20px; }
.dup-files .drow { cursor: pointer; }

/* 与整体断点顺序一致：主区域变窄时两栏改一栏，而不是把每栏压到看不见 */
@media (max-width: 1100px) {
  .rc-grid { grid-template-columns: minmax(0, 1fr); flex: 0 0 auto; }
  .rc-grid .cats, .rc-grid .dups { overflow: visible; }
  .rc-total .num { font-size: 28px; }
}
</style>
