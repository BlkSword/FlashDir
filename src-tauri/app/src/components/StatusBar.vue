<script setup>
import { computed } from 'vue'
import Icon from './Icon.vue'
import { formatSize } from '../utils/format.js'

// 状态栏 28px，从 9 段收敛成 3 组：
//   引擎（MFT / USN / 来源 / 耗时）│ 索引 · MCP │ 选中 · 总计
// 组内用 12px 间距分隔，不再每条都画一条竖线。
const props = defineProps({
  path: { type: String, default: '' },
  totalItems: { type: Number, default: 0 },
  totalSize: { type: Number, default: 0 },
  fileCount: { type: Number, default: 0 },
  dirCount: { type: Number, default: 0 },
  scanTime: { type: Number, default: 0 },
  cacheSource: { type: String, default: '' },
  mftAvailable: { type: Boolean, default: false },
  isAdmin: { type: Boolean, default: false },
  hasScanned: { type: Boolean, default: false },
  indexCount: { type: Number, default: 0 },
  indexBusy: { type: Boolean, default: false },
  indexBusyLabel: { type: String, default: '' },
  indexPartial: { type: Boolean, default: false },
  usnVerified: { type: Boolean, default: false },
  filter: { type: String, default: '' },
  selected: { type: Object, default: null },
  mcp: { type: Object, default: null },
  /** 当前版本号（构建时注入，见 utils/updateCheck.js） */
  version: { type: String, default: '' },
  /** 更新状态：{ checked, latest, hasUpdate, loading, error } */
  update: { type: Object, default: null },
})
const emit = defineEmits(['restart-admin', 'index-action', 'diagnostics', 'mcp-config', 'open-update'])

const mftReady = computed(() => props.mftAvailable || (!props.hasScanned && props.isAdmin))
const mftLabel = computed(() => {
  if (props.mftAvailable) return 'MFT 直读'
  if (!props.hasScanned && props.isAdmin) return 'MFT 就绪'
  return '目录遍历'
})
const mftTitle = computed(() => {
  if (props.mftAvailable) return '本次结果走 NTFS MFT 直读（管理员）'
  if (!props.hasScanned && props.isAdmin) return '已提权：扫描时将走 MFT 直读（当前尚未扫描）'
  if (props.hasScanned) return '本次结果来自目录遍历（非管理员，或该卷不支持 MFT）'
  return '未以管理员运行，将回退目录遍历'
})

const cacheLabel = computed(() => ({
  memory: '内存命中',
  disk: '磁盘 blob',
  usn: 'USN 增量',
  'usn-disk': 'USN 增量',
  derived: '上层推导',
  scan: props.mftAvailable ? 'MFT 直读' : '目录遍历',
}[props.cacheSource] || '—'))

const indexLabel = computed(() => {
  if (props.indexBusy) return props.indexBusyLabel || '构建中…'
  if (!props.indexCount) return '未建立'
  return props.indexCount.toLocaleString() + ' 项'
})
const elapsed = computed(() => {
  if (!props.scanTime) return ''
  return props.scanTime < 1 ? Math.round(props.scanTime * 1000) + ' ms' : props.scanTime.toFixed(2) + ' s'
})
</script>

<template>
  <footer class="statusbar">
    <span class="st" :title="mftTitle">
      <span class="dot" :class="mftReady ? 'ok' : 'warn'" />
      {{ mftLabel }}
    </span>
    <span class="st click" :title="usnVerified ? '该目录的已校验 USN 已生效，刷新走增量快路径' : '尚无已校验 USN，刷新依赖 mtime 判断'"
      @click="emit('diagnostics')">
      <span class="dot" :class="usnVerified ? 'ok' : 'idle'" />
      {{ usnVerified ? 'USN 已校验' : 'USN 未校验' }}
    </span>
    <span class="st" title="本次结果来源与耗时">
      来源 <b>{{ cacheLabel }}</b><template v-if="elapsed"> · {{ elapsed }}</template>
    </span>

    <span class="st-div" />

    <span class="st click" :title="indexBusy
      ? '全局索引正在构建：' + (indexBusyLabel || '进行中') + '。构建期间搜索仍可用，结果为已索引部分'
      : '全局索引：' + indexLabel + '（点击重建 / 刷新）'" @click="emit('index-action')">
      <span v-if="indexBusy" class="dot live" />
      {{ indexBusy ? '' : '索引' }} <b>{{ indexLabel }}</b>
      <span v-if="indexPartial && !indexBusy" class="badge warn">部分</span>
    </span>

    <span v-if="mcp" class="st click"
      :title="mcp.connected
        ? 'AI 客户端已通过 MCP 连接' + (mcp.client ? '（' + mcp.client + '）' : '') + '，点击查看配置'
        : 'MCP 未连接（点击复制配置到 Claude Desktop / Cursor）'"
      @click="emit('mcp-config')">
      <Icon name="dev" :size="12" />
      MCP
      <b v-if="mcp.connected" class="down">已连接</b>
      <b v-else>未连接</b>
      <template v-if="mcp.connected && mcp.lastTool"> · {{ mcp.lastTool }}</template>
      <template v-else-if="mcp.calls"> · {{ mcp.calls }} 次</template>
    </span>

    <!-- 有新版本：常驻一行，点击打开「关于」看详情与下载入口 -->
    <span
      v-if="update && update.hasUpdate"
      class="st click"
      :title="'有新版本 v' + update.latest + '（当前 v' + version + '），点击查看'"
      @click="emit('open-update')"
    >
      <Icon name="up" :size="12" />
      <b class="accent-text">v{{ update.latest }}</b> 可更新
    </span>

    <span v-if="!isAdmin" class="st click" title="以管理员重启可获得 MFT 直读与 USN 增量" @click="emit('restart-admin')">
      <Icon name="shield" :size="12" />
      以管理员重启
    </span>

    <span class="spacer" />

    <span v-if="selected" class="st optional">
      选中 <b>{{ selected.name }}</b> · {{ formatSize(selected.size) }}
    </span>
    <span v-if="selected" class="st-div" />
    <span class="st" :title="path">
      <b>{{ totalItems.toLocaleString() }}</b> 项 · <b>{{ formatSize(totalSize) }}</b>
      <template v-if="dirCount"> · {{ fileCount.toLocaleString() }} 文件 / {{ dirCount.toLocaleString() }} 目录</template>
    </span>
    <span class="st-div" />
    <span class="st optional" :title="'FlashDir v' + version + '（点击检查更新）'">v{{ version }}</span>
  </footer>
</template>
