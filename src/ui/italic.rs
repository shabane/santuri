use std::{cell::RefCell, collections::HashMap, sync::Arc};

use gpui::{
    Bounds, Corners, FontId, Global, Hsla, IsZero, Pixels, PlatformTextSystem, Point,
    RenderGlyphParams, RenderImage, Rgba, ShapedGlyph, Window, point, px,
};
use image::{Frame, RgbaImage};

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    raster: RenderGlyphParams,
    bgra: [u8; 4],
    rtl: bool,
}

struct GlyphImage {
    offset: Point<Pixels>,
    image: Arc<RenderImage>,
}

/// Italicize the glyph chosen by the active text system, including fallback
/// glyphs. Rasterize that same face and shear its mask around the baseline.
pub(crate) struct ItalicGlyphs {
    platform: Arc<dyn PlatformTextSystem>,
    cache: RefCell<HashMap<Key, Option<GlyphImage>>>,
}

impl Global for ItalicGlyphs {}

impl ItalicGlyphs {
    pub fn new(platform: Arc<dyn PlatformTextSystem>) -> Self {
        Self {
            platform,
            cache: RefCell::default(),
        }
    }

    pub fn paint(
        &self,
        window: &mut Window,
        baseline: Point<Pixels>,
        font: FontId,
        glyph: &ShapedGlyph,
        font_size: Pixels,
        color: Hsla,
        rtl: bool,
    ) {
        let scale = window.scale_factor();
        let color_rgba = Rgba::from(color);
        let key = Key {
            raster: RenderGlyphParams {
                font_id: font,
                glyph_id: glyph.id,
                font_size,
                subpixel_variant: point(0, 0),
                scale_factor: scale,
                is_emoji: false,
                subpixel_rendering: false,
                dilation: self.platform.glyph_dilation_for_color(color),
            },
            bgra: [color_rgba.b, color_rgba.g, color_rgba.r, color_rgba.a]
                .map(|channel| (channel * 255.0).round() as u8),
            rtl,
        };
        let mut cache = self.cache.borrow_mut();
        if cache.len() >= 2048 && !cache.contains_key(&key) {
            cache.clear();
        }
        let Some(glyph_image) = cache
            .entry(key.clone())
            .or_insert_with(|| self.rasterize(&key))
        else {
            let _ = window.paint_glyph(baseline, font, glyph.id, font_size, color);
            return;
        };
        let origin = baseline.map(|coord| px((coord.as_f32() * scale).round() / scale));
        let bounds = Bounds::new(
            origin + glyph_image.offset,
            glyph_image
                .image
                .size(0)
                .map(|d| px(i32::from(d) as f32 / scale)),
        );
        let _ = window.paint_image(
            bounds,
            bounds,
            Corners::default(),
            glyph_image.image.clone(),
            0,
            false,
        );
    }

    fn rasterize(&self, key: &Key) -> Option<GlyphImage> {
        let bounds = self.platform.glyph_raster_bounds(&key.raster).ok()?;
        if bounds.is_zero() {
            return None;
        }
        let (size, mask) = self.platform.rasterize_glyph(&key.raster, bounds).ok()?;
        let (width, height) = (u32::from(size.width), u32::from(size.height));
        if mask.len() != width as usize * height as usize {
            return None;
        }

        let top = i32::from(bounds.origin.y) as f32;
        let slope = if key.rtl { 0.26 } else { -0.26 };
        let top_shift = top * slope;
        let bottom_shift = (top + height as f32 - 1.0) * slope;
        let left = top_shift.min(bottom_shift).floor();
        let right = top_shift.max(bottom_shift).ceil();
        let [b, g, r, a] = key.bgra;
        let image = RgbaImage::from_fn(width + (right - left) as u32, height, |x, y| {
            let sample_x = x as f32 + left - (top + y as f32) * slope;
            let x0 = sample_x.floor() as i32;
            let fraction = sample_x - x0 as f32;
            let sample = |x: i32| {
                if x < 0 || x >= width as i32 {
                    0.0
                } else {
                    mask[(y * width + x as u32) as usize] as f32
                }
            };
            let alpha = sample(x0) * (1.0 - fraction) + sample(x0 + 1) * fraction;
            image::Rgba([b, g, r, (alpha * f32::from(a) / 255.0).round() as u8])
        });
        let scale = key.raster.scale_factor;
        Some(GlyphImage {
            offset: point(
                px((i32::from(bounds.origin.x) as f32 + left) / scale),
                px(top / scale),
            ),
            image: Arc::new(RenderImage::new(vec![Frame::new(image)])),
        })
    }
}
