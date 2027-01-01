//! Filesystem identity must survive queue reloads and changes of shared folder.
use hypertella::{Hit, Offer, Profile, Result, catalog::Catalog, downloads::Queue};
use std::{
    fs,
    time::{Duration, UNIX_EPOCH},
};

fn hit() -> Hit {
    Hit {
        result_no: 1,
        public_key: hex::encode([1; 32]),
        via_peer_key: String::new(),
        query_hops: 1,
        query_id_hex: String::new(),
        offer: Offer {
            file_size: 7,
            file_name: "name".into(),
            sha256: [0; 32],
        },
    }
}

#[tokio::test]
async fn removing_paused_job_preserves_unrelated_replacement() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let p = Profile::load(&dir.join("profile.json"))?;
    let mut q = Queue::open(p.jobs())?;
    let custom = dir.join("custom.txt");
    fs::write(&custom, b"old")?;
    let id = q.enqueue(&p, hit(), Some(&custom))?;
    q.action(&id, "pause").await?;
    fs::rename(&custom, dir.join("old.partial"))?;
    fs::write(&custom, b"unrelated new document")?;
    drop(q);
    let mut q = Queue::open(p.jobs())?;
    assert!(q.action(&id, "resume").await.is_err());
    q.store.jobs[0].status = "verification_failed".into();
    assert!(q.action(&id, "resume").await.is_err());
    q.action(&id, "remove").await?;
    assert!(q.store.jobs.is_empty());
    assert!(
        custom.is_file(),
        "removing the job deleted the replacement file"
    );
    assert_eq!(fs::read(custom)?, b"unrelated new document");
    Ok(())
}
#[test]
fn changing_shared_folder_invalidates_cached_digest() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().canonicalize()?;
    let index = dir.join("index.json");
    let mut hashes = vec![];
    for (name, bytes) in [("a", b"abc"), ("b", b"def")] {
        let folder = dir.join(name);
        fs::create_dir(&folder)?;
        let file = folder.join("same.txt");
        fs::write(&file, bytes)?;
        fs::File::options()
            .write(true)
            .open(file)?
            .set_modified(UNIX_EPOCH + Duration::from_secs(1234567890))?;
        let c = Catalog::scan(folder, index.clone())?;
        hashes.push(c.files[0].offer.sha256);
    }
    assert_ne!(
        hashes[0], hashes[1],
        "different files advertised under the same digest"
    );
    Ok(())
}

#[tokio::test]
async fn restart_and_remove_only_the_recorded_partial() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let p = Profile::load(&tmp.path().join("profile.json"))?;
    let mut q = Queue::open(p.jobs())?;
    let id = q.enqueue(&p, hit(), None)?;
    let partial = q.store.jobs[0].incomplete_path.clone();
    fs::write(&partial, b"corrupt")?;
    q.store.jobs[0].status = "verification_failed".into();
    q.save()?;
    let mut q = Queue::open(p.jobs())?;
    q.action(&id, "resume").await?;
    assert_eq!(fs::metadata(&partial)?.len(), 0);
    q.action(&id, "remove").await?;
    assert!(!partial.exists());
    Ok(())
}

#[tokio::test]
async fn missing_identity_does_not_authorize_modifying_existing_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let p = Profile::load(&tmp.path().join("profile.json"))?;
    let mut q = Queue::open(p.jobs())?;
    let id = q.enqueue(&p, hit(), None)?;
    let partial = q.store.jobs[0].incomplete_path.clone();
    q.action(&id, "pause").await?;
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(p.jobs())?)?;
    saved["jobs"][0]
        .as_object_mut()
        .unwrap()
        .remove("partialId");
    fs::write(p.jobs(), serde_json::to_vec(&saved)?)?;
    let mut q = Queue::open(p.jobs())?;
    assert!(q.action(&id, "resume").await.is_err());
    q.action(&id, "remove").await?;
    assert!(partial.exists());
    Ok(())
}

#[test]
fn replacing_a_file_with_matching_size_and_mtime_invalidates_index() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().canonicalize()?;
    let root = dir.join("shares");
    fs::create_dir(&root)?;
    let path = root.join("file");
    let index = dir.join("index.json");
    fs::write(&path, b"abc")?;
    let timestamp = path.metadata()?.modified()?;
    let before = Catalog::scan(root.clone(), index.clone())?;
    fs::rename(&path, dir.join("previous"))?;
    fs::write(&path, b"def")?;
    fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(timestamp)?;
    assert!(before.files[0].open(&root).is_err());
    let after = Catalog::scan(root, index)?;
    assert_ne!(before.files[0].offer.sha256, after.files[0].offer.sha256);
    Ok(())
}
