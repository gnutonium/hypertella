use super::worker::Row;
use eframe::egui::*;

pub const BG: Color32 = Color32::from_rgb(241, 245, 248);
pub const BORDER: Color32 = Color32::from_rgb(196, 207, 216);
pub const ACCENT: Color32 = Color32::from_rgb(0, 111, 104);
pub const MUTED: Color32 = Color32::from_rgb(77, 99, 116);
pub const ERROR: Color32 = Color32::from_rgb(168, 46, 30);
const INK: Color32 = Color32::from_rgb(28, 47, 63);
const SELECTED: Color32 = Color32::from_rgb(214, 241, 237);
const WHITE: Color32 = Color32::WHITE;

pub fn configure(ctx: &Context) {
    ctx.set_theme(Theme::Light);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(8., 8.);
        s.spacing.button_padding = vec2(12., 6.);
        s.spacing.interact_size.y = 30.;
        s.visuals.override_text_color = Some(INK);
        s.visuals.widgets.inactive.weak_bg_fill = BG;
        s.visuals.widgets.inactive.bg_stroke = Stroke::new(1., BORDER);
        s.visuals.widgets.hovered.weak_bg_fill = SELECTED;
        s.visuals.widgets.hovered.bg_stroke = Stroke::new(1., ACCENT);
        s.visuals.selection.bg_fill = Color32::from_rgb(174, 222, 218);
        for style in [TextStyle::Body, TextStyle::Button] {
            s.text_styles.insert(style, FontId::proportional(14.));
        }
    });
}

// A small linked H shared by the desktop icon and title.
pub fn mark(x: i32, y: i32) -> bool {
    let dx = (x - 16).abs();
    let dy = (y - 16).abs();
    ((6..=8).contains(&dx) && dy <= 8)
        || (dx <= 7 && dy <= 1)
        || (dx - 7).pow(2) + (dy - 8).pow(2) <= 10
}
pub fn icon() -> IconData {
    let mut rgba = Vec::new();
    for y in 0..32 {
        for x in 0..32 {
            rgba.extend(if mark(x, y) { WHITE } else { ACCENT }.to_array());
        }
    }
    IconData {
        rgba,
        width: 32,
        height: 32,
    }
}
pub fn logo(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(30.), Sense::hover());
    let p = ui.painter();
    let c = r.center();
    p.rect_filled(r, 6., ACCENT);
    let white = Stroke::new(2.4, WHITE);
    p.line_segment([c - vec2(6., 0.), c + vec2(6., 0.)], white);
    for x in [-6., 6.] {
        let ends = [c + vec2(x, -7.), c + vec2(x, 7.)];
        p.line_segment(ends, white);
        for pt in ends {
            p.circle_filled(pt, 3., WHITE);
        }
    }
}
pub fn button(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    ui.add_enabled(enabled, Button::new(label)).clicked()
}
pub fn primary(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    ui.add_enabled(
        enabled,
        Button::new(RichText::new(label).color(WHITE))
            .fill(ACCENT)
            .min_size(vec2(80., 30.)),
    )
    .clicked()
}
pub fn field(ui: &mut Ui, value: &mut String, hint: &str, reserve: f32) -> bool {
    let width = (ui.available_width() - reserve).max(90.);
    let r = ui.add_sized(
        [width, 30.],
        TextEdit::singleline(value)
            .hint_text(hint)
            .margin(Margin::symmetric(9, 6)),
    );
    r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}
pub fn tab_button(ui: &mut Ui, label: &str, active: bool, width: f32) -> bool {
    let (r, response) = ui.allocate_exact_size(vec2(width, 32.), Sense::click());
    let color = if active {
        WHITE
    } else if response.hovered() {
        SELECTED
    } else {
        Color32::from_rgb(229, 235, 240)
    };
    let p = ui.painter();
    p.rect(
        r,
        CornerRadius {
            nw: 5,
            ne: 5,
            sw: 0,
            se: 0,
        },
        color,
        (1., BORDER),
        StrokeKind::Inside,
    );
    if active {
        p.hline(
            (r.left() + 1.)..=(r.right() - 1.),
            r.bottom() - 0.5,
            (2., WHITE),
        );
    }
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(14.),
        if active { ACCENT } else { INK },
    );
    if response.has_focus() {
        p.rect_stroke(r.shrink(3.), 2., (1., ACCENT), StrokeKind::Inside);
    }
    response.clicked()
}

