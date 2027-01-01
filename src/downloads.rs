mod pending;
use crate::{
    catalog::digest,
    config::{Profile, key, read_json, save_json},
    files::{FileId, checked_file, identity, identity_with_links, open_for_restart},
    transfer,
    transport::Transport,
    wire::Offer,
};
use anyhow::{Context, Result, bail, ensure};
pub use pending::{LookupState, PendingDownload};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::task::JoinHandle;
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    #[serde(flatten)]
    pub offer: Offer,
    pub public_key: String,
    pub via_peer_key: String,
    pub query_hops: u8,
    pub query_id_hex: String,
    pub result_no: u64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    #[serde(flatten)]
    pub hit: Hit,
    pub id: String,
    pub attempts: u32,
    pub failures_without_progress: u32,
    #[serde(default)]
    pub cooldown_until: Option<u64>,
    pub last_error: Option<String>,
    pub last_attempt_at: Option<String>,
}
pub const STATES: &[&str] = &[
    "active",
    "queued",
    "complete",
    "verifying",
    "failed",
    "verification_failed",
    "paused",
];
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub status: String,
    pub file_name: String,
    pub file_size: u64,
    #[serde(with = "crate::config::hash_hex")]
    pub sha256: crate::wire::Hash,
    pub dest_path: PathBuf,
    pub incomplete_path: PathBuf,
    #[serde(default)]
    partial_id: Option<FileId>,
    pub bytes_completed: u64,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
    pub error: Option<String>,
    pub active_source_id: Option<String>,
    /// Explicit copies and custom destinations never absorb a new default download.
    #[serde(default)]
    pub separate: bool,
    pub sources: Vec<Source>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Store {
    pub version: u8,
    pub next_id: u64,
    pub jobs: Vec<Job>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<PendingDownload>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) checked: Vec<crate::latest::Edition>,
}
impl Store {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.try_exists()? {
            return Ok(Self {
                version: 1,
                next_id: 1,
                jobs: vec![],
                pending: vec![],
                checked: vec![],
            });
        }
        let s: Self = read_json(path)?;
        ensure!(s.version == 1, "unknown downloads format");
        s.validate_pending()?;
        for j in &s.jobs {
            ensure!(
                STATES.contains(&j.status.as_str()) && !j.sources.is_empty(),
                "invalid job"
            );
            for source in &j.sources {
                key(&source.hit.public_key)?;
                ensure!(
                    source.hit.offer.file_size == j.file_size
                        && j.sha256 == source.hit.offer.sha256,
                    "source mismatch"
                );
            }
        }
        Ok(s)
    }
}
fn now() -> String {
    humantime::format_rfc3339_millis(SystemTime::now()).to_string()
}
fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Turn a peer's suggested name into a single filename for downloads and save dialogs.
pub fn safe_name(raw: &str) -> String {
    let mut name: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || "\\/:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    name = name.trim_matches([' ', '.']).to_owned();
    while name.len() > 200 {
        name.pop();
    }
    let upper = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "" | "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["LPT", "COM"].iter().any(|p| {
        upper.strip_prefix(p).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    }) {
        name.insert(0, '_');
    }
    name.trim_end_matches([' ', '.']).into()
}
impl Job {
    fn size(&self) -> u64 {
        self.incomplete_path
            .symlink_metadata()
            .map(|m| m.len())
            .unwrap_or(0)
    }
    fn status(&mut self, s: &str) {
        self.status = s.into();
        self.updated_at = now();
    }
    fn matches(&self, hit: &Hit) -> bool {
        self.sha256 == hit.offer.sha256 && self.file_size == hit.offer.file_size
    }
    fn add(&mut self, h: &Hit) -> bool {
        if self
            .sources
            .iter()
            .any(|s| s.hit.public_key == h.public_key)
        {
            return false;
        }
        self.sources.push(Source {
            hit: h.clone(),
            id: format!("s{}", self.sources.len() + 1),
            attempts: 0,
            failures_without_progress: 0,
            cooldown_until: None,
            last_error: None,
            last_attempt_at: None,
        });
        if self.status == "failed" {
            self.status("queued")
        }
        true
    }
    fn check_partial(&self, file: &File) -> Result<()> {
        ensure!(
            self.partial_id == Some(identity(file)?),
            "cannot confirm partial file identity, remove the job and review the file before retrying"
        );
        Ok(())
    }
    fn open_partial(&mut self, restart: bool) -> Result<File> {
        let path = &self.incomplete_path;
        if !path.try_exists()? {
            let file = File::options()
                .create_new(true)
                .read(true)
                .append(true)
                .open(path)?;
            self.partial_id = Some(identity(&file)?);
            return Ok(file);
        }
        if restart {
            let file = open_for_restart(path)?;
            self.check_partial(&file)?;
            file.set_len(0)?;
        }
        let file = checked_file(path, true)?;
        self.check_partial(&file)?;
        Ok(file)
    }
    fn discard(&self) -> Result<()> {
        // Never delete a replacement or a file from a queue without identity records.
        if self.status != "complete"
            && let Some(id) = self.partial_id
            && self.incomplete_path.try_exists()?
        {
            let file = checked_file(&self.incomplete_path, false)?;
            if identity(&file)? == id {
                fs::remove_file(&self.incomplete_path)?;
            }
        }
        Ok(())
    }
    fn finish(&mut self) -> Result<()> {
        let mut src = checked_file(&self.incomplete_path, false)?;
        self.check_partial(&src)?;
        ensure!(src.metadata()?.len() == self.file_size, "wrong final size");
        if self.incomplete_path != self.dest_path {
            let parent = self.dest_path.parent().context("missing directory")?;
            fs::create_dir_all(parent)?;
            // Never replace a destination created while this job was running.
            if let Err(e) = fs::hard_link(&self.incomplete_path, &self.dest_path) {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    return Err(e.into());
                }
                let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
                std::io::copy(&mut src, &mut tmp)?;
                tmp.persist_noclobber(&self.dest_path)?;
                self.check_partial(&checked_file(&self.incomplete_path, false)?)?;
            } else {
                // The newly published destination is now the second link.
                let current = File::open(&self.incomplete_path)?;
                ensure!(
                    self.partial_id == Some(identity_with_links(&current, 2)?),
                    "partial file changed"
                );
            }
            drop(src);
            fs::remove_file(&self.incomplete_path)?;
        }
        self.completed_at = Some(now());
        self.status("complete");
        self.error = None;
        Ok(())
    }
}
struct Running {
    source: usize,
    start: u64,
    task: JoinHandle<Result<bool>>,
}
pub struct Queue {
    pub store: Store,
    path: PathBuf,
    active: HashMap<String, Running>,
    sources_changed: bool,
    progress_since: Option<Instant>,
}
impl Drop for Queue {
    fn drop(&mut self) {
        for run in self.active.values() {
            run.task.abort()
        }
    }
}
impl Queue {
    pub fn open(path: PathBuf) -> Result<Self> {
        let mut store = Store::load(&path)?;
        for job in &mut store.jobs {
            if matches!(job.status.as_str(), "active" | "verifying") {
                job.status("queued");
                job.active_source_id = None;
            }
            if job.status != "complete" {
                job.bytes_completed = job.size();
            }
        }
        Ok(Self {
            store,
            path,
            active: HashMap::new(),
            sources_changed: false,
            progress_since: None,
        })
    }
    pub fn save(&self) -> Result<()> {
        save_json(&self.path, &self.store)
    }
    pub(crate) fn checkpoint(&mut self) -> Result<()> {
        self.save()?;
        self.progress_since = None;
        self.sources_changed = false;
        Ok(())
    }
    // The partial file is authoritative on restart. Only byte counts can wait
    // for the next monitor refresh. Flush even if progress has since stalled.
    fn save_progress(&mut self, now: Instant, progressed: bool) -> Result<()> {
        if progressed {
            self.progress_since.get_or_insert(now);
        }
        if self
            .progress_since
            .is_some_and(|t| now.duration_since(t) >= Duration::from_secs(1))
        {
            self.checkpoint()?;
        }
        Ok(())
    }
    pub fn enqueue(&mut self, p: &Profile, hit: Hit, dest: Option<&Path>) -> Result<String> {
        self.enqueue_with_sources(p, hit, dest, false, std::iter::empty())
    }

