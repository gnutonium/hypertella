//! Desktop shell. The client runs only after Start and shuts down before exit.
mod fonts;
mod instance;
mod link_menu;
#[cfg(target_os = "macos")]
mod macos;
mod panels;
mod register;
pub use register::register;
#[cfg(target_os = "linux")]
mod tray;
mod widgets;
mod worker;

use crate::links::Link;
use anyhow::{Context as _, Result};
use eframe::egui::{self, *};
use egui_file_dialog::FileDialog;
use std::{
    collections::VecDeque,
    env,
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
    time::Duration,
};
use widgets::*;
use worker::{Action, Info, Settings, Update};

pub fn desktop_available() -> bool {
    !cfg!(target_os = "linux")
        || ["DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
            .iter()
            .any(|key| env::var_os(key).is_some_and(|v| !v.is_empty()))
}

fn data_home() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    let base = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|p| p.join(".local/share")));
    #[cfg(target_os = "macos")]
    let base = std::env::home_dir().map(|p| p.join("Library/Application Support"));
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let base = std::env::home_dir();
    base.context("No user data directory")
}

pub fn launch(file: Option<PathBuf>, link: Option<Link>) -> Result<()> {
    let base = data_home()?.join("hypertella");
    let path = file.unwrap_or_else(|| base.join("hypertella.json"));
    let Some(instance) = instance::Instance::acquire(&base, &path, link.as_ref())? else {
        return Ok(());
    };
    anyhow::ensure!(
        desktop_available(),
        "Opening a link requires a running desktop or a display"
    );
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
        let mut ids = [0u32; 2];
        // SAFETY: detach only the private console created by Explorer.
        unsafe {
            if GetConsoleProcessList(ids.as_mut_ptr(), 2) == 1 {
                FreeConsole();
            }
        }
    }
    let opts = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([1000., 660.])
            .with_min_inner_size([800., 500.])
            .with_icon(icon()),
        ..Default::default()
    };
    let (tx, commands) = mpsc::sync_channel(32);
    let (updates, rx) = mpsc::sync_channel(64);
    if let Some(link) = link {
        tx.try_send(Action::Open(link))
            .map_err(|_| anyhow::anyhow!("Cannot queue link"))?;
    }
    #[cfg(target_os = "macos")]
    let urls = tx.clone();
    let worker = thread::spawn(move || worker::run(path, commands, updates, Some(instance)));
    let create: eframe::AppCreator<'static> = Box::new(move |cc| {
        cc.egui_ctx.set_fonts(fonts::definitions());
        configure(&cc.egui_ctx);
        Ok(Box::new(Desktop {
            tx,
            rx,
            state: State::default(),
            follow: true,
            tab: Tab::Search,
            settings: Settings::default(),
            info: Info::default(),
            busy: false,
            waiting: vec![],
            checking: false,
            notice: "Choose a shared folder in Profile or click Start.".into(),
            error: false,
            dialog: None,
            picker: None,
            #[cfg(target_os = "linux")]
            tray: tray::Tray::new(cc),
        }))
    });
    #[cfg(target_os = "macos")]
    let result = macos::run(opts, create, urls);
    #[cfg(not(target_os = "macos"))]
    let result = eframe::run_native("Hypertella", opts, create);
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("Client worker panicked"))??;
    result.map_err(|e| anyhow::anyhow!("Could not open the desktop. Try --cli. {e}"))
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Search,
    Downloads,
    Uploads,
    Peers,
    Shares,
    Diagnostics,
    Profile,
}

