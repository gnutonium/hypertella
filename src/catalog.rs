use crate::{
    config::{read_json, save_json},
    qrp::{Table, words},
    wire::{Offer, Query},
};
use anyhow::{Result, ensure};
use data_encoding::BASE32_NOPAD;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, File},
    io::{Read, Seek},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};

// Compare open file identities and reject hard links on each supported OS.
#[cfg(unix)]
fn identity(f: &File) -> Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = f.metadata()?;
    ensure!(m.nlink() == 1, "multiple file links");
    Ok((m.dev(), m.ino()))
}
#[cfg(windows)]
fn identity(f: &File) -> Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the handle lives through the call. Windows initializes info on success.
    let info = unsafe {
        if GetFileInformationByHandle(f.as_raw_handle(), info.as_mut_ptr()) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        info.assume_init()
    };
    ensure!(info.nNumberOfLinks == 1, "multiple file links");
    Ok((
        info.dwVolumeSerialNumber.into(),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}
pub fn checked_file(path: &Path, append: bool) -> Result<File> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected a regular file"
    );
    let f = File::options().read(true).append(append).open(path)?;
    ensure!(
        f.metadata()?.is_file()
            && path.symlink_metadata()?.is_file()
            && identity(&f)? == identity(&File::open(path)?)?,
        "file changed"
    );
    Ok(f)
}
pub fn digest(f: File) -> Result<String> {
    hash_file(f, |_| Ok(()))
}
fn hash_file(mut f: File, mut update: impl FnMut(usize) -> Result<()>) -> Result<String> {
    let mut hash = Sha1::new();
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
    Ok(format!(
        "urn:sha1:{}",
        BASE32_NOPAD.encode(&hash.finalize())
    ))
}
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Entry {
    rel: PathBuf,
    size: u32,
    mtime_ns: u128,
    sha1_urn: String,
}
#[derive(Serialize, Deserialize, Default)]
struct Index {
    version: u8,
    files: Vec<Entry>,
}
fn timestamp(f: &File) -> Result<u128> {
    Ok(f.metadata()?
        .modified()?
        .duration_since(UNIX_EPOCH)?
        .as_nanos())
}
struct Name {
    base: String,
    terms: BTreeSet<String>,
}
impl Name {
    fn new(path: &str) -> Self {
        Self {
            base: path
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
                .to_lowercase(),
            terms: words(path),
        }
    }
    fn matches(&self, q: &Query) -> bool {
        if q.terms.is_empty() {
            return self.base.contains(&q.text.to_lowercase());
        }
        q.terms
            .iter()
            .all(|t| self.terms.contains(t) || self.base.contains(t))
    }
}
pub struct Share {
    pub offer: Offer,
    entry: Entry,
    names: Vec<Name>,
}
impl Share {
    pub fn matches(&self, q: &Query) -> bool {
        if !q.urns.is_empty()
            && !q
                .urns
                .iter()
                .any(|u| u.eq_ignore_ascii_case(&self.entry.sha1_urn))
        {
            return false;
        }
        if q.text.is_empty() {
            return !q.urns.is_empty();
        }
        self.names.iter().any(|n| n.matches(q))
    }
    pub fn open(&self, root: &Path) -> Result<File> {
        let path = root.join(&self.entry.rel);
        let f = checked_file(&path, false)?;
        ensure!(
            path.canonicalize()? == path
                && timestamp(&f)? == self.entry.mtime_ns
                && f.metadata()?.len() == u64::from(self.offer.file_size),
            "share changed"
        );
        Ok(f)
    }
}

#[derive(Default, Clone)]
pub struct Catalog {
    pub files: Vec<Arc<Share>>,
    pub table: Table,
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
        let old: Index = read_json(&index).unwrap_or_default();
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
            let Ok(size) = u32::try_from(f.metadata()?.len()) else {
                continue;
            };
            let Ok(mtime_ns) = timestamp(&f) else {
                continue;
            };
            let sha1_urn = match cached.get(&rel).filter(|e| {
                e.size == size
                    && e.mtime_ns == mtime_ns
                    && crate::wire::sha1_urn(&e.sha1_urn).as_ref() == Some(&e.sha1_urn)
            }) {
                Some(e) => e.sha1_urn.clone(),
                None => match hash_file(f.try_clone()?, |n| {
                    bytes += n as u64;
                    cancelled = !update(done, total, bytes, &catalog);
                    ensure!(!cancelled, "scan cancelled");
                    Ok(())
                }) {
                    Ok(s)
                        if timestamp(&f).ok() == Some(mtime_ns)
                            && f.metadata()?.len() == u64::from(size) =>
                    {
                        s
                    }
                    _ if cancelled => break,
                    _ => continue,
                },
            };
            let mut names = vec![Name::new(&rel.to_string_lossy())];
            if file_name.to_ascii_lowercase().ends_with(".zip")
                && let Ok(zip) = zip::ZipArchive::new(f)
            {
                names.extend(
                    zip.file_names()
                        .take(10000)
                        .filter(|s| s.len() <= 1024)
                        .map(Name::new),
                );
            }
            for name in &names {
                for word in &name.terms {
                    catalog.table.add(word)
                }
            }
            let offer = Offer {
                file_index: catalog.files.len() as u32 + 1,
                file_size: size,
                file_name: file_name.into(),
                sha1_urn: Some(sha1_urn.clone()),
            };
            catalog.files.push(Arc::new(Share {
                offer,
                entry: Entry {
                    rel,
                    size,
                    mtime_ns,
                    sha1_urn,
                },
                names,
            }));
        }
        let mut next = Index {
            version: 1,
            files: catalog.files.iter().map(|s| s.entry.clone()).collect(),
        };
        if cancelled {
            // Retain cached hashes for the unvisited part of the sorted tree.
            let Some(last) = next.files.last() else {
                return Ok(catalog);
            };
            let tail = old.files.partition_point(|e| e.rel <= last.rel);
            next.files.extend_from_slice(&old.files[tail..]);
        }
        if old.version != 1 || old.files != next.files {
            save_json(&index, &next)?
        }
        Ok(catalog)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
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
    fn archive_terms_hash_cache_and_changed_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("shared");
        fs::create_dir(&root).unwrap();
        let path = root.join("album.zip");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        zip.start_file(
            "music/Café Tango.mp3",
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        zip.write_all(b"example").unwrap();
        drop(zip.finish().unwrap());
        let index = dir.path().join("index.json");
        for _ in 0..2 {
            let c = Catalog::scan(root.clone(), index.clone()).unwrap();
            assert_eq!(c.files.len(), 1);
            let q = Query::new("cafe tango").unwrap();
            assert!(c.table.matches(&q.terms));
            assert!(c.files[0].matches(&q));
            let urn = digest(File::open(&path).unwrap()).unwrap();
            assert!(c.files[0].matches(&Query::new(&urn).unwrap()));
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
