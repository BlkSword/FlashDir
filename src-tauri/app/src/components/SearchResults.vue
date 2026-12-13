<script setup>
import { ref, computed, onMounted, onUnmounted, watch } from 'vue'
import Icon from './Icon.vue'
import { formatSize, formatDateTime } from '../utils/format.js'

const props = defineProps({
  query: { type: String, default: '' },
  results: { type: Array, default: () => [] },
  total: { type: Number, default: 0 },
  truncated: { type: Boolean, default: false },
  /** 命中总数被封顶：total 只是下限，显示成「N+」 */
  totalCapped: { type: Boolean, default: false },
  loading: { type: Boolean, default: false },
  loadingMore: { type: Boolean, default: false },
  elapsedMs: { type: Number, default: 0 },
  indexCount: { type: Number, default: 0 },
  indexPartial: { type: Boolean, default: false },
  /** 索引增量已失效（可能漏搜新建文件） */
  indexStale: { type: Boolean, default: false },
  scope: { type: String, default: '' },
  exporting: { type: Boolean, default: false },
})
// 'copy' 改为 'context'：旧实现右键直接复制路径，与 FileTable 的右键上下文菜单不一致
const emit = defineEmits(['open', 'navigate', 'back', 'retry', 'context', 'more', 'export-all'])

const ROW_H = 30
const body = ref(null)
const active = ref(-1)
const scrollTop = ref(0)
const viewportH = ref(400)
let ro = null
let rafId = 0

const rows = computed(() => props.results)

/* ── 虚拟滚动：只渲染可视窗口内的行（几万条也不卡） ── */
const OVERSCAN = 12
const startIndex = computed(() => Math.max(0, Math.floor(scrollTop.value / ROW_H) - OVERSCAN))
const endIndex = computed(() =>
  Math.min(rows.value.length, Math.ceil((scrollTop.value + viewportH.value) / ROW_H) + OVERSCAN)
)
const visibleRows = computed(() =>
  rows.value.slice(startIndex.value, endIndex.value).map((r, i) => ({ r, idx: startIndex.value + i }))
)
const padTop = computed(() => startIndex.value * ROW_H)
const totalHeight = computed(() => rows.value.length * ROW_H)

function readSize() {
  const el = body.value
  if (!el) return
  viewportH.value = el.clientHeight || 400
  scrollTop.value = el.scrollTop
}
/** ResizeObserver 一帧内可能回调多次（观察滚动容器时尤其明显），
 *  旧实现每次回调都同步写响应式状态 → 高频重渲染。合并到一帧一次。 */
function measure() {
  if (rafId) return
  rafId = requestAnimationFrame(() => {
    rafId = 0
    readSize()
  })
}
function onScroll() {
  const el = body.value
  if (el) scrollTop.value = el.scrollTop
}
function onContext(r, idx, e) {
  active.value = idx
  emit('context', { item: r, event: e })
}
onMounted(() => {
  readSize() // 首帧同步测量，避免先按默认 400px 渲染
  if (typeof ResizeObserver !== 'undefined') {
    ro = new ResizeObserver(measure)
    if (body.value) ro.observe(body.value)
  }
})
onUnmounted(() => {
  if (rafId) cancelAnimationFrame(rafId)
  ro?.disconnect()
})
watch(
  () => props.query,
  () => {
    active.value = -1
    if (body.value) body.value.scrollTop = 0
    scrollTop.value = 0
  }
)

function move(delta) {
  if (!rows.value.length) return
  const next = Math.min(rows.value.length - 1, Math.max(0, (active.value < 0 ? -1 : active.value) + delta))
  active.value = next
  // 让目标行进入可视窗口（虚拟列表里行可能尚未渲染）
  const el = body.value
  if (el) {
    const top = next * ROW_H
    if (top < el.scrollTop) el.scrollTop = top
    else if (top + ROW_H > el.scrollTop + el.clientHeight) el.scrollTop = top + ROW_H - el.clientHeight
    scrollTop.value = el.scrollTop
  }
}
function openRow(i = active.value) {
  const r = rows.value[i]
  if (!r) return
  if (r.isDir) emit('navigate', r.path)
  else emit('open', r.path)
}
function onKey(e) {
  if (e.key === 'ArrowDown') { e.preventDefault(); move(1) }
  else if (e.key === 'ArrowUp') { e.preventDefault(); move(-1) }
  else if (e.key === 'PageDown') { e.preventDefault(); move(Math.floor(viewportH.value / ROW_H)) }
  else if (e.key === 'PageUp') { e.preventDefault(); move(-Math.floor(viewportH.value / ROW_H)) }
  else if (e.key === 'Enter') { e.preventDefault(); openRow() }
  else if (e.key === 'Escape') { e.preventDefault(); emit('back') }
}
/** 滚到底部自动加载下一页（还有更多时） */
function onScrollLoad() {
  onScroll()
  const el = body.value
  if (!el || props.loadingMore || !props.truncated) return
  if (el.scrollTop + el.clientHeight >= el.scrollHeight - 120) emit('more')
}
</script>

