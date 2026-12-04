use crate::prelude::*;

use std::env;
use sysinfo::System;

static SYSTEM_INFO: State<String> = State::new(|| {
    let os_name = System::name().unwrap_or_else(|| "Unknown OS".into());
    let kernel = System::kernel_version().unwrap_or_default();
    let arch = std::env::consts::ARCH;

    let mut base = if kernel.is_empty() {
        format!("{os_name} {arch}")
    } else {
        format!("{os_name} {arch} (kernel {kernel})")
    };

    if let Some(de) = detect_desktop_environment() {
        base.push_str(&format!(" [{de}]"));
    }

    base
});

/// Returns human-readable system info (OS kind, version, and Linux desktop environment).
pub fn system_info() -> String {
    SYSTEM_INFO.get_cloned()
}

#[cfg(target_os = "linux")]
fn detect_desktop_environment() -> Option<String> {
    let raw = env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            env::var("DESKTOP_SESSION")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })?;

    // XDG_CURRENT_DESKTOP can contain a list separated by a colon, for example, “ubuntu:GNOME”.
    let primary = raw
        .split(':')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;

    let normalized = match primary.to_ascii_lowercase().as_str() {
        "gnome" | "ubuntu" | "pop" | "zorin" => "GNOME",
        "kde" | "plasma" => "KDE Plasma",
        "xfce" => "XFCE",
        "cinnamon" | "x-cinnamon" => "Cinnamon",
        "mate" => "MATE",
        "budgie" | "budgie-desktop" => "Budgie",
        "lxqt" => "LXQt",
        "lxde" => "LXDE",
        "pantheon" => "Pantheon",
        "deepin" => "Deepin",
        "sway" => "Sway",
        "hyprland" => "Hyprland",
        "i3" => "i3",
        "bspwm" => "BSPWM",
        "dwm" => "dwm",
        "river" => "River",
        "wayfire" => "Wayfire",
        _ => primary,
    };

    let session_type = env::var("XDG_SESSION_TYPE")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "unspecified")
        .or_else(|| {
            if env::var_os("WAYLAND_DISPLAY").is_some() {
                Some("wayland".into())
            } else if env::var_os("DISPLAY").is_some() {
                Some("x11".into())
            } else {
                None
            }
        });

    match session_type.as_deref() {
        Some("wayland") => Some(format!("{normalized} (Wayland)")),
        Some("x11") => Some(format!("{normalized} (X11)")),
        Some(other) => Some(format!("{normalized} ({other})")),
        None => Some(normalized.to_string()),
    }
}

#[cfg(not(target_os = "linux"))]
fn detect_desktop_environment() -> Option<String> {
    None
}
