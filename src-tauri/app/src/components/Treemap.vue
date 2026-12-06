<script setup>
import { computed, ref, onMounted, onUnmounted } from 'vue'
import Icon from './Icon.vue'
import { formatSizeCompact, heatLevel } from '../utils/format.js'

const props = defineProps({
  items: { type: Array, default: () => [] },
  total: { type: Number, default: 0 },
  max: { type: Number, default: 14 },
})
const emit = defineEmits(['navigate'])

const box = ref(null)
const size = ref({ w: 800, h: 200 })
let ro = null
let rafId = 0

function readSize() {
  const el = box.value
  if (el) size.value = { w: el.clientWidth || 800, h: el.clientHeight || 200 }
}

/** ResizeObserver / window.resize 一帧内可能触发多次，
 *  旧实现每次回调都同步写 size 触发重算整个 treemap；合并到一帧一次。 */
function measure() {
  if (rafId) return
  rafId = requestAnimationFrame(() => {
    rafId = 0
    readSize()
  })
}

onMounted(() => {
  readSize() // 首帧同步测量，避免先闪一下默认尺寸
  if (typeof ResizeObserver !== 'undefined') {
    ro = new ResizeObserver(measure)
    if (box.value) ro.observe(box.value)
  }
  window.addEventListener('resize', measure)
})

// onUnmounted 必须注册在 setup 顶层作用域：旧实现写在 onMounted 回调内部，
// 依赖"挂载回调本身只跑一次"才成立，属于非常规写法。
onUnmounted(() => {
  window.removeEventListener('resize', measure)
  if (rafId) cancelAnimationFrame(rafId)
  ro?.disconnect()
})

/** 参与布局的条目：前 max 项 + "其他" */
const entries = computed(() => {
  const list = props.items.filter((i) => i.size > 0).sort((a, b) => b.size - a.size)
  const top = list.slice(0, props.max)
  const rest = list.slice(props.max)
  const out = top.map((i) => ({ ...i, rest: false }))
  if (rest.length) {
    out.push({
      path: '',
      name: `其他 ${rest.length} 项`,
      size: rest.reduce((s, i) => s + i.size, 0),
      rest: true,
    })
  }
  return out
})

const totalSize = computed(() => entries.value.reduce((s, i) => s + i.size, 0) || props.total || 0)
const topShare = computed(() => {
  const top = entries.value.filter((e) => !e.rest)
  const t = totalSize.value || 1
  return Math.round((top.reduce((s, e) => s + e.size, 0) / t) * 100)
})

/**
 * squarified treemap（Bruls/Huizing/van Wijk）：
 * 沿矩形短边成行排列，使每个格子的长宽比尽量接近 1；面积严格 ∝ 体积。
 * 返回百分比坐标，便于用绝对定位渲染。
 */
function squarify(list) {
  const out = []
  const total = list.reduce((s, i) => s + i.size, 0)
  if (!list.length || total <= 0) return out
  const W = 100
  const H = 100
  const scale = (W * H) / total

  const rest = list.slice()
  let row = []
  let rx = 0
  let ry = 0
  let rw = W
  let rh = H

  const area = (r) => r.reduce((s, i) => s + i.size, 0) * scale
  const worst = (r, side) => {
    const sum = area(r)
    if (sum <= 0 || side <= 0) return Infinity
    const maxA = Math.max(...r.map((i) => i.size * scale))
    const minA = Math.min(...r.map((i) => i.size * scale))
    if (minA <= 0) return Infinity
    return Math.max((side * side * maxA) / (sum * sum), (sum * sum) / (side * side * minA))
  }
  const place = (r) => {
    const sum = area(r)
    if (sum <= 0) return
    if (rw >= rh) {
      const colW = sum / rh
      let oy = ry
      for (const it of r) {
        const cellH = (it.size * scale) / colW
        out.push({ ...it, x: rx, y: oy, w: colW, h: cellH })
        oy += cellH
      }
      rx += colW
      rw -= colW
    } else {
      const rowH = sum / rw
      let ox = rx
      for (const it of r) {
        const cellW = (it.size * scale) / rowH
        out.push({ ...it, x: ox, y: ry, w: cellW, h: rowH })
        ox += cellW
      }
      ry += rowH
      rh -= rowH
    }
  }

  while (rest.length) {
    const side = Math.min(rw, rh)
    const cand = row.concat(rest[0])
    if (!row.length || worst(cand, side) <= worst(row, side)) {
      row.push(rest.shift())
    } else {
      place(row)
      row = []
    }
  }
  if (row.length) place(row)
  return out
}

