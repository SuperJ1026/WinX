//! Windows 当前用户开机自启动：HKCU\Software\Microsoft\Windows\CurrentVersion\Run。

#[cfg(target_os = "windows")]
pub fn set_auto_start(enabled: bool) -> Result<(), String> {
    use std::ffi::c_void;
    use windows::core::w;
    use windows::Win32::System::Registry::{
        RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
    };
    const RUN_KEY: windows::core::PCWSTR =
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const VALUE_NAME: windows::core::PCWSTR = w!("WinX");

    if enabled {
        let exe = std::env::current_exe().map_err(|error| format!("获取程序路径失败：{error}"))?;
        let command = format!("\"{}\"", exe.display());
        let wide: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                VALUE_NAME,
                REG_SZ.0,
                Some(wide.as_ptr() as *const c_void),
                (wide.len() * std::mem::size_of::<u16>()) as u32,
            )
        };
        if status.0 != 0 {
            return Err(format!("写入开机自启注册表失败（错误码 {}）", status.0));
        }
        Ok(())
    } else {
        let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME) };
        // 2 = ERROR_FILE_NOT_FOUND：本就没有启动项，视为成功。
        if status.0 != 0 && status.0 != 2 {
            return Err(format!("删除开机自启注册表失败（错误码 {}）", status.0));
        }
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
pub fn set_auto_start(_enabled: bool) -> Result<(), String> {
    Err("开机自启动仅支持 Windows".to_string())
}
