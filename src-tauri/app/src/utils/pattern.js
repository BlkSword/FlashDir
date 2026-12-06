// 名称匹配：设置里的「自定义匹配项」用它决定哪些条目算可回收。
// 规则（保持可预测）：含 * 时按整名通配（忽略大小写）；不含 * 时按名称精确匹配（忽略大小写）。
// 只匹配名称，不匹配路径、不做子串匹配——子串会让 "node" 命中 "my-node_modules"。

const RE_SPECIAL = '.*+?^$()[]{}|\\'

function escapeRe(s) {
  let out = ''
  for (const ch of s) out += RE_SPECIAL.indexOf(ch) >= 0 ? '\\' + ch : ch
  return out
}

export function matchName(name, patterns) {
  const n = String(name || '')
  if (!n || !Array.isArray(patterns) || !patterns.length) return false
  for (const raw of patterns) {
    const p = String(raw || '').trim()
    if (!p) continue
    if (p.indexOf('*') >= 0) {
      const re = new RegExp('^' + p.split('*').map(escapeRe).join('.*') + '$', 'i')
      if (re.test(n)) return true
    } else if (p.toLowerCase() === n.toLowerCase()) {
      return true
    }
  }
  return false
}

/** 把设置面板里的多行文本收敛成去重后的模式数组（最多 40 条、每条 64 字符） */
export function parsePatterns(text) {
  const seen = new Set()
  const out = []
  for (const raw of String(text || '').split(/[\n,]/)) {
    const p = raw.trim().slice(0, 64)
    if (!p) continue
    const key = p.toLowerCase()
    if (seen.has(key)) continue
    seen.add(key)
    out.push(p)
    if (out.length >= 40) break
  }
  return out
}
