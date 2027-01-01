//! All blocking client requests, profile IO and catalog filtering stay off the UI thread.
mod links;
use super::{Tab, instance::Instance};
use crate::links::Link;
use anyhow::{Context, Result, bail, ensure};
use hypertella::{Client, Config, Event, Mode, Profile, Request, Status, wire::urn};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, RecvTimeoutError, SyncSender},
    time::{Duration, Instant},
};

#[derive(Default, Clone, PartialEq)]
pub struct Settings {
    pub folder: String,
    pub mode: Mode,
    pub json: String,
}

impl Settings {
    fn config(self) -> Result<Config> {
        let mut value: serde_json::Value = serde_json::from_str(&self.json)?;
        let fields = value
            .as_object_mut()
            .context("Expected a settings object")?;
        ensure!(
            !fields.contains_key("mode") && !fields.contains_key("downloadsDir"),
            "Use the role and shared folder controls above"
        );
        fields.insert("mode".into(), serde_json::to_value(self.mode)?);
        fields.insert("downloadsDir".into(), self.folder.into());
        let cfg: Config = serde_json::from_value(value.clone())?;
        let normalized = serde_json::to_value(&cfg)?;
        for k in value.as_object().unwrap().keys() {
            ensure!(
                normalized.get(k).is_some()
                    || matches!(k.as_str(), "bootstrap" | "maxUltrapeerConnections"),
                "Unknown setting: {k}"
            );
        }
        Ok(cfg)
    }
}

#[derive(Default)]
pub struct Info {
    pub path: PathBuf,
    pub shared: PathBuf,
    pub partial: PathBuf,
    pub settings: Settings,
    pub custom: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum PeerOp {
    Connect,
    Browse,
    Block,
    Unblock,
    Resolve,
}
#[derive(Clone, Copy, PartialEq)]
pub enum JobOp {
    Pause,
    Resume,
    Remove,
    Details,
}

pub enum Action {
    Open(Link),
    CancelLinks,
    Load(PathBuf),
    Apply(Settings),
    Start(PathBuf),
    Stop,
    Save,
    Refresh,
    Tab(Tab),
    Search(String),
    Clear(u64),
    Select(u64),
    Result(u64),
    Sources(u64),
    Copy(u64),
    Download(u64, Option<PathBuf>),
    Peer(PeerOp, String),
    Job(JobOp, String),
    Rescan,
    Filter(String, usize),
}

pub type Row = Vec<String>;

fn empty_results(search: &hypertella::SearchInfo) -> String {
    if let Some(error) = &search.error {
        return error.clone();
    }
    if let Some(attempt) = search.link_attempt {
        let kind = if search.queries_sent.is_some() {
            "Searching"
        } else {
            "Requesting file list"
        };
        return format!(
            "{kind}…  Attempt {attempt} of {}",
            hypertella::policy::LINK_ATTEMPTS
        );
    }
    match (search.queries_sent, search.status) {
        (None, "complete") => "This peer returned an empty file list.".into(),
        (Some(0), "active") => "No queries sent yet.".into(),
        (Some(0), _) => "No queries were sent.".into(),
        (Some(_), "active") => "Waiting for matching files…".into(),
        _ => "No matching files returned.".into(),
    }
}

pub enum Update {
    Activate,
    Waiting(Vec<String>),
    Profile(Info),
    Online(String),
    Offline,
    Ready,
    Status(Status),
    Notice(String),
    Error(String),
    // The corresponding event already has its own Diagnostics entry.
    Alert(String),
    Log(Vec<String>),
    Details(String, String),
    Selected(Option<u64>),
    Queries(Vec<Row>),
    Results(Vec<Row>),
    Sources(Vec<Row>),
    Jobs(Vec<Row>, Vec<hypertella::downloads::PendingDownload>),
    Uploads(Vec<Row>, u64),
    Queued(String),
    Peers(Vec<Row>, Vec<Row>),
    Resolved(String),
    Shares(Vec<Row>, usize, usize),
}

pub const PAGE_SIZE: usize = 200;
macro_rules! row {
    ($($field:expr),* $(,)?) => { vec![$(($field).to_string()),*] }
}

struct Worker {
    links: Vec<Link>,
    store_path: Option<PathBuf>,
    tx: SyncSender<Update>,
    path: PathBuf,
    client: Option<Client>,
    ignored_events: Vec<String>,
    browsing: Vec<Request<u64>>,
    tab: Tab,
    query: Option<u64>,
    page: usize,
    filter: String,
    shares_dirty: bool,
    last_results: Option<(u64, usize)>,
}

pub fn role(ultra: bool) -> &'static str {
    if ultra { "Ultrapeer" } else { "Leaf" }
}

