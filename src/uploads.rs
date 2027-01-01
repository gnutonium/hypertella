use crate::{Key, Offer};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::SystemTime,
};

const HISTORY: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadState {
    Sending,
    Sent,
    Acknowledged,
    Interrupted,
}

#[derive(Clone, Debug)]
pub struct Upload {
    pub id: u64,
    pub peer: Key,
    pub file_name: String,
    pub file_size: u64,
    pub offset: u64,
    pub requested: u64,
    pub sent: u64,
    pub started: SystemTime,
    pub finished: Option<SystemTime>,
    pub state: UploadState,
}

#[derive(Default)]
struct History {
    started: u64,
    active: BTreeMap<u64, Upload>,
    recent: VecDeque<Upload>,
}

#[derive(Clone, Default)]
pub(crate) struct Uploads(Arc<Mutex<History>>);

impl Uploads {
    pub fn snapshot(&self) -> Vec<Upload> {
        let log = self.0.lock().unwrap();
        log.active
            .values()
            .rev()
            .chain(&log.recent)
            .cloned()
            .collect()
    }

    pub fn counts(&self) -> (usize, u64) {
        let log = self.0.lock().unwrap();
        (log.active.len(), log.started)
    }

    pub fn acknowledge(&self, id: u64) {
        let mut log = self.0.lock().unwrap();
        if let Some(upload) = log.recent.iter_mut().find(|u| u.id == id)
            && upload.state == UploadState::Sent
        {
            upload.state = UploadState::Acknowledged;
        }
    }

    pub fn start(
        &self,
        id: u64,
        peer: Key,
        offer: &Offer,
        offset: u64,
        requested: u64,
    ) -> Sending<'_> {
        let mut log = self.0.lock().unwrap();
        log.started += 1;
        log.active.insert(
            id,
            Upload {
                id,
                peer,
                file_name: offer.file_name.clone(),
                file_size: offer.file_size,
                offset,
                requested,
                sent: 0,
                started: SystemTime::now(),
                finished: None,
                state: UploadState::Sending,
            },
        );
        Sending {
            uploads: self,
            id,
            complete: false,
        }
    }
}

pub(crate) struct Sending<'a> {
    uploads: &'a Uploads,
    id: u64,
    complete: bool,
}

impl Sending<'_> {
    pub fn progress(&self, sent: u64) {
        let mut log = self.uploads.0.lock().unwrap();
        log.active.get_mut(&self.id).unwrap().sent = sent;
    }

    pub fn finish(mut self) {
        self.complete = true;
    }
}

impl Drop for Sending<'_> {
    fn drop(&mut self) {
        let mut log = self.uploads.0.lock().unwrap();
        let mut upload = log.active.remove(&self.id).unwrap();
        upload.finished = Some(SystemTime::now());
        upload.state = if self.complete {
            UploadState::Sent
        } else {
            UploadState::Interrupted
        };
        log.recent.push_front(upload);
        log.recent.truncate(HISTORY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_ranges_keep_progress_and_active_transfers_outlive_history() {
        let log = Uploads::default();
        let offer = Offer {
            file_name: "music.mp3".into(),
            file_size: 500,
            sha256: [2; 32],
        };
        let slow = log.start(1, [3; 32], &offer, 200, 300);
        slow.progress(78);
        for id in 2..=102 {
            let fast = log.start(id, [4; 32], &offer, 0, 500);
            fast.progress(500);
            fast.finish();
        }
        assert_eq!(log.counts(), (1, 102));
        log.acknowledge(102);
        let active = log.snapshot();
        assert_eq!(active[1].state, UploadState::Acknowledged);
        assert_eq!(active[2].state, UploadState::Sent);
        assert_eq!(active.len(), HISTORY + 1);
        assert_eq!(active[0].state, UploadState::Sending);
        assert_eq!(active[1].id, 102);
        drop(slow);
        assert_eq!(log.counts(), (0, 102));
        let rows = log.snapshot();
        assert_eq!(rows.len(), HISTORY);
        assert_eq!(rows[0].state, UploadState::Interrupted);
        assert_eq!(
            (rows[0].offset, rows[0].sent, rows[0].requested),
            (200, 78, 300)
        );
        assert!(rows[0].finished.is_some());
    }
}
