<script setup>
import { ref, computed, watch, nextTick } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import Icon from './Icon.vue'
import { formatSizeCompact } from '../utils/format.js'
import { searchGlobal } from '../utils/globalSearchApi.js'
import { settings } from '../composables/useSettings.js'

const props = defineProps({
  open: { type: Boolean, default: false },
  commands: { type: Array, default: () => [] },
  indexCount: { type: Number, default: 0 },
  indexPartial: { type: Boolean, default: false },
  scope: { type: String, default: '' },
  seed: { type: String, default: '' },
})
const emit = defineEmits(['close', 'run', 'open-path', 'navigate', 'open-full'])

const q = ref('')
const active = ref(0)
const results = ref([])
const searching = ref(false)
/** 索引未就绪 / 空结果时的诊断信息 */
const searchNote = ref('')
/** 命中总数（可能远大于面板显示的条数） */
const totalHits = ref(0)
/** 命中总数是否被封顶（后端 cap）*/
const totalCapped = ref(false)
const inputRef = ref(null)
let timer = null
let seq = 0

const isCommandMode = computed(() => q.value.trim().startsWith('>'))
const cmdQuery = computed(() => q.value.trim().replace(/^>\s*/, '').toLowerCase())

const filteredCommands = computed(() => {
  const list = props.commands
  if (!cmdQuery.value) return list
  return list.filter((c) =>
    (c.label + ' ' + (c.keywords || '')).toLowerCase().includes(cmdQuery.value)
  )
})

const items = computed(() => {
  if (isCommandMode.value) {
    return filteredCommands.value.map((c) => ({
      kind: 'cmd', id: c.id, label: c.label, hint: c.hint, icon: c.icon, right: c.shortcut || '',
    }))
  }
  return results.value.map((r) => ({
    kind: 'file',
    id: r.path,
    label: r.name || (r.path || '').split('/').pop(),
    path: r.path,
    isDir: r.isDir,
    size: r.size,
    right: formatSizeCompact(r.size),
  }))
})

const runSearch = async () => {
  const query = q.value.trim()
  if (!query || isCommandMode.value) {
    results.value = []
    return
  }
  const my = ++seq
  searching.value = true
  searchNote.value = ''
  totalHits.value = 0
  totalCapped.value = false
  try {
    const res = await searchGlobal(query, { limit: settings.search.limit })
    if (my !== seq) return
    // 用户设置：目录是否参与、结果排序
    let rows = (res.results || []).filter((r) => settings.search.includeDirs || !r.isDir)
    if (settings.search.sort === 'size') rows = rows.slice().sort((a, b) => b.size - a.size)
    else if (settings.search.sort === 'name') rows = rows.slice().sort((a, b) => a.name.localeCompare(b.name))
    results.value = rows
    totalHits.value = res.total || res.results.length
    totalCapped.value = !!res.totalCapped
    if (!res.ready) {
      searchNote.value = '全局索引尚未就绪，正在后台构建；稍后重试或按 Ctrl+K 运行“建立全局索引”'
    } else if (res.total > res.results.length) {
      searchNote.value =
        '共 ' + res.total.toLocaleString() + ' 项命中，这里只显示前 ' + res.results.length +
        ' 项（按 Ctrl+Enter 查看全部结果）'
    } else if (!res.results.length && res.indexSize) {
      searchNote.value =
        '索引中有 ' + res.indexSize.toLocaleString() + ' 项但没有匹配' +
        (res.sampleNames.length ? '；索引内名称示例：' + res.sampleNames.slice(0, 3).join('、') : '')
    }
  } catch (e) {
    if (my === seq) {
      results.value = []
      searchNote.value = '搜索失败：' + (e && (e.message || e))
    }
  } finally {
    if (my === seq) searching.value = false
  }
}

watch(q, () => {
  active.value = 0
  clearTimeout(timer)
  if (isCommandMode.value) { results.value = []; return }
  timer = setTimeout(runSearch, settings.search.debounceMs)
})

watch(() => props.open, async (v) => {
  if (!v) return
  q.value = props.seed || ''
  // 赋值 q 会触发上面的 watch 排一个 160ms 防抖任务；下面会立刻同步搜索一次，
  // 所以必须取消该防抖任务，否则每次打开面板都会白跑一次 IPC 搜索。
  clearTimeout(timer)
  results.value = []
  searchNote.value = ''
  active.value = 0
  await nextTick()
  inputRef.value?.focus()
  if (q.value) runSearch()
})

