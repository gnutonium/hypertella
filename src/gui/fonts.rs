//! Keep egui's default family order and emoji scaling with compressed font data.
use eframe::egui::{FontData, FontDefinitions, FontFamily, FontTweak};
use std::sync::LazyLock;

pub(super) fn definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::empty();
    // egui copies owned font buffers when creating a font atlas. Give it
    // static slices so each face is decompressed and stored just once.
    macro_rules! face {
        ($name:literal, $scale:expr) => {{
            static BYTES: LazyLock<Box<[u8]>> = LazyLock::new(|| {
                let compressed = include_bytes!(concat!(env!("OUT_DIR"), "/", $name));
                miniz_oxide::inflate::decompress_to_vec(compressed)
                    .expect("invalid bundled font")
                    .into_boxed_slice()
            });
            let data = FontData::from_static(&BYTES).tweak(FontTweak {
                scale: $scale,
                ..Default::default()
            });
            fonts.font_data.insert($name.into(), data.into());
            fonts
                .families
                .get_mut(&FontFamily::Monospace)
                .unwrap()
                .push($name.into());
            if $name != "Hack" {
                fonts
                    .families
                    .get_mut(&FontFamily::Proportional)
                    .unwrap()
                    .push($name.into());
            }
        }};
    }
    face!("Hack", 1.0);
    face!("Ubuntu-Light", 1.0);
    face!("NotoEmoji-Regular", 0.81);
    face!("emoji-icon-font", 0.90);
    fonts
}

#[test]
fn desktop_fonts_render_text_and_symbols() {
    use eframe::egui::{Context, FontId};
    let ctx = Context::default();
    ctx.set_fonts(definitions());
    let _ = ctx.run(Default::default(), |ctx| {
        ctx.fonts_mut(|fonts| {
            assert!(fonts.has_glyphs(&FontId::proportional(14.), "Café • … ⚠"));
            assert!(fonts.has_glyphs(&FontId::monospace(14.), "abc0123"));
        });
    });
}
