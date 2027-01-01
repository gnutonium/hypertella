use crate::{
    config::{read_json, save_json},
    qrp::{Table, hash_slot, normalize, tokens},
    wire::{Hash, Offer, Query},
};
use anyhow::{Result, ensure};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Read, Seek},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};

pub use crate::files::checked_file;
use crate::files::{FileId, identity};

pub fn digest(f: File) -> Result<Hash> {
    hash_file(f, |_| Ok(()))
}
fn hash_file(mut f: File, mut update: impl FnMut(usize) -> Result<()>) -> Result<Hash> {
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    f.rewind()?;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        update(n)?;
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().into())
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Entry {
    rel: PathBuf,
    identity: FileId,
    size: u64,
    mtime_ns: u128,
    #[serde(with = "crate::config::hash_hex")]
    sha256: Hash,
}
#[derive(Serialize, Deserialize, Default)]
struct Index<T = Vec<Entry>> {
    version: u8,
    root: PathBuf,
    files: T,
}
fn timestamp(f: &File) -> Result<u128> {
    Ok(f.metadata()?
        .modified()?
        .duration_since(UNIX_EPOCH)?
        .as_nanos())
}
pub struct Share {
    pub offer: Offer,
    entry: Entry,
    normalized: Box<str>,
    previous_copy: Option<usize>,
}
impl Share {
    pub fn matches(&self, q: &Query) -> bool {
        if let Some(hash) = q.hash {
            return self.entry.sha256 == hash;
        }
        // Query terms are alphanumeric, so they cannot span a path separator
        // or punctuation retained in the normalized path.
        q.terms.iter().all(|t| self.normalized.contains(t))
    }
    pub fn open(&self, root: &Path) -> Result<File> {
        let path = root.join(&self.entry.rel);
        let f = checked_file(&path, false)?;
        ensure!(
            path.canonicalize()? == path
                && identity(&f)? == self.entry.identity
                && timestamp(&f)? == self.entry.mtime_ns
                && f.metadata()?.len() == self.offer.file_size,
            "share changed"
        );
        Ok(f)
    }
}

#[derive(Default, Clone)]
pub struct Catalog {
    pub files: Vec<Arc<Share>>,
    pub table: Table,
    by_hash: HashMap<Hash, usize>,
    pub root: PathBuf,
}
// Dropping the progress receiver cancels disk I/O, including an in-flight
// hash. Aborting a Tokio blocking task alone would leave it running on quit.
pub(crate) struct Scan {
    pub task: tokio::task::JoinHandle<Result<Catalog>>,
    progress: tokio::sync::watch::Receiver<String>,
    previews: tokio::sync::watch::Receiver<Option<Arc<Catalog>>>,
}
impl Scan {
    pub fn start(root: PathBuf, index: PathBuf, initial: bool) -> Self {
        let (tx, progress) = tokio::sync::watch::channel("Counting files".to_owned());
        let (snapshots, previews) = tokio::sync::watch::channel(None);
        let task = tokio::task::spawn_blocking(move || {
            let mut last = Instant::now();
            let mut published = 0;
            Catalog::build(root, index, |done, total, bytes, catalog| {
                if tx.is_closed() {
                    return false;
                }
                if last.elapsed() >= Duration::from_secs(1) {
                    last = Instant::now();
                    let msg = match total {
                        None => format!("Counting files  {done} found"),
                        Some(total) => format!(
                            "Indexing  {done}/{total} files checked  {} MiB hashed",
                            bytes / (1 << 20)
                        ),
                    };
                    tx.send_replace(msg);
                    // Publish verified files during startup. Subsequent rescans
                    // keep the previous catalog available until the swap.
                    if initial && catalog.files.len() != published {
                        published = catalog.files.len();
                        snapshots.send_replace(Some(Arc::new(catalog.clone())));
                    }
                }
                true
            })
        });
        Self {
            task,
            progress,
            previews,
        }
    }
    pub fn progress(&self) -> String {
        self.progress.borrow().clone()
    }
    pub async fn cancel(self) {
        drop(self.progress);
        // Finish the atomic checkpoint before another run can use the profile.
        let _ = self.task.await;
    }
    pub fn preview(&mut self) -> Option<Arc<Catalog>> {
        if self.previews.has_changed().unwrap_or(false) {
            self.previews.borrow_and_update().clone()
        } else {
            None
        }
    }
}

