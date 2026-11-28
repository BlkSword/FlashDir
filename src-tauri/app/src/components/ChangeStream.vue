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
      <Icon name="diff" :size="13" />
      <b>变更流水</b>
      <span class="section-note cs-dir" :title="dir">{{ dir || '未监听目录' }}</span>
      <span class="section-note cs-sum">
        新增 {{ counts.added }} · 删除 {{ counts.removed }} · 修改 {{ counts.modified }} · 移动 {{ counts.moved }}
      </span>
      <span class="spacer" />
      <div class="seg cs-seg">
        <button v-for="f in FILTERS" :key="f.id" :class="{ on: filter === f.id }" @click="filter = f.id">{{ f.label }}</button>
      </div>
      <button class="btn ghost cs-btn" title="清空流水（不影响监听）" @click="emit('clear')">清空</button>
      <button class="btn ghost cs-btn" title="收起流水（Esc）" @click="emit('close')"><Icon name="x" :size="12" />收起</button>
    </div>

    <div class="cs-body">
      <div v-if="!changes.length" class="cs-empty">
        <Icon name="diff" :size="22" />
        <div class="t">还没有收到变更事件</div>
        <div class="section-note">监听开着时，新增 / 删除 / 修改 / 移动会实时追加到这里（最多 {{ max }} 条，最新在最上面）。</div>
      </div>
      <div v-else-if="!rows.length" class="section-note cs-empty-note">这个类型下暂无事件。</div>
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
          <button class="btn ghost cs-act" title="打开位置" @click.stop="doOpen(c)"><Icon name="folder-open" :size="12" /></button>
          <button class="btn ghost cs-act" title="复制路径" @click.stop="doCopy(c)"><Icon name="copy" :size="12" /></button>
        </span>
      </div>
    </div>

    <div class="cs-foot">
      <span>点路径跳到所在目录 · 打开位置在资源管理器中显示</span>
      <span class="spacer" />
      <span>共 {{ changes.length }} 条（上限 {{ max }}）· 刷新 / 关闭监听 / 切换目录会清空</span>
    </div>
  </div>
</template>

<style scoped>
/* 浮层挂在 .main-col 顶部（提示条下方）：只覆盖主区域，不动下面的列表布局 */
.cs {
  position: absolute; left: 0; right: 0; top: 24px; bottom: 0; z-index: 6;
  display: flex; flex-direction: column; min-height: 0;
  background: var(--bg-1); border-top: 1px solid var(--bd-1);
  box-shadow: 0 -1px 0 0 var(--bd-0), var(--shadow);
}
.cs-head {
  flex: 0 0 auto; display: flex; align-items: center; gap: 8px;
  height: 30px; padding: 0 10px; background: var(--bg-2); border-bottom: 1px solid var(--bd-0);
  white-space: nowrap;
}
.cs-head svg { color: var(--accent); }
.cs-head b { font-size: 12px; color: var(--tx-0); }
.cs-dir { max-width: 240px; overflow: hidden; text-overflow: ellipsis; font-family: var(--font-mono); }
.cs-sum { min-width: 0; overflow: hidden; text-overflow: ellipsis; flex: 0 1 auto; }
.cs-head .spacer { flex: 1; }
.cs-seg { flex: 0 0 auto; }
.cs-seg button { padding: 3px 7px; font-size: 11px; }
.cs-btn { flex: 0 0 auto; height: 20px; padding: 0 7px; font-size: 11px; }

.cs-body { flex: 1 1 auto; min-height: 0; overflow: auto; padding: 2px 0 6px; }
.cs-row {
  display: flex; align-items: center; gap: 8px; height: 24px; padding: 0 10px;
  border-bottom: 1px solid color-mix(in srgb, var(--bd-0) 55%, transparent);
  color: var(--tx-1); font-size: 11.5px;
}
.cs-row:hover { background: var(--hover); }
.cs-row .t { flex: 0 0 58px; color: var(--tx-3); font-size: 10.5px; }
.cs-row .badge { flex: 0 0 42px; justify-content: center; }
.badge.moved { color: var(--accent); border-color: color-mix(in srgb, var(--accent) 45%, var(--bd-1)); }
.cs-row .p { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); cursor: pointer; }
.cs-row .p:hover { color: var(--accent); text-decoration: underline; text-underline-offset: 2px; }
.cs-row .p.moved { display: flex; align-items: center; gap: 6px; cursor: default; }
.cs-row .p.moved .old {
  flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  color: var(--tx-3); text-decoration: line-through;
}
.cs-row .p.moved .arr { flex: 0 0 auto; color: var(--tx-3); }
.cs-row .p.moved .new { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; cursor: pointer; }
.cs-row .p.moved .new:hover { color: var(--accent); text-decoration: underline; text-underline-offset: 2px; }
/* 操作按钮常驻但压低存在感：只在 hover 时才出现的话，用户根本不知道这一行能打开/复制 */
.cs-row .acts { flex: 0 0 auto; display: flex; align-items: center; gap: 2px; opacity: .5; }
.cs-row:hover .acts, .cs-row:focus-within .acts { opacity: 1; }
.cs-act { height: 18px; padding: 0 5px; }
.cs-act svg { width: 12px; height: 12px; }

.cs-empty {
  display: flex; flex-direction: column; align-items: center; justify-content: center;
  gap: 8px; padding: 46px 20px; color: var(--tx-2); text-align: center;
}
.cs-empty svg { color: var(--tx-3); }
.cs-empty .t { color: var(--tx-1); font-size: 12.5px; }
.cs-empty-note { padding: 14px 12px; }

.cs-foot {
  flex: 0 0 auto; display: flex; align-items: center; gap: 10px; height: 24px; padding: 0 10px;
  border-top: 1px solid var(--bd-0); background: var(--bg-2); color: var(--tx-3); font-size: 10.5px;
  white-space: nowrap; overflow: hidden;
}
.cs-foot .spacer { flex: 1; }
.cs-foot span { overflow: hidden; text-overflow: ellipsis; }

@media (max-width: 880px) {
  .cs-sum { display: none; }
  .cs-head { gap: 6px; }
}
@media (max-width: 620px) {
  .cs-dir { display: none; }
  .cs-seg button { padding: 3px 6px; }
}
</style>