enum Dialog {
    OpenLink { text: String, focus: bool },
    Confirm(&'static str, String, Action),
    Details(String, String),
    Sources(Table),
}
enum Pick {
    Profile,
    New,
    Folder,
    Save(u64),
}

#[derive(Default)]
struct State {
    key: String,
    status: Option<hypertella::Status>,
    log: VecDeque<String>,
    text: String,
    queries: Table,
    results: Table,
    jobs: Table,
    pending: Vec<hypertella::downloads::PendingDownload>,
    uploads: Table,
    uploads_seen: u64,
    peer: String,
    peers: Table,
    blocked: Table,
    filter: String,
    page: usize,
    total: usize,
    shares: Table,
}

struct Desktop {
    tx: SyncSender<Action>,
    rx: Receiver<Update>,
    state: State,
    tab: Tab,
    settings: Settings,
    info: Info,
    notice: String,
    error: bool,
    busy: bool,
    waiting: Vec<String>,
    checking: bool,
    follow: bool,
    dialog: Option<Dialog>,
    picker: Option<(Pick, FileDialog)>,
    #[cfg(target_os = "linux")]
    tray: Option<tray::Tray>,
}

impl Desktop {
    fn send(&mut self, a: Action) {
        let lifecycle = a.lifecycle();
        if self.tx.try_send(a).is_err() {
            self.note("Client busy. Try again in a moment.", true);
        } else if lifecycle {
            self.busy = true;
        }
    }
    fn switch(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.send(Action::Tab(tab));
        }
    }
    fn log(&mut self, line: String) {
        if self.state.log.len() >= 500 {
            self.state.log.pop_front();
        }
        self.state.log.push_back(line);
    }
    fn note(&mut self, msg: impl Into<String>, error: bool) {
        self.notice = msg.into();
        self.error = error;
        self.log(self.notice.clone());
    }
    fn online(&self) -> bool {
        !self.state.key.is_empty()
    }
    fn dirty(&self) -> bool {
        self.settings != self.info.settings
    }
    fn update_data(&mut self, update: Update, ctx: &egui::Context) {
        use Update::*;
        match update {
            Activate => {
                #[cfg(target_os = "linux")]
                if let Some(tray) = &mut self.tray {
                    tray.restored();
                }
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
            Waiting(links, checking) => {
                self.waiting = links;
                self.checking = checking;
            }
            ShareLink(link) => {
                ctx.copy_text(link);
                self.note(
                    "Link copied. It follows the latest file with this name.",
                    false,
                );
            }
            Profile(info) => {
                if !self.info.path.as_os_str().is_empty() && info.path != self.info.path {
                    self.state = State::default();
                }
                self.settings = info.settings.clone();
                self.info = info;
                self.note("Ready to start", false);
            }
            Ready => self.busy = false,
            Online(key) => {
                self.state.key = key;
                self.note("Client started", false);
            }
            Offline => {
                let log = std::mem::take(&mut self.state.log);
                self.state = State {
                    log,
                    ..Default::default()
                };
                self.note("Stopped", false);
            }
            Error(msg) => self.note(msg, true),
            Alert(msg) => {
                self.notice = msg;
                self.error = true;
            }
            Notice(msg) => self.note(msg, false),
            Log(lines) => {
                for line in lines {
                    self.log(line);
                }
            }
            Status(st) => self.state.status = Some(st),
            Sources(rows) => {
                let selected = rows.first().map(|row| row[0].clone());
                self.dialog = Some(Dialog::Sources(Table {
                    selected,
                    rows,
                    ..Default::default()
                }));
            }
            Details(label, body) => self.dialog = Some(Dialog::Details(label, body)),
            Selected(id) => {
                self.switch(Tab::Search);
                self.state.queries.selected = id.map(|n| n.to_string());
                self.state.queries.reveal = id.is_some();
                self.state.results = Table::default();
                self.note(
                    if let Some(id) = id {
                        format!("Search {id}")
                    } else {
                        "Search closed".into()
                    },
                    false,
                );
            }
            Queries(rows) => self.state.queries.replace(rows),
            Results(rows) => self.state.results.replace(rows),
            Jobs(rows, pending) => {
                self.state.pending = pending;
                self.state.jobs.replace(rows);
            }
            Uploads(rows, started) => {
                self.state.uploads.replace(rows);
                if self.tab == Tab::Uploads {
                    self.state.uploads_seen = started;
                }
            }
            Queued(id) => {
                self.switch(Tab::Downloads);
                self.note(format!("Download {id}"), false);
                self.state.jobs.selected = Some(id);
                self.state.jobs.reveal = true;
            }
            Peers(peers, blocked) => {
                self.state.peers.replace(peers);
                self.state.blocked.replace(blocked);
            }
            Resolved(key) => self.state.peer = key,
            Shares(rows, page, total) => {
                self.state.shares.replace(rows);
                self.state.page = page;
                self.state.total = total;
            }
        }
    }
    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            logo(ui);
            ui.label(RichText::new("Hypertella").size(22.).strong());
            ui.add_space(9.);
            let online = self.online();
            let color = if online { ACCENT } else { MUTED };
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(9.), Sense::hover());
            ui.painter().circle_filled(dot.center(), 4., color);
            ui.colored_label(color, if online { "Online" } else { "Offline" });
            if let Some(s) = &self.state.status {
                let peers = s.ultrapeers + s.leaves;
                ui.label(format!(
                    "{}    ·    {peers} peer{}    ·    {} file{}",
                    worker::role(s.ultra),
                    if peers == 1 { "" } else { "s" },
                    s.shares,
                    if s.shares == 1 { "" } else { "s" }
                ));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let enabled = !self.busy && !self.info.path.as_os_str().is_empty() && !self.dirty();
                if primary(ui, if online { "Stop" } else { "Start" }, enabled) {
                    self.send(if online {
                        Action::Stop
                    } else {
                        Action::Start(self.info.shared.clone())
                    });
                }
                if button(ui, "Save", online && !self.busy) {
                    self.send(Action::Save);
                }
                let shortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
                let enabled = !self.busy && self.dialog.is_none() && self.picker.is_none();
                if ui
                    .add_enabled(enabled, Button::new("Open link…"))
                    .on_hover_text(ui.ctx().format_shortcut(&shortcut))
                    .clicked()
                    || (enabled && ui.input_mut(|i| i.consume_shortcut(&shortcut)))
                {
                    self.dialog = Some(Dialog::OpenLink {
                        text: String::new(),
                        focus: true,
                    });
                }
            });
        });
        ui.horizontal(|ui| {
            ui.colored_label(
                MUTED,
                if self.online() {
                    "Sharing"
                } else {
                    "Shared folder"
                },
            );
            let path = self.info.shared.display().to_string();
            let label = std::env::home_dir()
                .and_then(|home| self.info.shared.strip_prefix(home).ok())
                .map(|p| format!("~/{}", p.display()));
            if ui
                .add(
                    Label::new(label.as_deref().unwrap_or(&path))
                        .truncate()
                        .sense(Sense::click()),
                )
                .on_hover_text("Copy folder path")
                .clicked()
            {
                ui.ctx().copy_text(path);
                self.note("Folder path copied", false);
            }
        });
        ui.add_space(5.);
        if let Some(first) = self.waiting.first() {
            let more = self.waiting.len() - 1;
            let suffix = if more > 0 {
                format!(" (+{more})")
            } else {
                String::new()
            };
            let message = format!("{first}{suffix}");
            ui.horizontal(|ui| {
                ui.strong(if !self.online() {
                    "Waiting for Start"
                } else if self.checking {
                    "In progress"
                } else {
                    "Waiting for peers"
                });
                if ui
                    .button(if more > 0 { "Cancel all" } else { "Cancel" })
                    .clicked()
                {
                    self.send(Action::CancelLinks);
                }
                ui.add(Label::new(message).truncate())
                    .on_hover_text(self.waiting.join("\n"));
            });
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            let y = ui.cursor().top() + 32.;
            ui.painter().hline(ui.max_rect().x_range(), y, (1., BORDER));
            let uploads = match &self.state.status {
                Some(s) if s.active_uploads > 0 => format!("Uploads ({})", s.active_uploads),
                Some(s) if s.uploads_started > self.state.uploads_seen => "Uploads  •".into(),
                _ => "Uploads".into(),
            };
            let tabs = [
                (Tab::Search, "Search"),
                (Tab::Downloads, "Downloads"),
                (Tab::Uploads, uploads.as_str()),
                (Tab::Peers, "Peers"),
                (Tab::Shares, "Shares"),
                (Tab::Diagnostics, "Diagnostics"),
                (Tab::Profile, "Profile"),
            ];
            let width = ((ui.available_width() - 3. * (tabs.len() - 1) as f32) / tabs.len() as f32)
                .min(112.);
            for (tab, label) in tabs {
                if tab_button(ui, label, tab == self.tab, width) {
                    self.switch(tab);
                }
            }
        });
    }
    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some((_, dlg)) = &mut self.picker {
            dlg.update(ctx);
            if let Some(path) = dlg.take_picked() {
                match self.picker.take().unwrap().0 {
                    Pick::Profile => self.send(Action::Load(path)),
                    Pick::New => self.send(Action::Load(path.join("hypertella.json"))),
                    Pick::Folder => self.settings.folder = path.display().to_string(),
                    Pick::Save(id) => {
                        let existing = path.exists();
                        let action = Action::Download(id, Some(path));
                        if existing {
                            let warning = "Removing this job deletes the file. Retrying after failed verification clears its contents.";
                            self.dialog = Some(Dialog::Confirm(
                                "Resume from this file?",
                                warning.into(),
                                action,
                            ));
                        } else {
                            self.send(action);
                        }
                    }
                }
            } else if !matches!(dlg.state(), egui_file_dialog::DialogState::Open) {
                self.picker = None;
            }
        }
        if let Some(dialog) = &mut self.dialog {
            let mut choice = None;
            let mut accept = false;
            let modal = Modal::new(Id::new("dialog")).show(ctx, |ui| {
                ui.set_width(480.);
                match dialog {
                    Dialog::OpenLink { text, focus } => {
                        choice = panels::open_link(ui, text, focus).map(Action::Open);
                    }
                    Dialog::Sources(table) => {
                        ui.set_width(675.);
                        ui.heading("Names and sources");
                        ui.label("Offers from all open searches and listings. Select a name to save a separate copy.");
                        let columns = [("ID", 58.), ("Filename", -1.), ("Source", -1.), ("Hops", 58.)];
                        table.show(ui, "source-list", &columns, 225., "No sources");
                        ui.horizontal(|ui| {
                            if let Some(id) = table.number() {
                                if primary(ui, "Download copy", true) {
                                    choice = Some(Action::Copy(id));
                                }
                                if ui.button("Details").clicked() {
                                    choice = Some(Action::Result(id));
                                }
                            }
                            if let Some(row) = table.current() {
                                if ui.button("Browse source").clicked() {
                                    choice = Some(Action::Peer(worker::PeerOp::Browse, row[2].clone()));
                                }
                                if ui.button("Copy key").clicked() {
                                    ctx.copy_text(row[2].clone());
                                }
                                if ui.button("Find more sources")
                                    .on_hover_text("Search the network for this SHA-256")
                                    .clicked()
                                {
                                    choice = Some(Action::Search(row[4].clone()));
                                }
                            }
                            if ui.button("Close").clicked() {
                                ui.close();
                            }
                        });
                    }
                    Dialog::Confirm(title, msg, _) => {
                        ui.heading(*title);
                        ui.label(msg.as_str());
                        ui.horizontal(|ui| {
                            if ui.button("Cancel").clicked() {
                                ui.close();
                            }
                            accept = primary(ui, "Continue", true);
                        });
                    }
                    Dialog::Details(title, body) => {
                        ui.set_width(610.);
                        ui.heading(title.as_str());
                        ScrollArea::vertical()
                            .max_height(ctx.content_rect().height() * 0.65)
                            .show(ui, |ui| {
                                ui.monospace(body.as_str());
                            });
                        ui.horizontal(|ui| {
                            if ui.button("Copy").clicked() {
                                ctx.copy_text(body.clone());
                            }
                            if ui.button("Close").clicked() {
                                ui.close();
                            }
                        });
                    }
                }
            });
            if accept && let Some(Dialog::Confirm(_, _, action)) = self.dialog.take() {
                self.send(action);
            }
            if let Some(action) = choice {
                self.dialog = None;
                self.send(action);
            }
            if modal.should_close() {
                self.dialog = None;
            }
        }
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        for _ in 0..64 {
            match self.rx.try_recv() {
                Ok(update) => self.update_data(update, ctx),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.note("Client worker stopped", true);
                    break;
                }
            }
        }
        ctx.request_repaint_after(Duration::from_millis(if self.busy { 50 } else { 250 }));
        #[cfg(target_os = "linux")]
        if let Some(t) = &mut self.tray {
            t.poll(ctx);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Q)) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::R)) {
            self.send(Action::Refresh);
        }
        if self.online() && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) {
            self.send(Action::Save);
        }
        TopBottomPanel::top("header")
            .frame(Frame::new().fill(BG).inner_margin(Margin {
                left: 16,
                right: 16,
                top: 12,
                bottom: 0,
            }))
            .show(ctx, |ui| self.header(ui));
        TopBottomPanel::bottom("status")
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 6)))
            .show(ctx, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Refresh").clicked() {
                        self.send(Action::Refresh);
                    }
                    if let Some(scan) = self
                        .state
                        .status
                        .as_ref()
                        .and_then(|s| s.scan_progress.as_deref())
                    {
                        ui.label(scan);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let (msg, color) = if self.dirty() && !self.error {
                            ("Save or revert your changes in Profile.", MUTED)
                        } else {
                            (self.notice.as_str(), if self.error { ERROR } else { MUTED })
                        };
                        ui.add(Label::new(RichText::new(msg).color(color)).truncate())
                            .on_hover_text(msg);
                    });
                });
            });
        CentralPanel::default()
            .frame(Frame::new().fill(Color32::WHITE).inner_margin(16))
            .show(ctx, |ui| {
                ui.add_enabled_ui(!self.busy, |ui| match self.tab {
                    Tab::Search => self.search(ui),
                    Tab::Downloads => self.downloads(ui),
                    Tab::Uploads => self.uploads(ui),
                    Tab::Peers => self.peers(ui),
                    Tab::Shares => self.shares(ui),
                    Tab::Diagnostics => self.diagnostics(ui),
                    Tab::Profile => self.profile(ui),
                });
            });
        self.dialogs(ctx);
    }
}
