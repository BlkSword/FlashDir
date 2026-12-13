#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

/// 分配器包装：release 使用 panic=abort，分配失败默认表现为"进程直接消失"。
/// 这里在拿到空指针时先写一条不含分配的崩溃日志（见 diag），再交给标准库
/// 终止流程，用户下次能直接从 `~/.flashdir/diag.log` 看到失败原因。
struct LoggingAlloc;

unsafe impl std::alloc::GlobalAlloc for LoggingAlloc {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let ptr = mimalloc::MiMalloc.alloc(layout);
        if ptr.is_null() {
            flashdir::diag::alloc_failed(layout);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        mimalloc::MiMalloc.dealloc(ptr, layout)
    }

    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        let ptr = mimalloc::MiMalloc.alloc_zeroed(layout);
        if ptr.is_null() {
            flashdir::diag::alloc_failed(layout);
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        let out = mimalloc::MiMalloc.realloc(ptr, layout, new_size);
        if out.is_null() {
            flashdir::diag::alloc_failed(layout);
        }
        out
    }
}

#[global_allocator]
static GLOBAL: LoggingAlloc = LoggingAlloc;

use std::collections::VecDeque;
use parking_lot::Mutex;

mod commands;
mod volumes;
mod autostart;
mod ui_prefs;

use flashdir::scan;
use flashdir::global_search;
use tauri::{Emitter, Manager};

struct AppState {
    history: Mutex<VecDeque<scan::HistoryItem>>,
    tray: Mutex<Option<tauri::tray::TrayIcon>>,
    /// 托盘菜单里的「监听状态」一行（禁用项，只当标签用；需要句柄才能改文案）
    tray_status: Mutex<Option<tauri::menu::MenuItem<tauri::Wry>>>,
    /// 最近一次上报的监听状态，托盘指示开关切换时用它立刻刷新
    tray_watch: Mutex<(bool, Option<String>)>,
}


fn toggle_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
        } else {
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    }
}

/// 需要界面参与的动作：把主窗叫出来，再把动作名丢给前端。
///
/// 托盘里不做"当前目录是什么 / 索引什么状态"这类判断 —— 那些状态的唯一来源是界面，
/// 在这里复制一份只会两边不一致。前端收到后复用命令面板那套动作。
fn tray_forward(app: &tauri::AppHandle, action: &str) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
    let _ = app.emit("tray-action", action);
}

/// 在资源管理器里打开路径；select 为真时定位到具体文件（不依赖文件关联）。
fn reveal_in_explorer(path: &std::path::Path, select: bool) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("explorer.exe");
        if select {
            cmd.arg("/select,").arg(path);
        } else {
            cmd.arg(path);
        }
        // CREATE_NO_WINDOW：别给 explorer 闪一个控制台窗口
        let _ = cmd.creation_flags(0x0800_0000).spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (path, select);
    }
}

/// 托盘图标：静态 / 监听中两种。监听中的图是 32px 底图右下角叠了强调色圆点，
/// 放在任务栏上能一眼看出"现在有没有在盯目录"。
const TRAY_ICON_IDLE: &[u8] = include_bytes!("../icons/tray-32.png");
const TRAY_ICON_WATCHING: &[u8] = include_bytes!("../icons/tray-watching-32.png");

/// 把「当前是否在监听」同步到托盘：图标、tooltip、菜单状态行三处一致。
///
/// path 只在监听时有意义；界面关掉「托盘显示监听状态」时统一回到静态样式。
pub fn apply_tray_watch_state(app: &tauri::AppHandle, watching: bool, path: Option<&str>) {
    let indicator_on = ui_prefs::get().tray_watch_indicator;
    let show_watch = watching && indicator_on;
    let tooltip = if show_watch {
        match path {
            Some(p) if !p.is_empty() => format!("FlashDir · 正在监听 {}", p),
            _ => "FlashDir · 正在监听".to_string(),
        }
    } else {
        "FlashDir · 磁盘可观测性".to_string()
    };
    let status_text = if show_watch {
        match path {
            Some(p) if !p.is_empty() => format!("● 正在监听 · {}", shorten_path(p)),
            _ => "● 正在监听".to_string(),
        }
    } else {
        "○ 未监听".to_string()
    };
    let bytes: &[u8] = if show_watch { TRAY_ICON_WATCHING } else { TRAY_ICON_IDLE };

    // 先把句柄取出来（State 是临时借用，不能跨语句持有），再在锁外做 UI 更新
    let (tray, status_item) = {
        let state = app.state::<AppState>();
        *state.tray_watch.lock() = (watching, path.map(|p| p.to_string()));
        let tray = state.tray.lock().clone();
        let item = state.tray_status.lock().clone();
        (tray, item)
    };
    if let Some(tray) = tray.as_ref() {
        if let Ok(img) = tauri::image::Image::from_bytes(bytes) {
            let _ = tray.set_icon(Some(img));
        }
        let _ = tray.set_tooltip(Some(&tooltip));
    }
    if let Some(item) = status_item.as_ref() {
        let _ = item.set_text(status_text);
    }
}

