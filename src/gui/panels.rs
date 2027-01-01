use super::link_menu::FileLinks;
use super::*;
use hypertella::downloads::{LookupState, safe_name};
use worker::{JobOp, PAGE_SIZE, PeerOp};

pub(super) fn open_link(ui: &mut Ui, text: &mut String, focus: &mut bool) -> Option<Link> {
    ui.heading("Open link");
    let field = ui
        .horizontal(|ui| {
            let field = ui.add_sized(
                [ui.available_width() - 80., 30.],
                TextEdit::singleline(text)
                    .hint_text("hypertella://…")
                    .margin(Margin::symmetric(9, 6))
                    .char_limit(crate::links::MAX_URI + 1),
            );
            if std::mem::take(focus) {
                field.request_focus();
            }
            if ui.button("Paste").clicked() {
                text.clear();
                field.request_focus();
                ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
            }
            field
        })
        .inner;
    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    let link = Link::uri(text);
    let label = match &link {
        Ok(Link::File(hash)) => {
            let hash = hex::encode(hash);
            ui.label(format!(
                "Download {}…{} to your shared folder.",
                &hash[..12],
                &hash[56..]
            ));
            "Queue download"
        }
        Ok(Link::Peer(key)) => {
            let key = hex::encode(key);
            ui.label(format!(
                "Browse the files shared by {}…{}",
                &key[..12],
                &key[56..]
            ));
            "Browse"
        }
        Ok(Link::Latest(key, name)) => {
            let message = format!(
                "Download the current version of {name} from {}…",
                &hex::encode(key)[..12]
            );
            ui.add(Label::new(&message).truncate())
                .on_hover_text(message);
            "Check for updates"
        }
        Ok(Link::Search(query)) => {
            ui.add(Label::new(format!("Search for {query}")).truncate())
                .on_hover_text(query);
            "Search"
        }
        Err(e) => {
            if text.trim().is_empty() {
                ui.colored_label(
                    MUTED,
                    "Paste a Hypertella link, SHA-256 URN or SHA-256 magnet.",
                );
            } else {
                ui.colored_label(ERROR, e.to_string());
            }
            if enter {
                field.request_focus();
            }
            "Open"
        }
    };
    ui.horizontal(|ui| {
        if ui.button("Cancel").clicked() {
            ui.close();
        }
        if primary(ui, label, link.is_ok()) || enter {
            return link.ok();
        }
        None
    })
    .inner
}

fn save_as_dialog(directory: PathBuf, offered_name: &str) -> FileDialog {
    FileDialog::new()
        .initial_directory(directory)
        .default_file_name(&safe_name(offered_name))
}

