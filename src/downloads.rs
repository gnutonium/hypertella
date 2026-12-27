use crate::{
    catalog::{checked_file, digest},
    config::{Profile, key, read_json, save_json},
    http,
    transport::Transport,
    wire::Offer,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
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
    #[serde(default)]
    pub urns: Vec<String>,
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
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub status: String,
    pub file_name: String,
    pub file_size: u32,
    pub sha1_urn: Option<String>,
    pub urns: Vec<String>,
    pub dest_path: PathBuf,
    pub incomplete_path: PathBuf,
    pub bytes_completed: u64,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
    pub error: Option<String>,
    pub active_source_id: Option<String>,
    pub sources: Vec<Source>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Store {
    pub version: u8,
    pub next_id: u64,
    pub jobs: Vec<Job>,
}
impl Store {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.try_exists()? {
            return Ok(Self {
                version: 1,
                next_id: 1,
                jobs: vec![],
            });
        }
        let s: Self = read_json(path)?;
        ensure!(s.version == 1, "unknown downloads format");
        for j in &s.jobs {
            ensure!(
                STATES.contains(&j.status.as_str()) && !j.sources.is_empty(),
                "invalid job"
            );
            for source in &j.sources {
                key(&source.hit.public_key)?;
                ensure!(
                    source.hit.offer.file_size == j.file_size
                        && j.sha1_urn == source.hit.offer.sha1_urn,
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
fn safe_name(raw: &str) -> String {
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
    fn add(&mut self, h: Hit) {
        if self.sources.iter().any(|s| {
            s.hit.public_key == h.public_key && s.hit.offer.file_index == h.offer.file_index
        }) {
            return;
        }
        self.sources.push(Source {
            hit: h,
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
    }
    fn discard(&self) -> Result<()> {
        if self.status != "complete" && self.incomplete_path.try_exists()? {
            checked_file(&self.incomplete_path, false)?;
            fs::remove_file(&self.incomplete_path)?;
        }
        Ok(())
    }
    fn finish(&mut self) -> Result<()> {
        let mut src = checked_file(&self.incomplete_path, false)?;
        ensure!(
            src.metadata()?.len() == u64::from(self.file_size),
            "wrong final size"
        );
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
        })
    }
    pub fn save(&self) -> Result<()> {
        save_json(&self.path, &self.store)
    }
    pub fn enqueue(&mut self, p: &Profile, hit: Hit, dest: Option<&Path>) -> Result<String> {
        let f = &hit.offer;
        ensure!(
            !p.cfg().blocked_keys.contains(&hit.public_key),
            "blocked source"
        );
        if dest.is_none()
            && let Some(j) = self.store.jobs.iter_mut().find(|j| {
                j.status != "complete"
                    && j.file_size == f.file_size
                    && (j.sha1_urn.is_some() && j.sha1_urn == f.sha1_urn
                        || j.sources
                            .iter()
                            .any(|s| s.hit.public_key == hit.public_key && s.hit.offer == *f))
            })
        {
            j.add(hit);
            let id = j.id.clone();
            self.save()?;
            return Ok(id);
        }
        let name = safe_name(&f.file_name);
        let id = format!("d{}", self.store.next_id);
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
                && path != p.data.join("share-index.json"),
            "destination in use"
        );
        let (partial, bytes) = if path.symlink_metadata().is_ok() {
            let len = checked_file(&path, false)?.metadata()?.len();
            ensure!(
                len < u64::from(f.file_size),
                "existing file is not a partial"
            );
            (path.clone(), len)
        } else {
            let tmp = p.partial.join(format!("{id}-{name}.part"));
            ensure!(!taken(&tmp), "partial already in use");
            File::create_new(&tmp)?;
            (tmp, 0)
        };
        let mut j = Job {
            id: id.clone(),
            status: "queued".into(),
            file_name: f.file_name.clone(),
            file_size: f.file_size,
            sha1_urn: f.sha1_urn.clone(),
            urns: hit.urns.clone(),
            dest_path: path,
            incomplete_path: partial,
            bytes_completed: bytes,
            created_at: now(),
            updated_at: now(),
            completed_at: None,
            error: None,
            active_source_id: None,
            sources: vec![],
        };
        j.add(hit);
        self.store.next_id += 1;
        self.store.jobs.push(j);
        self.save()?;
        Ok(id)
    }
    pub async fn action(&mut self, id: &str, cmd: &str) -> Result<()> {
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
                if j.status == "verification_failed" {
                    j.discard()?;
                    j.bytes_completed = 0
                }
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
        self.save()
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
        self.save()
    }
    pub async fn tick(&mut self, p: &Profile, net: &Transport) -> Result<Vec<String>> {
        let cfg = p.cfg();
        let mut dirty = false;
        let mut changes = vec![];
        let mut running = HashMap::<String, usize>::new();
        for j in &mut self.store.jobs {
            let Some(run) = self.active.get(&j.id) else {
                continue;
            };
            let size = j.size();
            if size != j.bytes_completed {
                j.bytes_completed = size;
                dirty = true;
            }
            if !run.task.is_finished() {
                *running
                    .entry(j.sources[run.source].hit.public_key.clone())
                    .or_default() += 1;
                if size == u64::from(j.file_size) && j.status == "active" {
                    j.status("verifying");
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
                    j.error = Some("SHA-1 mismatch".into());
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
            changes.push(format!(
                "{} {} {}",
                j.id,
                j.status,
                j.error.as_deref().unwrap_or("")
            ));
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
                changes.push(format!("{} failed", j.id));
                continue;
            }
            let Some((i, s)) = j
                .sources
                .iter_mut()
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
            let peer = key(&s.hit.public_key)?;
            *running.entry(s.hit.public_key.clone()).or_default() += 1;
            s.attempts += 1;
            s.last_attempt_at = Some(now());
            let offer = s.hit.offer.clone();
            let path = j.incomplete_path.clone();
            j.active_source_id = Some(s.id.clone());
            j.status("active");
            let net = net.clone();
            let cfg = cfg.clone();
            let start = j.size();
            let task = tokio::spawn(async move {
                if !path.try_exists()? {
                    File::create_new(&path)?;
                }
                let file = checked_file(&path, true)?;
                http::download(&net, &cfg, peer, &offer, file).await?;
                if cfg.verify_downloads
                    && let Some(expected) = offer.sha1_urn
                {
                    let hash =
                        tokio::task::spawn_blocking(move || digest(checked_file(&path, false)?))
                            .await??;
                    return Ok(hash == expected);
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
            changes.push(format!("{} active", j.id));
            dirty = true;
        }
        if dirty {
            self.save()?
        }
        Ok(changes)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