fn size(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64 / 1024.;
    for unit in ["KiB", "MiB", "GiB", "TiB"] {
        if value < 1024. || unit == "TiB" {
            return format!("{value:.1} {unit}");
        }
        value /= 1024.;
    }
    unreachable!()
}

fn download_row(j: hypertella::DownloadInfo) -> Row {
    let pct = if j.file_size > 0 {
        100. * j.bytes_completed as f64 / j.file_size as f64
    } else if j.status == "complete" {
        100.
    } else {
        0.
    };
    vec![
        j.id,
        j.file_name,
        j.status,
        format!("{pct:.1}%"),
        size(j.bytes_completed),
        size(j.file_size),
        j.sources.to_string(),
        j.dest_path.display().to_string(),
        j.error.unwrap_or_default(),
        Link::File(j.sha256).to_string(),
    ]
}

fn upload_row(u: &hypertella::Upload) -> Row {
    use hypertella::UploadState;
    let state = match u.state {
        UploadState::Sending => "sending",
        UploadState::Sent => "sent",
        UploadState::Acknowledged => "acknowledged",
        UploadState::Interrupted => "interrupted",
    };
    let progress = if u.requested > 0 {
        format!("{:.1}%", 100. * u.sent as f64 / u.requested as f64)
    } else if matches!(u.state, UploadState::Sent | UploadState::Acknowledged) {
        "100%".into()
    } else {
        "0%".into()
    };
    let started = humantime::format_rfc3339_seconds(u.started).to_string();
    let ended = u
        .finished
        .map(|t| humantime::format_rfc3339_seconds(t).to_string())
        .unwrap_or_else(|| "In progress".into());
    let key = hex::encode(u.peer);
    let details = format!(
        "{}\nPeer  {key}\n\nState      {state}\nStarted    {started}\nFinished   {ended}\nFile size  {} bytes\nRequested  {} bytes from offset {}\nSent       {} bytes",
        u.file_name, u.file_size, u.requested, u.offset, u.sent
    );
    row![
        u.id,
        u.file_name,
        key,
        state,
        progress,
        size(u.sent),
        size(u.requested),
        &started[11..19],
        details
    ]
}

pub fn run(
    path: PathBuf,
    rx: Receiver<Action>,
    tx: SyncSender<Update>,
    instance: Option<Instance>,
) -> Result<()> {
    let mut app = Worker {
        links: Vec::new(),
        store_path: None,
        tx,
        path,
        client: None,
        ignored_events: vec![],
        browsing: vec![],
        tab: Tab::Search,
        query: None,
        page: 0,
        filter: String::new(),
        shares_dirty: true,
        last_results: None,
    };
    if let Err(e) = app.load(&app.path.clone()) {
        app.error(e);
    }
    let mut next = Instant::now();
    let mut inbox = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(action) => {
                let lifecycle = action.lifecycle();
                if let Err(e) = app.action(action) {
                    app.error(e);
                }
                if lifecycle {
                    app.send(Update::Ready);
                }
                next = Instant::now();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if let Some(instance) = &instance
            && Instant::now() >= inbox
        {
            inbox = Instant::now() + Duration::from_millis(250);
            match instance.read() {
                Ok(messages) => {
                    for message in messages {
                        app.send(Update::Activate);
                        if let Some(link) = message {
                            app.open(link);
                            next = Instant::now();
                        }
                    }
                }
                Err(e) => {
                    app.error(e);
                    inbox += Duration::from_secs(10);
                }
            }
        }
        if app.client.is_none() {
            continue;
        }
        if let Err(e) = app.poll() {
            app.error(e);
            if let Err(e) = app.stop() {
                app.error(e)
            }
            continue;
        }
        if Instant::now() >= next {
            next = Instant::now() + Duration::from_secs(1);
            if let Err(e) = app.snapshot() {
                app.error(e)
            }
        }
    }
    if let Some(c) = app.client {
        c.shutdown()?
    }
    Ok(())
}

impl Action {
    pub fn lifecycle(&self) -> bool {
        matches!(
            self,
            Self::Start(_) | Self::Stop | Self::Load(_) | Self::Apply(_)
        )
    }
}