    // Only peers with the same hash AND advertised length can resume a job.
    // Keep automatic additions bounded across repeated searches.
    fn collect<'a>(job: &mut Job, p: &Profile, hits: impl Iterator<Item = &'a Hit>) -> bool {
        let mut changed = false;
        for h in hits {
            if job.sources.len() >= 64 {
                break;
            }
            if job.matches(h) && !p.cfg().blocked_keys.contains(&h.public_key) {
                changed |= job.add(h);
            }
        }
        changed
    }

    pub(crate) fn observe(&mut self, p: &Profile, hits: &[Hit]) {
        for job in &mut self.store.jobs {
            if matches!(
                job.status.as_str(),
                "queued" | "active" | "paused" | "failed"
            ) {
                self.sources_changed |= Self::collect(job, p, hits.iter());
            }
        }
    }

    pub(crate) fn enqueue_with_sources<'a>(
        &mut self,
        p: &Profile,
        hit: Hit,
        dest: Option<&Path>,
        copy: bool,
        known: impl Iterator<Item = &'a Hit> + Clone,
    ) -> Result<String> {
        let f = &hit.offer;
        let separate = copy || dest.is_some();
        // Preserve the chosen filename even if its peer has since been blocked.
        let source = if p.cfg().blocked_keys.contains(&hit.public_key) {
            known
                .clone()
                .find(|h| {
                    h.offer.sha256 == f.sha256
                        && h.offer.file_size == f.file_size
                        && !p.cfg().blocked_keys.contains(&h.public_key)
                })
                .context("no unblocked source for this file")?
        } else {
            &hit
        };
        if !separate
            && let Some(j) = self
                .store
                .jobs
                .iter_mut()
                .find(|j| !j.separate && j.status != "complete" && j.matches(&hit))
        {
            j.add(source);
            Self::collect(j, p, known);
            let id = j.id.clone();
            self.checkpoint()?;
            return Ok(id);
        }
        let name = safe_name(&f.file_name);
        let pending = self
            .store
            .pending
            .iter()
            .position(|p| !separate && p.sha256 == f.sha256);
        let id = pending
            .map(|i| self.store.pending[i].id.clone())
            .unwrap_or_else(|| format!("d{}", self.store.next_id));
        let base = p.shared.join(&name);
        let mut path = dest
            .map(std::path::absolute)
            .transpose()?
            .unwrap_or_else(|| base.clone());
        let mut n = 1;
        let taken = |path: &Path| {
            self.store
                .jobs
                .iter()
                .any(|j| j.dest_path == path || j.incomplete_path == path)
        };
        if dest.is_none() {
            while taken(&path) || path.symlink_metadata().is_ok() {
                n += 1;
                let stem = base.file_stem().unwrap_or_default().to_string_lossy();
                let ext = base
                    .extension()
                    .map(|s| format!(".{}", s.to_string_lossy()))
                    .unwrap_or_default();
                path = base.with_file_name(format!("{stem} ({n}){ext}"));
            }
        }
        let parent = path.parent().context("invalid destination")?;
        fs::create_dir_all(parent)?;
        path = parent
            .canonicalize()?
            .join(path.file_name().context("missing filename")?);
        ensure!(
            !taken(&path)
                && path != p.file
                && path != self.path
                && path != p.data.join(crate::config::INDEX_FILE)
                && path != p.data.join("share-index.json")
                && path != p.data.join("hypertella-downloads.json"),
            "destination in use"
        );
        let (partial, file) = if path.symlink_metadata().is_ok() {
            let file = checked_file(&path, false)?;
            let len = file.metadata()?.len();
            ensure!(len < f.file_size, "existing file is not a partial");
            (path.clone(), file)
        } else {
            let tmp = p.partial.join(format!("sha256-{id}-{name}.part"));
            ensure!(!taken(&tmp), "partial already in use");
            let file = File::create_new(&tmp)?;
            (tmp, file)
        };
        let mut j = Job {
            id: id.clone(),
            status: "queued".into(),
            file_name: f.file_name.clone(),
            file_size: f.file_size,
            sha256: f.sha256,
            dest_path: path,
            incomplete_path: partial,
            partial_id: Some(identity(&file)?),
            bytes_completed: file.metadata()?.len(),
            created_at: now(),
            updated_at: now(),
            completed_at: None,
            error: None,
            active_source_id: None,
            separate,
            sources: vec![],
        };
        j.add(source);
        Self::collect(&mut j, p, known);
        if let Some(i) = pending {
            self.store.pending.remove(i);
        } else {
            self.store.next_id += 1;
        }
        self.store.jobs.push(j);
        self.checkpoint()?;
        Ok(id)
    }
    pub async fn action(&mut self, id: &str, cmd: &str) -> Result<()> {
        if self.store.pending.iter().any(|p| p.id == id) {
            self.store.control_pending(id, cmd)?;
            return self.checkpoint();
        }
        let i = self
            .store
            .jobs
            .iter()
            .position(|j| j.id == id)
            .context("unknown download")?;
        let j = &mut self.store.jobs[i];
        if cmd == "resume"
            && !matches!(
                j.status.as_str(),
                "paused" | "failed" | "verification_failed"
            )
        {
            return Ok(());
        }
        if cmd == "pause" && !matches!(j.status.as_str(), "active" | "queued" | "verifying") {
            return Ok(());
        }
        if let Some(run) = self.active.remove(id) {
            run.task.abort();
            let _ = run.task.await;
        }
        j.active_source_id = None;
        match cmd {
            "pause" => {
                j.status("paused");
                j.bytes_completed = j.size();
            }
            "resume" => {
                let file = j.open_partial(j.status == "verification_failed")?;
                j.bytes_completed = file.metadata()?.len();
                for s in &mut j.sources {
                    s.failures_without_progress = 0;
                    s.cooldown_until = None
                }
                j.status("queued");
                j.error = None;
            }
            "remove" => {
                j.discard()?;
                self.store.jobs.remove(i);
            }
            _ => bail!("unknown download command"),
        }
        self.checkpoint()
    }
    pub async fn stop(&mut self, blocked: Option<&str>) -> Result<()> {
        for j in &mut self.store.jobs {
            if let Some(r) = self.active.get(&j.id)
                && blocked.is_none_or(|k| j.sources[r.source].hit.public_key == k)
            {
                let r = self.active.remove(&j.id).unwrap();
                r.task.abort();
                let _ = r.task.await;
                j.status("queued");
                j.bytes_completed = j.size();
                j.active_source_id = None;
            }
        }
        self.checkpoint()
    }
    pub async fn tick(&mut self, p: &Profile, net: &Transport) -> Result<Vec<crate::Event>> {
        let cfg = p.cfg();
        let mut dirty = self.sources_changed;
        let mut progressed = false;
        let mut changes = vec![];
        let mut running = HashMap::<String, usize>::new();
        for j in &mut self.store.jobs {
            let Some(run) = self.active.get(&j.id) else {
                continue;
            };
            let size = j.size();
            if size != j.bytes_completed {
                j.bytes_completed = size;
                progressed = true;
            }
            if !run.task.is_finished() {
                *running
                    .entry(j.sources[run.source].hit.public_key.clone())
                    .or_default() += 1;
                if size == j.file_size && j.status == "active" {
                    j.status("verifying");
                    changes.push(crate::Event::download(j));
                    dirty = true;
                }
                continue;
            }
            let run = self.active.remove(&j.id).unwrap();
            j.active_source_id = None;
            match run.task.await? {
                Ok(true) => {
                    if let Err(e) = j.finish() {
                        j.status("failed");
                        j.error = Some(e.to_string())
                    }
                }
                Ok(false) => {
                    j.status("verification_failed");
                    j.error = Some("SHA-256 mismatch".into());
                }
                Err(err) => {
                    j.error = Some(err.to_string());
                    let s = &mut j.sources[run.source];
                    s.last_error = j.error.clone();
                    s.failures_without_progress = if size > run.start {
                        0
                    } else {
                        s.failures_without_progress + 1
                    };
                    s.cooldown_until = Some(millis() + 1000 * cfg.download_retry_backoff_sec);
                    j.status("queued")
                }
            }
            changes.push(crate::Event::download(j));
            dirty = true;
        }
        for j in &mut self.store.jobs {
            if self.active.len() >= cfg.download_queue_size {
                break;
            }
            if j.status != "queued" {
                continue;
            }
            let viable = |s: &Source| {
                s.failures_without_progress < cfg.download_retry_limit
                    && !cfg.blocked_keys.contains(&s.hit.public_key)
            };
            if !j.sources.iter().any(viable) {
                j.status("failed");
                j.error.get_or_insert("no available sources".into());
                dirty = true;
                changes.push(crate::Event::download(j));
                continue;
            }
            let Some((i, _)) = j
                .sources
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    viable(s)
                        && s.cooldown_until.unwrap_or(0) <= millis()
                        && running.get(&s.hit.public_key).copied().unwrap_or(0)
                            < cfg.download_max_active_per_host
                })
                .min_by_key(|(_, s)| s.attempts)
            else {
                continue;
            };
            let file = match j.open_partial(false) {
                Ok(file) => file,
                Err(e) => {
                    j.status("failed");
                    j.error = Some(e.to_string());
                    changes.push(crate::Event::download(j));
                    dirty = true;
                    continue;
                }
            };
            let s = &mut j.sources[i];
            let peer = key(&s.hit.public_key)?;
            *running.entry(s.hit.public_key.clone()).or_default() += 1;
            s.attempts += 1;
            s.last_attempt_at = Some(now());
            let offer = s.hit.offer.clone();
            j.active_source_id = Some(s.id.clone());
            j.status("active");
            let net = net.clone();
            let cfg = cfg.clone();
            let start = j.size();
            let task = tokio::spawn(async move {
                transfer::download(&net, &cfg, peer, &offer, file.try_clone()?).await?;
                if cfg.verify_downloads {
                    let hash = tokio::task::spawn_blocking(move || digest(file)).await??;
                    return Ok(hash == offer.sha256);
                }
                Ok(true)
            });
            self.active.insert(
                j.id.clone(),
                Running {
                    source: i,
                    start,
                    task,
                },
            );
            changes.push(crate::Event::download(j));
            dirty = true;
        }
        if dirty {
            self.checkpoint()?;
        } else {
            self.save_progress(Instant::now(), progressed)?;
        }
        Ok(changes)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn progress_coalesces_and_flushes_on_stall_or_pause() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = Profile::load(&tmp.path().join("settings.json"))?;
        let mut q = Queue::open(p.jobs())?;
        let hit = Hit {
            offer: Offer {
                file_name: "recording".into(),
                sha256: [4; 32],
                file_size: 100,
            },
            public_key: hex::encode([1; 32]),
            via_peer_key: String::new(),
            query_hops: 1,
            query_id_hex: String::new(),
            result_no: 1,
        };
        let id = q.enqueue(&p, hit, None)?;
        let file = File::options()
            .write(true)
            .open(&q.store.jobs[0].incomplete_path)?;
        let start = Instant::now();
        for i in 1..=40 {
            file.set_len(i)?;
            q.store.jobs[0].bytes_completed = i;
            q.save_progress(start + Duration::from_millis((i - 1) * 25), true)?;
        }
        assert_eq!(Store::load(&p.jobs())?.jobs[0].bytes_completed, 0);
        assert_eq!(Queue::open(p.jobs())?.store.jobs[0].bytes_completed, 40);
        q.save_progress(start + Duration::from_secs(1), false)?;
        assert_eq!(Store::load(&p.jobs())?.jobs[0].bytes_completed, 40);
        file.set_len(41)?;
        q.save_progress(start + Duration::from_millis(1025), true)?;
        q.action(&id, "pause").await?;
        let saved = Store::load(&p.jobs())?;
        assert_eq!(saved.jobs[0].status, "paused");
        assert_eq!(saved.jobs[0].bytes_completed, 41);
        Ok(())
    }

    #[tokio::test]
    async fn matching_peers_join_default_and_separate_jobs_without_unpausing() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut profile = Profile::load(&tmp.path().join("settings.json"))?;
        let path = tmp.path().join("queue.json");
        let mut queue = Queue::open(path.clone())?;
        let offer = |peer, name: &str, size| Hit {
            offer: Offer {
                file_name: name.into(),
                sha256: [4; 32],
                file_size: size,
            },
            public_key: hex::encode([peer; 32]),
            via_peer_key: String::new(),
            query_hops: 1,
            query_id_hex: String::new(),
            result_no: 1,
        };
        let a = offer(1_u8, "a.mp3", 10);
        let b = offer(2, "b.mp3", 10);
        let blocked = offer(3, "blocked.mp3", 10);
        profile
            .doc
            .config
            .blocked_keys
            .push(blocked.public_key.clone());
        let hits = [a.clone(), b.clone(), blocked, offer(4, "bad.mp3", 11)];
        let copy = queue.enqueue_with_sources(&profile, b.clone(), None, true, hits.iter())?;
        let normal = queue.enqueue_with_sources(&profile, a, None, false, hits.iter())?;
        assert_ne!(copy, normal);
        assert_eq!(normal, queue.enqueue(&profile, b.clone(), None)?);
        assert_eq!(queue.store.jobs[0].sources[0].hit.public_key, b.public_key);
        queue.action(&normal, "pause").await?;
        queue.observe(&profile, &[offer(5, "c.mp3", 10), offer(5, "d.mp3", 10)]);
        queue.save()?;
        let reopened = Queue::open(path)?;
        assert_eq!(reopened.store.jobs.len(), 2);
        assert!(reopened.store.jobs[0].separate);
        assert_eq!(reopened.store.jobs[1].status, "paused");
        for job in &reopened.store.jobs {
            assert_eq!(job.sources.len(), 3);
        }
        Ok(())
    }

    #[test]
    fn safe_paths() {
        for name in ["../dir/x", "C:\\x", "CON", "aux.txt", "Lpt2.txt", ".."] {
            let n = safe_name(name);
            assert!(!n.contains(['/', ':', '\\']));
            assert_ne!(name, n);
            assert!(!n.is_empty())
        }
    }
}
