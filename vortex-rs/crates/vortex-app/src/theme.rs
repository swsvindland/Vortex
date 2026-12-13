//! Vortex's default dark theme (the modern layout's tokens, `docs/specs/ui-look.md` §2),
//! applied on top of gpui-component's dark theme.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

/// Colour tokens, named after Vortex's own.
#[derive(Clone, Copy)]
#[allow(dead_code)] // the full Vortex token set, not all used yet
pub struct Palette {
    /// Window background behind the rail, header and menu.
    pub surface_base: Hsla,
    /// Content pane, active menu item, sticky table headers.
    pub surface_low: Hsla,
    /// Hover, popovers, tooltips.
    pub surface_mid: Hsla,
    /// Progress tracks, toasts, legacy header bars.
    pub surface_high: Hsla,
    /// Legacy panels (details pane, dialogs).
    pub panel: Hsla,
    /// Legacy inputs, health box.
    pub panel_dark: Hsla,
    pub tint_low: Hsla,
    pub tint_mid: Hsla,
    pub tint_high: Hsla,
    pub stroke_weak: Hsla,
    pub stroke_subdued: Hsla,
    pub text_strong: Hsla,
    pub text_moderate: Hsla,
    pub text_subdued: Hsla,
    pub text_weak: Hsla,
    pub text_inverted: Hsla,
    pub text_disabled: Hsla,
    pub primary: Hsla,
    pub primary_hover: Hsla,
    pub legacy_orange: Hsla,
    pub info: Hsla,
    pub info_strong: Hsla,
    pub info_weak: Hsla,
    pub success: Hsla,
    pub success_weak: Hsla,
    pub warning: Hsla,
    pub warning_subdued: Hsla,
    pub danger: Hsla,
    pub danger_weak: Hsla,
    pub danger_subdued: Hsla,
    pub premium: Hsla,
    pub status_disabled: Hsla,
}

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn white(a: f32) -> Hsla {
    hsla(0., 0., 1., a)
}

pub fn palette() -> Palette {
    Palette {
        surface_base: c(0x0f0f10),
        surface_low: c(0x1d1d21),
        surface_mid: c(0x29292e),
        surface_high: c(0x3e3e47),
        panel: c(0x27272a),
        panel_dark: c(0x18181b),
        tint_low: white(0.05),
        tint_mid: white(0.10),
        tint_high: white(0.20),
        stroke_weak: white(0.10),
        stroke_subdued: white(0.20),
        text_strong: c(0xf4f4f5),
        text_moderate: c(0xd4d4d8),
        text_subdued: c(0xa1a1aa),
        text_weak: c(0x71717a),
        text_inverted: c(0x0f0f10),
        text_disabled: c(0x898994),
        primary: c(0xfb923c),
        primary_hover: c(0xfdba74),
        legacy_orange: c(0xc87b28),
        info: c(0x60a5fa),
        info_strong: c(0x93c5fd),
        info_weak: c(0x1d4ed8),
        success: c(0x22c55e),
        success_weak: c(0x166534),
        warning: c(0xfde047),
        warning_subdued: c(0xfacc15),
        danger: c(0xef4444),
        danger_weak: c(0x991b1b),
        danger_subdued: c(0xdc2626),
        premium: c(0x7c3aed),
        status_disabled: c(0x3f3f46),
    }
}

/// Call once after `gpui_kit::init`.
pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let p = palette();
    Theme::update(cx, |t| {
        t.background = p.surface_low;
        t.foreground = p.text_strong;
        t.muted = p.surface_mid;
        t.muted_foreground = p.text_subdued;
        t.border = p.stroke_subdued;
        t.input = p.stroke_subdued;
        t.ring = c(0x3b82f6);
        t.caret = p.primary;
        t.selection = p.primary.opacity(0.35);
        t.primary = p.primary;
        t.primary_hover = p.primary_hover;
        t.primary_active = c(0xf97316);
        t.primary_foreground = p.text_inverted;
        t.button_primary = p.primary;
        t.button_primary_hover = p.primary_hover;
        t.button_primary_active = c(0xf97316);
        t.button_primary_foreground = p.text_inverted;
        t.secondary = p.surface_high;
        t.secondary_hover = c(0x52525b);
        t.secondary_active = c(0x52525b);
        t.secondary_foreground = p.text_strong;
        t.progress_bar = p.legacy_orange;
        t.switch = p.success_weak;
        t.link = p.primary;
        t.link_hover = p.primary_hover;
        t.popover = p.surface_mid;
        t.popover_foreground = p.text_strong;
        t.accent = p.surface_mid;
        t.accent_foreground = p.text_strong;
        t.list_hover = p.tint_low;
        t.list_active = p.tint_mid;
        t.title_bar = p.surface_base;
        t.title_bar_border = p.surface_base;
        t.scrollbar = hsla(0., 0., 0., 0.);
        t.scrollbar_thumb = p.tint_high;
        t.scrollbar_thumb_hover = white(0.3);
        t.success = p.success;
        t.warning = p.warning_subdued;
        t.danger = p.danger;
        t.info = p.info;
    });
}