/// Windows 路径分隔符（写成 char 常量，避免源码转义在不同编辑器/编码下被改坏）
const SEP_BACKSLASH: char = 0x5C as char;

/// 菜单里只放得下一行：路径中段省略，保留盘符与最后两级目录
fn shorten_path(p: &str) -> String {
    let norm = p.replace(SEP_BACKSLASH, "/");
    let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() <= 3 {
        return parts.join("/");
    }
    format!("{}/…/{}/{}", parts[0], parts[parts.len() - 2], parts[parts.len() - 1])
}
/// 退出前显式销毁托盘图标。
///
/// 为什么必须显式做：`TrayIcon` 由 Tauri 内部持有，进程 `exit(0)` 时资源回收顺序不可控；
/// 一旦没走到 `Shell_NotifyIcon(NIM_DELETE)`，Windows 通知区会把这个图标**留在原地**，
/// 直到鼠标划过通知区、或展开「显示隐藏的图标」面板触发 shell 重绘才消失 ——
/// 用户看到的就是「程序早关了，托盘里还挂着一个死图标」。
fn teardown_tray(app: &tauri::AppHandle) {
    let Some(state) = app.try_state::<AppState>() else { return };
    let tray = state.tray.lock().take();
    if let Some(tray) = tray {
        // 先置不可见再 drop：两步都做，覆盖不同 Windows 版本的刷新时机
        let _ = tray.set_visible(false);
        drop(tray);
    }
}
fn setup_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
    use tauri::tray::TrayIconBuilder;

    let m = |id: &str, label: &str| MenuItem::with_id(app, id, label, true, None::<&str>);

    let show_item = m("show", "显示 / 隐藏主窗口")?;
    // 状态行：禁用项当标签用，文案由 apply_tray_watch_state 更新
    let status_item = MenuItem::with_id(app, "watch-status", "○ 未监听", false, None::<&str>)?;
    let scan_item = m("scan", "扫描当前目录")?;
    let refresh_item = m("refresh", "刷新（USN 快路径）")?;
    let snapshot_item = m("snapshot", "保存当前目录快照")?;
    let watch_item = m("watch", "开始 / 停止监听")?;
    let sync_item = m("sync-index", "增量同步索引（USN）")?;
    let rebuild_item = m("rebuild-index", "重建全局索引")?;
    let dupes_item = m("dupes", "查重复文件")?;
    let dev_item = m("dev", "开发缓存分析")?;
    let data_item = m("data-dir", "打开数据目录")?;
    let diaglog_item = m("diag-log", "打开诊断日志")?;
    let diag_item = m("diagnostics", "运行诊断")?;
    let mcp_item = m("mcp-config", "MCP：复制客户端配置")?;
    let about_item = m("about", "关于 FlashDir")?;
    let quit_item = m("quit", "退出 FlashDir")?;

    // 分组：窗口 / 常用动作 / 索引与分析 / 工具与帮助 / 退出
    let menu = Menu::with_items(
        app,
        &[
            &show_item,
            &status_item,
            &PredefinedMenuItem::separator(app)?,
            &scan_item,
            &refresh_item,
            &snapshot_item,
            &watch_item,
            &PredefinedMenuItem::separator(app)?,
            &sync_item,
            &rebuild_item,
            &dupes_item,
            &dev_item,
            &PredefinedMenuItem::separator(app)?,
            &data_item,
            &diaglog_item,
            &diag_item,
            &mcp_item,
            &about_item,
            &PredefinedMenuItem::separator(app)?,
            &quit_item,
        ],
    )?;

    // 托盘用专用 32px 小图：窗口图标（512/256）缩到托盘尺寸会糊
    let tray_icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray-32.png"))?;

    let tray = TrayIconBuilder::with_id("flashdir-tray")
        .icon(tray_icon)
        .tooltip("FlashDir · 磁盘可观测性")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => toggle_main_window(app),
            "quit" => {
                teardown_tray(app);
                app.exit(0);
            }
            "data-dir" => {
                // 诊断日志与缓存同在 ~/.flashdir，取它的父目录最省事且只有一处真相
                let log = flashdir::diag::log_path();
                if let Some(parent) = log.parent() {
                    reveal_in_explorer(parent, false);
                }
            }
            "diag-log" => {
                let log = flashdir::diag::log_path();
                if log.exists() {
                    reveal_in_explorer(&log, true);
                } else if let Some(parent) = log.parent() {
                    reveal_in_explorer(parent, false);
                }
            }
            other => tray_forward(app, other),
        })
        .build(app)?;

    let state = app.state::<AppState>();
    *state.tray.lock() = Some(tray);
    *state.tray_status.lock() = Some(status_item);
    // 启动时按上次状态刷新一次（重启后仍在监听的情况由界面稍后回报）
    let (watching, path) = state.tray_watch.lock().clone();
    drop(state);
    apply_tray_watch_state(app, watching, path.as_deref());
    Ok(())
}

