//! The same three connected peers appear in the header, window icon and X11 tray.
use eframe::egui::{Color32, IconData, Pos2, Sense, Stroke, Ui, Vec2, pos2};

pub const PAPER: Color32 = Color32::from_rgb(0xfb, 0xf6, 0xe9);
pub const WHITE: Color32 = Color32::from_rgb(0xff, 0xfe, 0xfb);
pub const INK: Color32 = Color32::from_rgb(0x17, 0x1e, 0x2e);
pub const BLUE: Color32 = Color32::from_rgb(0x28, 0x53, 0xe7);
pub const YELLOW: Color32 = Color32::from_rgb(0xff, 0xd4, 0x55);
pub const CORAL: Color32 = Color32::from_rgb(0xff, 0x76, 0x4a);
pub const MINT: Color32 = Color32::from_rgb(0x67, 0xdf, 0xb4);
pub const SELECTED: Color32 = Color32::from_rgb(0xde, 0xe8, 0xfb);
pub const MUTED: Color32 = Color32::from_rgb(0x50, 0x59, 0x6c);
pub const BORDER: Color32 = Color32::from_rgb(0xb7, 0xb6, 0xaf);
pub const SUCCESS: Color32 = Color32::from_rgb(0x06, 0x68, 0x55);
pub const ERROR: Color32 = Color32::from_rgb(0xab, 0x32, 0x19);

// Coordinates in the explainer's logo, centered on a square of paper.
const SIDE: f32 = 96.;
const NODES: [(Pos2, Color32); 3] = [
    (pos2(20., 70.5), CORAL),
    (pos2(48., 25.5), YELLOW),
    (pos2(76., 70.5), MINT),
];
const OUTER: f32 = 14.;
const INNER: f32 = 10.;
const LINK: f32 = 6.;
const OFFSETS: [f32; 4] = [0.125, 0.375, 0.625, 0.875];

pub fn logo(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(32.), Sense::hover());
    let scale = rect.width() / SIDE;
    let painter = ui.painter();
    let points = NODES.map(|(p, _)| rect.min + p.to_vec2() * scale);
    for i in 0..3 {
        painter.line_segment(
            [points[i], points[(i + 1) % 3]],
            Stroke::new(LINK * scale, INK),
        );
    }
    for (center, (_, color)) in points.into_iter().zip(NODES) {
        painter.circle_filled(center, OUTER * scale, INK);
        painter.circle_filled(center, INNER * scale, color);
    }
}

fn sample(p: Pos2) -> Color32 {
    for (center, color) in NODES {
        let d = p.distance_sq(center);
        if d <= INNER * INNER {
            return color;
        }
        if d <= OUTER * OUTER {
            return INK;
        }
    }
    for (i, (start, _)) in NODES.into_iter().enumerate() {
        let edge = NODES[(i + 1) % 3].0 - start;
        let t = ((p - start).dot(edge) / edge.length_sq()).clamp(0., 1.);
        if p.distance_sq(start + edge * t) <= (LINK / 2.).powi(2) {
            return INK;
        }
    }
    PAPER
}

pub fn icon(size: u16) -> IconData {
    // Average subpixels so the diagonal links stay smooth even at tray sizes.
    let step = SIDE / f32::from(size);
    let mut rgba = Vec::with_capacity(usize::from(size).pow(2) * 4);
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0_u16; 3];
            for dy in OFFSETS {
                for dx in OFFSETS {
                    let p = pos2((f32::from(x) + dx) * step, (f32::from(y) + dy) * step);
                    for (total, channel) in sum.iter_mut().zip(sample(p).to_array()) {
                        *total += u16::from(channel);
                    }
                }
            }
            rgba.extend(sum.map(|v| ((v + 8) / 16) as u8));
            rgba.push(255);
        }
    }
    IconData {
        rgba,
        width: size.into(),
        height: size.into(),
    }
}

#[test]
fn window_and_tray_icons_keep_the_three_peers_and_links() {
    for side in [16, 24, 32, 96] {
        let image = icon(side);
        let pixels = image.rgba.as_chunks::<4>().0;
        let size = usize::from(side);
        assert_eq!(pixels.len(), size * size);
        let at = |x, y| pixels[y * size + x];
        assert_eq!(at(0, 0), PAPER.to_array());
        assert_eq!(at(size / 2, size / 4), YELLOW.to_array());
        assert_eq!(at(size / 5, size * 3 / 4), CORAL.to_array());
        assert_eq!(at(size * 4 / 5, size * 3 / 4), MINT.to_array());
        // The center stays open, with two diagonal links and a horizontal base.
        assert_eq!(at(size / 2, size / 2), PAPER.to_array());
        // At 16px a stroke can straddle two antialiased pixels.
        let dark = |x, y| at(x, y)[0] < 150;
        assert!((0..size / 2).any(|x| dark(x, size / 2)));
        assert!((size / 2..size).any(|x| dark(x, size / 2)));
        assert!((size / 2..size).any(|y| dark(size / 2, y)));
    }
}
