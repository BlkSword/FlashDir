<script setup>
import { computed } from 'vue'
import Icon from './Icon.vue'
import Inspector from './Inspector.vue'
import GrowthPanel from './GrowthPanel.vue'
import DuplicateFinder from './DuplicateFinder.vue'
import SnapshotCompare from './SnapshotCompare.vue'
import DevAnalyzer from './DevAnalyzer.vue'
import { formatSize } from '../utils/format.js'

// 右栏融合：原来"右侧检查器 + 底部洞察坞"在回答同一类问题（这个目录/这个文件的细节），
// 合并成一个 300px 的多标签工作区，底部那 196px 竖直空间还给文件表。
const props = defineProps({
  tab: { type: String, default: 'insp' },
  /** 选中项（检查标签） */
  item: { type: Object, default: null },
  parentPath: { type: String, default: '' },
  parentTotal: { type: Number, default: 0 },
  topFiles: { type: Array, default: () => [] },
  accessReliable: { type: Boolean, default: true },
  cacheSource: { type: String, default: '' },
  mftAvailable: { type: Boolean, default: false },
  snapshotCount: { type: Number, default: 0 },
  /** 当前页条目（重复/快照/开发三个面板按它做本地初筛） */
  items: { type: Array, default: () => [] },
  totalSize: { type: Number, default: 0 },
  currentPath: { type: String, default: '' },
})
const emit = defineEmits([
  'update:tab', 'open', 'copy', 'search-here', 'duplicates', 'snapshot', 'refresh',
])

const tabs = [
  { key: 'insp', label: '检查', icon: 'info', hint: '选中项详情' },
  { key: 'big', label: '大文件', icon: 'file', hint: '当前目录最大的文件' },
  { key: 'growth', label: '增长', icon: 'up', hint: '基于历史快照的体积变化' },
  { key: 'dupes', label: '重复', icon: 'dupes', hint: '按内容哈希检测重复' },
  { key: 'snapshot', label: '快照', icon: 'diff', hint: '对比任意两份快照' },
  { key: 'dev', label: '开发', icon: 'dev', hint: 'node_modules / target / 包缓存' },
]

// 大文件标签：topFiles 是后端给的"当前目录最大文件"，没有扫描结果时退回本页条目
const bigList = computed(() => {
  const list = props.topFiles?.length ? props.topFiles : props.items.filter((i) => !i.isDir)
  return [...list].sort((a, b) => b.size - a.size).slice(0, 14)
})
const maxBig = computed(() => bigList.value.reduce((m, i) => Math.max(m, i.size), 0) || 1)
</script>

<template>
  <div class="fd-col panel">
    <div class="panel-tabs" role="tablist">
      <button
        v-for="(t, i) in tabs"
        :key="t.key"
        role="tab"
        :aria-selected="tab === t.key"
        :class="{ on: tab === t.key }"
        :title="t.hint + `（Ctrl+Shift+${i + 1}）`"
        @click="emit('update:tab', t.key)"
      >
        <Icon :name="t.icon" :size="12" /><span>{{ t.label }}</span>
      </button>
    </div>

    <div class="panel-body">
      <Inspector
        v-if="tab === 'insp'"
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

      <div v-else-if="tab === 'big'" class="panel-scroll">
        <div v-if="!bigList.length" class="section-note">
          {{ currentPath ? '该目录没有可展示的文件。' : '先扫描一个目录，这里会列出当前目录最大的文件。' }}
        </div>
        <div v-else class="rows">
          <div
            v-for="f in bigList"
            :key="f.path"
            class="rowline"
            style="cursor:pointer"
            :title="f.path"
            @click="emit('open', f)"
          >
            <span class="k">{{ formatSize(f.size).replace(' ', '') }}</span>
            <span class="p">{{ f.name }}</span>
            <span class="track"><i :style="{ width: (f.size / maxBig) * 100 + '%' }" /></span>
          </div>
        </div>
      </div>

      <GrowthPanel
        v-else-if="tab === 'growth'"
        :current-path="currentPath"
        :total-size="totalSize"
        @refresh="emit('refresh')"
      />
      <DuplicateFinder v-else-if="tab === 'dupes'" :items="items" :current-path="currentPath" />
      <SnapshotCompare
        v-else-if="tab === 'snapshot'"
        :items="items"
        :total-size="totalSize"
        :current-path="currentPath"
        @refresh="emit('refresh')"
      />
      <DevAnalyzer
        v-else-if="tab === 'dev'"
        :items="items"
        :total-size="totalSize"
        :current-path="currentPath"
      />
    </div>
  </div>
</template>
