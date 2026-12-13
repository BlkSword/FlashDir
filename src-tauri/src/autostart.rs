//! 开机自启：直接写 HKCU 的 Run 键，不引入额外插件。
//!
//! 为什么不用 tauri-plugin-autostart：它会把路径拼成不符合预期的命令行（引号处理随版本变化），
//! 而且多一个编译单元与一个 ACL 权限项。这里只需要一条 REG_SZ：
//!   HKCU\Software\Microsoft\Windows\CurrentVersion\Run  FlashDir = "<exe 全路径>" --autostart
//!
//! 三个不变量：
//! 1. 路径**必须加引号**：Program Files 之类的路径带空格，不加引号会被 Windows 拆成 argv；
//! 2. 只读/写值，不动整个键 —— 删除时也只删自己那一条；
//! 3. 任何 API 失败都返回 Err，由命令层转成界面提示，不静默吞掉。

use std::path::PathBuf;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "FlashDir";

/// 当前可执行文件的路径（不 canonicalize：它会把路径变成 \\?\ 前缀形式，
/// 部分启动器不认；current_exe 本身已经是绝对且规范化的）
pub fn exe_path() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// 自启命令行：exe 全路径（带引号）+ --autostart（让程序知道这次是开机拉起的）
pub fn command_line(exe: &std::path::Path) -> String {
    format!("\"{}\" --autostart", exe.display())
}

/// 从 Run 值里取出 exe 路径（兼容有无引号两种写法）
fn parse_exe_from_command(cmd: &str) -> String {
    let s = cmd.trim();
    if let Some(rest) = s.strip_prefix('"') {
        match rest.find('"') {
            Some(i) => rest[..i].to_string(),
            None => rest.to_string(),
        }
    } else {
        s.split_whitespace().next().unwrap_or("").to_string()
    }
}

#[cfg(target_os = "windows")]
mod win {
    use super::{RUN_KEY, VALUE_NAME};
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open(access: u32) -> Result<HKEY, String> {
        let mut key: HKEY = 0;
        let sub = wide(RUN_KEY);
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, access, &mut key) };
        if rc != 0 {
            return Err(format!("打开注册表 Run 键失败（错误码 {rc}）"));
        }
        Ok(key)
    }

    /// 读取当前登记的命令行；不存在返回 Ok(None)
    pub fn read_value() -> Result<Option<String>, String> {
        let key = open(KEY_READ)?;
        let name = wide(VALUE_NAME);
        let mut kind: u32 = 0;
        let mut bytes: u32 = 0;
        let rc =
            unsafe { RegQueryValueExW(key, name.as_ptr(), null_mut(), &mut kind, null_mut(), &mut bytes) };
        if rc == ERROR_FILE_NOT_FOUND {
            unsafe { RegCloseKey(key) };
            return Ok(None);
        }
        if rc != 0 || bytes == 0 {
            unsafe { RegCloseKey(key) };
            return Err(format!("读取自启项失败（错误码 {rc}）"));
        }
        let mut buf = vec![0u8; bytes as usize];
        let mut kind2: u32 = 0;
        let mut bytes2 = bytes;
        let rc = unsafe {
            RegQueryValueExW(key, name.as_ptr(), null_mut(), &mut kind2, buf.as_mut_ptr(), &mut bytes2)
        };
        unsafe { RegCloseKey(key) };
        if rc != 0 {
            return Err(format!("读取自启项失败（错误码 {rc}）"));
        }
        if kind2 != REG_SZ {
            return Ok(None);
        }
        let u16s: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        Ok(Some(String::from_utf16_lossy(&u16s)))
    }

    pub fn write_value(command: &str) -> Result<(), String> {
        let key = open(KEY_READ | KEY_SET_VALUE)?;
        let name = wide(VALUE_NAME);
        let data = wide(command);
        let bytes = (data.len() * 2) as u32;
        let rc = unsafe {
            RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, data.as_ptr() as *const u8, bytes)
        };
        unsafe { RegCloseKey(key) };
        if rc != 0 {
            return Err(format!("写入自启项失败（错误码 {rc}）"));
        }
        Ok(())
    }

    pub fn delete_value() -> Result<(), String> {
        let key = open(KEY_READ | KEY_SET_VALUE)?;
        let name = wide(VALUE_NAME);
        let rc = unsafe { RegDeleteValueW(key, name.as_ptr()) };
        unsafe { RegCloseKey(key) };
        if rc != 0 && rc != ERROR_FILE_NOT_FOUND {
            return Err(format!("删除自启项失败（错误码 {rc}）"));
        }
        Ok(())
    }
}

/// 是否已启用（且指向当前这个 exe —— 换了安装位置后旧值应视为"未正确启用"）
pub fn is_enabled() -> Result<bool, String> {
    let current = match exe_path() {
        Some(p) => p,
        None => return Ok(false),
    };
    #[cfg(target_os = "windows")]
    {
        match win::read_value()? {
            Some(cmd) => {
                let registered = parse_exe_from_command(&cmd);
                if registered.is_empty() {
                    return Ok(false);
                }
                let same = std::path::Path::new(&registered)
                    .canonicalize()
                    .map(|p| p == current.canonicalize().unwrap_or_else(|_| current.clone()))
                    .unwrap_or_else(|_| registered.eq_ignore_ascii_case(&current.to_string_lossy()));
                Ok(same)
            }
            None => Ok(false),
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = current;
        Ok(false)
    }
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        if enabled {
            let exe = exe_path().ok_or_else(|| "无法获取当前程序路径".to_string())?;
            win::write_value(&command_line(&exe))
        } else {
            win::delete_value()
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = enabled;
        Err("仅 Windows 支持开机自启".to_string())
    }
}