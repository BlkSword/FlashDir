<script setup>
import { computed, ref } from 'vue'
import Icon from './Icon.vue'
import { formatSize, formatDateTime, formatRelative, percentOf, heatLevel } from '../utils/format.js'
import { hintFor } from '../utils/hints.js'

// 文件表：7 列 → 4 列。
// 名称（含行内提示）/ 大小（占比条 + 数值）/ 30 天变化 / 修改时间。
// 「占父目录」并入占比条；「最近访问」在 Windows 默认设置下常年未启用，移到检查器；
// 独立的「提示」列改成名称后的胶囊，只给真正值得动手的条目。
const props = defineProps({
  items: { type: Array, default: () => [] },
  totalSize: { type: Number, default: 0 },
  parentTotal: { type: Number, default: 0 },
  totalItems: { type: Number, default: 0 },
  loading: { type: Boolean, default: false },
  sortConfig: { type: Object, default: () => ({ column: 'size', direction: 'desc' }) },
  page: { type: Number, default: 1 },
  pageSize: { type: Number, default: 100 },
  filter: { type: String, default: '' },
  selectedPath: { type: String, default: '' },
  mftAvailable: { type: Boolean, default: false },
  /** 目录级快照差值：{ [path]: deltaBytes }，来自 dir_history_diff */
  deltaMap: { type: Object, default: () => ({}) },
  deltaDays: { type: Number, default: 30 },
  /** 设置：行内提示胶囊 / 「30 天变化」列 */
  showHints: { type: Boolean, default: true },
  showDelta: { type: Boolean, default: true },
})
const emit = defineEmits([
  'sort', 'select', 'open', 'context', 'page-change', 'page-size-change', 'up',
])

const body = ref(null)
const selected = ref(-1)

const allColumns = [
  { key: 'name', label: '名称', sortable: true },
  { key: 'size', label: '大小', sortable: true, num: true },
  { key: 'delta', label: '变化', sortable: false, num: true },
  { key: 'mtime', label: '修改时间', sortable: true, num: true },
]
const columns = computed(() => (props.showDelta ? allColumns : allColumns.filter((c) => c.key !== 'delta')))

const maxSize = computed(() => props.items.reduce((m, i) => Math.max(m, i.size), 0))
const totalPages = computed(() => Math.max(1, Math.ceil(props.totalItems / props.pageSize)))
const rangeStart = computed(() => (props.totalItems ? (props.page - 1) * props.pageSize + 1 : 0))
const rangeEnd = computed(() => Math.min(props.totalItems, props.page * props.pageSize))

const sortArrow = (key) =>
  props.sortConfig.column === key ? (props.sortConfig.direction === 'desc' ? 'desc' : 'asc') : ''
const hintOf = (item) => hintFor(item)
const deltaOf = (item) => {
  const d = props.deltaMap && props.deltaMap[item.path]
  return typeof d === 'number' ? d : null
}
const itemsOf = computed(() => props.items)

function selectRow(idx) {
  selected.value = idx
  const item = props.items[idx]
  if (item) emit('select', item)
}

function onKeydown(e) {
  if (!props.items.length) return
  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
    e.preventDefault()
    const next = Math.min(props.items.length - 1, Math.max(0, (selected.value < 0 ? -1 : selected.value) + (e.key === 'ArrowDown' ? 1 : -1)))
    selectRow(next)
    const el = body.value?.querySelector('[data-idx="' + next + '"]')
    el?.scrollIntoView({ block: 'nearest' })
  } else if (e.key === 'Enter') {
    const item = props.items[selected.value]
    if (item) emit('open', item)
  } else if (e.key === 'Backspace') {
    e.preventDefault()
    emit('up')
  } else if (e.altKey && /^[1-4]$/.test(e.key)) {
    e.preventDefault()
    const col = columns.value[Number(e.key) - 1]
    if (col?.sortable) emit('sort', col.key)
  }
}

function onContext(item, idx, e) {
  selectRow(idx)
  emit('context', { item, event: e })
}

function changePage(p) {
  if (p < 1 || p > totalPages.value) return
  selected.value = -1
  emit('page-change', p)
}
</script>

