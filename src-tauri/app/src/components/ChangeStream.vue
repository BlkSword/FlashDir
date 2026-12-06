<script setup>
import { computed, ref } from 'vue'
import Icon from './Icon.vue'
import { normalizePath } from '../utils/format.js'

/* 监听变更流水（dir-changes 新增的 changes 数组）。
   它是"覆盖层"而不是常驻列表：监听开着时事件会一直来，如果占掉主区域一行高度，
   文件表/增长视图就被挤扁了，而用户大多数时候并不在看流水。所以默认收起，
   展开时盖在主区域之上（不改动下方列表的布局）。 */
const props = defineProps({
  open: { type: Boolean, default: false },
  /** 最新在前；父组件负责累积与 500 条上限 */
  changes: { type: Array, default: () => [] },
  /** 正在监听的目录：把绝对路径折成相对路径显示，长路径才看得见结尾 */
  dir: { type: String, default: '' },
  /** 上限（父组件按它截断，这里只用于文案） */
  max: { type: Number, default: 500 },
})
const emit = defineEmits(['close', 'clear', 'open', 'copy', 'navigate'])

/** 类型徽标：这里按"事件语义"上色（新增绿/删除红/修改黄/移动蓝），
 *  与增长视图里"变大=红、变小=绿"的空间语义不同——流水回答的是"发生了什么"，不是"占了多少"。 */
const KIND_META = {
  added: { label: '新增', cls: 'ok' },
  removed: { label: '删除', cls: 'bad' },
  modified: { label: '修改', cls: 'warn' },
  moved: { label: '移动', cls: 'moved' },
}
const FILTERS = [
  { id: 'all', label: '全部' },
  { id: 'added', label: '新增' },
  { id: 'removed', label: '删除' },
  { id: 'modified', label: '修改' },
  { id: 'moved', label: '移动' },
]

const filter = ref('all')
const counts = computed(() => {
  const c = { added: 0, removed: 0, modified: 0, moved: 0 }
  for (const it of props.changes) if (c[it.kind] !== undefined) c[it.kind] += 1
  return c
})
const rows = computed(() =>
  filter.value === 'all' ? props.changes : props.changes.filter((c) => c.kind === filter.value)
)

const baseKey = computed(() => normalizePath(props.dir || '').replace(/\/+$/, '').toLowerCase())
function rel(p) {
  const s = normalizePath(p || '')
  if (!s) return ''
  const base = baseKey.value
  if (!base) return s
  const lp = s.toLowerCase()
  if (lp === base) return '.'
  if (lp.startsWith(base + '/')) return s.slice(base.length + 1)
  return s
}
/** 事件路径可能是文件也可能是目录；"跳到所在目录"用父路径 */
function parentOf(p) {
  const s = normalizePath(p || '')
  const i = s.lastIndexOf('/')
  return i > 2 ? s.slice(0, i) : s
}
function timeLabel(at) {
  const n = Number(at) || 0
  if (!n) return '--:--:--'
  const ms = n > 10_000_000_000 ? n : n * 1000
  const d = new Date(ms)
  const p = (v) => String(v).padStart(2, '0')
  return p(d.getHours()) + ':' + p(d.getMinutes()) + ':' + p(d.getSeconds())
}
function meta(c) {
  return KIND_META[c.kind] || KIND_META.added
}
function doOpen(c) {
  // 已删除的条目路径已经不存在：打开它原来的父目录才有意义
  emit('open', c.kind === 'removed' ? parentOf(c.path) : c.path)
}
function doCopy(c) {
  emit('copy', c.path)
}
function doNavigate(c) {
  const p = parentOf(c.path)
  if (p) emit('navigate', p)
}
</script>

