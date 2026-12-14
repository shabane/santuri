//! Theme from the Tailwind configuration shared by the Stitch exports in
//! `docs/pre designed UI`.

use std::borrow::Cow;

use gpui::App;

/// Fonts bundled with the editor so its typography works offline.
pub fn register_fonts(cx: &App) -> gpui::Result<()> {
    let fonts: &[&[u8]] = &[
        include_bytes!("../assets/fonts/CrimsonPro-Regular.ttf"),
        include_bytes!("../assets/fonts/CrimsonPro-SemiBold.ttf"),
        include_bytes!("../assets/fonts/CrimsonPro-Bold.ttf"),
        include_bytes!("../assets/fonts/CrimsonPro-Italic.ttf"),
        include_bytes!("../assets/fonts/CrimsonPro-BoldItalic.ttf"),
        include_bytes!("../assets/fonts/Lato-Regular.ttf"),
        include_bytes!("../assets/fonts/Lato-Medium.ttf"),
        include_bytes!("../assets/fonts/Lato-SemiBold.ttf"),
        include_bytes!("../assets/fonts/SplineSansMono-Regular.ttf"),
    ];
    cx.text_system()
        .add_fonts(fonts.iter().map(|&bytes| Cow::Borrowed(bytes)).collect())
}

pub mod color {
    use gpui::{Rgba, Window, WindowAppearance, rgb};

    #[derive(Clone, Copy)]
    pub struct Palette {
        pub surface: Rgba,
        pub sidebar: Rgba,
        pub drawer: Rgba,
        pub container: Rgba,
        pub container_high: Rgba,
        pub on_surface: Rgba,
        pub on_variant: Rgba,
        pub outline: Rgba,
        pub outline_variant: Rgba,
        pub primary: Rgba,
        pub on_primary: Rgba,
        pub primary_container: Rgba,
        pub on_primary_container: Rgba,
        pub live: Rgba,
        pub selection: Rgba,
        pub placeholder: Rgba,
        pub toolbar: Rgba,
        pub on_toolbar: Rgba,
        pub toolbar_hover: Rgba,
    }

    impl Palette {
        pub fn for_window(window: &Window) -> Self {
            Self::for_appearance(window.appearance())
        }

        pub fn for_appearance(appearance: WindowAppearance) -> Self {
            match appearance {
                WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            }
        }

        fn light() -> Self {
            Self {
                surface: rgb(0xFFFFFF),
                sidebar: rgb(0xF7F7F7),
                drawer: rgb(0xF3F3F3),
                container: rgb(0xEBEBEB),
                container_high: rgb(0xE2E2E2),
                on_surface: rgb(0x1E1E1E),
                on_variant: rgb(0x5C5C5C),
                outline: rgb(0x8E8E8E),
                outline_variant: rgb(0xE5E5E5),
                primary: rgb(0x1B82C1),
                on_primary: rgb(0x111111),
                primary_container: rgb(0xE0F1FC),
                on_primary_container: rgb(0x003351),
                live: rgb(0x22C55E),
                selection: rgb(0xCDE5FF),
                placeholder: rgb(0x6E6E6E),
                toolbar: rgb(0x1E1E1E),
                on_toolbar: rgb(0xF3F3F3),
                toolbar_hover: rgb(0xF3F3F3).alpha(0.15),
            }
        }

        fn dark() -> Self {
            Self {
                surface: rgb(0x1E1E1E),
                sidebar: rgb(0x171717),
                drawer: rgb(0x242424),
                container: rgb(0x2A2A2A),
                container_high: rgb(0x333333),
                on_surface: rgb(0xE5E5E5),
                on_variant: rgb(0xA3A3A3),
                outline: rgb(0x474746),
                outline_variant: rgb(0x2A2A2A),
                primary: rgb(0x1B82C1),
                on_primary: rgb(0x111111),
                primary_container: rgb(0x004B74),
                on_primary_container: rgb(0xCDE5FF),
                live: rgb(0x22C55E),
                selection: rgb(0x1E4D6B),
                placeholder: rgb(0x6E6E6E),
                toolbar: rgb(0xF3F3F3),
                on_toolbar: rgb(0x1E1E1E),
                toolbar_hover: rgb(0xA3A3A3).alpha(0.2),
            }
        }
    }
}

pub mod font {
    pub const BODY: &str = "Crimson Pro";
    pub const LABEL: &str = "Lato";
    pub const MONO: &str = "Spline Sans Mono";
}

/// Spacing scale and layout dimensions in pixels.
pub mod pt {
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 16.0;
    pub const LG: f32 = 24.0;
    pub const XL: f32 = 32.0;
    pub const SECTION: f32 = 48.0;

    pub const SIDEBAR_W: f32 = 220.0;
    pub const DRAWER_W: f32 = 380.0;
    pub const CANVAS_W: f32 = 720.0;
    pub const CANVAS_W_WIDE: f32 = 840.0;
}

pub mod radius {
    pub const SM: f32 = 4.0;
    pub const DEFAULT: f32 = 8.0;
    pub const FULL: f32 = 9999.0;
}

pub mod r#type {
    use super::font;
    use gpui::{FontWeight, Styled, px};

    pub const DISPLAY_SIZE: f32 = 42.0;
    pub const DISPLAY_LINE: f32 = 50.0;
    pub const DISPLAY_SIZE_MOBILE: f32 = 32.0;
    pub const DISPLAY_LINE_MOBILE: f32 = 38.0;
    pub const HEADLINE_LG_SIZE: f32 = 28.0;
    pub const HEADLINE_LG_LINE: f32 = 36.0;
    pub const HEADLINE_MD_SIZE: f32 = 22.0;
    pub const HEADLINE_MD_LINE: f32 = 30.0;
    pub const BODY_SIZE: f32 = 20.0;
    pub const BODY_LINE: f32 = 32.0;
    pub const BODY_MD_LINE: f32 = 22.0;
    pub const LABEL_SIZE: f32 = 14.0;
    pub const LABEL_SM: f32 = 12.0;
    pub const MONO_SIZE: f32 = 13.0;

    pub trait TextTokens: Styled {
        fn label_sm(self) -> Self {
            self.font_family(font::LABEL)
                .text_size(px(LABEL_SM))
                .line_height(px(16.0))
                .font_weight(FontWeight::MEDIUM)
        }

        fn label_lg(self) -> Self {
            self.font_family(font::LABEL)
                .text_size(px(LABEL_SIZE))
                .line_height(px(20.0))
                .font_weight(FontWeight::SEMIBOLD)
        }

        fn title_md(self) -> Self {
            self.font_family(font::LABEL)
                .text_size(px(16.0))
                .line_height(px(24.0))
                .font_weight(FontWeight::SEMIBOLD)
        }

        fn body_md(self) -> Self {
            self.font_family(font::LABEL)
                .text_size(px(14.0))
                .line_height(px(BODY_MD_LINE))
                .font_weight(FontWeight::NORMAL)
        }

        fn mono_sm(self) -> Self {
            self.font_family(font::MONO)
                .text_size(px(MONO_SIZE))
                .line_height(px(20.0))
                .font_weight(FontWeight::NORMAL)
        }
    }

    impl<T: Styled> TextTokens for T {}
}