/// 当前显示器工作区（物理像素）：(左, 上, 宽, 高)
#[cfg(target_os = "windows")]
fn work_area_physical() -> Option<(i32, i32, u32, u32)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA};

    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut rect as *mut RECT as *mut core::ffi::c_void,
            0,
        )
    };
    if ok == 0 {
        return None;
    }
    let w = (rect.right - rect.left).max(320) as u32;
    let h = (rect.bottom - rect.top).max(240) as u32;
    Some((rect.left, rect.top, w, h))
}

#[cfg(not(target_os = "windows"))]
fn work_area_physical() -> Option<(i32, i32, u32, u32)> {
    None
}

/// 把窗口收敛到当前显示器的工作区内（物理像素），避免窗口底部落到屏幕外。
#[cfg(target_os = "windows")]
fn clamp_window_to_work_area(win: &tauri::WebviewWindow) {
    use tauri::{PhysicalPosition, PhysicalSize};

    let Ok(size) = win.outer_size() else { return };

    // SPI_GETWORKAREA 在部分环境（远程桌面 / 显示旋转 / DPI 虚拟化）会返回不可信的值
    // （实测同一台机器上返回过 1256x2376 的"竖屏"工作区，而实际显示器是 2456x1256）。
    // 这里用 Tauri 自己的显示器信息做交叉校验：不可信时直接最大化（由系统保证落在工作区内）。
    if let Ok(Some(monitor)) = win.current_monitor() {
        let mw = monitor.size().width;
        let mh = monitor.size().height;
        let plausible = match work_area_physical() {
            Some((_, _, w, h)) => {
                w <= mw && h <= mh && (w as u64) * 10 >= (mw as u64) * 3 && (h as u64) * 10 >= (mh as u64) * 3
            }
            None => false,
        };
        if !plausible {
            eprintln!(
                "[Window] 工作区读数不可信（显示器 {}x{}）→ 直接最大化",
                mw, mh
            );
            let _ = win.maximize();
            return;
        }
    }

    let Some((wx, wy, work_w, work_h)) = work_area_physical() else {
        return;
    };
    let margin: u32 = 16;

    if size.width <= work_w && size.height <= work_h {
        return; // 已经放得下
    }

    let new_w = size.width.min(work_w.saturating_sub(margin)).max(320);
    let new_h = size.height.min(work_h.saturating_sub(margin)).max(240);
    let _ = win.set_size(PhysicalSize::new(new_w, new_h));
    let x = wx + ((work_w - new_w) / 2) as i32;
    let y = wy + ((work_h - new_h) / 2) as i32;
    let _ = win.set_position(PhysicalPosition::new(x, y));
    eprintln!(
        "[Window] 工作区 {}x{}，窗口 {}x{} 超出 → 收敛为 {}x{} @({},{})",
        work_w, work_h, size.width, size.height, new_w, new_h, x, y
    );

    // 二次校验：DPI 缩放 / 边框差异可能让实际外框仍高于工作区（实测差了约 32px），
    // 此时直接最大化——由系统保证窗口完整落在工作区内。
    let win = win.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let Some((_, _, w, h)) = work_area_physical() else {
            return;
        };
        if let Ok(size) = win.outer_size() {
            if size.width > w || size.height > h {
                eprintln!(
                    "[Window] 收敛后仍为 {}x{} > 工作区 {}x{} → 最大化以保证完整可见",
                    size.width, size.height, w, h
                );
                let _ = win.maximize();
            } else {
                eprintln!("[Window] 收敛后 {}x{} 在工作区内", size.width, size.height);
            }
        }
    });
}

