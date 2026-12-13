// 版本与更新检查。
//
// 为什么放前端而不是 Rust：这里只需要一次 HTTPS GET + 字符串比较，用 webview 的 fetch
// 就够；走 Rust 要额外引 HTTP 客户端依赖，为了一个提示不值得。
// 代价是 CSP 必须放行 https://api.github.com（见 tauri.conf.json 的 connect-src）。

import { ref } from 'vue'

/** 构建时注入的版本号（vite define: __APP_VERSION__ ← tauri.conf.json 的 version） */
export const currentVersion = typeof __APP_VERSION__ !== 'undefined' ? __APP_VERSION__ : '0.0.0'

const REPO = 'BlkSword/FlashDir'
const API_LATEST = `https://api.github.com/repos/${REPO}/releases/latest`
const CACHE_KEY = 'flashdir.updateCheck.v1'
/** 成功检查的缓存时长：6 小时。启动一次、点一次就够，别每次开都打 API */
const CACHE_TTL_MS = 6 * 60 * 60 * 1000

export const updateState = ref({
  /** 已经拿到过结果（无论有无新版本） */
  checked: false,
  /** 最新版本号，如 3.5.6（未检查到为空） */
  latest: '',
  /** 是否有新版本 */
  hasUpdate: false,
  /** 发布页地址 */
  url: `https://github.com/${REPO}/releases/latest`,
  /** 检查失败的原因（网络/限流），界面只在手动检查时展示 */
  error: '',
  /** 正在检查 */
  loading: false,
})

/** 语义化版本比较：返回 a<b → -1，相等 → 0，a>b → 1（忽略前缀 v 与预发布后缀） */
export function compareVersion(a, b) {
  const parse = (v) =>
    String(v || '')
      .trim()
      .replace(/^v/i, '')
      .split(/[-+]/)[0]
      .split('.')
      .map((x) => parseInt(x, 10) || 0)
  const pa = parse(a)
  const pb = parse(b)
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const x = pa[i] || 0
    const y = pb[i] || 0
    if (x !== y) return x < y ? -1 : 1
  }
  return 0
}

function readCache() {
  try {
    const raw = localStorage.getItem(CACHE_KEY)
    if (!raw) return null
    const c = JSON.parse(raw)
    if (!c || typeof c.at !== 'number') return null
    if (Date.now() - c.at > CACHE_TTL_MS) return null
    return c
  } catch (e) {
    return null
  }
}

function writeCache(latest) {
  try {
    localStorage.setItem(CACHE_KEY, JSON.stringify({ at: Date.now(), latest: latest || '' }))
  } catch (e) {
    /* 隐私模式 / 配额满：不缓存也能用 */
  }
}

function applyLatest(latest) {
  updateState.value = {
    ...updateState.value,
    checked: true,
    latest: latest || '',
    hasUpdate: !!latest && compareVersion(currentVersion, latest) < 0,
  }
}

/**
 * 检查更新。
 * @param {{force?: boolean}} opts force=true 时忽略缓存（「立即检查」按钮）
 */
export async function checkUpdate({ force = false } = {}) {
  if (typeof fetch !== 'function') return
  if (!force) {
    const cached = readCache()
    if (cached) {
      applyLatest(cached.latest)
      return
    }
  }
  updateState.value = { ...updateState.value, loading: true, error: '' }
  try {
    const res = await fetch(API_LATEST, {
      headers: { Accept: 'application/vnd.github+json' },
      // 别让启动检查拖住任何东西；失败就走 catch 静默
      cache: 'no-store',
    })
    if (!res.ok) throw new Error('HTTP ' + res.status)
    const data = await res.json()
    const tag = String(data?.tag_name || '').replace(/^v/i, '')
    if (!tag) throw new Error('响应里没有 tag_name')
    writeCache(tag)
    applyLatest(tag)
  } catch (e) {
    updateState.value = {
      ...updateState.value,
      checked: true,
      error: (e && e.message) || String(e),
    }
  } finally {
    updateState.value = { ...updateState.value, loading: false }
  }
}
