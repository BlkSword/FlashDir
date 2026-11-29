<script setup>
import { computed } from 'vue'
import Icon from './Icon.vue'

// 图标导航栏：52px 竖条，把"看哪个主视图"和几个常驻开关从顶栏搬出来。
// 顶栏从此只回答"当前在哪"（路径 / 搜索），rail 回答"要看什么、开什么"；
// 两者分离后，目录树收起时主视图仍然可切（内容区不依赖树）。
const props = defineProps({
  /** 主视图：files / growth / reclaim（与 App.vue 的 mainView 同源） */
  mainView: { type: String, default: 'files' },
  watching: { type: Boolean, default: false },
  watchBusy: { type: Boolean, default: false },
  /** 待刷新的变更条数：只做提示，点"刷新"才会重扫 */
  watchPending: { type: Number, default: 0 },
  treeVisible: { type: Boolean, default: true },
  panelVisible: { type: Boolean, default: true },
})
const emit = defineEmits([
  'update:mainView', 'command', 'toggle-watch', 'toggle-tree', 'toggle-panel', 'settings',
])

/** 顺序即"看文件 → 看变化 → 看能清多少"；Ctrl+1/2/3 与这一列一一对应 */
const VIEWS = [
  { key: 'files', icon: 'folder', hint: '文件视图：列表 / 热图', hotkey: 'Ctrl+1' },
  { key: 'growth', icon: 'trend', hint: '增长视图：快照对比与 Top 增长目录', hotkey: 'Ctrl+2' },
  { key: 'reclaim', icon: 'recycle', hint: '可回收视图：开发缓存与重复文件', hotkey: 'Ctrl+3' },
]

// 角标只回答"有多少条还没回顾"，不替用户决定要不要重扫，所以文案里不带动作
const watchTitle = computed(() => {
  if (props.watchBusy) return '正在切换监听状态…'
  if (!props.watching) return '监听当前目录的变更（只提示，不自动重扫）'
  const n = props.watchPending
  return n
    ? `正在监听：${n} 条待刷新的变更（点击关闭）`
    : '正在监听当前目录的变更（点击关闭）'
})
const watchBadge = computed(() => (props.watchPending > 99 ? '99+' : String(props.watchPending)))
</script>

<template>
  <nav class="fd-rail" aria-label="主视图与功能入口">
    <!-- 品牌 mark：16 网格专用版（24 网格缩到 16px 会糊，实测实心像素只有 5/256）。
         纯 currentColor，颜色由 .rail-brand 的 accent 令牌给。 -->
    <div class="rail-brand" title="FlashDir · 磁盘可观测性">
      <svg viewBox="0 0 16 16" width="17" height="17" fill="none" stroke="currentColor"
           stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-label="FlashDir" role="img">
        <path d="M8.51 5.61L6.67 5.61L5.6 4.41L2 4.41L2 13.52A1.33 1.33 0 0 0 2.89 14.41L13.11 14.41A1.33 1.33 0 0 0 14 13.52L14 8.54L13.31 7.85" />
        <path d="M11.97 1.59L8.68 6.97L10.75 6.79L10.37 10.83L13.75 5.23L11.67 5.41Z" />
      </svg>
    </div>

    <div class="rail-views" role="tablist" aria-label="主视图" aria-orientation="vertical">
      <button
        v-for="v in VIEWS"
        :key="v.key"
        class="rail-btn rail-view"
        role="tab"
        :data-view="v.key"
        :aria-selected="mainView === v.key"
        :aria-label="`${v.hint}（${v.hotkey}）`"
        :class="{ on: mainView === v.key }"
        :title="`${v.hint}（${v.hotkey}）`"
        @click="emit('update:mainView', v.key)"
      >
        <Icon :name="v.icon" :size="18" />
      </button>
    </div>

    <div class="rail-sep" />

    <div class="rail-group">
      <button class="rail-btn" title="全盘搜索文件 / 命令（Ctrl+K）" aria-label="全盘搜索文件 / 命令" @click="emit('command')">
        <Icon name="search" :size="18" />
      </button>

      <button
        class="rail-btn rail-watch"
        :class="{ pressed: watching }"
        :disabled="watchBusy"
        :aria-pressed="watching"
        :aria-label="watchTitle"
        :title="watchTitle"
        @click="emit('toggle-watch')"
      >
        <Icon name="clock" :size="18" />
        <span v-if="watching && !watchBusy" class="rail-dot" />
        <span v-if="watchBusy" class="spinner rail-spin" />
        <span v-if="watching && watchPending" class="rail-badge">{{ watchBadge }}</span>
      </button>

      <button
        class="rail-btn rail-tree"
        :class="{ pressed: treeVisible }"
        :aria-pressed="treeVisible"
        :aria-label="treeVisible ? '隐藏目录树' : '显示目录树'"
        :title="treeVisible ? '隐藏目录树（Ctrl+J）' : '显示目录树（Ctrl+J）'"
        @click="emit('toggle-tree')"
      >
        <Icon name="tree" :size="18" />
      </button>

      <button
        class="rail-btn rail-panel"
        :class="{ pressed: panelVisible }"
        :aria-pressed="panelVisible"
        :aria-label="panelVisible ? '折叠右栏' : '展开右栏'"
        :title="panelVisible ? '折叠右栏（Ctrl+B）' : '展开右栏（Ctrl+B）'"
        @click="emit('toggle-panel')"
      >
        <Icon name="panel" :size="18" />
      </button>
    </div>

    <span class="rail-spacer" />

    <button class="rail-btn rail-settings" title="设置：MCP 端点与端口（Esc 关闭）" aria-label="设置" @click="emit('settings')">
      <Icon name="settings" :size="18" />
    </button>
  </nav>
</template>
