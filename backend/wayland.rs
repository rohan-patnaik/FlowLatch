//! Wayland injection via a temporary clipboard offer and uinput.
//! Read selections via accessibility only. Never send Ctrl+C on an
//! unknown target, where it can interrupt a job or copy unrelated text.

use super::uinput::UInput;
use super::{ActiveApp, Backend, Result, RunningApp, Selection};
use crate::keymap;

/// Wayland injection + clipboard + selection. Active-app identity is **not**
/// handled here: `detect()` selects an `ActiveAppProvider` (KWin / GNOME ext /
/// AT-SPI) independently and composes it on top, so this backend stays a pure,
/// compositor-agnostic injector. The active-app methods below therefore return
/// empty / no-op (the composing layer supplies identity from the provider).
pub struct WaylandBackend {
    uinput: UInput,
}

impl WaylandBackend {
    pub fn connect() -> Result<WaylandBackend> {
        Ok(WaylandBackend {
            uinput: UInput::create()?,
        })
    }
}

impl Backend for WaylandBackend {
    fn paste_text(&mut self, text: &str, html: Option<&str>) -> Result<()> {
        let ctrl = keymap::flag_to_evdev("Control").unwrap();
        let v = keymap::vk_to_evdev(b'V' as u32).ok_or("no evdev for V")?;
        super::wl_clipboard::paste(text, html, || self.uinput.chord(v, &[ctrl]))
    }

    fn simulate_key_press(&mut self, keycode_vk: u32, flags: &[String]) -> Result<()> {
        let key = keymap::vk_to_evdev(keycode_vk)
            .ok_or_else(|| format!("unmapped VK {keycode_vk} (no evdev code)"))?;
        let mods: Vec<u16> = flags
            .iter()
            .filter_map(|f| keymap::flag_to_evdev(f))
            .collect();
        // Modifiers the user is physically holding are deliberately left alone;
        // a virtual device cannot release them. See `UInput::chord`.
        self.uinput.chord(key, &mods)
    }

    fn get_active_app(&mut self) -> Result<ActiveApp> {
        // No native active-app source on Wayland; the composing `ActiveAppProvider`
        // (KWin / GNOME ext / AT-SPI, chosen in `detect()`) supplies identity.
        Ok(ActiveApp::default())
    }

    fn get_running_apps(&mut self) -> Result<Vec<RunningApp>> {
        // See `get_active_app`: supplied by the composing provider.
        Ok(Vec::new())
    }

    fn get_selected_text(&mut self) -> Result<Selection> {
        Ok(super::atspi_sel::get_selection()
            .ok()
            .flatten()
            .unwrap_or_default())
    }

    fn accessibility_status(&mut self) -> bool {
        // We hold a live uinput device => injection works. (Reading selection via
        // AT-SPI is a separate capability tracked under get_selected_text.)
        true
    }

    fn set_focus_detection(&mut self, _active: bool) {
        // Focus events come from the composing `ActiveAppProvider`, not here.
    }

    fn name(&self) -> &'static str {
        "wayland"
    }
}

/// Heuristic: is this a KDE Plasma session (so the KWin scripting bridge is
/// worth trying)? Checks the standard desktop-environment env vars. Used by
/// `mod.rs::pick_active_app_provider`.
pub(crate) fn is_kde() -> bool {
    let probe = |k: &str| std::env::var(k).unwrap_or_default().to_ascii_uppercase();
    probe("XDG_CURRENT_DESKTOP").contains("KDE")
        || probe("XDG_SESSION_DESKTOP").contains("KDE")
        || std::env::var_os("KDE_FULL_SESSION").is_some()
}
