<script setup>
import Icon from './Icon.vue'

// 第 2 行：导航 · 扫描 · 过滤 · 视图 · 导出。
// 面包屑搬到了第 1 行（和品牌、全盘搜索同一行），这里只留操作，不再重复渲染路径。
const props = defineProps({
  path: { type: String, default: '' },
  loading: { type: Boolean, default: false },
  filter: { type: String, default: '' },
  hits: { type: Number, default: 0 },
  view: { type: String, default: 'list' },
  canBack: { type: Boolean, default: false },
  canForward: { type: Boolean, default: false },
  canUp: { type: Boolean, default: false },
  /** 主视图（顶栏第 1 行的分段）：只有"文件"视图才有列表/热图这种显示方式 */
  mainView: { type: String, default: 'files' },
  /** 目录实时监听：开着才显示状态点，有待刷新变更时带上数字 */
  watching: { type: Boolean, default: false },
  watchBusy: { type: Boolean, default: false },
  /** 待刷新的变更条数（fallback 时后端给不出计数，用 1 表示"有变更"） */
  watchPending: { type: Number, default: 0 },
})
const emit = defineEmits([
  'scan', 'force-scan', 'cancel-scan', 'refresh',
  'update:filter', 'update:view', 'export', 'up', 'back', 'forward', 'search-global',
  'toggle-watch',
])

const onFilterInput = (e) => emit('update:filter', e.target.value)

/** 目录选择器：使用 Tauri 的 dialog 插件（withGlobalTauri 注入） */
const browse = async () => {
  const dialog = window.__TAURI__?.dialog
  if (!dialog?.open) return
  try {
    const picked = await dialog.open({ directory: true, multiple: false, title: '选择要扫描的目录' })
    if (picked) emit('scan', typeof picked === 'string' ? picked : picked.path)
  } catch (e) {
    /* 用户取消或权限不足：静默 */
  }
}
</script>

<template>
  <div class="toolbar">
    <button class="btn ghost" :disabled="!canBack" title="后退" @click="emit('back')"><Icon name="left" /></button>
    <button class="btn ghost" :disabled="!canForward" title="前进" @click="emit('forward')"><Icon name="right" /></button>
    <button class="btn ghost" :disabled="!canUp" title="上一级（Backspace）" @click="emit('up')"><Icon name="up" /></button>
    <span class="sep" />

    <button class="btn primary" :disabled="loading" title="扫描当前路径（Enter）" @click="emit('scan', path)">
      <Icon name="scan" />扫描
    </button>
    <button v-if="loading" class="btn" title="取消扫描（Esc）" @click="emit('cancel-scan')">
      <Icon name="xc" />取消
    </button>
    <button v-else class="btn" :disabled="!path" title="走 USN 快路径刷新（F5）" @click="emit('refresh')">
      <Icon name="refresh" />刷新
    </button>
    <button class="btn ghost force-btn" :disabled="loading || !path" title="忽略缓存强制全量重扫（Ctrl+Shift+R）" @click="emit('force-scan')">
      <Icon name="zap" />强制
    </button>
    <button class="btn ghost browse-btn" title="选择要扫描的目录…" @click="browse">
      <Icon name="folder-open" />浏览
    </button>
    <span class="sep" />

    <label
      class="filter-box"
      title="输入即过滤当前目录（匹配名称与相对路径）；按 Enter 用全局索引搜索整个磁盘。语法：ext:zip size:>100MB dir:node_modules !tmp type:file mtime:>7d"
    >
      <Icon name="filter" :size="13" />
      <input
        :value="filter"
        placeholder="过滤当前目录（Enter 搜全盘）"
        spellcheck="false"
        @input="onFilterInput"
        @keydown.enter.prevent="emit('search-global', filter)"
      />
      <span class="hits">
        <template v-if="filter">
          <template v-if="hits > 0">{{ hits }} 命中 · <kbd>Enter</kbd> 搜全盘</template>
          <template v-else>无匹配 · <kbd>Enter</kbd> 搜全盘</template>
        </template>
      </span>
    </label>

    <!-- 列表/热图只是"文件视图"内部的显示方式：热图不再与主视图平级，
         切到增长/可回收时这一组整段消失，不占第 2 行的宽度。 -->
    <div v-if="mainView === 'files'" class="seg" title="文件视图的显示方式">
      <button :class="{ on: view === 'list' }" title="列表视图" @click="emit('update:view', 'list')">列表</button>
      <button :class="{ on: view === 'map' }" title="热图视图" @click="emit('update:view', 'map')">热图</button>
    </div>

    <button
      class="btn ghost watch-btn"
      :class="{ on: watching }"
      :disabled="watchBusy || !path"
      :title="watching
        ? '正在监听当前目录的变更，点击关闭（不会自动重扫，变更在表头提示）'
        : '监听当前目录的变更（只提示，不自动重扫）'"
      @click="emit('toggle-watch')"
    >
      <span v-if="watchBusy" class="spinner" />
      <span v-else class="dot" :class="watching ? 'live' : 'idle'" />
      {{ watching ? '监听中' : '监听' }}
      <span v-if="watchPending" class="badge warn">{{ watchPending }}</span>
    </button>

    <span class="spacer" />

    <button class="btn ghost export-btn" title="导出当前页为 CSV" @click="emit('export')"><Icon name="tray" />导出</button>
  </div>
</template>

<style scoped>
/* 监听是持续状态：用常驻的绿点 + 缓慢呼吸，和"扫描中"的高频闪烁区分开 */
.watch-btn .dot.live { background: var(--ok); animation: fd-pulse 1.8s ease-in-out infinite; }
.watch-btn.on { color: var(--tx-0); }
.watch-btn .badge { height: 15px; font-size: 10px; }
</style>
