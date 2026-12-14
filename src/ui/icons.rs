//! SVG icons — compile-time `include_str!` + tint, rendered with GPUI's
//! `svg()` element (`Svg::data`, no asset-pipeline setup needed).
//!
//! Source files live in `assets/icons/*.svg` and use `currentColor` for
//! strokes/fills; callers pass the exact Stitch hex they need.

use gpui::{Rgba, Styled, Svg};

macro_rules! define_icon {
    ($fn_name:ident, $file:literal) => {
        pub fn $fn_name(color: Rgba) -> Svg {
            let raw = include_str!(concat!("../../assets/icons/", $file));
            // NOTE: GPUI's Svg painter only paints when `text.color` is set
            // on the Svg element itself (no inheritance from the parent), so
            // the tint is applied here, not by the caller.
            gpui::svg()
                .data(raw.replace("currentColor", &css(color)).as_bytes())
                .text_color(color)
        }
    };
}

/// `#RRGGBB` for tinting icon templates.
pub fn css(c: Rgba) -> String {
    format!(
        "#{:02X}{:02X}{:02X}",
        (c.r * 255.0).round() as u8,
        (c.g * 255.0).round() as u8,
        (c.b * 255.0).round() as u8
    )
}

define_icon!(panel, "panel.svg");
define_icon!(logo, "logo.svg");
define_icon!(chevron_down, "chevron-down.svg");
define_icon!(tag, "tag.svg");
define_icon!(eye, "eye.svg");
define_icon!(sliders, "sliders.svg");
define_icon!(pen, "pen.svg");
define_icon!(article, "article.svg");
define_icon!(plus, "plus.svg");
define_icon!(x, "x.svg");
define_icon!(image, "image.svg");
define_icon!(code, "code.svg");
define_icon!(more, "more.svg");
define_icon!(link, "link.svg");
define_icon!(list, "list.svg");
define_icon!(quote, "quote.svg");
define_icon!(folder, "folder.svg");

#[cfg(test)]
mod tests {
    // GPUI logs-and-discards SVG paint failures, so a typo'd icon would
    // silently render as nothing. Parse every template (after the same
    // `currentColor` tinting the runtime path applies).
    const ICONS: &[&str] = &[
        "panel",
        "logo",
        "chevron-down",
        "tag",
        "eye",
        "sliders",
        "pen",
        "article",
        "plus",
        "x",
        "image",
        "code",
        "more",
        "link",
        "list",
        "quote",
        "folder",
    ];

    #[test]
    fn all_icons_parse() {
        // NOTE: unlike `include_str!` (file-relative), runtime reads are
        // relative to the crate root, which is cargo's CWD for tests.
        let opt = usvg::Options::default();
        for name in ICONS {
            let path = format!("assets/icons/{name}.svg");
            let raw = std::fs::read(&path).unwrap_or_else(|_| panic!("missing icon file: {path}"));
            let tinted = String::from_utf8(raw)
                .unwrap()
                .replace("currentColor", "#E5E5E5");
            usvg::Tree::from_data(tinted.as_bytes(), &opt)
                .unwrap_or_else(|e| panic!("icon {name} failed to parse: {e}"));
        }
    }
}
