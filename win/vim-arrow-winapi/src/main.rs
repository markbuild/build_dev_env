// vim-arrows: 双击运行即启用，无需任何配置。
// Alt+H -> Left, Alt+J -> Down, Alt+K -> Up, Alt+L -> Right
//
// 原理：安装一个全局低级键盘钩子 (WH_KEYBOARD_LL)。
// 当检测到 Alt 被按住、同时按下 H/J/K/L 时：
//   1. 拦截（吞掉）原始的 H/J/K/L 按键，不让它传递给其他程序；
//   2. 合成发送一次 "松开Alt -> 按下方向键 -> 松开方向键 -> 按回Alt" 的序列，
//      这样目标程序收到的是"干净"的方向键，而不是 Alt+方向键组合。
//
// 不隐藏也无需任何窗口/托盘图标；直接运行 exe 即常驻后台生效。
// 如需退出，在任务管理器中结束 vim-arrows.exe 进程即可。

#![windows_subsystem = "windows"] // 不弹出黑色控制台窗口

use std::mem::size_of;
use std::ptr::null_mut;

use winapi::shared::minwindef::{LPARAM, LRESULT, WPARAM};
use winapi::shared::windef::HHOOK;
use winapi::shared::winerror::ERROR_ALREADY_EXISTS;
use winapi::um::errhandlingapi::GetLastError;
use winapi::um::handleapi::CloseHandle;
use winapi::um::libloaderapi::GetModuleHandleW;
use winapi::um::synchapi::CreateMutexW;
use winapi::um::winnt::WCHAR;
use winapi::um::winuser::{
    CallNextHookEx, DispatchMessageW, GetMessageW, SendInput, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, INPUT, INPUT_KEYBOARD, KBDLLHOOKSTRUCT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, LLKHF_ALTDOWN, MSG, VK_DOWN, VK_LEFT, VK_MENU,
    VK_RIGHT, VK_UP, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};

// 全局唯一标识，用于命名互斥体，避免重复启动
const MUTEX_NAME: &str = "Local\\VimArrows_SingleInstance_Mutex_9F2C1E7A";

/// 将 &str 转成以 \0 结尾的 UTF-16 宽字符串（Win32 API 需要）
fn to_wide(s: &str) -> Vec<WCHAR> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// H / J / K / L 的虚拟键码
const VK_H: i32 = 0x48;
const VK_J: i32 = 0x4A;
const VK_K: i32 = 0x4B;
const VK_L: i32 = 0x4C;

static mut HOOK_HANDLE: HHOOK = null_mut();

/// 构造一个键盘 INPUT 结构
fn make_key_input(vk: u16, key_up: bool, extended: bool) -> INPUT {
    let mut flags = 0u32;
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }

    let mut input: INPUT = unsafe { std::mem::zeroed() };
    input.type_ = INPUT_KEYBOARD;
    unsafe {
        let ki = input.u.ki_mut();
        ki.wVk = vk;
        ki.wScan = 0;
        ki.dwFlags = flags;
        ki.time = 0;
        ki.dwExtraInfo = 0;
    }
    input
}

/// 发送: 松开ALT -> 按下目标键 -> 松开目标键 -> 按回ALT
/// 这样应用程序收到的是干净的方向键，而不是 Alt+方向键。
fn send_remapped_arrow(arrow_vk: i32) {
    let inputs = [
        make_key_input(VK_MENU as u16, true, false), // Alt up
        make_key_input(arrow_vk as u16, false, true), // Arrow down
        make_key_input(arrow_vk as u16, true, true),  // Arrow up
        make_key_input(VK_MENU as u16, false, false), // Alt down (恢复，保持物理按住状态一致)
    ];
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr() as *mut INPUT,
            size_of::<INPUT>() as i32,
        );
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam as u32;
        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
            let alt_down = (kb.flags & LLKHF_ALTDOWN) != 0;

            if alt_down {
                let vk = kb.vkCode as i32;
                let arrow = match vk {
                    VK_H => Some(VK_LEFT),
                    VK_J => Some(VK_DOWN),
                    VK_K => Some(VK_UP),
                    VK_L => Some(VK_RIGHT),
                    _ => None,
                };

                if let Some(arrow_vk) = arrow {
                    send_remapped_arrow(arrow_vk);
                    // 返回非0，吞掉原始按键（不再传递给其他程序）
                    return 1;
                }
            }
        }
    }

    CallNextHookEx(HOOK_HANDLE, code, wparam, lparam)
}

fn main() {
    unsafe {
        // ---- 单实例检测 ----
        // 创建一个具名互斥体；如果它已经存在，说明程序已经在运行，直接退出。
        let mutex_name_wide = to_wide(MUTEX_NAME);
        let mutex_handle = CreateMutexW(null_mut(), 0, mutex_name_wide.as_ptr());

        if mutex_handle.is_null() {
            // 创建失败（极少见），无法判断是否已有实例，直接退出更安全
            return;
        }

        if GetLastError() == ERROR_ALREADY_EXISTS {
            // 已有实例在运行，关闭句柄并退出，不再安装钩子
            CloseHandle(mutex_handle);
            return;
        }
        // 注意：故意不 CloseHandle(mutex_handle)。
        // 进程存活期间持有该互斥体句柄，进程退出时系统会自动释放，
        // 从而让下一次启动能正确检测到"未运行"状态。

        // ---- 安装全局键盘钩子 ----
        let h_instance = GetModuleHandleW(null_mut());
        HOOK_HANDLE = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), h_instance, 0);

        if HOOK_HANDLE.is_null() {
            // 安装钩子失败，直接退出
            return;
        }

        // 必须有消息循环，WH_KEYBOARD_LL 钩子才能持续工作
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        UnhookWindowsHookEx(HOOK_HANDLE);
    }
}