#[cfg(not(target_os = "windows"))]
fn clamp_window_to_work_area(_win: &tauri::WebviewWindow) {}

#[tokio::main]
async fn main() {
    // 崩溃 / 分配失败日志：必须在任何重活之前安装。
    // release 是 panic=abort，没有它崩溃就是"窗口突然消失"，无法定位。
    flashdir::diag::install_crash_handler();
    // 崩溃日志自测：故意 panic，验证 diag.log 链路（进程按设计终止）。
    {
        let args: Vec<String> = std::env::args().collect();
        if args.iter().any(|a| a == "--selftest-crash") {
            flashdir::diag::breadcrumb("崩溃日志自测：即将故意 panic");
            panic!("崩溃日志自测：这是一条预期内的 panic，用于验证 diag.log 链路");
        }
    }

    // 维护模式：修复历史版本写入的畸形索引路径后退出（不创建窗口）。
    // 桌面端启动时也会自动做一次，这个入口给命令行/脚本用。
    {
        let args: Vec<String> = std::env::args().collect();
        if args.iter().any(|a| a == "--repair-index") {
            let code = match flashdir::disk_cache::DiskCache::instance().repair_corrupt_paths() {
                Ok((merged, written)) => {
                    println!("索引畸形路径修复完成：合并 {merged} 条，补写 {written} 条");
                    0
                }
                Err(e) => {
                    eprintln!("修复失败: {e}");
                    1
                }
            };
            std::process::exit(code);
        }
    }

    // MCP 模式：不创建窗口，直接以 stdio 服务或桥接到本机端点。
    // 这些模式由 MCP Host（Claude Desktop / Cursor）以子进程方式启动，
    // 因此启动路径必须尽量短，且绝不弹出窗口。
    #[cfg(feature = "mcp")]
    {
        let args: Vec<String> = std::env::args().collect();
        let has = |f: &str| args.iter().any(|a| a == f);
        if has("--mcp") || has("--bridge") || has("--selftest") || has("--selftest-endpoint")
            || has("--selftest-bridge") || has("--mcp-help")
        {
            let code = if has("--selftest") {
                flashdir::mcp::selftest().await
            } else if has("--selftest-endpoint") {
                flashdir::mcp::selftest_endpoint().await
            } else if has("--selftest-bridge") {
                flashdir::mcp::selftest_bridge().await
            } else if has("--bridge") {
                flashdir::mcp::serve_bridge().await
            } else if has("--mcp-help") {
                eprintln!(
                    "FlashDir MCP 模式

  --mcp               以 stdio 运行 MCP 服务器（独立进程）
  --bridge            桥接到运行中的桌面端（推荐：共享索引/缓存与管理员权限）
  --selftest          协议与工具自测
  --selftest-endpoint HTTP 端点与 token 自测
  --selftest-bridge   桥接链路自测（需桌面端运行）
  --mcp-help          显示本帮助

HTTP 地址（可写进支持 url 的 Host）: {}
",
                    flashdir::mcp::http_url_for_display()
                );
                0
            } else {
                flashdir::mcp::serve_stdio().await;
                0
            };
            // 磁盘缓存写入是排给后台线程的（见 scan::flush_disk_cache_writes）：
            // 旧实现这里直接 std::process::exit，排队的写入会随进程一起丢掉。
            // cli.rs 已在退出前同样 flush，这里对齐（对 stdio/selftest/bridge 均无害）。
            flashdir::scan::flush_disk_cache_writes();
            std::process::exit(code);
        }
    }

    let _ = flashdir::disk_cache::DiskCache::instance();

// 自动重建需要 AppHandle（refresh 要 emit 进度事件），线程在 setup 之后才启动，
// 所以这里用一个 OnceLock 把 handle 传进去。
static USN_APP_HANDLE: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

// USN 增量同步线程：索引是"构建那一刻"的快照，靠这里把之后新建/改名/删除的
// 文件补进来（否则新建文件搜不到，只能手动重建索引）。
// 间隔可用 FLASHDIR_USN_SYNC_SECS 覆盖（默认 300s，最小 5s），便于自测与调优。
{
    let interval = std::env::var("FLASHDIR_USN_SYNC_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(300)
        .max(5);
    std::thread::spawn(move || {
        // 等索引从磁盘载入完成（载入 75 万条约 2s）
        std::thread::sleep(std::time::Duration::from_secs(8));
        loop {
            let idx = flashdir::global_search::instance();
            let ready = matches!(idx.state(), flashdir::global_search::IndexState::Ready(..));
            if ready && !idx.is_building() {
                let report = idx.sync_usn(2000, std::time::Duration::from_millis(2500));
                if report.applied > 0 || !report.stale.is_empty() {
                    flashdir::diag::log_line(&format!("[USN] {}", report.summary()));
                }
                // USN 增量窗口失效 => 索引会永久停在构建那一刻（新建文件搜不到）。
                // 旧实现只在界面提示「建议重建」，用户不点就一直陈旧；这里直接自愈。
                // 注意判据用的是**持久化的** stale 标记（meta.usn.stale_drives），而不是本次
                // report.stale：一旦检查点被重置，后续同步往往不会再报一次
                // 「窗口失效」，只看 report 会永远等不到自动重建。
                if idx.should_auto_rebuild() {
                    if let Some(app) = USN_APP_HANDLE.get() {
                        flashdir::diag::log_line("[Index] 增量窗口失效且索引偏旧，开始自动重建索引");
                        idx.mark_auto_rebuild();
                        match tauri::async_runtime::block_on(commands::global_search_refresh(
                            app.clone(),
                        )) {
                            Ok(()) => flashdir::diag::log_line("[Index] 自动重建完成"),
                            Err(e) => flashdir::diag::log_line(&format!("[Index] 自动重建失败: {e}")),
                        }
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(interval));
        }
    });
}

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .manage(AppState {
            history: Mutex::new(commands::load_history_from_file_sync()),
            tray: Mutex::new(None),
            tray_status: Mutex::new(None),
            tray_watch: Mutex::new((false, None)),
        })
        .setup(|app| {
            let app_handle = app.handle().clone();
            // 供后台 USN 线程在需要自动重建索引时取用
            let _ = USN_APP_HANDLE.set(app_handle.clone());

            // 小屏 / 高 DPI / 云桌面场景：默认窗口可能比工作区还高，
            // 导致窗口底部（洞察坞内容、状态栏）落在屏幕外。启动时收敛到工作区内。
            if let Some(win) = app_handle.get_webview_window("main") {
                clamp_window_to_work_area(&win);
                // 显式设置窗口图标。
                //
                // 只靠 exe 内嵌图标是不够的：Windows 的图标缓存按**路径**记，
                // 同一个 flashdir.exe 重新编译后，资源管理器/任务栏仍然拿旧缓存显示，
                // 只有改文件名或清缓存才刷新。运行时 `set_icon` 走的是 WM_SETICON，
                // 任务栏按钮、标题栏、Alt+Tab 立刻用新图标，不受 exe 资源缓存影响。
                match tauri::image::Image::from_bytes(include_bytes!("../icons/128x128.png")) {
                    Ok(icon) => match win.set_icon(icon) {
                        Ok(()) => flashdir::diag::log_line("[Icon] 窗口图标已设置（128px）"),
                        Err(e) => flashdir::diag::log_line(&format!("[Icon] set_icon 失败: {e}")),
                    },
                    Err(e) => flashdir::diag::log_line(&format!("[Icon] 解码 icons/128x128.png 失败: {e}")),
                }
            }

            // 关闭主窗口的策略：询问 / 最小化到托盘 / 直接退出（偏好由 Rust 侧持有，见 ui_prefs）
            if let Some(main_window) = app_handle.get_webview_window("main") {
                let main_window_for_event = main_window.clone();
                let app_for_close = app_handle.clone();
                main_window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        match ui_prefs::close_action() {
                            // 直接退出：不拦，交回默认流程；显式 exit 以免托盘让进程悬着
                            ui_prefs::CloseAction::Quit => {
                                // 先摘掉托盘图标再退出：否则通知区会留下一个需要划一下才消失的幽灵图标
                                teardown_tray(&app_for_close);
                                app_for_close.exit(0);
                            }
                            // 最小化到托盘
                            ui_prefs::CloseAction::Tray => {
                                api.prevent_close();
                                let _ = main_window_for_event.hide();
                            }
                            // 询问：先拦住关闭，把窗口拉回前台让界面弹选择框
                            ui_prefs::CloseAction::Ask => {
                                api.prevent_close();
                                let _ = main_window_for_event.show();
                                let _ = main_window_for_event.unminimize();
                                let _ = main_window_for_event.set_focus();
                                let _ = main_window_for_event.emit("close-requested", ());
                            }
                        }
                    }
                });
            }

            // MCP 本机端点：与桌面端共享索引/缓存，并继承管理员权限（MFT 直读）
            #[cfg(feature = "mcp")]
            {
                std::thread::spawn(|| {
                    // 并发模型：旧实现是 new_current_thread —— 整个端点只有 1 个 worker，
                    // 而 call_tool 里有全表 SQLite 读、整盘哈希（rayon）、快照 BLOB 读写
                    // 这类同步阻塞；一个重调用就把这个 worker 钉死，其余连接排队、
                    // SSE 心跳也发不出去（Host 侧表现为"调用卡住/超时"）。
                    //
                    // 现在两层防护：
                    // 1) 多线程 runtime，worker 取 2..=4（GUI 自己还要抢 CPU，
                    //    且端点并发量就是 1 个 Host + 偶发重连，不需要按核数铺满）；
                    // 2) call_tool 里已知的长阻塞段再交给 spawn_blocking
                    //    （见 mcp::run_blocking），于是慢工具只占阻塞池，
                    //    worker 继续处理新连接与心跳。
                    //
                    // 不复用 GUI 的 tauri::async_runtime：端点换绑/异常退出不该影响
                    // 桌面端自己的异步任务，独立 runtime 的隔离性是既有行为。
                    let workers = num_cpus::get().clamp(2, 4);
                    let rt = match tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(workers)
                        .thread_name("flashdir-mcp")
                        .enable_all()
                        .build()
                    {
                        Ok(rt) => rt,
                        Err(e) => {
                            eprintln!("[MCP] 运行时不创建失败: {}", e);
                            return;
                        }
                    };
                    rt.block_on(flashdir::mcp::serve_endpoint());
                });
            }

            // 创建系统托盘
            if let Err(e) = setup_tray(&app_handle) {
                eprintln!("[Tray] 创建托盘失败: {}", e);
            }

            tauri::async_runtime::spawn(async move {
                let idx = global_search::instance();

                // 1. 后台加载持久化索引，避免阻塞启动路径
                let _ = app_handle.emit(
                    "global-search-progress",
                    serde_json::json!({ "drive": "", "scanned": 0, "phase": "loading-persisted" }),
                );
                let load_result = tokio::task::spawn_blocking(move || {
                    global_search::instance().load_persisted();
                    global_search::instance().state()
                })
                .await;

                if let Ok(global_search::IndexState::Ready(..)) = load_result {
                    let _ = app_handle.emit(
                        "global-search-progress",
                        serde_json::json!({ "drive": "", "scanned": 0, "phase": "done" }),
                    );
                    return;
                }

                // 2. 没有可用持久化缓存，继续走轻量扫描构建索引
                idx.set_loading();
                let drives = global_search::list_ntfs_drives();
                if drives.is_empty() {
                    idx.set_failed("未检测到可扫描的 NTFS 卷".to_string());
                    let _ = app_handle.emit(
                        "global-search-progress",
                        serde_json::json!({ "drive": "", "scanned": 0, "phase": "done" }),
                    );
                    return;
                }

                let mut ok_drives: Vec<char> = Vec::new();
                let mut failed_drives: Vec<char> = Vec::new();
                // 每批交给 append_mft_files 的条目数：与 commands.rs 的
                // global_search_ensure_index / global_search_refresh 取同一值。
                const MFT_BATCH: usize = 50_000;
                for &drive in &drives {
                    let root = format!("{}:\\", drive);
                    let app_h = app_handle.clone();
                    // 旧实现用非流式 try_mft_scan：整卷 MftScanResult.files
                    // （百万级 MftFileInfo，含 path/name 两个 String）会一次性常驻内存，
                    // 与 commands.rs 的流式路径不一致，启动峰值内存被显著抬高。
                    // 改成 try_mft_scan_streaming + 分批 append_mft_files：
                    // 每批回调返回后即可释放，峰值只与 MFT_BATCH 相关。
                    let result = tokio::task::spawn_blocking(move || {
                        // summary.file_count/dir_count 含未写入索引的卷根目录，
                        // 故 -1 与 commands.rs 的计数口径保持一致
                        flashdir::fs::try_mft_scan_streaming(&root, MFT_BATCH, |batch| {
                            global_search::instance().append_mft_files(drive, &batch);
                        })
                        .map(|summary| {
                            let count = summary.file_count + summary.dir_count - 1;
                            (drive, count)
                        })
                    })
                    .await;

                    match result {
                        Ok(Some((drive, count))) => {
                            ok_drives.push(drive);
                            let total = global_search::instance().entries_len();
                            let _ = app_h.emit(
                                "global-search-progress",
                                serde_json::json!({ "drive": drive.to_string(), "scanned": total, "phase": "ok (lite)", "count": count }),
                            );
                        }
                        _ => {
                            failed_drives.push(drive);
                            let _ = app_h.emit(
                                "global-search-progress",
                                serde_json::json!({ "drive": drive.to_string(), "scanned": global_search::instance().entries_len(), "phase": "skipped" }),
                            );
                        }
                    }
                }

                if ok_drives.is_empty() {
                    idx.set_failed("需要管理员权限才能读取 NTFS MFT".to_string());
                } else {
                    idx.finish_building(&ok_drives, &failed_drives);
                }
                let _ = app_handle.emit(
                    "global-search-progress",
                    serde_json::json!({ "drive": "", "scanned": global_search::instance().entries_len(), "phase": "done" }),
                );
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::scan_directory_paged,
            commands::get_dir_children,
            commands::get_history_summary,
            commands::clear_history,
            commands::get_memory_cache_stats,
            commands::get_diagnostics,
            commands::is_admin,
            commands::get_volumes,
            #[cfg(feature = "mcp")]
            commands::get_mcp_status,
            #[cfg(feature = "mcp")]
            commands::get_mcp_config,
            #[cfg(feature = "mcp")]
            commands::get_mcp_settings,
            #[cfg(feature = "mcp")]
            commands::set_mcp_settings,
            commands::cancel_scan,
            commands::watch_start,
            commands::watch_stop,
            commands::open_path,
            commands::is_directory,
            commands::restart_as_admin,
            commands::analyze_dev_disk,
            commands::find_duplicates,
            commands::save_snapshot_from_cache,
            commands::list_snapshots,
            commands::compare_snapshots,
            commands::compare_with_latest_snapshot_from_cache,
            commands::delete_snapshot,
            commands::dir_history_capture,
            commands::dir_history_list,
            commands::dir_history_diff,
            commands::global_search_status,
            commands::global_search_ensure_index,
            commands::global_search,
            commands::global_search_refresh,
            commands::global_search_sync_now,
            commands::global_search_add_scan_from_cache,
            commands::get_ui_prefs,
            commands::set_close_action,
            commands::set_tray_watch_indicator,
            commands::get_autostart,
            commands::set_autostart,
            commands::tray_set_watch_state,
            commands::global_search_cancel_build,
            commands::quit_app,
            commands::hide_to_tray,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // 兜底：任何退出路径都在这里再摘一次托盘图标（teardown 是幂等的，重复调用无害）
            if let tauri::RunEvent::Exit = event {
                teardown_tray(app);
            }
        });
}
