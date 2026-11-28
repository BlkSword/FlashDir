// 回归测试：useGlobalSearch 的轮询间隔与事件订阅错误处理。
//
// 这两条都是"安静型"缺陷：idle 轮询间隔写错只是白跑 IPC，订阅失败则在生产构建里
// 变成 unhandled rejection（底栏红条），靠手测很难稳定复现，所以用 node:test 钉住行为。
// 该模块是单例（顶层就有副作用），每个用例用不同 query 串换一份全新的模块实例。
//
// 运行：npm test（= node --test test/）

import assert from 'node:assert/strict'
import test from 'node:test'

/**
 * 装好 Tauri 运行时替身，并把 setInterval 换成只记录、不真正计时的假定时器。
 * @param {{statusKind?: string, listenFails?: boolean}} opts
 */
function setupEnv({ statusKind = 'notLoaded', listenFails = false } = {}) {
  const intervals = []
  const warnings = []
  const invokes = []
  const saved = {
    setInterval: globalThis.setInterval,
    clearInterval: globalThis.clearInterval,
    warn: console.warn,
    hasWindow: Object.prototype.hasOwnProperty.call(globalThis, 'window'),
    window: globalThis.window,
  }

  globalThis.setInterval = (fn, ms) => {
    intervals.push(ms)
    return intervals.length
  }
  globalThis.clearInterval = () => {}
  console.warn = (...args) => warnings.push(args.join(' '))
  globalThis.window = {
    __TAURI_INTERNALS__: {
      transformCallback: () => 1,
      invoke: (cmd) => {
        invokes.push(cmd)
        if (cmd === 'plugin:event|listen') {
          return listenFails
            ? Promise.reject(new Error('event plugin unavailable'))
            : Promise.resolve(7)
        }
        if (cmd === 'global_search_status') return Promise.resolve({ kind: statusKind, data: {} })
        return Promise.resolve(null)
      },
    },
  }

  return {
    intervals,
    warnings,
    invokes,
    restore() {
      globalThis.setInterval = saved.setInterval
      globalThis.clearInterval = saved.clearInterval
      console.warn = saved.warn
      if (saved.hasWindow) globalThis.window = saved.window
      else delete globalThis.window
    },
  }
}

/** 等模块顶层那几个 fire-and-forget 的 promise 落地 */
const settle = () => new Promise((resolve) => setTimeout(resolve, 20))

/** 每次都用不同的 query 串，绕开 ESM 模块缓存，拿到干净的单例状态 */
const loadFresh = (tag) =>
  import(new URL(`../src/composables/useGlobalSearch.js?${tag}=${Math.random()}`, import.meta.url))

test('索引未建立时按 IDLE_POLL_MS(3s) 轮询，而不是 1s', async () => {
  const env = setupEnv({ statusKind: 'notLoaded' })
  try {
    await loadFresh('idle')
    await settle()
    assert.deepEqual(
      env.intervals,
      [3000],
      `notLoaded 只应注册一个 3000ms 轮询，实际 ${JSON.stringify(env.intervals)}`
    )
  } finally {
    env.restore()
  }
})

test('索引构建中仍按 1s 轮询（构建进度要跟手）', async () => {
  const env = setupEnv({ statusKind: 'loading' })
  try {
    await loadFresh('loading')
    await settle()
    assert.deepEqual(
      env.intervals,
      [1000],
      `loading 必须保留 1s 轮询，实际 ${JSON.stringify(env.intervals)}`
    )
  } finally {
    env.restore()
  }
})

test('事件订阅失败被捕获：不打 unhandled rejection，且留下一行告警', async () => {
  const unhandled = []
  const onUnhandled = (reason) => unhandled.push(String(reason))
  process.on('unhandledRejection', onUnhandled)
  const env = setupEnv({ statusKind: 'ready', listenFails: true })
  try {
    await loadFresh('listenfail')
    await settle()
    assert.ok(
      env.invokes.includes('plugin:event|listen'),
      '必须真的发起过事件订阅，否则本用例什么都没测到'
    )
    assert.deepEqual(unhandled, [], '订阅失败的 rejection 逃逸成了 unhandled rejection')
    assert.ok(
      env.warnings.some((w) => w.includes('事件订阅失败')),
      '订阅失败必须被 catch 到并记录，实际告警：' + JSON.stringify(env.warnings)
    )
  } finally {
    process.off('unhandledRejection', onUnhandled)
    env.restore()
  }
})
