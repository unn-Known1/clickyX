use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::ColorType;
use serde::Serialize;
use xcap::{Monitor, Window};

#[derive(Debug, Clone, Serialize)]
pub struct ScreenImage {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    #[serde(rename = "data")]
    pub data_base64: String,
}

fn encode_rgba_as_jpeg_base64(img: &image::RgbaImage, quality: u8) -> Result<String, String> {
    let mut buf = Vec::new();
    // image 0.25's JPEG encoder rejects Rgba8, so drop the alpha channel first.
    let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
    JpegEncoder::new_with_quality(&mut buf, quality)
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            ColorType::Rgb8.into(),
        )
        .map_err(|e| format!("jpeg encoding failed: {e}"))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(&buf))
}

/// Provide user-facing guidance when screen capture fails on Linux.
#[cfg(target_os = "linux")]
fn with_capture_guide<T>(result: Result<T, String>) -> Result<T, String> {
    result.map_err(|e| {
        if e.contains("portal") || e.contains("PipeWire") || e.contains("pipewire") {
            format!(
                "{}\n\nHint: Ensure PipeWire and xdg-desktop-portal are running:\n  systemctl --user start pipewire xdg-desktop-portal\n\nOr on non-systemd systems, start pipewire manually.",
                e
            )
        } else if e.contains("permission") || e.contains("denied") {
            format!(
                "{}\n\nHint: Grant screen capture permission in your desktop environment's privacy settings.",
                e
            )
        } else {
            e
        }
    })
}

/// R-MIN-4: per-OS capture-failure hints (the Linux PipeWire/portal hints
/// above have Windows/macOS equivalents here instead of raw errors).
#[cfg(target_os = "macos")]
fn capture_hint(permission: bool) -> Option<&'static str> {
    if permission {
        Some("Hint (macOS): grant Screen Recording permission in System Settings → Privacy & Security → Screen Recording, then relaunch the app (TCC requires a restart to take effect).")
    } else {
        Some("Hint (macOS): if this persists, re-grant Screen Recording in System Settings → Privacy & Security and relaunch.")
    }
}

#[cfg(target_os = "windows")]
fn capture_hint(permission: bool) -> Option<&'static str> {
    if permission {
        Some("Hint (Windows): grant screen-capture permission in Settings → Privacy & security, and run the app as the same user as the desktop session.")
    } else {
        Some("Hint (Windows): if this persists, check Settings → Privacy & security → screen capture for this app.")
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn capture_hint(_permission: bool) -> Option<&'static str> {
    None
}

#[cfg(not(target_os = "linux"))]
fn with_capture_guide<T>(result: Result<T, String>) -> Result<T, String> {
    result.map_err(|e| {
        let lower = e.to_ascii_lowercase();
        let permission = lower.contains("permission")
            || lower.contains("denied")
            || lower.contains("access is denied");
        match capture_hint(permission) {
            Some(hint) => format!("{e}\n\n{hint}"),
            None => e,
        }
    })
}

/// KWin has no wlr-screencopy, so xcap's Wayland capture fails on KDE Plasma. On Wayland we shell out
/// to spectacle (silent, no portal prompt); shortcut: needs spectacle installed, ~2-3 s per capture.
#[cfg(target_os = "linux")]
fn spectacle_capture(flag: &str) -> Result<ScreenImage, String> {
    let on_wayland = std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v == "wayland")
        || std::env::var("WAYLAND_DISPLAY").is_ok();
    if !on_wayland {
        return Err("not wayland".into());
    }
    let path = std::env::temp_dir().join(format!("clickyx-{}.jpg", uuid::Uuid::new_v4()));
    let out = std::process::Command::new("spectacle")
        .args(["-b", "-n", flag, "-o"])
        .arg(&path)
        .output()
        .map_err(|e| format!("spectacle failed to start: {e}"))?;
    let bytes = std::fs::read(&path);
    let _ = std::fs::remove_file(&path);
    let bytes = bytes.map_err(|_| {
        format!("spectacle produced no image: {}", String::from_utf8_lossy(&out.stderr))
    })?;
    let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
        .map_err(|e| format!("spectacle image decode: {e}"))?
        .to_rgba8();
    Ok(ScreenImage {
        id: 0,
        width: img.width(),
        height: img.height(),
        data_base64: encode_rgba_as_jpeg_base64(&img, 85)?,
    })
}

