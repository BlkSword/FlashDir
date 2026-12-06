<script setup>
defineProps({
  name: { type: String, required: true },
  size: { type: [Number, String], default: 14 },
})
</script>

<template>
  <!-- 图标系统是描边式的：fill/stroke 必须显式写在实例上，
       否则 <use> 会退回到 SVG 默认的 fill:black —— 所有图标变成深色实心块。
       class="ic" 让全局 svg.ic 规则（颜色/尺寸/线帽）生效；属性作为兜底。 -->
  <svg
    class="ic"
    :width="size"
    :height="size"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    stroke-width="1.5"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <use :href="'#i-' + name" />
  </svg>
</template>
