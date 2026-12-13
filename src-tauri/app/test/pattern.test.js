// 回归测试：设置的字段收敛与开发缓存自定义匹配。
// 这两块都有"旧 localStorage / 手改配置 / 通配写错"的输入面，靠手测很难覆盖全，
// 用 node:test 直接钉住行为（模块是纯函数，不依赖 DOM 与 Tauri）。

import assert from 'node:assert/strict'
import test from 'node:test'
import { matchName, parsePatterns } from '../src/utils/pattern.js'

test('matchName: 不含 * 时按名称精确匹配（忽略大小写）', () => {
  assert.equal(matchName('node_modules', ['node_modules']), true)
  assert.equal(matchName('NODE_MODULES', ['node_modules']), true)
  // 子串不算命中：否则 node 会把 my-node_modules 也吃掉
  assert.equal(matchName('my-node_modules', ['node']), false)
  assert.equal(matchName('node_modules_bak', ['node_modules']), false)
})

test('matchName: 含 * 时按整名通配', () => {
  assert.equal(matchName('hero.psd', ['*.psd']), true)
  assert.equal(matchName('HERO.PSD', ['*.psd']), true)
  assert.equal(matchName('hero.png', ['*.psd']), false)
  assert.equal(matchName('dump.rdb', ['dump*']), true)
  assert.equal(matchName('a.tmp', ['*.tmp', 'x']), true)
})

test('matchName: 空模式 / 空名称不命中', () => {
  assert.equal(matchName('x', []), false)
  assert.equal(matchName('', ['*']), false)
  assert.equal(matchName('x', ['  ']), false)
})

test('parsePatterns: 去空行、去重、限长', () => {
  assert.deepEqual(parsePatterns('a\n\n b ,a,,c '), ['a', 'b', 'c'])
  assert.deepEqual(parsePatterns(''), [])
  const many = Array.from({ length: 60 }, (_, i) => 'p' + i).join('\n')
  assert.equal(parsePatterns(many).length, 40)
  assert.equal(parsePatterns('x'.repeat(200))[0].length, 64)
})
