use super::{brand::*, worker::Row};
use eframe::egui::*;

const HOVER: Color32 = Color32::from_rgb(0xef, 0xf3, 0xff);
const STRIPE: Color32 = Color32::from_rgb(0xfd, 0xfa, 0xf3);

pub fn configure(ctx: &Context) {
    ctx.set_theme(Theme::Light);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(8., 8.);
        s.spacing.button_padding = vec2(12., 6.);
        s.spacing.interact_size.y = 30.;
        let v = &mut s.visuals;
        v.override_text_color = Some(INK);
        v.weak_text_color = Some(MUTED);
        v.disabled_alpha = 0.65;
        v.panel_fill = WHITE;
        v.window_fill = PAPER;
        v.window_stroke = Stroke::new(1., BORDER);
        v.extreme_bg_color = WHITE;
        v.code_bg_color = SELECTED;
        v.hyperlink_color = BLUE;
        v.error_fg_color = ERROR;
        v.selection.bg_fill = SELECTED;
        v.selection.stroke.color = BLUE;
        v.text_cursor.stroke.color = BLUE;
        let w = &mut v.widgets;
        w.noninteractive.fg_stroke.color = INK;
        w.noninteractive.bg_stroke.color = BORDER;
        for (state, fill, border) in [
            (&mut w.inactive, WHITE, BORDER),
            (&mut w.hovered, HOVER, BLUE),
            (&mut w.active, SELECTED, BLUE),
            (&mut w.open, SELECTED, BLUE),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1., border);
            state.fg_stroke.color = INK;
            state.corner_radius = CornerRadius::same(5);
        }
        for style in [TextStyle::Body, TextStyle::Button] {
            s.text_styles.insert(style, FontId::proportional(14.));
        }
    });
}

pub fn button(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    ui.add_enabled(enabled, Button::new(label)).clicked()
}
pub fn primary(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    action_button(ui, label, enabled, BLUE, WHITE)
}

pub fn action_button(
    ui: &mut Ui,
    label: &str,
    enabled: bool,
    fill: Color32,
    text: Color32,
) -> bool {
    let (fill, text, border) = if enabled && ui.is_enabled() {
        (fill, text, INK)
    } else {
        (SELECTED, INK, BORDER)
    };
    ui.add_enabled(
        enabled,
        Button::new(RichText::new(label).color(text).strong())
            .fill(fill)
            .stroke((1., border))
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
        YELLOW
    } else if response.hovered() {
        SELECTED
    } else {
        WHITE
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
        (1., if active { INK } else { BORDER }),
        StrokeKind::Inside,
    );
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(14.),
        INK,
    );
    if response.has_focus() {
        p.rect_stroke(r.shrink(3.), 2., (1., BLUE), StrokeKind::Inside);
    }
    response.clicked()
}

#[derive(Default)]
pub struct Table {
    pub selected: Option<String>,
    pub rows: Vec<Row>,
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
                } else if *heading == "State" && text == "complete" {
                    SUCCESS
                } else if *heading == "State" && matches!(text, "failed" | "verification_failed") {
                    ERROR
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
        table.painter().rect_filled(head, 0., PAPER);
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
            ScrollArea::vertical()
                .id_salt(id)
                .auto_shrink([false, false])
                .show_rows(&mut table, 32., self.rows.len(), |ui, range| {
                    for i in range {
                        let row = &self.rows[i];
                        let (area, response) =
                            ui.allocate_exact_size(vec2(ui.available_width(), 32.), Sense::click());
                        let selected = self.selected.as_ref() == Some(&row[0]);
                        let bg = if selected {
                            SELECTED
                        } else if response.hovered() {
                            HOVER
                        } else if i % 2 == 1 {
                            STRIPE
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
