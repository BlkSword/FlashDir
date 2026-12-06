<script setup>
import { computed } from 'vue'
import Icon from './Icon.vue'

// 图标栏 60px：主视图切换 + 三个常驻开关 + 主题/设置。
// 每个入口都带文字标签——只靠图标区分三个主视图，新用户需要悬停才知道是什么。
const props = defineProps({
  mainView: { type: String, default: 'files' },
  watching: { type: Boolean, default: false },
  watchBusy: { type: Boolean, default: false },
  watchPending: { type: Number, default: 0 },
  treeVisible: { type: Boolean, default: true },
  panelVisible: { type: Boolean, default: true },
  theme: { type: String, default: 'auto' },
})
const emit = defineEmits([
  'update:mainView', 'toggle-watch', 'toggle-tree', 'toggle-panel', 'cycle-theme', 'settings',
])

const VIEWS = [
  { key: 'files', icon: 'folder', label: '文件', hint: '文件视图：列表 / 热图（Ctrl+1）' },
  { key: 'growth', icon: 'trend', label: '增长', hint: '增长视图：目录级历史对比（Ctrl+2）' },
  { key: 'reclaim', icon: 'recycle', label: '可回收', hint: '可回收视图：开发缓存与重复文件（Ctrl+3）' },
]

const watchTitle = computed(() => {
  if (props.watchBusy) return '正在切换监听状态…'
  if (!props.watching) return '监听当前目录的变更（只提示，不自动重扫）'
  return props.watchPending
    ? '正在监听：' + props.watchPending + ' 条待刷新的变更（点击关闭）'
    : '正在监听当前目录的变更（点击关闭）'
})
const watchBadge = computed(() => (props.watchPending > 99 ? '99+' : String(props.watchPending)))
const themeIcon = computed(() => (props.theme === 'light' ? 'sun' : props.theme === 'dark' ? 'moon' : 'auto'))
</script>

<template>
  <nav class="fd-rail" aria-label="主视图与功能入口">
    <div class="rail-views" role="tablist" aria-label="主视图" aria-orientation="vertical">
      <button
        v-for="v in VIEWS"
        :key="v.key"
        class="rail-btn"
        role="tab"
        :data-view="v.key"
        :aria-selected="mainView === v.key"
        :aria-label="v.hint"
        :class="{ on: mainView === v.key }"
        :title="v.hint"
        @click="emit('update:mainView', v.key)"
      >
        <Icon :name="v.icon" :size="20" />
        <span>{{ v.label }}</span>
      </button>
    </div>

    <div class="rail-sep" />

    <button
      class="rail-btn rail-watch"
      :class="{ pressed: watching }"
      :disabled="watchBusy"
      :aria-pressed="watching"
      :aria-label="watchTitle"
      :title="watchTitle"
      @click="emit('toggle-watch')"
    >
      <Icon name="eye" :size="20" />
      <span>监听</span>
      <span v-if="watching && !watchBusy" class="dot live" />
      <span v-if="watchBusy" class="spinner rail-spin" />
      <span v-if="watching && watchPending" class="rail-badge">{{ watchBadge }}</span>
    </button>

    <button class="rail-btn" :class="{ pressed: treeVisible }" :aria-pressed="treeVisible"
      :aria-label="treeVisible ? '隐藏目录树' : '显示目录树'" :title="treeVisible ? '隐藏目录树（Ctrl+J）' : '显示目录树（Ctrl+J）'"
      @click="emit('toggle-tree')">
      <Icon name="tree" :size="20" />
      <span>目录树</span>
    </button>

    <button class="rail-btn" :class="{ pressed: panelVisible }" :aria-pressed="panelVisible"
      :aria-label="panelVisible ? '折叠检查器' : '展开检查器'" :title="panelVisible ? '折叠检查器（Ctrl+B）' : '展开检查器（Ctrl+B）'"
      @click="emit('toggle-panel')">
      <Icon name="panel" :size="20" />
      <span>检查器</span>
    </button>

    <span class="rail-spacer" />

    <button class="rail-btn" :title="'主题：' + (theme === 'light' ? '浅色' : theme === 'dark' ? '深色' : '跟随系统') + '（点击切换）'"
      aria-label="切换主题" @click="emit('cycle-theme')">
      <Icon :name="themeIcon" :size="20" />
      <span>主题</span>
    </button>
    <button class="rail-btn" title="设置：MCP 端点与端口" aria-label="设置" @click="emit('settings')">
      <Icon name="settings" :size="20" />
      <span>设置</span>
    </button>
  </nav>
</template>
