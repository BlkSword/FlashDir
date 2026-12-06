<script setup>
import { computed, nextTick, onMounted, onUnmounted, ref } from 'vue'
import Icon from './Icon.vue'

// 命令栏：把原来的「标题栏 + 工具栏」合成一行 44px。
// 这一行只回答两件事：当前在哪（面包屑）、要做什么（输入框 + 扫描 + 更多）。
// 主视图切换在左侧图标栏，列表/热图切换在右侧分段，其余操作收进「更多」。
const props = defineProps({
  path: { type: String, default: '' },
  totalItems: { type: Number, default: 0 },
  loading: { type: Boolean, default: false },
  filter: { type: String, default: '' },
  hits: { type: Number, default: 0 },
  view: { type: String, default: 'list' },
  mainView: { type: String, default: 'files' },
  theme: { type: String, default: 'auto' },
  canBack: { type: Boolean, default: false },
  canForward: { type: Boolean, default: false },
  canUp: { type: Boolean, default: false },
})
const emit = defineEmits([
  'navigate', 'scan', 'force-scan', 'cancel-scan', 'refresh',
  'update:filter', 'update:view', 'search-global', 'command',
  'export', 'up', 'back', 'forward', 'browse',
  'snapshot', 'settings', 'mcp-config', 'diagnostics', 'about', 'admin',
])

const themeIcon = computed(() => (props.theme === 'light' ? 'sun' : props.theme === 'dark' ? 'moon' : 'auto'))
const themeLabel = computed(() => ({ auto: '跟随系统', dark: '深色', light: '浅色' }[props.theme] || '跟随系统'))

const segments = computed(() => {
  const p = (props.path || '').replace(/\\/g, '/')
  if (!p) return []
  const parts = p.split('/').filter(Boolean)
  const out = []
  let acc = ''
  parts.forEach((seg, i) => {
    acc = i === 0 ? seg : acc + '/' + seg
    out.push({ label: seg, path: acc, last: i === parts.length - 1 })
  })
  return out
})

/* ── 路径内联编辑 ─────────────────────────────────────────── */
const editing = ref(false)
const draft = ref('')
const pathInput = ref(null)
const startEdit = async () => {
  if (props.loading) return
  draft.value = props.path || ''
  editing.value = true
  await nextTick()
  pathInput.value?.focus()
  pathInput.value?.select()
}
const commitEdit = () => {
  if (!editing.value) return
  editing.value = false
  const v = draft.value.trim()
  if (v && v !== props.path) emit('scan', v)
}

/* ── 更多菜单 ─────────────────────────────────────────────── */
const moreOpen = ref(false)
const moreRef = ref(null)
function pickMore(id) {
  moreOpen.value = false
  if (id === 'force') emit('force-scan')
  else if (id === 'browse') emit('browse')
  else if (id === 'export') emit('export')
  else if (id === 'snapshot') emit('snapshot')
  else if (id === 'settings') emit('settings')
  else if (id === 'mcp') emit('mcp-config')
  else if (id === 'diagnostics') emit('diagnostics')
  else if (id === 'about') emit('about')
  else if (id === 'admin') emit('admin')
}
function onDocDown(e) {
  if (moreOpen.value && moreRef.value && !moreRef.value.contains(e.target)) moreOpen.value = false
}
onMounted(() => document.addEventListener('mousedown', onDocDown, true))
onUnmounted(() => document.removeEventListener('mousedown', onDocDown, true))

const onFilterInput = (e) => emit('update:filter', e.target.value)
const onFilterEnter = () => emit('search-global', props.filter)
</script>

