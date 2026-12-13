import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import { visualizer } from 'rollup-plugin-visualizer'
import { readFileSync } from 'node:fs'

// 版本号只有一处真相：src-tauri/tauri.conf.json。构建时注入，界面直接读 __APP_VERSION__，
// 不再需要在多个文件里手改版本字符串。
const appVersion = JSON.parse(readFileSync(new URL('../tauri.conf.json', import.meta.url), 'utf8')).version

// https://vitejs.dev/config/
export default defineConfig(({ mode }) => {
  const isProduction = mode === 'production'
  const shouldAnalyze = process.env.ANALYZE === 'true'

  return {
    root: './src',
    plugins: [
      vue({
        // 启用编译时优化
        template: {
          compilerOptions: {
            // 不将 ant-design-vue 组件识别为自定义元素
            // 只将特定已知 Web Components 标记为自定义元素
            isCustomElement: (tag) => {
              // 显式排除 ant-design-vue 组件
              const antdComponents = [
                'a-button', 'a-input', 'a-input-search', 'a-space', 'a-tooltip',
                'a-pagination', 'a-modal', 'a-tree', 'a-table', 'a-card',
                'a-tag', 'a-empty', 'a-list', 'a-list-item', 'a-list-item-meta'
              ]
              if (antdComponents.includes(tag)) {
                return false
              }
              // 其他以 a- 开头的元素可能是自定义元素
              return tag.startsWith('a-') && !tag.includes('-')
            }
          }
        }
      }),
      // 包大小分析（仅在 ANALYZE=true 时启用）
      shouldAnalyze && visualizer({
        open: true,
        gzipSize: true,
        brotliSize: true,
        filename: 'dist/stats.html'
      })
    ].filter(Boolean),
    resolve: {
      // 删除了 '@' -> ./src 别名：全仓没有任何 '@/xxx' 形式的导入，属死配置
      // 使用更高效的模块解析策略
      mainFields: ['module', 'jsnext:main', 'jsnext'],
    },
    build: {
      outDir: '../dist',
      emptyOutDir: true,
      sourcemap: !isProduction,  // 生产环境不生成 source map
      // 启用 CSS 代码分割
      cssCodeSplit: true,
      // 启用 CSS 压缩
      cssMinify: true,
      rollupOptions: {
        output: {
          // 优化代码分割策略
          manualChunks: {
            // Vue 核心
            'vue-core': ['vue'],
            // Tauri API
            'tauri': ['@tauri-apps/api']
          },
          // 使用内容哈希优化缓存
          assetFileNames: (assetInfo) => {
            const info = assetInfo.name.split('.')
            const ext = info[info.length - 1]
            if (/\.(png|jpe?g|gif|svg|webp|ico)$/i.test(assetInfo.name)) {
              return 'assets/images/[name]-[hash][extname]'
            }
            if (/\.(woff2?|eot|ttf|otf)$/i.test(assetInfo.name)) {
              return 'assets/fonts/[name]-[hash][extname]'
            }
            if (ext === 'css') {
              return 'assets/css/[name]-[hash][extname]'
            }
            return 'assets/[name]-[hash][extname]'
          },
          chunkFileNames: 'assets/js/[name]-[hash].js',
          entryFileNames: 'assets/js/[name]-[hash].js',
        },
        // 排除 Tauri 注入的全局变量
        external: [],
      },
      // 压缩：使用 Vite 默认的 esbuild（terser 的激进压缩此前导致生产构建渲染期
      // 出现 "Cannot read properties of undefined" 且被 drop_console 吞掉，难以排查）
      minify: 'esbuild',
      // 删除了整块 terserOptions：minify 已是 esbuild，Vite 会忽略 terser 配置块，
      // 这里的 drop_console/passes/pure_funcs 全部没有生效过。
      // 设置块大小警告阈值（单位：KB）
      chunkSizeWarningLimit: 500,
      // 启用 brotli 压缩
      reportCompressedSize: true,
    },
    // 优化开发服务器配置
    server: {
      port: 5173,
      strictPort: true,
      // 启用 HMR 优化
      hmr: {
        overlay: false,  // 禁用全屏错误覆盖层
      },
      watch: {
        // 忽略 node_modules 和 dist 目录
        ignored: ['**/node_modules/**', '**/dist/**', '../dist/**'],
        // 使用轮询的间隔（某些文件系统需要）
        interval: 1000,
      },
      // 预热常用文件
      preTransformRequests: true,
    },
    // 优化依赖预构建
    optimizeDeps: {
      // 预构建这些依赖（ant-design-vue / @ant-design/icons-vue 已从依赖中移除且全仓零引用）
      include: [
        'vue',
        '@tauri-apps/api'
      ],
      // 排除某些依赖的预构建
      exclude: [],
      // 强制依赖优化
      force: false,
    },
    // 缓存目录
    cacheDir: '../node_modules/.vite',
    // 定义全局常量
    define: {
      __APP_VERSION__: JSON.stringify(appVersion),
    __VUE_OPTIONS_API__: false,  // 禁用 Options API 以减小包体积
      __VUE_PROD_DEVTOOLS__: false,  // 生产环境禁用 devtools
    },
    // ESBuild 优化
    esbuild: {
      // 生产环境删除 console 和 debugger
      drop: isProduction ? ['console', 'debugger'] : [],
      // 目标浏览器
      target: 'es2020',
    },
    // 预渲染优化
    preview: {
      port: 4173,
      strictPort: true,
    },
  }
})
