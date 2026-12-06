<script setup>
import { computed } from 'vue'
import Icon from './Icon.vue'
import { formatSize, formatDateTime, formatRelative, percentOf } from '../utils/format.js'
import { hintTextFor } from '../utils/hints.js'

// 检查器「检查」标签：选中项的读数 + 属性 + 动作 + 同目录大文件。
// 只出内容，外框由 RightPanel 提供。
const props = defineProps({
  item: { type: Object, default: null },
  parentPath: { type: String, default: '' },
  parentTotal: { type: Number, default: 0 },
  topFiles: { type: Array, default: () => [] },
  accessReliable: { type: Boolean, default: true },
  cacheSource: { type: String, default: '' },
  mftAvailable: { type: Boolean, default: false },
  snapshotCount: { type: Number, default: 0 },
})
const emit = defineEmits(['open', 'copy', 'search-here', 'duplicates', 'snapshot'])

const sourceLabel = computed(() => ({
  memory: '内存缓存命中',
  disk: '磁盘 blob 缓存',
  usn: 'USN 增量',
  'usn-disk': 'USN 增量（磁盘基底）',
  derived: '上层目录推导',
  scan: props.mftAvailable ? 'MFT 直接读取' : '目录遍历',
}[props.cacheSource] || props.cacheSource || '—'))

const hint = computed(() => hintTextFor(props.item))
const pct = computed(() => (props.item ? percentOf(props.item.size, props.parentTotal).toFixed(1) + '%' : ''))
const typeText = computed(() => {
  const it = props.item
  if (!it) return ''
  if (it.isDir) return '目录'
  return it.name.indexOf('.') >= 0 ? it.name.slice(it.name.lastIndexOf('.') + 1).toUpperCase() + ' 文件' : '文件'
})
const sizeParts = computed(() => {
  const s = formatSize(props.item?.size || 0)
  const i = s.lastIndexOf(' ')
  return { v: s.slice(0, i), u: s.slice(i + 1) }
})
const maxTop = computed(() => props.topFiles.reduce((m, f) => Math.max(m, f.size), 0) || 1)
</script>

<template>
  <div class="insp-scroll">
    <template v-if="item">
      <div class="insp-hero">
        <Icon :name="item.isDir ? 'folder' : 'file'" :size="20" />
        <div style="min-width:0">
          <div class="insp-name">{{ item.name }}</div>
          <div class="insp-type">{{ typeText }}</div>
        </div>
      </div>

      <div class="hero-num sm insp-size">
        <b>{{ sizeParts.v }}</b><i>{{ sizeParts.u }}</i>
        <span class="share">占父目录 {{ pct }}</span>
      </div>

      <dl class="kv">
        <dt>路径</dt>
        <dd class="mono">{{ item.path }}</dd>
        <dt>修改</dt>
        <dd>{{ formatDateTime(item.mtime) }} · {{ formatRelative(item.mtime) }}</dd>
        <dt>访问</dt>
        <dd>{{ accessReliable && item.atime ? formatDateTime(item.atime) : '该卷未启用访问时间更新' }}</dd>
        <dt>来源</dt>
        <dd>{{ sourceLabel }}</dd>
        <template v-if="hint">
          <dt>提示</dt>
          <dd class="warn">{{ hint }}</dd>
        </template>
      </dl>

      <div class="acts">
        <button class="btn" @click="emit('open', item)"><Icon name="external" :size="14" />打开位置</button>
        <button class="btn" @click="emit('copy', item.path)"><Icon name="copy" :size="14" />复制路径</button>
        <button class="btn" @click="emit('search-here', item.isDir ? item.path : parentPath)"><Icon name="search" :size="14" />在此搜索</button>
        <button class="btn" @click="emit('snapshot', parentPath)"><Icon name="clock" :size="14" />保存快照</button>
      </div>
    </template>
    <div v-else class="empty" style="min-height:160px">
      <Icon name="info" :size="24" />
      <span class="t">未选中条目</span>
      <span class="hint">在文件表中点选一行查看详情；双击打开所在位置，右键有更多操作。</span>
    </div>

    <div v-if="topFiles.length" class="sec">
      <span class="label">同目录大文件</span>
      <div
        v-for="f in topFiles"
        :key="f.path"
        class="mini"
        style="cursor:pointer"
        :title="f.path"
        @click="emit('open', f)"
      >
        <span class="k">{{ formatSize(f.size) }}</span>
        <span class="p">{{ f.name }}</span>
        <span class="track"><i :style="{ width: (f.size / maxTop) * 100 + '%', background: 'var(--heat-' + (f.size / maxTop >= 0.5 ? 5 : f.size / maxTop >= 0.2 ? 4 : 3) + ')' }" /></span>
      </div>
    </div>

    <div class="sec">
      <span class="label">快照</span>
      <div class="section-note">
        <template v-if="snapshotCount >= 2">该目录已有 {{ snapshotCount }} 份文件级快照，可在右侧「目录」标签对比。</template>
        <template v-else>保存两份以上快照后，可对比目录的增长与清理（右键或「目录」标签）。</template>
      </div>
      <div class="chips">
        <button class="chip" @click="emit('snapshot', parentPath)"><Icon name="clock" :size="13" />保存当前快照</button>
        <button class="chip" :disabled="!item || !item.isDir" @click="item && emit('duplicates', item.path)"><Icon name="dupes" :size="13" />查重复</button>
      </div>
    </div>
  </div>
</template>