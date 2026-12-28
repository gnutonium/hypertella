//! A delayed reverse dial races the ordinary HyperDHT dial. Only the
//! successful stream ever gets a BROWSE or GET.
use super::{Connection, Key, Transport};
use crate::{routing::Router, wire::Id};
use anyhow::{Context, Result};
use std::{collections::HashMap, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    time::{sleep, timeout},
};

const MAX_PENDING: usize = 32;
type Reply = oneshot::Sender<Connection>;
pub(super) struct Request(Key, Reply);

pub(crate) struct Pushes {
    requests: mpsc::Receiver<Request>,
    pending: HashMap<(Key, Id), Reply>,
}

impl Transport {
    pub(crate) fn enable_push(&mut self) -> Pushes {
        let (tx, requests) = mpsc::channel(MAX_PENDING);
        self.push = Some(tx);
        Pushes {
            requests,
            pending: HashMap::new(),
        }
    }
}

impl Pushes {
    pub fn dispatch(&mut self, net: &Transport, router: &Router) {
        self.pending.retain(|_, reply| !reply.is_closed());
        while let Ok(Request(key, reply)) = self.requests.try_recv() {
            if !reply.is_closed()
                && self.pending.len() < MAX_PENDING
                && let Some(token) = router.send_push(key, &net.identity)
            {
                self.pending.insert((key, token), reply);
            }
        }
    }

    pub fn deliver(&mut self, key: Key, token: Id, conn: Connection) {
        if let Some(reply) = self.pending.remove(&(key, token)) {
            let _ = reply.send(conn);
        }
    }

    pub fn cancel(&mut self, key: Key) {
        self.pending.retain(|(peer, _), _| *peer != key);
    }
}

pub(super) async fn connect(
    key: Key,
    wait: Duration,
    requests: &mpsc::Sender<Request>,
    direct: impl Future<Output = Result<Connection>>,
) -> Result<Connection> {
    let attempt = async {
        tokio::pin!(direct);
        let delay = (wait / 4).min(Duration::from_secs(2));
        let failed = tokio::select! {
            result = &mut direct => match result {
                Ok(conn) => return Ok(conn),
                Err(err) => Some(err),
            },
            _ = sleep(delay) => None,
        };

        let (tx, rx) = oneshot::channel();
        let _ = requests.try_send(Request(key, tx));
        if let Some(error) = failed {
            return rx.await.map_err(|_| error);
        }
        tokio::pin!(rx);
        tokio::select! {
            result = &mut direct => match result {
                Ok(conn) => Ok(conn),
                Err(err) => rx.await.map_err(|_| err),
            },
            reply = &mut rx => match reply {
                Ok(conn) => Ok(conn),
                Err(_) => direct.await,
            },
        }
    };
    timeout(wait, attempt)
        .await
        .context("connection timed out")?
}
