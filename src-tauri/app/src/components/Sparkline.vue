<script setup>
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'

// 趋势线：2px 线 + 渐隐面积，起点空心、终点实心，虚线标出「最大单日变化」。
// 颜色随净变化方向（变大=珊瑚、变小=绿）；灰阶模式用于检查器这种次要位置。
const props = defineProps({
  values: { type: Array, default: () => [] },
  /** 'up' | 'down' | 'auto' | 'neutral' */
  tone: { type: String, default: 'auto' },
  /** 是否标注最大单日变化（主视图用） */
  mark: { type: Boolean, default: false },
  /** 纵轴内边距，小图用更小的值 */
  pad: { type: Number, default: 18 },
})

const box = ref(null)
const width = ref(420)
const height = ref(132)
let ro = null

function measure() {
  const el = box.value
  if (!el) return
  width.value = Math.max(80, el.clientWidth || 420)
  height.value = Math.max(40, el.clientHeight || 132)
}
onMounted(() => {
  measure()
  if (typeof ResizeObserver !== 'undefined') {
    ro = new ResizeObserver(measure)
    if (box.value) ro.observe(box.value)
  }
})
onUnmounted(() => ro?.disconnect())

const geom = computed(() => {
  const vals = props.values || []
  const n = vals.length
  const w = width.value, h = height.value
  if (n < 2) return null
  const padT = props.pad, padB = Math.round(props.pad * 0.6)
  const min = Math.min(...vals), max = Math.max(...vals)
  const span = (max - min) || 1
  const pts = vals.map((v, i) => [i / (n - 1) * w, padT + (1 - (v - min) / span) * (h - padT - padB)])
  const line = pts.map((p, i) => (i ? 'L' : 'M') + p[0].toFixed(1) + ' ' + p[1].toFixed(1)).join('')
  const area = line + 'L' + w + ' ' + h + 'L0 ' + h + 'Z'
  let bi = 1, bv = -Infinity
  for (let i = 1; i < n; i++) {
    const d = vals[i] - vals[i - 1]
    if (d > bv) { bv = d; bi = i }
  }
  return { pts, line, area, w, h, min, max, bi, bv, up: vals[n - 1] >= vals[0] }
})

const color = computed(() => {
  const g = geom.value
  if (!g) return 'var(--tx-2)'
  if (props.tone === 'neutral') return 'var(--tx-1)'
  if (props.tone === 'up') return 'var(--up)'
  if (props.tone === 'down') return 'var(--down)'
  return g.up ? 'var(--up)' : 'var(--down)'
})
</script>

<template>
  <div ref="box" class="spark" :class="{ 'mini-spark': height <= 80 }">
    <template v-if="geom">
      <svg :viewBox="'0 0 ' + geom.w + ' ' + geom.h" :width="geom.w" :height="geom.h" fill="none" aria-hidden="true">
        <defs>
          <linearGradient :id="'sg-' + color.replace(/[^a-z]/g, '')" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0" :style="{ stopColor: color }" stop-opacity=".32" />
            <stop offset="1" :style="{ stopColor: color }" stop-opacity="0" />
          </linearGradient>
        </defs>
        <path :d="geom.area" :style="{ fill: 'url(#sg-' + color.replace(/[^a-z]/g, '') + ')' }" />
        <path :d="geom.line" :style="{ fill: 'none', stroke: color }" stroke-width="2" stroke-linejoin="round" stroke-linecap="round" />
        <template v-if="mark">
          <line :x1="geom.pts[geom.bi][0].toFixed(1)" :x2="geom.pts[geom.bi][0].toFixed(1)"
            :y1="geom.pts[geom.bi][1].toFixed(1)" :y2="geom.h"
            style="stroke: var(--tx-2)" stroke-width="1" stroke-dasharray="2 3" opacity=".7" />
        </template>
        <circle :cx="geom.pts[0][0].toFixed(1)" :cy="geom.pts[0][1].toFixed(1)" r="3.5"
          :style="{ fill: 'var(--bg-2)', stroke: color }" stroke-width="2" />
        <circle :cx="geom.pts[geom.pts.length - 1][0].toFixed(1)" :cy="geom.pts[geom.pts.length - 1][1].toFixed(1)"
          r="4.5" :style="{ fill: color }" />
      </svg>
      <div v-if="mark && geom.bv > 0" class="mark" :style="{ left: Math.max(78, Math.min(geom.w - 78, geom.pts[geom.bi][0])) + 'px' }">
        最大单日 +{{ (geom.bv / 1024 / 1024 / 1024).toFixed(1) }} GB
      </div>
    </template>
  </div>
</template>