#[derive(Default)]
pub struct Table {
    pub selected: Option<String>,
    pub rows: Vec<Row>,
    pub reveal: bool,
}

impl Table {
    pub fn replace(&mut self, rows: Vec<Row>) {
        self.rows = rows;
        if self.current().is_none() {
            self.selected = None;
        }
    }
    pub fn current(&self) -> Option<&Row> {
        let id = self.selected.as_ref()?;
        self.rows.iter().find(|r| r[0] == *id)
    }
    pub fn number(&self) -> Option<u64> {
        self.selected.as_ref()?.parse().ok()
    }
    // Positive widths are fixed. Negative widths share the remaining space by weight.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        id: &str,
        columns: &[(&str, f32)],
        height: f32,
        empty: &str,
    ) -> Option<bool> {
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), height.max(75.)), Sense::hover());
        let mut table = ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect.shrink(1.)));
        table.spacing_mut().item_spacing = Vec2::ZERO;
        table.set_clip_rect(table.clip_rect().intersect(rect));
        let fixed: f32 = columns.iter().map(|(_, w)| w.max(0.)).sum();
        let flex: f32 = columns.iter().map(|(_, w)| (-w).max(0.)).sum();
        let unit = (rect.width() - fixed - 14.) / flex;
        let cells = |ui: &Ui, area: Rect, row: Option<&Row>| {
            let mut x = area.left();
            for (i, (heading, w)) in columns.iter().enumerate() {
                let width = if *w < 0. { -w * unit } else { *w };
                let col = Rect::from_min_max(
                    pos2(x + 11., area.top()),
                    pos2(x + width - 3., area.bottom()),
                );
                let text = if let Some(r) = row { &r[i] } else { *heading };
                let color = if row.is_none() {
                    MUTED
                } else if text == "complete" {
                    ACCENT
                } else {
                    INK
                };
                let font = FontId::proportional(if row.is_some() { 14. } else { 13. });
                let mut job = text::LayoutJob::simple_singleline(text.to_string(), font, color);
                job.wrap = text::TextWrapping::truncate_at_width(col.width());
                let galley = ui.painter().layout_job(job);
                let position = col.left_center() - vec2(0., galley.size().y * 0.5);
                ui.painter().galley(position, galley, color);
                x += width;
            }
        };
        let (head, _) =
            table.allocate_exact_size(vec2(table.available_width(), 30.), Sense::hover());
        table.painter().rect_filled(head, 0., BG);
        cells(&table, head, None);
        let mut hit = None;
        if self.rows.is_empty() {
            table.painter().text(
                table.available_rect_before_wrap().center(),
                Align2::CENTER_CENTER,
                empty,
                FontId::proportional(14.),
                MUTED,
            );
        } else {
            let mut scroll = ScrollArea::vertical()
                .id_salt(id)
                .auto_shrink([false, false]);
            if self.reveal
                && let Some(index) = self
                    .rows
                    .iter()
                    .position(|r| Some(&r[0]) == self.selected.as_ref())
            {
                scroll = scroll
                    .vertical_scroll_offset((index as f32 * 32. - rect.height() * 0.4).max(0.));
                self.reveal = false;
            }
            scroll.show_rows(&mut table, 32., self.rows.len(), |ui, range| {
                for i in range {
                    let row = &self.rows[i];
                    let (area, response) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 32.), Sense::click());
                    let selected = self.selected.as_ref() == Some(&row[0]);
                    let bg = if selected {
                        SELECTED
                    } else if response.hovered() {
                        BG
                    } else if i % 2 == 1 {
                        Color32::from_rgb(248, 250, 252)
                    } else {
                        WHITE
                    };
                    ui.painter().rect_filled(area, 0., bg);
                    cells(ui, area, Some(row));
                    if response.clicked() {
                        self.selected = Some(row[0].clone());
                        hit = Some(response.double_clicked());
                    }
                    if row.len() > 1 {
                        response.on_hover_text(&row[1]);
                    }
                }
            });
        }
        ui.painter()
            .rect_stroke(rect, 3., (1., BORDER), StrokeKind::Inside);
        hit
    }
}
