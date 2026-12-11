//! Registry-backed app settings under `HKCU\Software\taskbar-radio-atlas-bsk`: start with
//! Windows and taskbar widget or tray icon (the same scheme as taskbar-system-bsk).

use windows::core::HSTRING;
use windows::Win32::System::Registry::*;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_KEY: &str = r"Software\taskbar-radio-atlas-bsk";
const RUN_VALUE: &str = "TaskbarRadioAtlasBsk";
/// Passed by the autostart entry: start in the taskbar without opening the window.
pub const STARTUP_ARG: &str = "--startup";

/// The taskbar's own theme (it can differ from the apps' theme).
pub fn light_taskbar() -> bool {
    read_dword(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "SystemUsesLightTheme") == Some(1)
}

pub fn autostart_enabled() -> bool {
    let (key, value) = (HSTRING::from(RUN_KEY), HSTRING::from(RUN_VALUE));
    let mut size = 0u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &key, &value, RRF_RT_REG_SZ, None, None, Some(&mut size)).is_ok() }
}

pub fn set_autostart(on: bool) {
    let (key, value) = (HSTRING::from(RUN_KEY), HSTRING::from(RUN_VALUE));
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let data: Vec<u16> =
                format!("\"{}\" {STARTUP_ARG}", exe.display()).encode_utf16().chain(std::iter::once(0)).collect();
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &key,
                &value,
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                (data.len() * 2) as u32,
            );
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &key, &value);
        }
    }
    write_dword(APP_KEY, "AutostartOptOut", u32::from(!on));
}

/// Release builds register themselves to start with Windows (refreshing the path if the exe
/// moved), unless the user turned it off from the menu.
pub fn ensure_autostart() {
    if cfg!(debug_assertions) || read_dword(APP_KEY, "AutostartOptOut") == Some(1) {
        return;
    }
    set_autostart(true);
}

/// Taskbar widget (true) or tray icon (false).
pub fn widget_mode() -> bool {
    read_dword(APP_KEY, "TaskbarWidget") != Some(0)
}

pub fn set_widget_mode(on: bool) {
    write_dword(APP_KEY, "TaskbarWidget", u32::from(on));
}

/// E.g. "Windows 11 24H2 build 26100", for diagnostics.
pub fn windows_version() -> String {
    let key = r"Software\Microsoft\Windows NT\CurrentVersion";
    let build = read_string(HKEY_LOCAL_MACHINE, key, "CurrentBuild").unwrap_or_default();
    let display = read_string(HKEY_LOCAL_MACHINE, key, "DisplayVersion").unwrap_or_default();
    let name = if build.parse::<u32>().is_ok_and(|b| b >= 22000) { "Windows 11" } else { "Windows" };
    format!("{name} {display} build {build}")
}

fn read_string(root: HKEY, key: &str, name: &str) -> Option<String> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut buffer = [0u16; 256];
    let mut size = (buffer.len() * 2) as u32;
    unsafe {
        RegGetValueW(root, &key, &name, RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr().cast()), Some(&mut size))
            .ok()
            .ok()?;
    }
    let len = (size as usize / 2).saturating_sub(1).min(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..len]))
}

fn read_dword(key: &str, name: &str) -> Option<u32> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut data = 0u32;
    let mut size = 4u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    Some(data)
}

fn write_dword(key: &str, name: &str, value: u32) {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    unsafe {
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, REG_DWORD.0, Some((&value as *const u32).cast()), 4);
    }
}
