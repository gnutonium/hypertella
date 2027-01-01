//! A private inbox per desktop profile. The OS releases the owner lock on exit.
//! A separate short-lived lock serializes startup and delivery, including on Windows.
use crate::links::{Link, MAX_URI};
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, TryLockError},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub struct Instance {
    _owner: File,
    guard: File,
    inbox: PathBuf,
}

fn locked<T>(guard: &File, f: impl FnOnce() -> Result<T>) -> Result<T> {
    guard.lock()?;
    let result = f();
    guard.unlock()?;
    result
}

fn lock_file(path: PathBuf) -> Result<File> {
    Ok(File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(path)?)
}

impl Instance {
    pub fn acquire(base: &Path, profile: &Path, link: Option<&Link>) -> Result<Option<Self>> {
        let path = std::path::absolute(profile)?;
        let parent = path.parent().context("Missing profile directory")?;
        fs::create_dir_all(parent)?;
        let path = parent
            .canonicalize()?
            .join(path.file_name().context("Invalid profile")?);
        let name = hex::encode(Sha256::digest(path.as_os_str().as_encoded_bytes()));
        let dir = base.join("instances").join(name);
        fs::create_dir_all(&dir)?;
        let guard = lock_file(dir.join("delivery.lock"))?;
        let owner = lock_file(dir.join("desktop.lock"))?;
        let inbox = dir.join("inbox");
        let first = locked(&guard, || {
            match owner.try_lock() {
                Ok(()) => {
                    // Never replay unprocessed links after a crash.
                    let tmp = tempfile::NamedTempFile::new_in(&dir)?;
                    tmp.persist(&inbox)?;
                    Ok(true)
                }
                Err(TryLockError::WouldBlock) => {
                    let mut file = File::options().append(true).open(&inbox)?;
                    ensure!(
                        file.metadata()?.len() < (32 * MAX_URI) as u64,
                        "Link inbox is full"
                    );
                    match link {
                        Some(link) => writeln!(file, "{link}")?,
                        None => writeln!(file)?,
                    }
                    Ok(false)
                }
                Err(TryLockError::Error(e)) => bail!(e),
            }
        })?;
        Ok(first.then_some(Self {
            _owner: owner,
            guard,
            inbox,
        }))
    }

    /// Empty messages just restore the window. Never interpret arbitrary CLI input.
    pub fn read(&self) -> Result<Vec<Option<Link>>> {
        if self.inbox.metadata()?.len() == 0 {
            return Ok(vec![]);
        }
        let messages = locked(&self.guard, || {
            let mut file = File::options().read(true).write(true).open(&self.inbox)?;
            let mut messages = String::new();
            (&mut file)
                .take((33 * MAX_URI + 1) as u64)
                .read_to_string(&mut messages)?;
            file.set_len(0)?;
            Ok(messages)
        })?;
        messages
            .lines()
            .map(|s| {
                if s.is_empty() {
                    Ok(None)
                } else {
                    Link::parse(s).map(Some)
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forward_once_to_the_correct_profile() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("a.json");
        let b = dir.path().join("b.json");
        let open = |p: &Path, link: Option<&Link>| Instance::acquire(dir.path(), p, link);
        let first = open(&a, None)?.unwrap();
        let second = open(&b, None)?.unwrap();
        let link = Link::Search("cats + dogs".into());
        assert!(open(&a, Some(&link))?.is_none());
        assert!(open(&a, None)?.is_none());
        assert!(second.read()?.is_empty());
        assert_eq!(first.read()?, [Some(link.clone()), None]);
        assert!(first.read()?.is_empty());
        assert!(open(&a, Some(&link))?.is_none());
        drop(first);
        assert!(open(&a, None)?.unwrap().read()?.is_empty());
        Ok(())
    }
}
