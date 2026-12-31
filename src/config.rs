use crate::transport::Key;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Auto,
    Leaf,
    Ultra,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub data_dir: PathBuf,
    pub downloads_dir: PathBuf,
    pub incomplete_downloads_dir: PathBuf,
    pub mode: Mode,
    pub max_connections: usize,
    pub max_leaf_connections: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_ultrapeer_connections: Option<usize>,
    pub blocked_keys: Vec<String>,
    pub monitor_ignore_events: Vec<String>,
    pub download_queue_size: usize,
    pub download_max_active_per_host: usize,
    pub download_retry_limit: u32,
    pub download_retry_backoff_sec: u64,
    pub download_idle_timeout_ms: u64,
    pub verify_downloads: bool,
    pub rescan_shares_sec: u64,
    pub connect_timeout_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bootstrap: Option<Vec<String>>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            data_dir: ".".into(),
            downloads_dir: "downloads".into(),
            incomplete_downloads_dir: "incomplete".into(),
            mode: Mode::Auto,
            max_connections: 140,
            max_leaf_connections: 100,
            max_ultrapeer_connections: None,
            blocked_keys: vec![],
            monitor_ignore_events: vec![],
            download_queue_size: 6,
            download_max_active_per_host: 2,
            download_retry_limit: 10,
            download_retry_backoff_sec: 60,
            download_idle_timeout_ms: 60000,
            verify_downloads: true,
            rescan_shares_sec: 30,
            connect_timeout_ms: 30_000,
            bootstrap: None,
        }
    }
}
impl Config {
    pub fn wait(&self) -> Duration {
        Duration::from_millis(self.connect_timeout_ms)
    }
    pub fn idle(&self) -> Duration {
        Duration::from_millis(self.download_idle_timeout_ms)
    }
    pub fn ultra_limit(&self, ultra: bool) -> usize {
        self.max_ultrapeer_connections
            .unwrap_or(if ultra { 40 } else { 3 })
            .min(self.max_connections)
    }
}
#[derive(Deserialize, Serialize)]
pub struct State {
    pub seed: String,
}
impl Default for State {
    fn default() -> Self {
        Self {
            seed: hex::encode(rand::random::<Key>()),
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
pub struct Document {
    pub config: Config,
    #[serde(default)]
    pub state: State,
}

pub const QUEUE_FILE: &str = "hypertella-downloads-sha256.json";
pub const INDEX_FILE: &str = "share-index-sha256.json";
pub struct Profile {
    pub file: PathBuf,
    pub doc: Document,
    pub data: PathBuf,
    pub shared: PathBuf,
    pub partial: PathBuf,
}
// Keep private JSON compact even with pretty printing. Binary frames use
// the fixed-width bytes directly.
pub(crate) mod hash_hex {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    pub fn serialize<S: Serializer>(hash: &[u8; 32], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(hash))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<[u8; 32], D::Error> {
        super::key(&String::deserialize(de)?).map_err(D::Error::custom)
    }
}
pub fn key(s: &str) -> Result<Key> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(s, &mut bytes).context("expected 64 hexadecimal digits")?;
    Ok(bytes)
}
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_slice(&fs::read(path)?).with_context(|| format!("invalid {}", path.display()))
}
pub fn save_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(path.parent().context("missing parent")?)?;
    {
        let mut writer = BufWriter::new(&mut tmp);
        serde_json::to_writer_pretty(&mut writer, value)?;
        writer.write_all(b"\n")?;
        writer.flush()?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
impl Profile {
    pub fn load(path: &Path) -> Result<Self> {
        Self::open(path, None)
    }
    /// Apply and persist settings while preserving the existing identity.
    pub fn configure(path: &Path, config: Config) -> Result<Self> {
        Self::open(path, Some(config))
    }
    fn open(path: &Path, config: Option<Config>) -> Result<Self> {
        let file = std::path::absolute(path)?;
        ensure!(
            !file
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("hypertella.json.example")),
            "copy the example to hypertella.json before using it as a profile"
        );
        let mut doc: Document = if file.try_exists()? {
            read_json(&file)?
        } else {
            Document::default()
        };
        if let Some(config) = config {
            doc.config = config;
        }
        key(&doc.state.seed)?;
        let c = &mut doc.config;
        for s in &mut c.blocked_keys {
            *s = hex::encode(key(s)?);
        }
        for limit in [
            c.max_connections as u64,
            c.max_leaf_connections as u64,
            c.max_ultrapeer_connections.unwrap_or(1) as u64,
            c.download_queue_size as u64,
            c.download_max_active_per_host as u64,
            c.download_retry_limit as u64,
            c.download_retry_backoff_sec,
            c.download_idle_timeout_ms,
            c.rescan_shares_sec,
            c.connect_timeout_ms,
        ] {
            ensure!((1..=2147483647).contains(&limit), "invalid config limit");
        }
        for addr in c.bootstrap.iter().flatten() {
            let (host, port) = addr
                .split_once(':')
                .context("expected bootstrap host:port")?;
            ensure!(
                !host.is_empty() && !host.contains(char::is_whitespace) && port.parse::<u16>()? > 0,
                "bad bootstrap address"
            );
        }
        fn dir(root: &Path, p: &Path) -> Result<PathBuf> {
            ensure!(!p.as_os_str().is_empty(), "empty directory setting");
            let p = root.join(p);
            fs::create_dir_all(&p)?;
            Ok(p.canonicalize()?)
        }
        let parent = file.parent().context("missing config directory")?;
        fs::create_dir_all(parent)?;
        let file = parent
            .canonicalize()?
            .join(file.file_name().context("missing config name")?);
        let data = dir(parent, &c.data_dir)?;
        let shared = dir(&data, &c.downloads_dir)?;
        let partial = dir(&data, &c.incomplete_downloads_dir)?;
        for private in [&file, &data, &partial] {
            ensure!(
                !private.starts_with(&shared),
                "keep config, state and incomplete files outside the shared folder"
            );
        }
        let p = Self {
            doc,
            file,
            data,
            shared,
            partial,
        };
        p.save()?;
        Ok(p)
    }
    pub fn save(&self) -> Result<()> {
        save_json(&self.file, &self.doc)
    }
    pub fn cfg(&self) -> &Config {
        &self.doc.config
    }
    pub fn jobs(&self) -> PathBuf {
        self.data.join(QUEUE_FILE)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn connection_timeout_defaults_and_overrides() {
        let defaults: Config = serde_json::from_str("{}").unwrap();
        let example: Document =
            serde_json::from_str(include_str!("../hypertella.json.example")).unwrap();
        assert_eq!(defaults.wait(), Duration::from_secs(30));
        assert_eq!(example.config.wait(), defaults.wait());
        let custom: Config = serde_json::from_str(r#"{"connectTimeoutMs":4500}"#).unwrap();
        assert_eq!(custom.wait(), Duration::from_millis(4500));
    }

    #[test]
    fn example_stays_seed_free() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("hypertella.json.example");
        let example = include_str!("../hypertella.json.example");
        let doc: serde_json::Value = serde_json::from_str(example).unwrap();
        assert!(doc.get("state").is_none());
        fs::write(&path, example).unwrap();
        assert!(Profile::load(&path).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), example);
    }

    #[test]
    fn older_peer_lists_are_discarded_but_identity_and_blocks_survive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let seed = State::default().seed;
        let blocked = hex::encode([7; 32]);
        let old = serde_json::json!({
            "config": { "blockedKeys": [blocked] },
            "state": { "seed": seed, "peers": [hex::encode([1; 32])], "recent": [hex::encode([2; 32])] }
        });
        save_json(&path, &old).unwrap();
        let profile = Profile::load(&path).unwrap();
        assert_eq!(profile.doc.state.seed, seed);
        assert_eq!(profile.cfg().blocked_keys, [blocked]);
        let saved: serde_json::Value = read_json(&path).unwrap();
        assert_eq!(saved["state"], serde_json::json!({"seed": seed}));
    }

    #[test]
    fn private_state() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.json");
        fs::write(&p, include_str!("../hypertella.json.example")).unwrap();
        let mut profile = Profile::load(&p).unwrap();
        assert_eq!(
            profile.doc.state.seed,
            Profile::load(&p).unwrap().doc.state.seed
        );
        profile.doc.config.downloads_dir = ".".into();
        profile.save().unwrap();
        assert!(Profile::load(&p).is_err());
    }
}
