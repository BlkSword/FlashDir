<script setup>
import { computed, onMounted, reactive, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import Icon from './Icon.vue'
import { settings, updateSettings, resetSettings } from '../composables/useSettings.js'
import { useTheme } from '../composables/useTheme.js'
import { formatError } from '../utils/format.js'
import { parsePatterns } from '../utils/pattern.js'

// 设置面板：分区 = 启动与窗口 / 外观 / 文件 / 搜索 / 可回收 / 增长与监听 / MCP，
// 每行一个开关或数值，全部写到 useSettings 的同一份持久化状态里。
// 新增选项 = 在 useSettings.DEFAULTS 加字段 + 在这里加一行 + 在消费点读它。
const emit = defineEmits(['open-mcp-config', 'copy', 'mcp-changed', 'error'])
const { mode: themeMode } = useTheme()

const mcp = ref(null)
const mcpBusy = ref(false)
const mcpError = ref('')
const portDraft = ref(47821)

async function loadMcp() {
  try {
    const st = await invoke('get_mcp_settings')
    mcp.value = st
    portDraft.value = st?.port ?? 47821
  } catch (e) {
    mcpError.value = formatError(e)
  }
}

async function applyMcp(patch) {
  mcpBusy.value = true
  mcpError.value = ''
  try {
    const enabled = patch.enabled !== undefined ? patch.enabled : !!mcp.value?.enabled
    const port = patch.port !== undefined ? Number(patch.port) : Number(portDraft.value)
    const st = await invoke('set_mcp_settings', { enabled, port })
    mcp.value = st
    portDraft.value = st?.port ?? port
    emit('mcp-changed')
  } catch (e) {
    mcpError.value = formatError(e)
  } finally {
    mcpBusy.value = false
  }
}

const segments = (section, key, options) => options
const setNum = (section, key, value, min, max) => {
  const n = Math.round(Number(value))
  const v = Number.isFinite(n) ? Math.min(max, Math.max(min, n)) : settings[section][key]
  updateSettings({ [section]: { [key]: v } })
}
/** 窗口与托盘偏好：真相在后端（~/.flashdir/ui-prefs.json），这里是镜像 */
const autostart = reactive({ on: false, supported: true, exePath: '' })
const autostartBusy = ref(false)

async function loadAutostart() {
  try {
    const st = await invoke('get_autostart')
    autostart.on = !!st?.enabled
    autostart.exePath = st?.exePath || ''
    autostart.supported = true
  } catch (e) {
    autostart.supported = false
  }
}
onMounted(() => { loadMcp(); loadAutostart(); loadUiPrefs() })

async function toggleAutostart() {
  if (autostartBusy.value) return
  autostartBusy.value = true
  try {
    const st = await invoke('set_autostart', { enabled: !autostart.on })
    autostart.on = !!st?.enabled
    autostart.exePath = st?.exePath || autostart.exePath
  } catch (e) {
    emit('error', '设置开机自启失败：' + formatError(e))
  } finally {
    autostartBusy.value = false
  }
}

function applyUiPrefs(prefs) {
  if (!prefs) return
  if (prefs.closeAction) settings.shell.closeAction = prefs.closeAction
  if (typeof prefs.trayWatchIndicator === 'boolean') settings.shell.trayWatchIndicator = prefs.trayWatchIndicator
}

async function loadUiPrefs() {
  try { applyUiPrefs(await invoke('get_ui_prefs')) } catch (e) { /* 旧版本后端：保持默认 */ }
}

async function setCloseAction(action) {
  const prev = settings.shell.closeAction
  settings.shell.closeAction = action
  try {
    applyUiPrefs(await invoke('set_close_action', { action }))
  } catch (e) {
    settings.shell.closeAction = prev
    emit('error', '保存关闭行为失败：' + formatError(e))
  }
}

async function toggleTrayIndicator() {
  const next = !settings.shell.trayWatchIndicator
  settings.shell.trayWatchIndicator = next
  try {
    applyUiPrefs(await invoke('set_tray_watch_indicator', { on: next }))
  } catch (e) {
    settings.shell.trayWatchIndicator = !next
    emit('error', '切换托盘指示失败：' + formatError(e))
  }
}
const themeOptions = [
  { v: 'auto', label: '跟随系统' },
  { v: 'dark', label: '深色' },
  { v: 'light', label: '浅色' },
]
const applyTheme = (v) => { themeMode.value = v }
</script>

<template>
  <div class="settings">
    <section class="set-sec">
      <span class="label">启动与窗口</span>
      <div class="set-row">
        <div class="txt">
          <div class="k">开机自启</div>
          <div class="d">写入当前用户的启动项（HKCU\…\Run），登录后自动启动到托盘；卸载/移动程序后在这里关一次即可清掉旧项。</div>
        </div>
        <div class="ctl">
          <span v-if="autostartBusy" class="spinner" />
          <button class="switch" :class="{ on: autostart.on }" role="switch" :aria-checked="autostart.on"
            :disabled="autostartBusy || !autostart.supported" @click="toggleAutostart" />
        </div>
      </div>
      <div v-if="autostart.exePath" class="section-note" style="margin:-4px 0 var(--s-2)">
        当前程序：<span class="mono">{{ autostart.exePath }}</span>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">关闭主窗口时</div>
          <div class="d">「每次询问」是默认行为：首次关闭会弹选择框，勾选记住后按选定的方式执行。</div>
        </div>
        <div class="ctl">
          <div class="seg">
            <button :class="{ on: settings.shell.closeAction === 'ask' }" @click="setCloseAction('ask')">每次询问</button>
            <button :class="{ on: settings.shell.closeAction === 'tray' }" @click="setCloseAction('tray')">最小化到托盘</button>
            <button :class="{ on: settings.shell.closeAction === 'quit' }" @click="setCloseAction('quit')">直接退出</button>
          </div>
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">托盘显示监听状态</div>
          <div class="d">监听开启时，托盘图标右下角出现强调色圆点，tooltip 与菜单首行显示「正在监听 · 目录」。关闭后托盘保持静态样式。</div>
        </div>
        <div class="ctl">
          <button class="switch" :class="{ on: settings.shell.trayWatchIndicator }" role="switch"
            :aria-checked="settings.shell.trayWatchIndicator" @click="toggleTrayIndicator" />
        </div>
      </div>
    </section>

    <section class="set-sec">
      <span class="label">外观</span>
      <div class="set-row">
        <div class="txt">
          <div class="k">主题</div>
          <div class="d">跟随系统时，系统切浅色会自动换成浅色令牌。</div>
        </div>
        <div class="ctl">
          <div class="seg">
            <button v-for="o in themeOptions" :key="o.v" :class="{ on: themeMode === o.v }" @click="applyTheme(o.v)">{{ o.label }}</button>
          </div>
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">图标颜色</div>
          <div class="d">默认绿色（强调色）。切到「中性」后图标随正文灰阶，界面更安静。</div>
        </div>
        <div class="ctl">
          <div class="seg">
            <button :class="{ on: settings.appearance.icons === 'green' }" @click="updateSettings({ appearance: { icons: 'green' } })">绿色</button>
            <button :class="{ on: settings.appearance.icons === 'neutral' }" @click="updateSettings({ appearance: { icons: 'neutral' } })">中性</button>
          </div>
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">行密度</div>
          <div class="d">舒适 30px（默认）/ 紧凑 26px：紧凑档在 1200×800 下能多显示约 4 行。</div>
        </div>
        <div class="ctl">
          <div class="seg">
            <button :class="{ on: settings.appearance.density === 'comfortable' }" @click="updateSettings({ appearance: { density: 'comfortable' } })">舒适</button>
            <button :class="{ on: settings.appearance.density === 'compact' }" @click="updateSettings({ appearance: { density: 'compact' } })">紧凑</button>
          </div>
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">行内提示胶囊</div>
          <div class="d">在文件名后显示「可回收 / 临时缓存 / 冷数据」。</div>
        </div>
        <div class="ctl">
          <button class="switch" :class="{ on: settings.appearance.hintPills }" role="switch"
            :aria-checked="settings.appearance.hintPills"
            @click="updateSettings({ appearance: { hintPills: !settings.appearance.hintPills } })" />
        </div>
      </div>
    </section>

    <section class="set-sec">
      <span class="label">文件视图</span>
      <div class="set-row">
        <div class="txt">
          <div class="k">每页条数</div>
          <div class="d">分页在 Rust 侧完成；条数越大单页 IPC 与渲染越重。</div>
        </div>
        <div class="ctl">
          <div class="seg">
            <button v-for="n in [100, 200, 500, 1000]" :key="n" :class="{ on: settings.files.pageSize === n }"
              @click="updateSettings({ files: { pageSize: n } })">{{ n }}</button>
          </div>
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">默认排序</div>
          <div class="d">打开目录时的初始排序（表头点击仍可临时改）。</div>
        </div>
        <div class="ctl">
          <div class="seg">
            <button :class="{ on: settings.files.sort === 'size-desc' }" @click="updateSettings({ files: { sort: 'size-desc' } })">大小↓</button>
            <button :class="{ on: settings.files.sort === 'size-asc' }" @click="updateSettings({ files: { sort: 'size-asc' } })">大小↑</button>
            <button :class="{ on: settings.files.sort === 'name-asc' }" @click="updateSettings({ files: { sort: 'name-asc' } })">名称</button>
            <button :class="{ on: settings.files.sort === 'mtime-desc' }" @click="updateSettings({ files: { sort: 'mtime-desc' } })">时间↓</button>
          </div>
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">显示「30 天变化」列</div>
          <div class="d">基于目录级快照差值；不足两份快照时该列自动留空。</div>
        </div>
        <div class="ctl">
          <button class="switch" :class="{ on: settings.files.showDelta }" role="switch"
            :aria-checked="settings.files.showDelta"
            @click="updateSettings({ files: { showDelta: !settings.files.showDelta } })" />
        </div>
      </div>
    </section>

    <section class="set-sec">
      <span class="label">搜索</span>
      <div class="set-row">
        <div class="txt">
          <div class="k">结果上限</div>
          <div class="d">命令面板单次取回条数（20–500）；更大范围请用 Ctrl+Enter 看全部。</div>
        </div>
        <div class="ctl">
          <label class="field"><input type="number" min="20" max="500" :value="settings.search.limit"
            @change="setNum('search', 'limit', $event.target.value, 20, 500)" /></label>
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">结果排序</div>
          <div class="d">相关度沿用索引打分；体积 / 名称在前端重排。</div>
        </div>
        <div class="ctl">
          <div class="seg">
            <button :class="{ on: settings.search.sort === 'relevance' }" @click="updateSettings({ search: { sort: 'relevance' } })">相关度</button>
            <button :class="{ on: settings.search.sort === 'size' }" @click="updateSettings({ search: { sort: 'size' } })">体积</button>
            <button :class="{ on: settings.search.sort === 'name' }" @click="updateSettings({ search: { sort: 'name' } })">名称</button>
          </div>
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">包含目录</div>
          <div class="d">关闭后结果只留文件，适合「只找文件」的场景。</div>
        </div>
        <div class="ctl">
          <button class="switch" :class="{ on: settings.search.includeDirs }" role="switch"
            :aria-checked="settings.search.includeDirs"
            @click="updateSettings({ search: { includeDirs: !settings.search.includeDirs } })" />
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">输入防抖</div>
          <div class="d">毫秒；0 表示每次按键都发查询（索引大时会更吃 CPU）。</div>
        </div>
        <div class="ctl">
          <label class="field"><input type="number" min="0" max="1000" step="20" :value="settings.search.debounceMs"
            @change="setNum('search', 'debounceMs', $event.target.value, 0, 1000)" /></label>
        </div>
      </div>
    </section>

    <section class="set-sec">
      <span class="label">可回收</span>
      <div class="set-row">
        <div class="txt">
          <div class="k">重复文件最小体积</div>
          <div class="d">小于该体积的文件不参与重复检测（MB，0 表示不限）。</div>
        </div>
        <div class="ctl">
          <label class="field"><input type="number" min="0" max="1024" :value="settings.reclaim.minDupMB"
            @change="setNum('reclaim', 'minDupMB', $event.target.value, 0, 1024)" /></label>
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">隐藏较小的开发缓存类别</div>
          <div class="d">类别合计小于该体积时不在「可回收」里列出（MB）。</div>
        </div>
        <div class="ctl">
          <label class="field"><input type="number" min="0" max="1024" :value="settings.reclaim.minCatMB"
            @change="setNum('reclaim', 'minCatMB', $event.target.value, 0, 1024)" /></label>
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">隐藏较小的重复组</div>
          <div class="d">可回收空间小于该体积的重复组不列出（MB）。</div>
        </div>
        <div class="ctl">
          <label class="field"><input type="number" min="0" max="1024" :value="settings.reclaim.minWastedMB"
            @change="setNum('reclaim', 'minWastedMB', $event.target.value, 0, 1024)" /></label>
        </div>
      </div>
      <div class="set-row stack">
        <div class="txt">
          <div class="k">额外视为开发缓存（自定义匹配）</div>
          <div class="d">每行一条，匹配「当前目录的直接子项」名称：不含 * 时按名称精确匹配，含 * 时按整名通配（忽略大小写）。命中项会以「自定义匹配」类别并入开发缓存合计；后端已识别的同名项不重复计入。</div>
        </div>
        <textarea
          class="ta"
          spellcheck="false"
          :value="settings.reclaim.customPatterns.join('\n')"
          placeholder="例如：.cache / .ollama / *.tmp / pnpm-store"
          @change="updateSettings({ reclaim: { customPatterns: parsePatterns($event.target.value) } })"
        />
      </div>
      <div class="set-row stack">
        <div class="txt">
          <div class="k">忽略这些名称</div>
          <div class="d">从「自定义匹配」、开发缓存类别的 Top 项、以及整组都命中的重复文件组里排除（每行一条）。</div>
        </div>
        <textarea
          class="ta"
          spellcheck="false"
          :value="settings.reclaim.excludePatterns.join('\n')"
          placeholder="例如：dist / build / vendor"
          @change="updateSettings({ reclaim: { excludePatterns: parsePatterns($event.target.value) } })"
        />
      </div>
    </section>

    <section class="set-sec">
      <span class="label">增长与监听</span>
      <div class="set-row">
        <div class="txt">
          <div class="k">默认时间范围</div>
          <div class="d">打开「增长」视图时默认对比的天数。</div>
        </div>
        <div class="ctl">
          <div class="seg">
            <button v-for="d in [7, 30, 90]" :key="d" :class="{ on: settings.growth.range === d }"
              @click="updateSettings({ growth: { range: d } })">{{ d }} 天</button>
          </div>
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">监听轮询间隔</div>
          <div class="d">秒（2–60）。管理员 + NTFS 会走 USN，非管理员退化为目录指纹。</div>
        </div>
        <div class="ctl">
          <label class="field"><input type="number" min="2" max="60" :value="settings.watch.intervalSecs"
            @change="setNum('watch', 'intervalSecs', $event.target.value, 2, 60)" /></label>
        </div>
      </div>
    </section>

    <section class="set-sec">
      <span class="label">MCP 端点（AI 客户端接入）</span>
      <div class="set-row">
        <div class="txt">
          <div class="k">启用本机端点</div>
          <div class="d">关闭后不再监听任何端口（已有连接会断开）。</div>
        </div>
        <div class="ctl">
          <button class="switch" :class="{ on: !!mcp?.enabled }" role="switch" :aria-checked="!!mcp?.enabled"
            :disabled="mcpBusy" @click="applyMcp({ enabled: !mcp?.enabled })" />
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">端口</div>
          <div class="d">1024–65535；被占用时自动顺延。</div>
        </div>
        <div class="ctl">
          <label class="field"><input class="mono" type="number" min="1024" max="65535" v-model.number="portDraft" /></label>
          <button class="btn sm" :disabled="mcpBusy" @click="applyMcp({ port: Number(portDraft) })">应用</button>
        </div>
      </div>
      <div class="set-row">
        <div class="txt">
          <div class="k">当前状态</div>
          <div class="d mono">{{ mcp?.url || '—' }}</div>
        </div>
        <div class="ctl">
          <button class="btn ghost sm" @click="emit('copy', mcp?.url || '')">复制地址</button>
          <button class="btn ghost sm" @click="emit('open-mcp-config')">接入配置</button>
        </div>
      </div>
      <div v-if="mcp?.endpoint" class="section-note" style="margin-top:var(--s-2)">
        监听中 · 127.0.0.1:{{ mcp.endpoint.port }}（PID {{ mcp.endpoint.pid }}）·
        客户端：{{ mcp?.status?.client || '未连接' }} · 累计调用 {{ mcp?.status?.calls ?? 0 }} 次
      </div>
      <div v-if="mcpError" class="note warn" style="margin-top:var(--s-2)"><Icon name="warn" :size="14" />{{ mcpError }}</div>
    </section>

    <div class="set-foot">
      <button class="btn ghost sm" @click="resetSettings()"><Icon name="refresh" :size="13" />恢复默认</button>
      <span class="sp" />
      <span class="section-note">界面与行为设置保存在本机 <span class="mono">localStorage</span>；MCP 端点由后端持久化。</span>
    </div>
  </div>
</template>