const cells = computed(() => squarify(entries.value))
const maxCell = computed(() => cells.value.reduce((m, c) => Math.max(m, c.size), 0) || 1)

const labelMode = (c) => {
  const pxW = (c.w / 100) * size.value.w
  const pxH = (c.h / 100) * size.value.h
  if (pxW >= 74 && pxH >= 34) return 'full'
  if (pxW >= 46 && pxH >= 20) return 'size'
  return 'none'
}
</script>

<template>
  <div ref="box" class="tm-box">
    <div v-if="!cells.length" class="empty">
      <Icon name="grid" :size="24" />
      <span class="t">当前目录没有可展示的条目</span>
    </div>
    <template v-else>
      <div
        v-for="c in cells"
        :key="c.path || c.name"
        class="cell"
        :style="{
          left: c.x + '%',
          top: c.y + '%',
          width: c.w + '%',
          height: c.h + '%',
          background: 'var(--heat-' + heatLevel(c.size, maxCell) + ')',
          color: 'var(--heat-' + heatLevel(c.size, maxCell) + '-ink)',
          cursor: c.rest ? 'default' : 'pointer',
        }"
        :title="c.name + ' · ' + formatSizeCompact(c.size) + (c.rest ? '' : ' · 点击进入')"
        @click="!c.rest && emit('navigate', c.path)"
      >
        <template v-if="labelMode(c) === 'full'">
          <div class="n">{{ c.name }}</div>
          <div class="s">{{ formatSizeCompact(c.size) }}</div>
        </template>
        <template v-else-if="labelMode(c) === 'size'">
          <div class="s">{{ formatSizeCompact(c.size) }}</div>
        </template>
      </div>
      <div class="tm-legend">
        <span>面积 ∝ 体积</span>
        <span class="ramp"><i v-for="i in 5" :key="i" :style="{ background: 'var(--heat-' + i + ')' }" /></span>
        <span>小 → 大</span>
        <span class="sep-dot">·</span>
        <span>前 {{ cells.filter((c) => !c.rest).length }} 项占 {{ topShare }}%</span>
      </div>
    </template>
  </div>
</template>

<style scoped>
.tm-box {
  position: relative; flex: 1; min-height: 0;
  margin: var(--s-3) var(--s-4) var(--s-4);
  background: var(--bg-0); border-radius: var(--r-3); overflow: hidden;
}
.tm-box .empty { position: absolute; inset: 0; min-height: 0; }
.cell {
  position: absolute; padding: 6px 8px; overflow: hidden;
  border: 2px solid var(--bg-1); border-radius: var(--r-2);
  transition: filter var(--dur) var(--ease);
}
.cell:hover { filter: brightness(1.14); }
.cell .n {
  font-size: var(--fs-sm); font-weight: 600; line-height: 1.3;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.cell .s { font-size: var(--fs-micro); opacity: .88; }
.tm-legend {
  position: absolute; left: var(--s-3); bottom: var(--s-3);
  display: flex; align-items: center; gap: var(--s-2);
  padding: 4px 10px; border-radius: var(--r-pill);
  background: color-mix(in oklab, var(--bg-0) 84%, transparent);
  color: var(--tx-1); font-size: var(--fs-micro);
}
.tm-legend .ramp { display: flex; gap: 2px; }
.tm-legend .ramp i { width: 16px; height: 6px; border-radius: 2px; }
.tm-legend .sep-dot { color: var(--tx-2); }
</style>