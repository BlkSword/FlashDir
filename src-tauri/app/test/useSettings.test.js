// 回归测试：设置收敛（normalize）对脏输入的容忍度。
// 旧版本 localStorage 里缺字段、类型写错、枚举值非法，都必须收敛到合法默认值，
// 否则界面会在读取 settings.x.y 时崩掉或把非法值写回后端点。

import assert from 'node:assert/strict'
import test from 'node:test'

// useSettings 在模块顶层读 localStorage、并 watch 持久化：先装最小的浏览器环境替身，
// 每个用例用不同 query 串换一份全新实例（ESM 缓存），互不污染。
function setup(localStorageValue) {
  const saved = {
    localStorage: globalThis.localStorage,
    window: globalThis.window,
  }
  const store = new Map()
  if (localStorageValue !== undefined) store.set('flashdir.settings.v1', localStorageValue)
  globalThis.localStorage = {
    getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => store.set(k, String(v)),
    removeItem: (k) => store.delete(k),
  }
  return {
    restore() {
      globalThis.localStorage = saved.localStorage
      if (saved.window === undefined) delete globalThis.window
      else globalThis.window = saved.window
    },
  }
}

const loadFresh = (tag) =>
  import(new URL('../src/composables/useSettings.js?' + tag + '=' + Math.random(), import.meta.url))

test('缺字段 / 空 localStorage 时给全套默认值', async () => {
  const env = setup(undefined)
  try {
    const { settings } = await loadFresh('empty')
    assert.equal(settings.shell.closeAction, 'ask')
    assert.equal(settings.shell.trayWatchIndicator, true)
    assert.equal(settings.reclaim.customPatterns.length, 0)
    assert.equal(settings.appearance.icons, 'green')
    assert.deepEqual(settings.search.sort, 'size')
  } finally {
    env.restore()
  }
})

test('非法枚举 / 越界数值被收敛', async () => {
  const env = setup(JSON.stringify({
    shell: { closeAction: 'explode', trayWatchIndicator: 'yes' },
    search: { limit: 99999, debounceMs: -5 },
    reclaim: { customPatterns: ['ok', 42, null, 'ok', '  '] },
    files: { pageSize: 777 },
  }))
  try {
    const { settings } = await loadFresh('dirty')
    assert.equal(settings.shell.closeAction, 'ask', '非法关闭行为回到 ask')
    assert.equal(settings.shell.trayWatchIndicator, true, '非布尔值回到默认 true')
    assert.equal(settings.search.limit, 500, '上限收敛到 500')
    assert.equal(settings.search.debounceMs, 0, '负值收敛到 0')
    assert.deepEqual(settings.reclaim.customPatterns, ['ok'], '只留合法字符串并去重')
    assert.equal(settings.files.pageSize, 200, '非可选值回到默认')
  } finally {
    env.restore()
  }
})

test('坏 JSON 不抛异常，整体回默认', async () => {
  const env = setup('{ this is not json')
  try {
    const { settings } = await loadFresh('broken')
    assert.equal(settings.growth.range, 30)
    assert.equal(settings.watch.intervalSecs, 3)
  } finally {
    env.restore()
  }
})
