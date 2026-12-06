<script setup>
import { computed, onMounted, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import Icon from './Icon.vue'
import Sparkline from './Sparkline.vue'
import SnapshotCompare from './SnapshotCompare.vue'
import { formatSize, formatDateTime, formatError } from '../utils/format.js'

// 检查器「目录」标签：当前目录的总量、30 天走势、最大文件、文件级快照。
// 目录级增长归主视图「增长」；这里只留"这个目录本身"的读数与快照能力。
const props = defineProps({
  currentPath: { type: String, default: '' },
  totalSize: { type: Number, default: 0 },
  totalItems: { type: Number, default: 0 },
  fileCount: { type: Number, default: 0 },
  dirCount: { type: Number, default: 0 },
  items: { type: Array, default: () => [] },
  topFiles: { type: Array, default: () => [] },
})
const emit = defineEmits(['refresh'])

const snaps = ref([])
const error = ref('')
const loading = ref(false)
let seq = 0

async function load() {
  snaps.value = []
  error.value = ''
  if (!props.currentPath) return
  const my = ++seq
  loading.value = true
  try {
    const list = await invoke('dir_history_list', { path: props.currentPath, days: 90 })
    if (my !== seq) return
    snaps.value = (list || []).slice().sort((a, b) => a.scanTime - b.scanTime)
  } catch (e) {
    if (my === seq) error.value = formatError(e)
  } finally {
    if (my === seq) loading.value = false
  }
}
onMounted(load)
watch(() => props.currentPath, load)

const series = computed(() => snaps.value.map((s) => s.totalSize))
const net = computed(() => (series.value.length > 1 ? series.value[series.value.length - 1] - series.value[0] : 0))
const sizeParts = computed(() => {
  const s = formatSize(props.totalSize || 0)
  const i = s.lastIndexOf(' ')
  return { v: s.slice(0, i), u: s.slice(i + 1) }
})
const maxTop = computed(() => props.topFiles.reduce((m, f) => Math.max(m, f.size), 0) || 1)
const base = computed(() => (props.currentPath || '').split('/').filter(Boolean).pop() || '未选择目录')
</script>

<template>
  <div class="insp-scroll">
    <div class="insp-hero">
      <Icon name="folder-open" :size="20" />
      <div style="min-width:0">
        <div class="insp-name">{{ base }}</div>
        <div class="insp-type">
          {{ totalItems.toLocaleString() }} 项<template v-if="dirCount"> · {{ fileCount.toLocaleString() }} 文件 / {{ dirCount.toLocaleString() }} 目录</template>
        </div>
      </div>
    </div>

    <div class="hero-num sm insp-size"><b>{{ sizeParts.v }}</b><i>{{ sizeParts.u }}</i></div>

    <div class="sec">
      <span class="label">目录走势 · 最近 {{ snaps.length }} 份快照</span>
      <template v-if="series.length > 1">
        <Sparkline class="mini-spark" :values="series" tone="auto" :pad="10" />
        <div class="note" style="margin-top:6px">
          净变化
          <b :class="net >= 0 ? 'up' : 'down'">{{ net > 0 ? '+' : net < 0 ? '−' : '' }}{{ formatSize(Math.abs(net)) }}</b>
          <span class="muted">· {{ formatDateTime(snaps[0].scanTime) }} → {{ formatDateTime(snaps[snaps.length - 1].scanTime) }}</span>
        </div>
      </template>
      <div v-else-if="loading" class="note">正在读取目录快照…</div>
      <div v-else-if="error" class="note warn">{{ error }}</div>
      <div v-else class="section-note">
        还没有目录级快照。扫描一次、或在「增长」视图点「记录一次快照」，之后这里会出现趋势。
      </div>
    </div>

    <div v-if="topFiles.length" class="sec">
      <span class="label">最大的文件</span>
      <div
        v-for="f in topFiles"
        :key="f.path"
        class="mini"
        style="cursor:pointer"
        :title="f.path"
        @click="invoke('open_path', { path: f.path }).catch(() => {})"
      >
        <span class="k">{{ formatSize(f.size) }}</span>
        <span class="p">{{ f.name }}</span>
        <span class="track"><i :style="{ width: (f.size / maxTop) * 100 + '%', background: 'var(--heat-' + (f.size / maxTop >= 0.5 ? 5 : f.size / maxTop >= 0.2 ? 4 : 3) + ')' }" /></span>
      </div>
    </div>

    <div class="sec">
      <span class="label">文件级快照</span>
      <SnapshotCompare :items="items" :total-size="totalSize" :current-path="currentPath" @refresh="emit('refresh')" />
    </div>
  </div>
</template>