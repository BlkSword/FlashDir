<script setup>
import Icon from './Icon.vue'
import Inspector from './Inspector.vue'
import DirOverview from './DirOverview.vue'

// 右栏只回答两类问题：「这个条目是什么」（检查）与「这个目录怎么了」（目录）。
// 重复 / 开发缓存归主视图「可回收」——同一个问题不在两处回答。
const props = defineProps({
  tab: { type: String, default: 'item' },
  item: { type: Object, default: null },
  parentPath: { type: String, default: '' },
  parentTotal: { type: Number, default: 0 },
  topFiles: { type: Array, default: () => [] },
  accessReliable: { type: Boolean, default: true },
  cacheSource: { type: String, default: '' },
  mftAvailable: { type: Boolean, default: false },
  snapshotCount: { type: Number, default: 0 },
  items: { type: Array, default: () => [] },
  totalSize: { type: Number, default: 0 },
  totalItems: { type: Number, default: 0 },
  fileCount: { type: Number, default: 0 },
  dirCount: { type: Number, default: 0 },
  currentPath: { type: String, default: '' },
})
const emit = defineEmits(['update:tab', 'close', 'open', 'copy', 'search-here', 'duplicates', 'snapshot', 'refresh'])

const TABS = [
  { key: 'item', label: '检查', icon: 'info', hint: '选中项详情（Ctrl+I）' },
  { key: 'dir', label: '目录', icon: 'folder', hint: '当前目录走势与快照（Ctrl+Shift+2）' },
]
</script>

<template>
  <aside class="fd-col panel">
    <div class="panel-tabs" role="tablist">
      <button
        v-for="t in TABS"
        :key="t.key"
        role="tab"
        :aria-selected="tab === t.key"
        :class="{ on: tab === t.key }"
        :title="t.hint"
        @click="emit('update:tab', t.key)"
      >
        <Icon :name="t.icon" :size="14" />{{ t.label }}
      </button>
      <span class="sp"></span>
      <button class="ibtn" title="收起检查器（Ctrl+B）" @click="emit('close')"><Icon name="x" :size="14" /></button>
    </div>

    <div class="panel-body">
      <Inspector
        v-if="tab === 'item'"
        :item="item"
        :parent-path="parentPath"
        :parent-total="parentTotal"
        :top-files="topFiles"
        :access-reliable="accessReliable"
        :cache-source="cacheSource"
        :mft-available="mftAvailable"
        :snapshot-count="snapshotCount"
        @open="emit('open', $event)"
        @copy="emit('copy', $event)"
        @search-here="emit('search-here', $event)"
        @duplicates="emit('duplicates', $event)"
        @snapshot="emit('snapshot', $event)"
      />
      <DirOverview
        v-else
        :current-path="currentPath"
        :total-size="totalSize"
        :total-items="totalItems"
        :file-count="fileCount"
        :dir-count="dirCount"
        :items="items"
        :top-files="topFiles"
        @refresh="emit('refresh')"
      />
    </div>
  </aside>
</template>