<script setup>
import { computed, ref, nextTick } from 'vue'
import Icon from './Icon.vue'

// 第 1 行：品牌 · 面包屑 · 全盘搜索 · 主题。
// 主视图分段/设置/目录树/右栏开关都搬进了最左侧的 IconRail：这一行只回答"当前在哪、
// 要搜什么"，不再为分段让宽度（窄窗口下第 1 行原先最挤的正是这一段）。
// 卷容量条在目录树顶部（与盘符行合并），这里不重复读 volumes。
const props = defineProps({
  path: { type: String, default: '' },
  totalItems: { type: Number, default: 0 },
  theme: { type: String, default: 'auto' },
})
const emit = defineEmits(['navigate', 'scan', 'command', 'cycle-theme'])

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
    <!-- 品牌图形已在 rail 顶部，这里只留字标：同一条左边缘上不叠两个同款图标 -->
    <div class="brand">FlashDir</div>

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
  </div>
</template>