const move = (delta) => {
  const n = items.value.length
  if (!n) return
  active.value = (active.value + delta + n) % n
}

const choose = (idx = active.value) => {
  const it = items.value[idx]
  if (!it) return
  if (it.kind === 'cmd') emit('run', it.id)
  else if (it.isDir) emit('navigate', it.path)
  else emit('open-path', it.path)
  emit('close')
}

const onKey = (e) => {
  if (e.key === 'ArrowDown') { e.preventDefault(); move(1) }
  else if (e.key === 'ArrowUp') { e.preventDefault(); move(-1) }
  // Ctrl/⌘+Enter 必须排在裸 Enter 之前：否则永远匹配不到（旧实现里该分支不可达，
  // "查看全部结果" 因此完全失效）。
  else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
    e.preventDefault()
    emit('open-full', q.value.trim())
    emit('close')
  }
  else if (e.key === 'Enter') { e.preventDefault(); choose() }
  else if (e.key === 'Escape') { e.preventDefault(); emit('close') }
  else if (e.key === 'Tab') {
    // Tab 在"文件搜索 / 命令"之间来回切换（早期只能单向进入命令模式，用户会以为搜索坏了）
    e.preventDefault()
    q.value = isCommandMode.value ? q.value.replace(/^>\s*/, '') : '> ' + q.value.trim()
    if (!isCommandMode.value) runSearch()
  }
}
</script>

<template>
  <template v-if="open">
    <div class="overlay" @click="emit('close')" />
    <div class="palette" role="dialog" aria-label="命令与文件搜索">
      <div class="pal-input">
        <Icon :name="isCommandMode ? 'zap' : 'search'" :size="18" />
        <input
          ref="inputRef"
          v-model="q"
          spellcheck="false"
          :placeholder="isCommandMode ? '输入命令名…' : '搜索文件（Everything 式语法）；Tab 切换到命令'"
          @keydown="onKey"
        />
        <span class="scope">
          {{ isCommandMode ? '命令' : (indexPartial ? '部分索引' : '全部索引') }}
          <template v-if="indexCount"> · {{ indexCount.toLocaleString() }} 项</template>
          <template v-if="scope"> · {{ scope }}</template>
        </span>
      </div>

      <div class="pal-list">
        <div v-if="searching" class="pal-group section-note">正在搜索…</div>
        <div v-else-if="searchNote" class="pal-group note warn"><Icon name="warn" :size="12" />{{ searchNote }}</div>
        <div v-else-if="!items.length && !searchNote" class="pal-group section-note">
          <template v-if="isCommandMode">没有匹配的命令。</template>
          <template v-else-if="q.trim()">没有匹配的文件。语法：ext:zip size:&gt;1GB dir:node_modules !tmp type:dir</template>
          <template v-else>输入文件名开始搜索；Tab 切换到命令模式（&gt;）。</template>
        </div>
        <template v-else>
          <div class="label pal-group">{{ isCommandMode ? '命令' : '结果' }}</div>
          <div
            v-for="(it, i) in items"
            :key="it.kind + ':' + it.id"
            class="pal-item"
            :class="{ on: i === active }"
            @mouseenter="active = i"
            @click="choose(i)"
          >
            <Icon :name="it.kind === 'cmd' ? (it.icon || 'zap') : (it.isDir ? 'folder' : 'file')" :size="16" />
            <span class="main">
              {{ it.label }}
              <span v-if="it.path" class="p">{{ it.path }}</span>
            </span>
            <span class="right">{{ it.right }}</span>
          </div>
        </template>
      </div>

      <div class="pal-foot">
        <span><kbd>↑</kbd> <kbd>↓</kbd> 选择</span>
        <span><kbd>Enter</kbd> 打开</span>
        <span><kbd>Tab</kbd> 命令模式</span>
        <span><kbd>Esc</kbd> 关闭</span>
        <span v-if="!isCommandMode && totalHits > 0">
          共 <b class="mono">{{ totalHits.toLocaleString() }}{{ totalCapped ? '+' : '' }}</b> 项命中
          <template v-if="totalHits > items.length"> · <kbd>Ctrl</kbd>+<kbd>Enter</kbd> 查看全部</template>
        </span>
        <span class="sp"></span>
        <span>文件搜索走全局索引；目录项回车进入并扫描</span>
      </div>
    </div>
  </template>
</template>