impl Worker {
    fn send(&self, msg: Update) {
        let _ = self.tx.send(msg);
    }
    fn error(&self, e: anyhow::Error) {
        self.send(Update::Error(format!("{e:#}")));
    }
    fn profile(&mut self, p: Profile) -> Result<()> {
        let jobs = p.jobs();
        if self.store_path.as_ref().is_some_and(|old| *old != jobs) {
            self.links.clear();
            self.send(Update::Waiting(vec![]));
            self.send(Update::Jobs(vec![], vec![]));
        }
        self.path = p.file.clone();
        self.store_path = Some(jobs);
        let mut value = serde_json::to_value(p.cfg())?;
        let fields = value.as_object_mut().context("Expected an object")?;
        fields.remove("mode");
        fields.remove("downloadsDir");
        let settings = Settings {
            json: serde_json::to_string_pretty(&value)?,
            folder: p.cfg().downloads_dir.display().to_string(),
            mode: p.cfg().mode,
        };
        self.send(Update::Profile(Info {
            settings,
            custom: p.cfg().bootstrap.is_some(),
            path: p.file,
            shared: p.shared,
            partial: p.partial,
        }));
        self.load_offline_jobs()?;
        Ok(())
    }
    fn load(&mut self, path: &Path) -> Result<()> {
        ensure!(self.client.is_none(), "Stop before switching profiles");
        self.profile(Profile::load(path)?)
    }
    fn stop(&mut self) -> Result<()> {
        self.links.clear();
        self.send(Update::Waiting(vec![]));
        self.browsing.clear();
        self.query = None;
        self.last_results = None;
        self.shares_dirty = true;
        self.page = 0;
        self.filter.clear();
        let stopped = self.client.take().map(Client::shutdown).transpose();
        self.send(Update::Offline);
        stopped?;
        self.load(&self.path.clone())
    }
    fn selected(&mut self, query: Option<u64>) {
        self.query = query;
        self.tab = Tab::Search;
        self.last_results = None;
        self.send(Update::Selected(query));
    }
    fn action(&mut self, action: Action) -> Result<()> {
        use Action::*;
        let action = match action {
            Open(link) => {
                self.send(Update::Activate);
                self.open(link);
                return Ok(());
            }
            Job(op, id) if self.client.is_none() => return self.offline_job(op, &id),
            CancelLinks => {
                self.links.clear();
                self.send(Update::Waiting(vec![]));
                return Ok(());
            }
            Load(path) => return self.load(&path),
            Apply(settings) => {
                ensure!(self.client.is_none(), "Stop before editing settings");
                self.profile(Profile::configure(&self.path, settings.config()?)?)?;
                self.send(Update::Notice("Settings saved".into()));
                return Ok(());
            }
            Start(shared) => {
                ensure!(self.client.is_none(), "Already running");
                let p = Profile::load(&self.path)?;
                if p.shared != shared {
                    self.profile(p)?;
                    bail!("Shared folder changed. Review the path before starting.")
                }
                self.ignored_events = p.cfg().monitor_ignore_events.clone();
                let c = Client::start(p)?;
                self.send(Update::Online(hex::encode(c.public_key())));
                self.client = Some(c);
                return Ok(());
            }
            Stop => return self.stop(),
            Tab(tab) => {
                self.tab = tab;
                self.last_results = None;
                self.shares_dirty = true;
                return Ok(());
            }
            Filter(text, page) => {
                self.filter = text.to_lowercase();
                self.page = page;
                self.shares_dirty = true;
                return Ok(());
            }
            Refresh => {
                self.shares_dirty = true;
                self.last_results = None;
                return Ok(());
            }
            other => other,
        };
        let c = self.client.as_ref().context("Start the client first")?;
        match action {
            Save => {
                c.save().wait()?;
                self.send(Update::Notice("Profile and queue saved".into()));
            }
            Rescan => {
                c.rescan().wait()?;
                self.send(Update::Notice("Scanning shared files".into()));
            }
            Search(text) => self.selected(Some(c.search(text.trim()).wait()?)),
            Select(id) => self.selected(Some(id)),
            Clear(id) => {
                c.clear_search(id).wait()?;
                self.selected(None);
            }
            Peer(op, text) => {
                let key = c.resolve(text.trim()).wait()?;
                let msg = match op {
                    PeerOp::Connect => {
                        c.connect(key).wait()?;
                        "Connection requested"
                    }
                    PeerOp::Block => {
                        c.block(key).wait()?;
                        "Peer blocked"
                    }
                    PeerOp::Unblock => {
                        c.unblock(key).wait()?;
                        "Peer unblocked"
                    }
                    PeerOp::Browse => {
                        self.browsing.push(c.browse(key));
                        "Requesting file list…"
                    }
                    PeerOp::Resolve => {
                        self.send(Update::Resolved(hex::encode(key)));
                        "Peer key resolved"
                    }
                };
                self.send(Update::Notice(msg.into()));
            }
            Sources(id) => self.send(Update::Sources(
                c.sources(id)
                    .wait()?
                    .iter()
                    .map(|h| {
                        row![
                            h.result_no,
                            h.offer.file_name,
                            h.public_key,
                            h.query_hops,
                            urn(h.offer.sha256)
                        ]
                    })
                    .collect(),
            )),
            Copy(id) => self.send(Update::Queued(c.download_copy(id).wait()?)),
            Download(id, path) => self.send(Update::Queued(c.download(id, path).wait()?)),
            Job(op, id) => match op {
                JobOp::Pause => c.pause(id).wait()?,
                JobOp::Resume => c.resume(id).wait()?,
                JobOp::Remove => c.remove(id).wait()?,
                JobOp::Details => {
                    if let Some(p) = c.pending_downloads().wait()?.iter().find(|p| p.id == id) {
                        self.show_link(p);
                        return Ok(());
                    }
                    let job = c.job(id).wait()?;
                    self.send(Update::Details(
                        format!("Download {}", job.id),
                        serde_json::to_string_pretty(&job)?,
                    ));
                }
            },
            Result(id) => {
                let hit = c.result(id).wait()?;
                self.send(Update::Details(
                    format!("Result {id}"),
                    serde_json::to_string_pretty(&hit)?,
                ));
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    fn poll(&mut self) -> Result<()> {
        let mut log = Vec::new();
        for _ in 0..64 {
            let Some(e) = self.client.as_mut().unwrap().try_event()? else {
                break;
            };
            match &e {
                Event::ScanComplete { .. } | Event::Lagged(_) => self.shares_dirty = true,
                Event::ScanError(s) => self.send(Update::Alert(s.clone())),
                Event::ConnectFailed { reason, .. } => {
                    self.send(Update::Alert(format!("Connection failed · {reason}")))
                }
                _ => {}
            }
            if crate::monitor_visible(&e, &self.ignored_events, true) {
                log.push(e.to_string());
            }
        }
        if !log.is_empty() {
            self.send(Update::Log(log));
        }
        let mut i = 0;
        while i < self.browsing.len() {
            if let Some(reply) = self.browsing[i].try_recv() {
                drop(self.browsing.swap_remove(i));
                match reply {
                    Ok(id) => self.selected(Some(id)),
                    Err(e) => self.error(e),
                }
            } else {
                i += 1
            }
        }
        Ok(())
    }

    fn snapshot(&mut self) -> Result<()> {
        let status = self.client.as_ref().unwrap().status().wait()?;
        let connected = status.ultrapeers + status.leaves > 0;
        self.start_links(connected);
        let c = self.client.as_ref().unwrap();
        let scanning = status.scan_progress.is_some();
        let uploads_started = status.uploads_started;
        self.send(Update::Status(status));
        match self.tab {
            Tab::Search => {
                let qs = c.searches().wait()?;
                self.send(Update::Queries(
                    qs.iter()
                        .map(|s| {
                            row![
                                s.number,
                                s.text,
                                s.results,
                                s.link_attempt.map_or_else(
                                    || s.status.to_string(),
                                    |n| format!(
                                        "Attempt {n} of {}",
                                        hypertella::policy::LINK_ATTEMPTS
                                    )
                                ),
                                empty_results(s),
                                if s.queries_sent.is_some() {
                                    "search"
                                } else {
                                    ""
                                }
                            ]
                        })
                        .collect(),
                ));
                if let Some(q) = qs.iter().find(|q| Some(q.number) == self.query) {
                    if self.last_results != Some((q.number, q.offers)) {
                        let hits = c.grouped_results(q.number).wait()?;
                        self.last_results = Some((q.number, q.offers));
                        self.send(Update::Results(
                            hits.iter()
                                .map(|group| {
                                    let h = &group.offers[0];
                                    row![
                                        h.result_no,
                                        h.offer.file_name,
                                        size(h.offer.file_size),
                                        group.sources,
                                        group.offers.len(),
                                        h.public_key,
                                        urn(h.offer.sha256)
                                    ]
                                })
                                .collect(),
                        ));
                    }
                } else if self.last_results != Some((0, 0)) {
                    self.send(Update::Results(vec![]));
                    self.last_results = Some((0, 0));
                }
            }
            Tab::Downloads => {
                let (jobs, pending) = c.download_overview().wait()?;
                self.show_jobs(jobs, pending, connected);
            }
            Tab::Uploads => self.send(Update::Uploads(
                c.uploads().wait()?.iter().map(upload_row).collect(),
                uploads_started,
            )),
            Tab::Peers => {
                let peers = c
                    .peers()
                    .wait()?
                    .iter()
                    .map(|p| {
                        row![
                            format!("p{}", p.id),
                            role(p.ultra),
                            if p.outbound { "Out" } else { "In" },
                            hex::encode(p.key)
                        ]
                    })
                    .collect();
                let blocked = c
                    .blocked()
                    .wait()?
                    .iter()
                    .map(|k| row![hex::encode(k)])
                    .collect();
                self.send(Update::Peers(peers, blocked));
            }
            Tab::Shares if self.shares_dirty || scanning => {
                let files = c.shares().wait()?;
                let matched = files.files.iter().filter(|s| {
                    self.filter.is_empty()
                        || s.offer.file_name.to_lowercase().contains(&self.filter)
                });
                let total = matched.clone().count();
                self.page = self.page.min(total.saturating_sub(1) / PAGE_SIZE);
                let start = self.page * PAGE_SIZE;
                let rows = matched
                    .skip(start)
                    .take(PAGE_SIZE)
                    .enumerate()
                    .map(|(i, s)| {
                        row![
                            start + i + 1,
                            s.offer.file_name,
                            size(s.offer.file_size),
                            urn(s.offer.sha256)
                        ]
                    })
                    .collect();
                self.send(Update::Shares(rows, self.page, total));
                self.shares_dirty = false;
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn ignored_scan_still_updates_shares() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("profile.json");
        let p = Profile::configure(
            &path,
            Config {
                bootstrap: Some(vec![]),
                monitor_ignore_events: vec!["SCAN_COMPLETE".into()],
                ..Config::default()
            },
        )?;
        std::fs::write(p.shared.join("sample.txt"), b"hello")?;
        let (tx, commands) = mpsc::sync_channel(8);
        let (updates, rx) = mpsc::sync_channel(32);
        let worker = std::thread::spawn(move || run(path, commands, updates, None));
        tx.send(Action::Start(p.shared)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut scanned = false;
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))? {
                Update::Log(lines) => {
                    assert!(!lines.iter().any(|line| line.starts_with("SCAN_COMPLETE ")));
                }
                Update::Status(status) if !scanned && status.scan_progress.is_none() => {
                    scanned = true;
                    tx.send(Action::Tab(Tab::Shares)).unwrap();
                }
                Update::Shares(rows, _, 1) => {
                    assert_eq!(rows[0][1], "sample.txt");
                    break;
                }
                Update::Error(e) => bail!("{e}"),
                _ => {}
            }
        }
        drop(tx);
        drop(rx);
        worker.join().unwrap()
    }

    #[test]
    fn offline_profile_and_single_action_start() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("profile.json");
        let p = Profile::configure(
            &path,
            Config {
                bootstrap: Some(vec![]),
                ..Config::default()
            },
        )?;
        let seed = p.doc.state.seed.clone();
        let (tx, commands) = mpsc::sync_channel(8);
        let (updates, rx) = mpsc::sync_channel(32);
        let worker = std::thread::spawn(move || run(path, commands, updates, None));
        let receive = || rx.recv_timeout(Duration::from_secs(5));
        let Update::Profile(info) = receive()? else {
            panic!("expected offline profile")
        };
        assert!(!info.settings.json.contains(&seed));
        assert!(rx.try_recv().is_err());
        let mut settings = info.settings;
        settings.mode = Mode::Leaf;
        settings.folder = "recordings".into();
        tx.send(Action::Apply(settings)).unwrap();
        let Update::Profile(changed) = receive()? else {
            panic!("expected updated profile")
        };
        assert!(changed.shared.ends_with("recordings"));
        assert!(matches!(receive()?, Update::Notice(_)));
        assert!(matches!(receive()?, Update::Ready));
        tx.send(Action::Start(info.shared)).unwrap();
        assert!(matches!(receive()?, Update::Profile(_)));
        assert!(matches!(receive()?, Update::Error(_)));
        assert!(matches!(receive()?, Update::Ready));
        tx.send(Action::Start(changed.shared)).unwrap();
        assert!(matches!(receive()?, Update::Online(_)));
        tx.send(Action::Stop).unwrap();
        while !matches!(receive()?, Update::Offline) {}
        drop(tx);
        drop(rx);
        worker.join().unwrap()?;
        assert_eq!(Profile::load(&p.file)?.doc.state.seed, seed);
        Ok(())
    }
}
