//! Paste-transport session detection (RULE-DICT-06).
//!
//! On GNOME/Wayland (Mutter) the clipboard+Ctrl+V path is a false
//! success: Mutter offers no ext/wlr data-control, arboard falls back
//! to the X11 selection, and Wayland-native apps never see the
//! transcript. Those sessions type the transcript directly through a
//! uinput virtual keyboard instead (AT-SPI fake keys were falsified
//! live on GNOME: they reach only X11/XWayland clients). Everywhere
//! else the clipboard path is reachable and kept.
//!
//! The decision is pure over an injected probe snapshot so it is
//! unit-testable without mutating process env. Signal evidence, in
//! traced priority:
//! - Wayland session: `WAYLAND_DISPLAY` set (the compositor socket this
//!   process can actually talk to), or `XDG_SESSION_TYPE=wayland` when
//!   the display var is absent (processes spawned from the session
//!   without the socket var still inherit the session type).
//! - GNOME identity: `XDG_CURRENT_DESKTOP` containing `gnome` or
//!   `ubuntu` (Ubuntu runs GNOME Shell). This is the same token set the
//!   input adapter already treats as keystroke-swallowing
//!   (`is_blocking_compositor`), and it is the traced proxy for the
//!   clipboard-backend reality: on Mutter, arboard's Wayland backend is
//!   unavailable, so its selection never reaches Wayland-native apps.
//! - `DISPLAY` present with no Wayland evidence is an X11 session: apps
//!   are X11/XWayland clients and the X11 selection is the real one.
//! - No display evidence at all: keep today's clipboard behavior.

use std::sync::OnceLock;

/// How a Paste-mode transcript reaches the focused window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteTransport {
    /// Write clipboard, synthetic Ctrl+V, restore (existing path).
    ClipboardKeystroke,
    /// Type the text through a uinput virtual keyboard; clipboard untouched.
    UinputTyping,
}

/// Env-derived session snapshot the decision is pure over.
#[derive(Debug, Clone, Default)]
pub struct SessionProbe {
    pub wayland_display: bool,
    pub session_type_wayland: bool,
    pub current_desktop: String,
    pub display_present: bool,
}

/// Decides the paste transport for one probed session snapshot.
pub fn decide_paste_transport(probe: &SessionProbe) -> PasteTransport {
    let wayland = probe.wayland_display || probe.session_type_wayland;
    let desktop = probe.current_desktop.to_lowercase();
    let gnome = desktop.contains("gnome") || desktop.contains("ubuntu");
    if wayland && gnome {
        PasteTransport::UinputTyping
    } else {
        PasteTransport::ClipboardKeystroke
    }
}

/// Builds the live probe from the process environment (Linux) or an
/// all-false snapshot elsewhere.
pub fn probe_current_session() -> SessionProbe {
    #[cfg(target_os = "linux")]
    {
        SessionProbe {
            wayland_display: var_present("WAYLAND_DISPLAY"),
            session_type_wayland: std::env::var("XDG_SESSION_TYPE")
                .map(|v| v.eq_ignore_ascii_case("wayland"))
                .unwrap_or(false),
            current_desktop: std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
            display_present: var_present("DISPLAY"),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        SessionProbe::default()
    }
}

#[cfg(target_os = "linux")]
fn var_present(name: &str) -> bool {
    std::env::var(name).map(|v| !v.is_empty()).unwrap_or(false)
}

static CACHED_TRANSPORT: OnceLock<PasteTransport> = OnceLock::new();

/// Process-cached transport decision (session identity cannot change
/// mid-run; probing once also keeps the per-paste log honest).
pub fn paste_transport() -> PasteTransport {
    *CACHED_TRANSPORT.get_or_init(|| decide_paste_transport(&probe_current_session()))
}

#[cfg(test)]
mod tests {
    use super::{decide_paste_transport, PasteTransport, SessionProbe};

    fn probe(
        wayland_display: bool,
        session_type_wayland: bool,
        current_desktop: &str,
        display_present: bool,
    ) -> SessionProbe {
        SessionProbe {
            wayland_display,
            session_type_wayland,
            current_desktop: current_desktop.to_string(),
            display_present,
        }
    }

    #[test]
    fn x11_session_uses_clipboard_keystroke() {
        assert_eq!(
            decide_paste_transport(&probe(false, false, "GNOME", true)),
            PasteTransport::ClipboardKeystroke
        );
    }

    #[test]
    fn wayland_gnome_uses_uinput_typing() {
        assert_eq!(
            decide_paste_transport(&probe(true, true, "ubuntu:GNOME", true)),
            PasteTransport::UinputTyping
        );
    }

    #[test]
    fn wayland_via_session_type_and_gnome_uses_uinput_typing() {
        assert_eq!(
            decide_paste_transport(&probe(false, true, "GNOME", false)),
            PasteTransport::UinputTyping
        );
    }

    #[test]
    fn wayland_non_gnome_uses_clipboard_keystroke() {
        for desktop in ["KDE", "wlroots", "Hyprland", "sway"] {
            assert_eq!(
                decide_paste_transport(&probe(true, true, desktop, false)),
                PasteTransport::ClipboardKeystroke,
                "desktop={desktop}"
            );
        }
    }

    #[test]
    fn no_display_env_uses_clipboard_keystroke() {
        assert_eq!(
            decide_paste_transport(&probe(false, false, "", false)),
            PasteTransport::ClipboardKeystroke
        );
    }
}