impl Catalog {
    /// Only advertise a name if a listener can resolve it in our browse response.
    pub fn published(&self, name: &str) -> Result<&Offer> {
        let offer = crate::transfer::named_offer(self.files.iter().map(|s| &s.offer), name)?;
        ensure!(
            self.files
                .iter()
                .take(crate::transfer::LIST_LIMIT)
                .any(|s| &s.offer == offer),
            "This file is outside the first 1,000 files shown when browsing. Use an exact link."
        );
        Ok(offer)
    }

    pub(crate) fn local_path(&self, hash: &Hash) -> Option<PathBuf> {
        self.copies(hash).find_map(|share| {
            share.open(&self.root).ok()?;
            Some(self.root.join(&share.entry.rel))
        })
    }

    pub fn lookup(&self, hash: &Hash) -> Option<&Arc<Share>> {
        self.by_hash.get(hash).map(|&i| &self.files[i])
    }
    pub(crate) fn copies(&self, hash: &Hash) -> impl Iterator<Item = &Arc<Share>> {
        std::iter::successors(self.lookup(hash), |s| {
            s.previous_copy.map(|i| &self.files[i])
        })
    }
    pub fn scan(root: PathBuf, index: PathBuf) -> Result<Self> {
        Self::build(root, index, |_, _, _, _| true)
    }
    fn build(
        root: PathBuf,
        index: PathBuf,
        mut update: impl FnMut(usize, Option<usize>, u64, &Self) -> bool,
    ) -> Result<Self> {
        let mut catalog = Self {
            root,
            ..Self::default()
        };
        ensure!(
            catalog.root.canonicalize()? == catalog.root,
            "shared directory changed"
        );
        let old = read_json::<Index>(&index)
            .ok()
            .filter(|old| old.version == 2 && old.root == catalog.root)
            .unwrap_or_default();
        let cached: HashMap<_, _> = old.files.iter().map(|e| (&e.rel, e)).collect();
        let mut paths = vec![];
        let mut dirs = vec![catalog.root.clone()];
        while let Some(dir) = dirs.pop() {
            ensure!(update(paths.len(), None, 0, &catalog), "scan cancelled");
            if dir != catalog.root && dir.canonicalize().as_ref().ok() != Some(&dir) {
                continue;
            }
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(_) if dir != catalog.root => continue,
                Err(e) => return Err(e.into()),
            };
            for file in entries.flatten() {
                ensure!(update(paths.len(), None, 0, &catalog), "scan cancelled");
                let Ok(kind) = file.file_type() else { continue };
                if kind.is_dir() {
                    dirs.push(file.path())
                } else if kind.is_file() {
                    paths.push(file.path())
                }
            }
        }
        paths.sort();
        let total = Some(paths.len());
        let mut bytes = 0u64;
        let mut cancelled = false;
        for (done, path) in paths.into_iter().enumerate() {
            if !update(done, total, bytes, &catalog) {
                cancelled = true;
                break;
            }
            let rel = path.strip_prefix(&catalog.root)?.to_owned();
            let Some(file_name) = path.file_name().and_then(|v| v.to_str()) else {
                continue;
            };
            if file_name.len() > 1024 || file_name.chars().any(char::is_control) {
                continue;
            }
            let Ok(f) = checked_file(&path, false) else {
                continue;
            };
            let id = identity(&f)?;
            let size = f.metadata()?.len();
            let Ok(mtime_ns) = timestamp(&f) else {
                continue;
            };
            let sha256 = match cached
                .get(&rel)
                .filter(|e| e.identity == id && e.size == size && e.mtime_ns == mtime_ns)
            {
                Some(e) => e.sha256,
                None => match hash_file(f.try_clone()?, |n| {
                    bytes += n as u64;
                    cancelled = !update(done, total, bytes, &catalog);
                    ensure!(!cancelled, "scan cancelled");
                    Ok(())
                }) {
                    Ok(s)
                        if timestamp(&f).ok() == Some(mtime_ns) && f.metadata()?.len() == size =>
                    {
                        s
                    }
                    _ if cancelled => break,
                    _ => continue,
                },
            };
            let normalized = normalize(&rel.to_string_lossy()).into_boxed_str();
            for word in tokens(&normalized) {
                catalog.table.add(word)
            }
            catalog.table.set(hash_slot(sha256));
            // Link duplicates in the file list without allocating a vector for each unique hash.
            let previous_copy = catalog.by_hash.insert(sha256, catalog.files.len());
            let offer = Offer {
                file_size: size,
                file_name: file_name.into(),
                sha256,
            };
            catalog.files.push(Arc::new(Share {
                offer,
                entry: Entry {
                    rel,
                    identity: id,
                    size,
                    mtime_ns,
                    sha256,
                },
                normalized,
                previous_copy,
            }));
        }
        // Borrow both the new entries and any cached tail for the checkpoint.
        let mut next = Index {
            version: 2,
            root: catalog.root.clone(),
            files: catalog.files.iter().map(|s| &s.entry).collect::<Vec<_>>(),
        };
        if cancelled {
            // Retain cached hashes for the unvisited part of the sorted tree.
            let Some(last) = next.files.last() else {
                return Ok(catalog);
            };
            let tail = old.files.partition_point(|e| e.rel <= last.rel);
            next.files.extend(&old.files[tail..]);
        }
        if old.version != next.version || old.files.iter().ne(next.files.iter().copied()) {
            save_json(&index, &next)?
        }
        Ok(catalog)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_path_respects_word_and_directory_boundaries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let root = base.join("shared");
        let folder = root.join("Café");
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("Ｔango-東京.mp3"), b"sample")?;
        let c = Catalog::scan(root, base.join("index.json"))?;
        for text in ["AFE ang 京", "café tango", "東 mp3"] {
            let q = Query::new(text)?;
            assert!(c.files[0].matches(&q));
            assert!(c.table.matches(&q.bits));
        }
        for text in ["feta", "go東", "京mp"] {
            assert!(!c.files[0].matches(&Query::new(text)?));
        }
        Ok(())
    }

    #[test]
    fn interruption_preserves_completed_hashes_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("shared");
        fs::create_dir(&root).unwrap();
        let index = dir.path().join("index.json");
        fs::write(root.join("c"), b"previously cached").unwrap();
        Catalog::scan(root.clone(), index.clone()).unwrap();
        fs::write(root.join("a"), b"first").unwrap();
        fs::write(root.join("b"), vec![1u8; 200_000]).unwrap();
        let partial =
            Catalog::build(root.clone(), index.clone(), |_, _, bytes, _| bytes <= 5).unwrap();
        assert_eq!(partial.files.len(), 1);
        let checkpoint: Index = read_json(&index).unwrap();
        assert_eq!(checkpoint.files.len(), 2);
        assert_eq!(checkpoint.files[0].rel, Path::new("a"));
        assert_eq!(checkpoint.files[1].rel, Path::new("c"));
        let mut read = 0;
        let full = Catalog::build(root, index, |_, _, bytes, _| {
            read = bytes;
            true
        })
        .unwrap();
        assert_eq!(read, 200_000);
        assert_eq!(full.files.len(), 3);
    }
    #[test]
    fn path_terms_hash_cache_and_changed_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("shared");
        fs::create_dir(&root).unwrap();
        let path = root.join("Café Tango.zip");
        fs::write(&path, b"example").unwrap();
        let index = dir.path().join("index.json");
        for _ in 0..2 {
            let c = Catalog::scan(root.clone(), index.clone()).unwrap();
            assert_eq!(c.files.len(), 1);
            let q = Query::new("cafe tango").unwrap();
            assert!(c.table.matches(&q.bits));
            assert!(c.files[0].matches(&q));
            let urn = digest(File::open(&path).unwrap()).unwrap();
            assert!(c.files[0].matches(&Query::new(&crate::wire::urn(urn)).unwrap()));
            assert!(!c.files[0].matches(&Query::new("different").unwrap()));
        }
        let c = Catalog::scan(root.clone(), index).unwrap();
        fs::write(&path, b"changed").unwrap();
        assert!(c.files[0].open(&root).is_err());
    }
    #[test]
    fn exclude_links() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        let b = d.path().join("b");
        fs::write(&a, b"private").unwrap();
        fs::hard_link(&a, &b).unwrap();
        assert!(checked_file(&a, false).is_err());
        assert!(checked_file(&b, true).is_err());
        #[cfg(unix)]
        {
            fs::remove_file(&b).unwrap();
            std::os::unix::fs::symlink(&a, &b).unwrap();
            assert!(checked_file(&b, true).is_err());
        }
    }
}