fn capture_monitor(monitor: &Monitor) -> Result<ScreenImage, String> {
    let id = monitor.id().map_err(|e| format!("monitor id: {e}"))?;
    let width = monitor.width().map_err(|e| format!("monitor width: {e}"))?;
    let height = monitor
        .height()
        .map_err(|e| format!("monitor height: {e}"))?;
    let img = monitor
        .capture_image()
        .map_err(|e| format!("monitor capture: {e}"))?;
    let data_base64 = encode_rgba_as_jpeg_base64(&img, 85)?;
    Ok(ScreenImage {
        id,
        width,
        height,
        data_base64,
    })
}

pub fn capture_all_screens() -> Result<Vec<ScreenImage>, String> {
    #[cfg(target_os = "linux")]
    match spectacle_capture("-f") {
        Ok(img) => return Ok(vec![img]),
        Err(e) => log::debug!("spectacle capture unavailable, using xcap: {e}"),
    }
    let monitors = Monitor::all().map_err(|e| format!("enumerate monitors: {e}"))?;
    monitors
        .iter()
        .map(capture_monitor)
        .collect::<Result<Vec<_>, _>>()
        .map_or_else(|e| with_capture_guide(Err(e)), Ok)
}

pub fn capture_cursor_screen() -> Result<ScreenImage, String> {
    #[cfg(target_os = "linux")]
    match spectacle_capture("-m") {
        Ok(img) => return Ok(img),
        Err(e) => log::debug!("spectacle capture unavailable, using xcap: {e}"),
    }
    if let Ok(windows) = Window::all() {
        for w in &windows {
            if w.is_focused().unwrap_or(false) {
                if let Ok(monitor) = w.current_monitor() {
                    return capture_monitor(&monitor);
                }
            }
        }
    }
    log::info!("capture_cursor_screen: no focused window found, using primary monitor");
    let monitors = Monitor::all().map_err(|e| format!("enumerate monitors: {e}"))?;
    for m in &monitors {
        if m.is_primary().unwrap_or(false) {
            return capture_monitor(m);
        }
    }
    monitors
        .first()
        .ok_or_else(|| "no monitors found".into())
        .and_then(capture_monitor)
        .map_or_else(|e| with_capture_guide(Err(e)), Ok)
}

pub fn capture_focused_window() -> Result<Option<ScreenImage>, String> {
    #[cfg(target_os = "linux")]
    match spectacle_capture("-a") {
        Ok(img) => return Ok(Some(img)),
        Err(e) => log::debug!("spectacle capture unavailable, using xcap: {e}"),
    }
    let windows = Window::all().map_err(|e| format!("enumerate windows: {e}"))?;
    for w in &windows {
        if w.is_focused().unwrap_or(false) {
            // #8: feed the App Usage Log with the focused app title.
            if let Ok(title) = w.title() {
                if !title.trim().is_empty() {
                    crate::commands::record_app_usage(&title);
                }
            }
            let img = match w.capture_image() {
                Ok(img) => img,
                Err(e) => return with_capture_guide(Err(format!("window capture: {e}"))),
            };
            let id = w.id().map_err(|e| format!("window id: {e}"))?;
            let width = img.width();
            let height = img.height();
            let data_base64 = encode_rgba_as_jpeg_base64(&img, 85)?;
            return Ok(Some(ScreenImage {
                id,
                width,
                height,
                data_base64,
            }));
        }
    }
    log::warn!("capture_focused_window: no focused window found, falling back to primary monitor");
    let monitors = Monitor::all().map_err(|e| format!("enumerate monitors: {e}"))?;
    for m in &monitors {
        if m.is_primary().unwrap_or(false) {
            return capture_monitor(m).map(Some);
        }
    }
    monitors
        .first()
        .ok_or_else(|| "no monitors found".into())
        .and_then(|m| capture_monitor(m).map(Some))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    /// Needs a running Wayland session with spectacle, so it is ignored by default:
    /// `cargo test spectacle_captures -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn spectacle_captures_screen() {
        for flag in ["-f", "-m", "-a"] {
            let img = super::spectacle_capture(flag).expect("spectacle capture");
            println!("{flag}: {}x{}, {} base64 chars", img.width, img.height, img.data_base64.len());
            assert!(img.width > 100 && img.height > 100 && img.data_base64.len() > 1000);
        }
    }
}