<template>
  <div class="table-wrap" :class="{ 'no-delta': !showDelta }" tabindex="0" @keydown="onKeydown" style="display:flex;flex-direction:column;min-height:0;flex:1">
    <div class="thead">
      <div
        v-for="c in columns"
        :key="c.key"
        :class="[{ sortable: c.sortable, r: c.num && c.key !== 'name' }, sortArrow(c.key) ? 'on' : '']"
        :title="c.sortable ? '点击排序（Alt+' + columns.indexOf(c) + 1 + '）' : ''"
        @click="c.sortable && emit('sort', c.key)"
      >
        <template v-if="c.key === 'delta'">变化 · {{ deltaDays }} 天</template>
        <template v-else>{{ c.label }}</template>
        <span v-if="sortArrow(c.key)" class="arrow" :class="sortArrow(c.key)" />
      </div>
    </div>

    <div ref="body" class="tbody">
      <div v-if="loading && !items.length" class="empty">
        <span class="spinner" />
        <span class="t">正在读取目录…</span>
      </div>
      <div v-else-if="!items.length" class="empty">
        <Icon name="search" :size="26" />
        <span class="t">{{ filter ? '没有匹配的条目' : '该目录为空或尚未扫描' }}</span>
        <span class="hint">
          <template v-if="filter">
            查询：<span class="mono">{{ filter }}</span> —— 试试去掉 <span class="mono">size</span> 限制，
            或检查 <span class="mono">ext:</span> 拼写。语法：<span class="mono">ext:zip size:&gt;1GB dir:node_modules !tmp type:file mtime:&gt;7d</span>
          </template>
          <template v-else>
            在命令栏输入路径后按 Enter 扫描；
            <template v-if="mftAvailable">当前可走 MFT 直读（秒级）。</template>
            <template v-else>当前未启用 MFT 直读，将回退目录遍历；以管理员身份重启可启用。</template>
          </template>
        </span>
      </div>

      <div
        v-for="(item, idx) in itemsOf"
        :key="item.path"
        class="trow"
        :class="{ sel: item.path === selectedPath }"
        :data-idx="idx"
        @click="selectRow(idx)"
        @dblclick="emit('open', item)"
        @contextmenu.prevent="onContext(item, idx, $event)"
      >
        <div class="nm">
          <Icon :name="item.isDir ? 'folder' : 'file'" :size="16" />
          <span class="n" :title="item.path">{{ item.name }}</span>
          <span v-if="showHints && hintOf(item).text" class="pill" :class="hintOf(item).cls">{{ hintOf(item).text }}</span>
        </div>
        <div class="sz">
          <span class="track">
            <i
              :class="heatLevel(item.size, maxSize) >= 4 ? '' : 'calm'"
              :style="heatLevel(item.size, maxSize) >= 4
                ? { width: percentOf(item.size, maxSize) + '%', background: 'var(--heat-' + heatLevel(item.size, maxSize) + ')' }
                : { width: percentOf(item.size, maxSize) + '%' }"
            />
          </span>
          <span class="v" :title="'占本页最大项 ' + percentOf(item.size, maxSize).toFixed(1) + '% · 占父目录 ' + percentOf(item.size, parentTotal).toFixed(1) + '%'">
            {{ formatSize(item.size) }}
          </span>
        </div>
        <div v-if="showDelta" class="r dl" :class="deltaOf(item) === null ? '' : deltaOf(item) > 0 ? 'up' : deltaOf(item) < 0 ? 'down' : ''">
          <template v-if="deltaOf(item) === null || deltaOf(item) === 0"></template>
          <template v-else>{{ deltaOf(item) > 0 ? '+' : '−' }}{{ formatSize(Math.abs(deltaOf(item))) }}</template>
        </div>
        <div class="tm" :title="formatDateTime(item.mtime)">{{ formatRelative(item.mtime) }}</div>
      </div>
    </div>

    <div class="tfoot">
      <span>显示 <b>{{ rangeStart }}–{{ rangeEnd }}</b> / <b>{{ totalItems.toLocaleString() }}</b> 项</span>
      <span class="spacer" />
      <div class="pager">
        <button :disabled="page <= 1" title="第一页" @click="changePage(1)">«</button>
        <button :disabled="page <= 1" @click="changePage(page - 1)">上一页</button>
        <span class="cur">{{ page }} / {{ totalPages }}</span>
        <button :disabled="page >= totalPages" @click="changePage(page + 1)">下一页</button>
        <button :disabled="page >= totalPages" title="最后一页" @click="changePage(totalPages)">»</button>
        <select :value="pageSize" @change="emit('page-size-change', Number($event.target.value))">
          <option :value="100">100/页</option>
          <option :value="200">200/页</option>
          <option :value="500">500/页</option>
          <option :value="1000">1000/页</option>
        </select>
      </div>
    </div>
  </div>
</template>
