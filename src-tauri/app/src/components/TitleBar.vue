<script setup>
import { computed, ref, nextTick } from 'vue'
import Icon from './Icon.vue'

// 第 1 行：品牌 · 面包屑 · 全盘搜索 · 视图开关。
// 卷容量条已搬进目录树顶部（与树里的盘符行合并），这里不再重复读 volumes。
const props = defineProps({
  path: { type: String, default: '' },
  totalItems: { type: Number, default: 0 },
  theme: { type: String, default: 'auto' },
  treeVisible: { type: Boolean, default: true },
  panelVisible: { type: Boolean, default: true },
  /** 主视图：files = 文件（列表/热图），growth = 增长，reclaim = 可回收。
   *  它是"先选看什么"，与文件视图内部的"列表/热图"（Toolbar 里那个 seg）不是同一层。 */
  mainView: { type: String, default: 'files' },
})
const emit = defineEmits([
  'navigate', 'scan', 'command', 'cycle-theme', 'toggle-tree', 'toggle-panel', 'settings',
  'update:mainView',
])

/** 主视图列表：顺序即用户理解的"看文件 → 看变化 → 看能清多少" */
const MAIN_VIEWS = [
  { key: 'files', label: '文件', hint: '文件表（列表 / 热图）' },
  { key: 'growth', label: '增长', hint: '上次快照 vs 现在的净增与 Top 增长目录' },
  { key: 'reclaim', label: '可回收', hint: '开发缓存 + 重复文件：这台机器能腾出多少空间' },
]

const themeLabel = computed(() => ({ auto: '跟随系统', dark: '深色', light: '浅色' }[props.theme] || '跟随系统'))
const themeIcon = computed(() => (props.theme === 'light' ? 'sun' : props.theme === 'dark' ? 'moon' : 'auto'))

const editing = ref(false)
const draft = ref('')
const pathInput = ref(null)

const segments = computed(() => {
  const p = (props.path || '').replace(/\\/g, '/')
  if (!p) return []
  const parts = p.split('/').filter(Boolean)
  const out = []
  let acc = ''
  parts.forEach((seg, i) => {
    acc = i === 0 ? seg : `${acc}/${seg}`
    out.push({ label: seg, path: acc, last: i === parts.length - 1 })
  })
  return out
})

const startEdit = async () => {
  draft.value = props.path || ''
  editing.value = true
  await nextTick()
  pathInput.value?.focus()
  pathInput.value?.select()
}
const commitEdit = () => {
  editing.value = false
  const v = draft.value.trim()
  if (v && v !== props.path) emit('scan', v)
}
</script>

<template>
  <div class="titlebar" data-tauri-drag-region>
    <div class="brand"><Icon name="drive" :size="15" />FlashDir</div>

    <div class="pathbar" :title="editing ? '' : '双击可直接编辑路径'" @dblclick.stop="startEdit">
      <template v-if="!editing">
        <template v-for="(s, i) in segments" :key="s.path">
          <span v-if="i" class="caret">›</span>
          <span class="crumb" :class="{ cur: s.last }" @click="emit('navigate', s.path)">{{ s.label }}</span>
        </template>
        <span v-if="!segments.length" class="crumb">未选择目录</span>
        <span class="meta">{{ totalItems.toLocaleString() }} 项</span>
        <span class="crumb" title="编辑路径" style="padding:1px 3px" @click.stop="startEdit">
          <Icon name="pencil" :size="12" />
        </span>
      </template>
      <input
        v-else
        ref="pathInput"
        v-model="draft"
        class="mono"
        style="flex:1;background:none;border:0;outline:none;color:var(--tx-0);font:12px var(--font-mono)"
        @keydown.enter="commitEdit"
        @keydown.esc="editing = false"
        @blur="commitEdit"
      />
    </div>

    <!-- 主视图分段放在第 1 行：它决定中间整个区域画什么，比第 2 行的临时操作更"高层"，
         也与路径/搜索同处一行，窄窗口时仍能一眼看到当前在看哪个视图。 -->
    <div class="seg mainview-seg" role="tablist" aria-label="主视图">
      <button
        v-for="v in MAIN_VIEWS"
        :key="v.key"
        role="tab"
        :aria-selected="mainView === v.key"
        :class="{ on: mainView === v.key }"
        :title="v.hint"
        @click="emit('update:mainView', v.key)"
      >{{ v.label }}</button>
    </div>

    <button class="cmd-trigger" title="全盘搜索文件与命令（Ctrl+K）" @click="emit('command')">
      <Icon name="search" :size="13" />
      <span class="lbl">全盘搜索文件 / 命令</span>
      <span class="sp" />
      <kbd>Ctrl</kbd><kbd>K</kbd>
    </button>

    <span class="spacer" />

    <button class="theme-btn" :title="`主题：${themeLabel}（点击切换）`" @click="emit('cycle-theme')">
      <Icon :name="themeIcon" :size="15" />
    </button>
    <button class="theme-btn" title="设置（MCP 端点、端口）" @click="emit('settings')">
      <Icon name="settings" :size="15" />
    </button>
    <button
      class="theme-btn tree-btn"
      :title="treeVisible ? '隐藏目录树（Ctrl+J）' : '显示目录树（Ctrl+J）'"
      @click="emit('toggle-tree')"
    >
      <Icon name="tree" :size="15" />
    </button>
    <button
      class="theme-btn panel-btn"
      :title="panelVisible ? '折叠右栏（Ctrl+B）' : '展开右栏（Ctrl+B）'"
      @click="emit('toggle-panel')"
    >
      <Icon name="panel" :size="15" />
    </button>
  </div>
</template>
