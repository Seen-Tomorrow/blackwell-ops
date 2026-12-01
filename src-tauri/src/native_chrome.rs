//! Native Windows caption tinting for themes that opt into a custom accent.
//!
//! The normal light/dark chrome comes from `Window::set_theme`; this only overrides
//! Windows 11's caption background and caption text/button color, then resets both
//! to system defaults for themes without a custom caption.

use tauri::Manager;

#[tauri::command]
pub fn set_native_window_caption(
    app: tauri::AppHandle,
    caption_color: Option<String>,
    text_color: Option<String>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Graphics::Dwm::{
            DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_TEXT_COLOR,
        };

        let window = app
            .get_webview_window("main")
            .ok_or_else(|| "native caption: main window missing".to_string())?;
        let hwnd = window
            .hwnd()
            .map_err(|e| format!("native caption: hwnd: {e}"))?;
        let hwnd = hwnd.0 as windows_sys::Win32::Foundation::HWND;

        let (caption, text) = match (caption_color.as_deref(), text_color.as_deref()) {
            (Some(caption), Some(text)) => (parse_hex_color(caption)?, parse_hex_color(text)?),
            _ => (DWMWA_COLOR_DEFAULT, DWMWA_COLOR_DEFAULT),
        };

        set_color(hwnd, DWMWA_CAPTION_COLOR as u32, caption)?;
        set_color(hwnd, DWMWA_TEXT_COLOR as u32, text)?;
        Ok(())
    }

    #[cfg(not(windows))]
    {
        let _ = (app, caption_color, text_color);
        Ok(())
    }
}

#[cfg(windows)]
fn parse_hex_color(value: &str) -> Result<u32, String> {
    let hex = value
        .strip_prefix('#')
        .ok_or_else(|| format!("native caption: expected #RRGGBB, got {value}"))?;
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("native caption: expected #RRGGBB, got {value}"));
    }
    let rgb = u32::from_str_radix(hex, 16)
        .map_err(|e| format!("native caption: invalid color {value}: {e}"))?;
    let red = (rgb >> 16) & 0xff;
    let green = (rgb >> 8) & 0xff;
    let blue = rgb & 0xff;
    // COLORREF is 0x00BBGGRR.
    Ok(red | (green << 8) | (blue << 16))
}

#[cfg(windows)]
fn set_color(
    hwnd: windows_sys::Win32::Foundation::HWND,
    attribute: u32,
    color: u32,
) -> Result<(), String> {
    let value = color as i32;
    let hresult = unsafe {
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            attribute,
            &value as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        )
    };
    if hresult < 0 {
        Err(format!(
            "native caption: DwmSetWindowAttribute({attribute}) failed: 0x{:08X}",
            hresult as u32
        ))
    } else {
        Ok(())
    }
}