<template>
  <div class="view" style="flex:1;min-height:0;display:flex;flex-direction:column">
    <div class="searchbar">
      <span class="pill accent">全盘搜索</span>
      <span class="q">{{ query }}</span>
      <span class="badge" :class="results.length ? 'ok' : 'warn'">
        命中 {{ (total || results.length).toLocaleString() }}{{ totalCapped ? '+' : '' }} 项
      </span>
      <span class="meta">
        索引 {{ indexCount.toLocaleString() }} 项<template v-if="indexPartial">（部分目录）</template>
        · 耗时 {{ elapsedMs }} ms<template v-if="scope"> · 范围 {{ scope }}</template>
      </span>
      <span class="spacer"></span>
      <button v-if="truncated" class="chip" :disabled="loadingMore" title="再加载 1000 条" @click="emit('more')">
        <span v-if="loadingMore" class="spinner" /><Icon v-else name="down" :size="13" />加载更多
      </button>
      <button class="chip" :disabled="exporting || !results.length" title="导出全部命中（最多 5 万条）为 CSV" @click="emit('export-all')">
        <span v-if="exporting" class="spinner" /><Icon v-else name="tray" :size="13" />导出全部
      </button>
      <button class="chip" title="重新搜索" @click="emit('retry')"><Icon name="refresh" :size="13" />重试</button>
      <button class="chip" title="返回目录浏览（Esc）" @click="emit('back')"><Icon name="left" :size="13" />返回目录</button>
    </div>

    <div class="thead search">
      <div>名称</div>
      <div class="r">大小</div>
      <div class="r">修改时间</div>
    </div>

    <div ref="body" class="tbody" tabindex="0" @keydown="onKey" @scroll="onScrollLoad">
      <div v-if="loading" class="empty"><span class="spinner" /><span class="t">正在搜索…</span></div>
      <div v-else-if="!rows.length" class="empty">
        <Icon name="search" :size="26" />
        <span class="t">没有匹配的条目</span>
        <span v-if="indexStale" class="hint warn-line">索引的增量更新已失效，新建或改名的文件可能不在索引里；应用会自动重建一次，也可以现在手动重建。</span>
        <span class="hint">
          语法：<span class="mono">ext:zip</span> · <span class="mono">size:&gt;1GB</span> ·
          <span class="mono">dir:node_modules</span> · <span class="mono">!tmp</span> ·
          <span class="mono">type:file|dir</span> · <span class="mono">mtime:&gt;7d</span>
        </span>
      </div>
      <template v-else>
        <div :style="{ height: totalHeight + 'px', position: 'relative' }">
          <div :style="{ transform: 'translateY(' + padTop + 'px)' }">
            <div
              v-for="row in visibleRows"
              :key="row.r.path"
              class="trow search"
              :class="{ sel: row.idx === active }"
              :data-idx="row.idx"
              @click="active = row.idx"
              @dblclick="openRow(row.idx)"
              @contextmenu.prevent="onContext(row.r, row.idx, $event)"
            >
              <div class="n">
                <Icon :name="row.r.isDir ? 'folder' : 'file'" :size="16" />
                <span class="truncate" :title="row.r.name">{{ row.r.name }}</span>
                <span class="p">{{ row.r.path }}</span>
              </div>
              <div class="v r">{{ formatSize(row.r.size) }}</div>
              <div class="tm" :title="formatDateTime(row.r.mtime)">{{ formatDateTime(row.r.mtime) }}</div>
            </div>
          </div>
        </div>
      </template>
    </div>

    <div class="tfoot">
      <span>
        <template v-if="total > results.length">
          共 <b>{{ total.toLocaleString() }}{{ totalCapped ? '+' : '' }}</b> 项命中 · 已加载 <b>{{ results.length.toLocaleString() }}</b> 项 · 滚到底部或点「加载更多」
        </template>
        <template v-else>共 <b>{{ results.length.toLocaleString() }}</b> 项命中</template>
      </span>
      <span class="spacer"></span>
      <span><kbd>↑</kbd><kbd>↓</kbd> 选择 · <kbd>Enter</kbd> 打开 · <kbd>Esc</kbd> 返回</span>
    </div>
  </div>
</template>
