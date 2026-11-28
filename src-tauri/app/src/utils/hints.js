// 行提示 / 检查器"提示"共用的判定。
//
// 旧实现在表格里给每个目录都打一个 DIR 徽标、在检查器里对目录返回「目录」，
// 而"类型"一栏本来就写着"目录"——等于用一整列重复显而易见的信息，
// 真正值得注意的东西（可回收的开发者缓存、临时/缓存路径、冷数据）反而被淹没。
// 这里统一成"只说该说的"：目录只在命中开发者缓存名时给"可回收"，其余留空。

/** 命中即可整体回收的构建/包管理器缓存目录（小写比较）。只收窄口径的强信号，
 *  故意不含 dist/build/bin/out 这类在普通项目里也可能是源码目录的名字。 */
const DEV_CACHE_DIRS = new Set([
  'node_modules', 'target', '__pycache__', '.venv', 'venv', 'env',
  '.gradle', '.m2', '.nuget', '.cargo', '.rustup', '.pnpm-store', '.yarn',
  '.next', '.nuxt', '.turbo', '.parcel-cache', '.svelte-kit', '.cache',
])

const TEMP_PATH = /(\\|\/)(temp|tmp|crashdumps|cache|caches|logs?)(\\|\/|$)/i

export const isTempPath = (p) => TEMP_PATH.test(p || '')

/**
 * @param {{isDir?: boolean, name?: string, path?: string, mtime?: number}|null|undefined} item
 * @returns {{text: string, cls: ''|'warn'}} cls 供徽标着色
 */
export function hintFor(item) {
  if (!item) return { text: '', cls: '' }
  if (item.isDir) {
    const name = (item.name || '').toLowerCase()
    return DEV_CACHE_DIRS.has(name) ? { text: '可回收', cls: 'warn' } : { text: '', cls: '' }
  }
  if (isTempPath(item.path)) return { text: '临时/缓存', cls: 'warn' }
  if (item.mtime && Date.now() / 1000 - item.mtime > 86400 * 180) return { text: '冷数据', cls: '' }
  return { text: '', cls: '' }
}

/** 检查器用的长文案版本（表格里放不下整句）。 */
export function hintTextFor(item) {
  const h = hintFor(item)
  if (!h.text) return ''
  if (h.text === '可回收') return '开发者缓存目录，删除后可由构建/安装重新生成'
  if (h.text === '临时/缓存') return '临时/缓存类路径，通常可安全清理'
  return '半年以上未修改，可能是冷数据'
}