<template>
  <div v-if="open" class="cs" role="dialog" aria-label="监听变更流水">
    <div class="cs-head">
      <Icon name="diff" :size="14" />
      <b>变更流水</b>
      <span class="cs-dir mono" :title="dir">{{ dir || '未监听目录' }}</span>
      <span class="cs-sum">
        新增 {{ counts.added }} · 删除 {{ counts.removed }} · 修改 {{ counts.modified }} · 移动 {{ counts.moved }}
      </span>
      <span class="sp"></span>
      <div class="seg cs-seg">
        <button v-for="f in FILTERS" :key="f.id" :class="{ on: filter === f.id }" @click="filter = f.id">{{ f.label }}</button>
      </div>
      <button class="btn ghost sm" title="清空流水（不影响监听）" @click="emit('clear')">清空</button>
      <button class="btn ghost sm" title="收起流水（Esc）" @click="emit('close')"><Icon name="x" :size="12" />收起</button>
    </div>

    <div class="cs-body">
      <div v-if="!changes.length" class="empty" style="min-height:180px">
        <Icon name="diff" :size="22" />
        <span class="t">还没有收到变更事件</span>
        <span class="hint">监听开着时，新增 / 删除 / 修改 / 移动会实时追加到这里（最多 {{ max }} 条，最新在最上面）。</span>
      </div>
      <div v-else-if="!rows.length" class="section-note" style="padding:14px 16px">这个类型下暂无事件。</div>
      <div v-for="(c, i) in rows" :key="i + '|' + c.kind + '|' + c.path" class="cs-row">
        <span class="t mono">{{ timeLabel(c.at) }}</span>
        <span class="badge" :class="meta(c).cls">{{ meta(c).label }}</span>
        <div v-if="c.kind === 'moved'" class="p moved">
          <span class="old mono" :title="c.from || ''">{{ rel(c.from) }}</span>
          <span class="arr">→</span>
          <span class="new mono" :title="c.path" @click="doNavigate(c)">{{ rel(c.path) }}</span>
        </div>
        <div v-else class="p" :title="c.path" @click="doNavigate(c)">{{ rel(c.path) }}</div>
        <span class="acts">
          <button class="ibtn sm" title="打开位置" @click.stop="doOpen(c)"><Icon name="folder-open" :size="13" /></button>
          <button class="ibtn sm" title="复制路径" @click.stop="doCopy(c)"><Icon name="copy" :size="13" /></button>
        </span>
      </div>
    </div>

    <div class="cs-foot">
      <span>点路径跳到所在目录 · 打开位置在资源管理器中显示</span>
      <span class="sp"></span>
      <span>共 {{ changes.length }} 条（上限 {{ max }}）· 刷新 / 关闭监听 / 切换目录会清空</span>
    </div>
  </div>
</template>

<style scoped>
.cs {
  position: absolute; inset: 0; z-index: 6;
  display: flex; flex-direction: column; min-height: 0;
  background: var(--bg-1);
  box-shadow: 0 -1px 0 0 var(--line), var(--shadow-pop);
}
.cs-head {
  flex: 0 0 auto; display: flex; align-items: center; gap: var(--s-2);
  height: 40px; padding: 0 var(--s-3) 0 var(--s-4);
  background: var(--bg-2); border-bottom: 1px solid var(--line); white-space: nowrap;
}
.cs-head svg.ic { color: var(--accent-text); }
.cs-head b { font-size: var(--fs-base); color: var(--tx-0); }
.cs-dir { max-width: 240px; overflow: hidden; text-overflow: ellipsis; color: var(--tx-2); }
.cs-sum { min-width: 0; overflow: hidden; text-overflow: ellipsis; color: var(--tx-2); font-size: var(--fs-sm); }
.cs-head .sp { flex: 1; }
.cs-seg { flex: 0 0 auto; }
.cs-seg button { padding: 0 8px; }
.cs-body { flex: 1; min-height: 0; overflow: auto; }
.cs-row {
  display: flex; align-items: center; gap: var(--s-2);
  height: var(--row-h); padding: 0 var(--s-4);
  border-bottom: 1px solid color-mix(in oklab, var(--line) 40%, transparent);
  color: var(--tx-1); font-size: var(--fs-base);
}
.cs-row:hover { background: var(--bg-2); }
.cs-row .t { flex: 0 0 62px; color: var(--tx-2); }
.cs-row .badge { flex: 0 0 44px; }
.cs-row .p {
  flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  font-family: var(--font-mono); font-size: var(--fs-sm); cursor: pointer;
}
.cs-row .p:hover { color: var(--accent-text); text-decoration: underline; text-underline-offset: 2px; }
.cs-row .p.moved { display: flex; align-items: center; gap: 6px; cursor: default; }
.cs-row .p.moved .old {
  flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  color: var(--tx-2); text-decoration: line-through;
}
.cs-row .p.moved .arr { flex: 0 0 auto; color: var(--tx-2); }
.cs-row .p.moved .new { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; cursor: pointer; }
.cs-row .p.moved .new:hover { color: var(--accent-text); text-decoration: underline; text-underline-offset: 2px; }
.cs-row .acts { flex: 0 0 auto; display: flex; align-items: center; gap: 2px; opacity: .55; }
.cs-row:hover .acts, .cs-row:focus-within .acts { opacity: 1; }
.cs-foot {
  flex: 0 0 auto; display: flex; align-items: center; gap: var(--s-3);
  height: 30px; padding: 0 var(--s-4);
  border-top: 1px solid var(--line); background: var(--bg-2);
  color: var(--tx-2); font-size: var(--fs-sm); white-space: nowrap; overflow: hidden;
}
.cs-foot .sp { flex: 1; }
.cs-foot span { overflow: hidden; text-overflow: ellipsis; }
@media (max-width: 1100px) { .cs-sum { display: none; } }
@media (max-width: 860px) { .cs-dir { display: none; } }
</style>