<template>
  <header class="cmdbar" data-tauri-drag-region>
    <div class="brand">
      <Icon name="mark" :size="18" />
      <span>FlashDir</span>
    </div>

    <div class="nav">
      <button class="ibtn" :disabled="!canBack" title="后退（Alt+←）" @click="emit('back')"><Icon name="left" /></button>
      <button class="ibtn" :disabled="!canForward" title="前进" @click="emit('forward')"><Icon name="right" /></button>
      <button class="ibtn" :disabled="!canUp" title="上一级（Backspace）" @click="emit('up')"><Icon name="up" /></button>
    </div>

    <div class="crumbs" title="双击可编辑路径" @dblclick.stop="startEdit">
      <template v-if="!editing">
        <template v-for="(s, i) in segments" :key="s.path">
          <span v-if="i" class="sep">›</span>
          <span class="crumb" :class="{ cur: s.last }" :title="s.path" @click="emit('navigate', s.path)">{{ s.label }}</span>
        </template>
        <span v-if="!segments.length" class="crumb">未选择目录</span>
        <span class="sp" />
        <button class="ibtn" title="双击路径可编辑；点这里选择目录…" @click="emit('browse')"><Icon name="folder-open" :size="14" /></button>
      </template>
      <input
        v-else
        ref="pathInput"
        v-model="draft"
        spellcheck="false"
        @keydown.enter.prevent="commitEdit"
        @keydown.esc="editing = false"
        @blur="commitEdit"
      />
    </div>

    <span class="sp" />

    <label class="field omni" title="输入即过滤当前目录；按 Enter 用全局索引搜索整个磁盘（Ctrl+F 聚焦）">
      <Icon :name="filter ? 'search' : 'filter'" :size="14" />
      <input
        :value="filter"
        class="omni-input"
        placeholder="过滤当前目录 · Enter 搜全盘"
        spellcheck="false"
        autocomplete="off"
        @input="onFilterInput"
        @keydown.enter.prevent="onFilterEnter"
      />
      <span v-if="filter" class="pill neutral">{{ filter ? hits + ' 命中' : '' }} · Enter</span>
      <kbd>Ctrl K</kbd>
    </label>

    <div class="actions">
      <button class="ibtn" title="命令面板与全盘搜索（Ctrl K）" @click="emit('command')"><Icon name="search" /></button>
      <div v-if="mainView === 'files'" class="seg icon" role="group" aria-label="显示方式">
        <button :class="{ on: view === 'list' }" title="列表" @click="emit('update:view', 'list')"><Icon name="list" /></button>
        <button :class="{ on: view === 'map' }" title="热图" @click="emit('update:view', 'map')"><Icon name="grid" /></button>
      </div>
      <button class="btn primary" :disabled="loading" title="扫描当前路径" @click="emit('scan', path)">
        <span v-if="loading" class="spinner" /><Icon v-else name="scan" :size="14" />扫描
      </button>
      <button v-if="loading" class="ibtn" title="取消扫描（Esc）" @click="emit('cancel-scan')"><Icon name="xc" /></button>
      <button v-else class="ibtn" :disabled="!path" title="增量刷新（F5）" @click="emit('refresh')"><Icon name="refresh" /></button>
      <div ref="moreRef" class="more-wrap">
        <button class="ibtn" title="更多操作" @click="moreOpen = !moreOpen"><Icon name="dots" /></button>
        <div v-if="moreOpen" class="more-menu">
          <button @click="pickMore('force')"><Icon name="zap" :size="14" />强制全量重扫<span class="hint">Ctrl+Shift+R</span></button>
          <button @click="pickMore('browse')"><Icon name="folder-open" :size="14" />选择目录…</button>
          <button @click="pickMore('export')"><Icon name="tray" :size="14" />导出当前页 CSV</button>
          <button @click="pickMore('snapshot')"><Icon name="clock" :size="14" />保存当前目录快照</button>
          <hr />
          <button @click="pickMore('settings')"><Icon name="settings" :size="14" />设置：MCP 端点</button>
          <button @click="pickMore('mcp')"><Icon name="dev" :size="14" />MCP 接入配置</button>
          <button @click="pickMore('diagnostics')"><Icon name="info" :size="14" />运行诊断</button>
          <button @click="pickMore('about')"><Icon name="info" :size="14" />关于 FlashDir</button>
          <hr />
          <button @click="pickMore('admin')"><Icon name="shield" :size="14" />以管理员重启（启用 MFT / USN）</button>
        </div>
      </div>
      <button class="ibtn" :title="'主题：' + themeLabel + '（点击切换）'" @click="emit('cycle-theme')">
        <Icon :name="themeIcon" />
      </button>
    </div>
  </header>
</template>