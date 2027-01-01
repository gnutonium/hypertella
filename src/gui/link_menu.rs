//! Offer the version choice only when the source and its exact filename are known.
use super::*;

pub(super) struct FileLinks<'a> {
    pub exact: &'a str,
    pub publisher: Option<(&'a str, &'a str)>,
}

impl Desktop {
    pub(super) fn copy_menu(ui: &mut Ui, file: Option<FileLinks<'_>>, own: bool) -> Option<Link> {
        let publisher = file
            .as_ref()
            .and_then(|f| f.publisher)
            .filter(|(_, name)| hypertella::transfer::validate_name(name).is_ok());
        let menu = publisher.is_some();
        let response = ui.add_enabled(
            file.is_some(),
            Button::new(if menu { "Copy link     " } else { "Copy link" }),
        );
        if menu {
            let c = response.rect.right_center() - vec2(14., 0.);
            ui.painter().add(Shape::convex_polygon(
                vec![c + vec2(-4., -2.), c + vec2(4., -2.), c + vec2(0., 3.)],
                MUTED,
                Stroke::NONE,
            ));
        }
        let file = file?;
        let fixed = || {
            if Link::is_link(file.exact) {
                Link::parse(file.exact).ok()
            } else {
                hypertella::wire::Query::new(file.exact)
                    .ok()?
                    .hash
                    .map(Link::File)
            }
        };
        let Some((key, name)) = publisher else {
            return response.clicked().then(fixed).flatten();
        };
        Popup::menu(&response)
            .show(|ui| {
                ui.set_width(320.);
                ui.add(Label::new(RichText::new(name).strong()).truncate())
                    .on_hover_text(name);
                if !own {
                    ui.colored_label(MUTED, format!("Peer {}…", key.get(..12).unwrap_or(key)))
                        .on_hover_text(key);
                }
                ui.separator();
                for latest in [own, !own] {
                    let (title, help) = if latest {
                        ("Latest version", "Link to the latest version of this file.")
                    } else {
                        (
                            "This exact version",
                            "Link to this exact version. File disappears if no one is sharing the old version.",
                        )
                    };
                    let mut text = text::LayoutJob::default();
                    text.append(
                        title,
                        0.,
                        TextFormat::simple(FontId::proportional(14.), ACCENT),
                    );
                    text.append(
                        &format!("\n{help}"),
                        0.,
                        TextFormat::simple(FontId::proportional(13.), MUTED),
                    );
                    let item = ui.add(Button::new(text).wrap().min_size(vec2(0., 46.)));
                    if latest {
                        item.clone().on_hover_text(format!("{name}\n{key}"));
                    }
                    if item.clicked() {
                        ui.close();
                        return if latest {
                            hypertella::config::key(key)
                                .ok()
                                .map(|k| Link::Latest(k, name.to_owned()))
                        } else {
                            fixed()
                        };
                    }
                }
                None
            })?
            .inner
    }

    pub(super) fn copy_choice(&mut self, ui: &Ui, link: Link) {
        if let Link::Latest(key, name) = &link
            && self.state.key == hex::encode(key)
        {
            self.send(Action::ShareLink(name.clone()));
            return;
        }
        ui.ctx().copy_text(link.to_string());
        let message = if matches!(link, Link::Latest(..)) {
            "Copied link to the latest version from this peer."
        } else {
            "Copied link to this exact version."
        };
        self.note(message, false);
    }
}
