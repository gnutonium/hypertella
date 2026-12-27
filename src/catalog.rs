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
    time::UNIX_EPOCH,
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
pub fn digest(mut f: File) -> Result<String> {
    let mut hash = Sha1::new();
    let mut buf = [0u8; 65536];
    f.rewind()?;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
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

#[derive(Default)]
pub struct Catalog {
    pub files: Vec<Share>,
    pub table: Table,
    pub root: PathBuf,
}
impl Catalog {
    pub fn scan(root: PathBuf, index: PathBuf) -> Result<Self> {
        let old: Index = read_json(&index).unwrap_or_default();
        let cached: HashMap<_, _> = old.files.iter().map(|e| (&e.rel, e)).collect();
        let mut paths = vec![];
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            if dir.canonicalize()? != dir {
                continue;
            }
            for file in fs::read_dir(dir)?.flatten() {
                let Ok(kind) = file.file_type() else { continue };
                if kind.is_dir() {
                    dirs.push(file.path())
                } else if kind.is_file() {
                    paths.push(file.path())
                }
            }
        }
        paths.sort();
        let mut catalog = Self {
            root,
            ..Self::default()
        };
        for path in paths {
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
                None => match digest(f.try_clone()?) {
                    Ok(s) => s,
                    Err(_) => continue,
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
            catalog.files.push(Share {
                offer,
                entry: Entry {
                    rel,
                    size,
                    mtime_ns,
                    sha1_urn,
                },
                names,
            });
        }
        let next = Index {
            version: 1,
            files: catalog.files.iter().map(|s| s.entry.clone()).collect(),
        };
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
