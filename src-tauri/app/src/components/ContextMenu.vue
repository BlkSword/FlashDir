<script setup>
import { computed, onMounted, onUnmounted } from 'vue'
import Icon from './Icon.vue'

const props = defineProps({
  open: { type: Boolean, default: false },
  x: { type: Number, default: 0 },
  y: { type: Number, default: 0 },
  items: { type: Array, default: () => [] },
})
const emit = defineEmits(['close', 'pick'])

const style = computed(() => {
  const w = 220
  const h = Math.min(400, props.items.length * 30 + 12)
  // 贴边时向内收，避免菜单被窗口裁掉
  const left = Math.max(4, Math.min(props.x, window.innerWidth - w - 8))
  const top = Math.max(4, Math.min(props.y, window.innerHeight - h - 8))
  return { left: left + 'px', top: top + 'px' }
})

/**
 * 点击菜单外面时关闭。
 *
 * 这里有两个坑，都是「右键菜单点不动」的直接原因：
 *
 * 1. **必须忽略菜单内部的事件**。旧实现用捕获阶段监听 document 的 mousedown，且无条件
 *    emit('close')：按下菜单项的瞬间（捕获阶段先于按钮自身的 handler）菜单就被关闭、
 *    按钮随组件卸载消失，随后的 click 落不到任何元素上 —— 表现为「菜单里每一项都没反应」。
 * 2. **必须同时处理 contextmenu**。否则在别处右键会叠出第二个菜单（旧菜单不关）。
 */
const inside = (target) => target instanceof Element && !!target.closest('.ctx')

function onDocMouseDown(e) {
  if (!props.open) return
  if (inside(e.target)) return
  emit('close')
}
function onDocContextMenu(e) {
  if (!props.open) return
  if (inside(e.target)) return
  emit('close')
}
function onKey(e) {
  if (props.open && e.key === 'Escape') emit('close')
}

onMounted(() => {
  // 捕获阶段：用 inside() 排除菜单自身，保证「点空白立刻关闭」不被 stopPropagation 挡住
  document.addEventListener('mousedown', onDocMouseDown, true)
  document.addEventListener('contextmenu', onDocContextMenu, true)
  document.addEventListener('keydown', onKey, true)
})
onUnmounted(() => {
  document.removeEventListener('mousedown', onDocMouseDown, true)
  document.removeEventListener('contextmenu', onDocContextMenu, true)
  document.removeEventListener('keydown', onKey, true)
})
</script>

<template>
  <div v-if="open" class="ctx" :style="style" @mousedown.stop @contextmenu.prevent>
    <template v-for="(it, i) in items" :key="i">
      <hr v-if="it.sep" />
      <button v-else :disabled="it.disabled" @click="emit('pick', it.id); emit('close')">
        <Icon :name="it.icon || 'right'" :size="14" />
        {{ it.label }}
      </button>
    </template>
  </div>
</template>
