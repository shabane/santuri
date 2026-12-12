//! Design tokens — Source of Truth:
//! `docs/pre designed UI/hugo_writing_editor/code.html`,
//! `hugo_editor_with_content_tree/code.html`,
//! `hugo_post_settings_drawer/code.html`,
//! `hugo_live_preview_front_matter/code.html`
//! (all four share one `<script id="tailwind-config">`; light variants mirror it).
//!
//! Mapping: Stitch CSS → GPUI builder
//!   `bg-dark-*` → `bg(color::...)`, `px-gutter-*` → `px(pt::...)`,
//!   `rounded(-sm/full)` → `rounded(px(radius::...))`,
//!   `text-display-lg` etc → `text_size(px(type::...))` + matching line-height.
//!
//! Tokens cover all 6 phases; entries unused in Phase 1 activate in their own
//! phase (toolbar → 4, drawer → 5, live pill → 6).
#![allow(dead_code)]

use gpui::{Rgba, rgb};

/// Exact hex from `<script id="tailwind-config">` (dark set is the default —
/// every file ships `<html class="dark">`).
pub mod color {
    use super::*;

    // Core dark chrome (ADR-001)
    pub fn surface() -> Rgba {
        rgb(0x1E1E1E)
    } // dark-surface — canvas
    pub fn sidebar() -> Rgba {
        rgb(0x171717)
    } // dark-surface-container-lowest — 220px sidebar
    pub fn drawer() -> Rgba {
        rgb(0x242424)
    } // dark-surface-container-low — settings drawer
    pub fn container() -> Rgba {
        rgb(0x2A2A2A)
    } // dark-surface-container — selected row, pills, dividers
    pub fn container_high() -> Rgba {
        rgb(0x333333)
    } // dark-surface-container-high

    pub fn on_surface() -> Rgba {
        rgb(0xE5E5E5)
    } // dark-on-surface — primary text
    pub fn on_variant() -> Rgba {
        rgb(0xA3A3A3)
    } // dark-on-surface-variant — muted
    pub fn outline() -> Rgba {
        rgb(0x474746)
    } // dark-outline — inserter circles
    pub fn outline_variant() -> Rgba {
        rgb(0x2A2A2A)
    } // dark-outline-variant — hairlines

    // Accent + states
    pub fn primary() -> Rgba {
        rgb(0x1B82C1)
    } // dark-primary / ocean-blue — Publish pill, active file dot
    pub fn on_primary() -> Rgba {
        rgb(0x111111)
    } // dark-on-primary — text on Publish pill
    pub fn primary_container() -> Rgba {
        rgb(0x004B74)
    } // dark-primary-container
    pub fn on_primary_container() -> Rgba {
        rgb(0xCDE5FF)
    } // dark-on-primary-container
    pub fn live() -> Rgba {
        rgb(0x22C55E)
    } // live-indicator — server dot in project pill
    pub fn selection() -> Rgba {
        rgb(0x1E4D6B)
    } // selection — title/body highlight mark
    pub fn placeholder() -> Rgba {
        rgb(0x6E6E6E)
    } // placeholder — input placeholders

    // Floating toolbar (light-gray chip on dark canvas, per ADR-004)
    pub fn toolbar() -> Rgba {
        rgb(0xF3F3F3)
    } // toolbar-surface
    pub fn on_toolbar() -> Rgba {
        rgb(0x1E1E1E)
    } // on-toolbar-surface — toolbar icons
}

/// Spacing scale from tailwind `spacing` (px).
pub mod pt {
    pub const XS: f32 = 4.0; // gutter-xs
    pub const SM: f32 = 8.0; // gutter-sm
    pub const MD: f32 = 16.0; // gutter-md
    pub const LG: f32 = 24.0; // gutter-lg
    pub const XL: f32 = 32.0; // gutter-xl
    pub const SECTION: f32 = 48.0; // section — canvas top padding

    pub const TOPBAR_H: f32 = 68.0; // py-24 (24px) + 20px icons ≈ 68px
    pub const SIDEBAR_W: f32 = 220.0; // w-[220px]
    pub const DRAWER_W: f32 = 380.0; // w-[380px]
    pub const CANVAS_W: f32 = 720.0; // max-w-[720px] (ADR-004)
    pub const CANVAS_W_WIDE: f32 = 840.0; // max-w-[840px] writing-only view
}

/// Border radii from tailwind `borderRadius`.
pub mod radius {
    pub const SM: f32 = 4.0;
    pub const DEFAULT: f32 = 8.0;
    pub const FULL: f32 = 9999.0;
}

/// Typography from tailwind `fontSize` (px). GPUI has no webfonts in Phase 1 —
/// Crimson Pro / Lato / Spline Sans Mono noted per token, system stack renders.
pub mod r#type {
    // display-lg: 42px/50px 700 — borderless title (ADR-004)
    pub const DISPLAY_SIZE: f32 = 42.0;
    // body-lg: 20px/32px 400 — editor body (ADR-004)
    pub const BODY_SIZE: f32 = 20.0;
    pub const BODY_LINE: f32 = 32.0;
    // label-lg: 14px/20px 600 — buttons, pill text
    pub const LABEL_SIZE: f32 = 14.0;
    // label-sm: 12px/16px 500 — muted status, file rows
    pub const LABEL_SM: f32 = 12.0;
    // mono-sm: 13px/20px — content/ paths, slug field
    pub const MONO_SIZE: f32 = 13.0;
}