impl Desktop {
    pub(super) fn search(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let enter = field(
                ui,
                &mut self.state.text,
                "Filename, SHA-256 URN or link",
                365.,
            );
            let text = self.state.text.trim();
            let is_link = Link::is_link(text);
            let parsed = is_link.then(|| Link::parse(text));
            let label = match &parsed {
                Some(Ok(Link::File(_))) => "Download",
                Some(Ok(Link::Peer(_))) => "Browse",
                Some(Ok(Link::Latest(..))) => "Check",
                _ => "Search",
            };
            let enabled = (self.online() || is_link) && !text.is_empty();
            if primary(ui, label, enabled) || (enter && enabled) {
                match parsed.unwrap_or_else(|| Link::input(text)) {
                    Ok(link) => {
                        self.state.text.clear();
                        match link {
                            Link::Search(q) if !is_link => self.send(Action::Search(q)),
                            other => self.send(Action::Open(other)),
                        }
                    }
                    Err(e) => self.note(e.to_string(), true),
                }
            }
            let query = self.state.queries.number();
            if button(ui, "Close search", query.is_some())
                && let Some(id) = query
            {
                self.send(Action::Clear(id));
            }
            let search = self.state.queries.current().filter(|q| !q[5].is_empty());
            if button(ui, "Copy search link", search.is_some())
                && let Some(q) = search
            {
                ui.ctx().copy_text(Link::Search(q[1].clone()).to_string());
            }
        });
        let height = (ui.available_height() * 0.30).clamp(84., 170.);
        if self
            .state
            .queries
            .show(
                ui,
                "queries",
                &[
                    ("ID", 55.),
                    ("Search or browse", -1.),
                    ("Results", 94.),
                    ("State", 130.),
                ],
                height,
                "Searches and peer listings appear here.",
            )
            .is_some()
            && let Some(id) = self.state.queries.number()
        {
            self.send(Action::Select(id));
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong("Results");
            let id = self.state.results.number();
            let enabled = id.is_some();
            if primary(ui, "Download", enabled)
                && let Some(n) = id
            {
                self.send(Action::Download(n, None));
            }
            if button(ui, "Save as…", enabled)
                && let Some(n) = id
            {
                let name = &self.state.results.current().unwrap()[1];
                let mut dlg = save_as_dialog(self.info.shared.clone(), name);
                dlg.save_file();
                self.picker = Some((Pick::Save(n), dlg));
            }
            if button(ui, "Sources…", enabled)
                && let Some(n) = id
            {
                self.send(Action::Sources(n));
            }
            if button(ui, "Browse source", enabled) {
                let key = self.state.results.current().unwrap()[5].clone();
                self.send(Action::Peer(PeerOp::Browse, key));
            }
            if button(ui, "Details", enabled)
                && let Some(n) = id
            {
                self.send(Action::Result(n));
            }
            for (label, i) in [("Copy URN", 6), ("Copy key", 5)] {
                if button(ui, label, enabled) {
                    ui.ctx()
                        .copy_text(self.state.results.current().unwrap()[i].clone());
                }
            }
            let file = self.state.results.current().map(|r| FileLinks {
                exact: &r[6],
                publisher: Some((&r[5], &r[1])),
            });
            if let Some(choice) = Self::copy_menu(ui, file, false) {
                self.copy_choice(ui, choice);
            }
        });
        let empty = self
            .state
            .queries
            .current()
            .map_or("Select a search to see matching files.", |row| {
                row[4].as_str()
            });
        if self.state.results.show(
            ui,
            "results",
            &[
                ("ID", 55.),
                ("Filename", -2.),
                ("Size", 110.),
                ("Sources", 80.),
                ("Offers", 70.),
                ("From", -1.),
            ],
            ui.available_height(),
            empty,
        ) == Some(true)
            && let Some(n) = self.state.results.number()
        {
            self.send(Action::Result(n));
        }
    }
    pub(super) fn uploads(&mut self, ui: &mut Ui) {
        let uploads = &mut self.state.uploads;
        let mut details = false;
        ui.horizontal(|ui| {
            let selected = uploads.current();
            details = button(ui, "Details", selected.is_some());
            if button(ui, "Copy peer key", selected.is_some())
                && let Some(row) = selected
            {
                ui.ctx().copy_text(row[2].clone());
            }
            ui.colored_label(
                MUTED,
                "Active uploads and the last 100 finished requests this session",
            );
        });
        let double_clicked = uploads.show(
            ui,
            "uploads",
            &[
                ("ID", 52.),
                ("Filename", -1.5),
                ("Peer key", -1.),
                ("State", 120.),
                ("Progress", 85.),
                ("Sent", 96.),
                ("Requested", 103.),
                ("Start (UTC)", 98.),
            ],
            ui.available_height() - 34.,
            "Uploads appear here when a peer requests one of your files.",
        ) == Some(true);
        if let Some(row) = uploads.current() {
            ui.add(Label::new(format!("Peer  {}", row[2])).truncate())
                .on_hover_text(&row[2]);
            if details || double_clicked {
                self.dialog = Some(Dialog::Details(
                    format!("Upload {}", row[0]),
                    row[8].clone(),
                ));
            }
        } else {
            ui.colored_label(
                MUTED,
                "Sent means the stream accepted the bytes. Acknowledged means the peer’s transport confirmed receipt.",
            );
        }
    }
    pub(super) fn downloads(&mut self, ui: &mut Ui) {
        let mut action = None;
        if !self.online() && !self.state.jobs.rows.is_empty() {
            ui.label("Review the shared folder above and click Start to continue downloads.");
        }
        ui.horizontal(|ui| {
            let job = self.state.jobs.current();
            let pending = job.and_then(|j| self.state.pending.iter().find(|p| p.id == j[0]));
            let retry = pending.is_some_and(|p| matches!(p.state, LookupState::Retry { .. }));
            for (label, op) in [
                ("Pause", JobOp::Pause),
                (if retry { "Retry now" } else { "Resume" }, JobOp::Resume),
                ("Remove", JobOp::Remove),
                ("Details", JobOp::Details),
            ] {
                let enabled = if let Some(p) = pending {
                    match op {
                        JobOp::Pause => !p.paused,
                        JobOp::Resume => p.paused || retry,
                        _ => true,
                    }
                } else {
                    self.online() && job.is_some()
                };
                if button(ui, label, enabled) {
                    action = Some(op);
                }
            }
            let source = job.and_then(|row| {
                row.get(10)
                    .filter(|key| !key.is_empty())
                    .map(|key| (key.as_str(), row[11].as_str()))
            });
            let file = job.map(|row| FileLinks {
                exact: &row[9],
                publisher: source,
            });
            let choice = Self::copy_menu(ui, file, false);
            if pending.is_none()
                && button(ui, "Copy path", job.is_some())
                && let Some(j) = job
            {
                ui.ctx().copy_text(j[7].clone());
            }
            if let Some((peer, name)) = source
                && ui
                    .button("Check for updates")
                    .on_hover_text(format!("Check {name} on {peer}"))
                    .clicked()
                && let Ok(key) = hypertella::config::key(peer)
            {
                self.send(Action::Open(Link::Latest(key, name.to_owned())));
            }
            if let Some(link) = choice {
                self.copy_choice(ui, link);
            }
        });
        if self.state.jobs.show(
            ui,
            "jobs",
            &[
                ("ID", 58.),
                ("Filename", -1.),
                ("State", 145.),
                ("Progress", 90.),
                ("Received", 103.),
                ("Size", 100.),
                ("Sources", 76.),
            ],
            ui.available_height() - 34.,
            "Select a search result and choose Download to start a transfer.",
        ) == Some(true)
            && (self.online()
                || self
                    .state
                    .pending
                    .iter()
                    .any(|p| Some(&p.id) == self.state.jobs.selected.as_ref()))
        {
            action = Some(JobOp::Details);
        }
        if let Some(j) = self.state.jobs.current() {
            let note = format!("{}   {}", j[7], j[8]);
            ui.add(Label::new(&note).truncate()).on_hover_text(note);
            if let Some(op) = action {
                let a = Action::Job(op, j[0].clone());
                match op {
                    JobOp::Remove if self.state.pending.iter().any(|p| p.id == j[0]) => {
                        self.send(a)
                    }
                    JobOp::Remove => {
                        self.dialog = Some(Dialog::Confirm(
                            "Remove download?",
                            format!(
                                "{}\nUnfinished files will be deleted. Completed files stay on disk.",
                                j[1]
                            ),
                            a,
                        ))
                    }
                    JobOp::Resume if j[2] == "verification_failed" => {
                        self.dialog = Some(Dialog::Confirm(
                            "Restart download?",
                            "This discards the file that failed verification.".into(),
                            a,
                        ))
                    }
                    _ => self.send(a),
                }
            }
        }
    }
    pub(super) fn peers(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let enter = field(ui, &mut self.state.peer, "Public key or peer ID", 467.);
            let enabled = self.online() && !self.state.peer.trim().is_empty();
            for (name, op) in [
                ("Connect", PeerOp::Connect),
                ("Browse", PeerOp::Browse),
                ("Resolve", PeerOp::Resolve),
                ("Block", PeerOp::Block),
                ("Unblock", PeerOp::Unblock),
            ] {
                if button(ui, name, enabled) || (enabled && enter && op == PeerOp::Connect) {
                    let action = Action::Peer(op, self.state.peer.clone());
                    if op == PeerOp::Block {
                        self.dialog = Some(Dialog::Confirm(
                            "Block this peer?",
                            self.state.peer.clone(),
                            action,
                        ));
                    } else {
                        self.send(action);
                    }
                }
            }
        });
        if let Some(double) = self.state.peers.show(
            ui,
            "connected",
            &[
                ("ID", 65.),
                ("Role", 110.),
                ("Direction", 94.),
                ("Public key", -1.),
            ],
            ui.available_height() * 0.55,
            "No peers connected.",
        ) {
            self.state.peer = self.state.peers.current().unwrap()[3].clone();
            self.state.blocked.selected = None;
            if double {
                self.send(Action::Peer(PeerOp::Browse, self.state.peer.clone()));
            }
        }
        ui.horizontal(|ui| {
            ui.strong("Blocked peers");
            if button(ui, "Copy key", !self.state.peer.is_empty()) {
                ui.ctx().copy_text(self.state.peer.clone());
            }
            copy_peer_link(ui, &self.state.peer);
        });
        if self
            .state
            .blocked
            .show(
                ui,
                "blocked",
                &[("Public key", -1.)],
                ui.available_height(),
                "No blocked peers.",
            )
            .is_some()
        {
            self.state.peer = self.state.blocked.selected.clone().unwrap();
            self.state.peers.selected = None;
        }
    }
    pub(super) fn shares(&mut self, ui: &mut Ui) {
        let enabled = self.online();
        ui.horizontal(|ui| {
            let enter = field(ui, &mut self.state.filter, "Filter by filename", 455.);
            if button(ui, "Filter", enabled) || (enter && enabled) {
                self.filter(0);
            }
            if button(ui, "Reset", enabled) {
                self.state.filter.clear();
                self.filter(0);
            }
            if button(ui, "Rescan", enabled) {
                self.send(Action::Rescan);
            }
            if button(ui, "Copy URN", self.state.shares.current().is_some()) {
                ui.ctx()
                    .copy_text(self.state.shares.current().unwrap()[3].clone());
            }
            let file = self.state.shares.current().map(|r| FileLinks {
                exact: &r[3],
                publisher: Some((&self.state.key, &r[1])),
            });
            if let Some(choice) = Self::copy_menu(ui, file, true) {
                self.copy_choice(ui, choice);
            }
        });
        self.state.shares.show(
            ui,
            "files",
            &[
                ("#", 65.),
                ("Filename", -2.),
                ("Size", 110.),
                ("SHA-256 URN", -3.),
            ],
            ui.available_height() - 42.,
            if enabled {
                "No matching files."
            } else {
                "Start to index your shared folder."
            },
        );
        ui.horizontal(|ui| {
            let page = self.state.page;
            let pages = self.state.total.div_ceil(PAGE_SIZE).max(1);
            if button(ui, "Previous", page > 0) {
                self.filter(page - 1);
            }
            if button(ui, "Next", page + 1 < pages) {
                self.filter(page + 1);
            }
            ui.label(format!(
                "Page {} of {}    ·    {} files",
                page + 1,
                pages,
                self.state.total
            ));
            if ui.button("Copy folder path").clicked() {
                ui.ctx().copy_text(self.info.shared.display().to_string());
            }
        });
    }
    fn filter(&mut self, page: usize) {
        self.state.shares.selected = None;
        self.send(Action::Filter(self.state.filter.clone(), page));
    }

    pub(super) fn diagnostics(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.strong("Public key");
            if self.online() {
                ui.monospace(&self.state.key);
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(self.state.key.clone());
                }
                copy_peer_link(ui, &self.state.key);
            } else {
                ui.label("Start to view your key and routing activity.");
            }
        });
        if let Some(s) = &self.state.status {
            ui.columns(5, |cols| {
                for (ui, (name, n)) in cols.iter_mut().zip([
                    ("Route occupancy", format!("{}%", s.route_occupancy)),
                    ("Queries sent", s.stats.sent.to_string()),
                    ("Filtered", s.stats.filtered.to_string()),
                    ("Dropped", s.stats.dropped.to_string()),
                    ("Duplicates", s.stats.duplicates.to_string()),
                ]) {
                    ui.colored_label(MUTED, name);
                    ui.heading(n);
                }
            });
            ui.label(format!(
                "{} ultrapeers    ·    {} leaves    ·    {} downloads",
                s.ultrapeers, s.leaves, s.downloads
            ));
        }
        ui.horizontal(|ui| {
            ui.strong("Event log");
            if ui.button("Copy log").clicked() {
                ui.ctx()
                    .copy_text(self.state.log.make_contiguous().join("\n"));
            }
            if ui.button("Clear").clicked() {
                self.state.log.clear();
            }
            ui.checkbox(&mut self.follow, "Follow events");
        });
        Frame::new()
            .fill(Color32::from_rgb(26, 46, 60))
            .inner_margin(10)
            .corner_radius(3)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ScrollArea::vertical()
                    .stick_to_bottom(self.follow)
                    .show(ui, |ui| {
                        for line in &self.state.log {
                            ui.label(
                                RichText::new(line)
                                    .monospace()
                                    .color(Color32::from_rgb(222, 239, 242)),
                            );
                        }
                    });
            });
    }

    pub(super) fn profile(&mut self, ui: &mut Ui) {
        let loaded = !self.info.path.as_os_str().is_empty();
        let offline = !self.online();
        ui.horizontal(|ui| {
            ui.strong("Profile");
            if button(ui, "Open…", offline && !self.dirty()) {
                let mut dlg = FileDialog::new();
                dlg.pick_file();
                self.picker = Some((Pick::Profile, dlg));
            }
            if button(ui, "New…", offline && !self.dirty()) {
                let mut dlg = FileDialog::new();
                dlg.pick_directory();
                self.picker = Some((Pick::New, dlg));
            }
            ui.add(Label::new(self.info.path.display().to_string()).truncate());
        });
        ui.add(
            Label::new(format!(
                "{}    ·    Incomplete files in {}",
                if self.info.custom {
                    "Custom bootstrap"
                } else {
                    "Public HyperDHT"
                },
                self.info.partial.display()
            ))
            .truncate(),
        );
        ui.add_enabled_ui(offline && loaded, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Shared folder");
                field(ui, &mut self.settings.folder, "downloads", 305.);
                if ui.button("Choose…").clicked() {
                    let mut dlg = FileDialog::new().initial_directory(self.info.shared.clone());
                    dlg.pick_directory();
                    self.picker = Some((Pick::Folder, dlg));
                }
                ui.strong("Role");
                ComboBox::from_id_salt("role")
                    .selected_text(format!("{:?}", self.settings.mode))
                    .show_ui(ui, |ui| {
                        use hypertella::Mode::*;
                        for mode in [Auto, Leaf, Ultra] {
                            ui.selectable_value(&mut self.settings.mode, mode, format!("{mode:?}"));
                        }
                    });
            });
            ui.horizontal(|ui| {
                ui.strong("Advanced JSON");
                if primary(ui, "Save settings", self.dirty()) {
                    self.send(Action::Apply(self.settings.clone()));
                }
                if button(ui, "Revert", self.dirty()) {
                    self.settings = self.info.settings.clone();
                    self.note("Changes discarded", false);
                }
                if !offline {
                    ui.label("Stop the client before editing.");
                }
            });
            ScrollArea::vertical().show(ui, |ui| {
                ui.add(
                    TextEdit::multiline(&mut self.settings.json)
                        .code_editor()
                        .desired_width(f32::INFINITY),
                );
            });
        });
    }
}

#[test]
fn save_as_suggests_only_a_filename() {
    let folder = PathBuf::from("chosen folder");
    for (offered, expected) in [
        ("album/track.mp3", "album_track.mp3"),
        (r"C:\music\track.mp3", "C__music_track.mp3"),
        ("..", "_"),
        ("aux.txt", "_aux.txt"),
        ("Café au lait.flac", "Café au lait.flac"),
    ] {
        let mut dialog = save_as_dialog(folder.clone(), offered);
        let config = dialog.config_mut();
        assert_eq!(config.initial_directory, folder);
        assert_eq!(config.default_file_name, expected);
    }
}

fn copy_peer_link(ui: &mut Ui, key: &str) {
    let peer = hypertella::config::key(key);
    if button(ui, "Copy peer link", peer.is_ok())
        && let Ok(peer) = peer
    {
        ui.ctx().copy_text(Link::Peer(peer).to_string());
    }
}
