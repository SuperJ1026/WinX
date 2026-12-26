//! 单实例保护：使用当前用户会话命名互斥体防止重复启动 WinX。

use std::sync::OnceLock;

static ACQUIRED: OnceLock<bool> = OnceLock::new();

/// 尝试获取单实例互斥体；首次成功（或当前进程已获取）返回 `true`，已有实例运行时返回 `false`。
pub fn acquire_single_instance() -> bool {
    *ACQUIRED.get_or_init(|| {
        #[cfg(target_os = "windows")]
        {
            use windows::core::w;
            use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
            use windows::Win32::System::Threading::CreateMutexW;

            unsafe {
                match CreateMutexW(None, false, w!("Local\\WinX_SingleInstance_v1")) {
                    Ok(handle) => {
                        // 成功创建会返回新句柄；若互斥体已存在，GetLastError 为 ERROR_ALREADY_EXISTS。
                        // 句柄故意保留到进程退出（由系统回收），避免释放后其它实例抢占。
                        let already_exists = GetLastError().0 == ERROR_ALREADY_EXISTS.0;
                        if already_exists {
                            false
                        } else {
                            let _ = handle;
                            true
                        }
                    }
                    // 无法创建互斥体时不阻塞启动（例如受限会话），按单实例成功处理。
                    Err(_) => true,
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            true
        }
    })
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn second_acquire_with_same_name_reports_existing_instance() {
        use windows::core::w;
        use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;

        // 直接测试命名互斥体语义（不复用生产静态，避免影响其它测试）。
        let name = w!("Local\\WinX_SingleInstance_Test_v1");
        unsafe {
            let first = CreateMutexW(None, false, name).expect("首次创建互斥体应成功");
            let first_error = GetLastError();
            assert_ne!(first_error.0, ERROR_ALREADY_EXISTS.0);

            let second = CreateMutexW(None, false, name).expect("再次打开应返回已有句柄");
            let second_error = GetLastError();
            assert_eq!(second_error.0, ERROR_ALREADY_EXISTS.0);

            let _ = CloseHandle(first);
            let _ = CloseHandle(second);
        }
        // 生产入口缓存首次获取结果，重复调用保持一致；运行中的外部 WinX 实例会让首次获取为 false。
        let acquired = acquire_single_instance();
        assert_eq!(acquire_single_instance(), acquired);
    }
}
