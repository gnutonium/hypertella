use crate::{
    catalog::Catalog,
    config::Config,
    http,
    qrp::{RESET, Table},
    transport::{Connection, Key, Transport},
    wire::{self, QRP},
};
use anyhow::{Context, Result, ensure};
use std::sync::Arc;
use tokio::{sync::mpsc, time::timeout};
const CONNECT: &str = "HYPERTELLA CONNECT/1.0";
const OK: &str = "HYPERTELLA/1.0 200 OK";
pub enum Event {
    Open {
        ultra: bool,
        out: mpsc::Sender<Vec<u8>>,
        table: Table,
        published: Table,
    },
    Table(Table),
    Packet(Vec<u8>),
    Closed(Option<String>),
}
pub type Events = mpsc::Sender<(u64, Event)>;
pub struct Session {
    pub id: u64,
    pub local: Key,
    pub ultra: bool,
    pub advertised: Table,
    pub cfg: Config,
    pub tx: Events,
}
fn hello(line: &str, ultra: bool) -> Vec<u8> {
    format!(
        "{line}\r\nX-Ultrapeer: {}\r\n\r\n",
        if ultra { "True" } else { "False" }
    )
    .into_bytes()
}
fn role(line: &str, data: &[u8]) -> Result<bool> {
    if data == hello(line, true) {
        return Ok(true);
    }
    ensure!(data == hello(line, false), "missing role or bad handshake");
    Ok(false)
}
fn apply(current: &mut Option<Table>, data: &[u8]) -> Result<bool> {
    let p = wire::packet(data)?;
    ensure!(
        p.kind == QRP && p.ttl == 1 && p.hops == 0,
        "expected local QRP1"
    );
    if p.data == RESET {
        *current = Some(Table::default());
        return Ok(false);
    }
    current
        .as_mut()
        .context("missing QRP reset")?
        .apply(p.data)?;
    Ok(true)
}
pub fn publish(table: &Table) -> [Vec<u8>; 2] {
    [
        wire::encode(rand::random(), QRP, 1, 0, RESET),
        wire::encode(rand::random(), QRP, 1, 0, &table.patch()),
    ]
}
impl Session {
    async fn emit(&self, event: Event) -> Result<()> {
        self.tx
            .send((self.id, event))
            .await
            .map_err(|_| anyhow::anyhow!("node closed"))
    }
    pub async fn run(
        self,
        incoming: Option<Connection>,
        net: Transport,
        key: Key,
        catalog: Arc<Catalog>,
    ) {
        let result = async {
            let outbound = incoming.is_none();
            let mut conn = match incoming {
                Some(c) => c,
                None => net.connect(key, self.cfg.wait()).await?,
            };
            let wait = self.cfg.wait();
            if outbound {
                conn.stream.write(&hello(CONNECT, self.ultra)).await?
            }
            let first = http::read(&mut conn, wait).await?;
            if !outbound && !first.starts_with(b"HYPERTELLA") {
                let result =
                    http::serve(&mut conn, first, catalog, self.local, self.cfg.idle()).await;
                let _ = timeout(wait, conn.stream.shutdown()).await;
                return result;
            }
            drop(catalog);
            let peer_ultra = role(if outbound { OK } else { CONNECT }, &first)?;
            ensure!(self.ultra || peer_ultra, "leaf-to-leaf session");
            if !outbound {
                conn.stream.write(&hello(OK, self.ultra)).await?
            }
            self.search(conn, peer_ultra).await
        }
        .await;
        let _ = self
            .emit(Event::Closed(result.err().map(|e| e.to_string())))
            .await;
    }
    async fn search(&self, mut conn: Connection, peer_ultra: bool) -> Result<()> {
        // Leaves publish to their ultrapeers. Only ultrapeers receive tables.
        let wait = self.cfg.wait();
        let mut table = None;
        if peer_ultra {
            for frame in publish(&self.advertised) {
                timeout(wait, conn.stream.write(&frame)).await??
            }
        }
        if self.ultra {
            ensure!(
                !apply(&mut table, &http::read(&mut conn, wait).await?)?,
                "expected RESET"
            );
            ensure!(
                apply(&mut table, &http::read(&mut conn, wait).await?)?,
                "expected PATCH"
            );
        }
        let (out, mut outgoing) = mpsc::channel::<Vec<u8>>(64);
        self.emit(Event::Open {
            ultra: peer_ultra,
            out,
            table: table.clone().unwrap_or_default(),
            published: self.advertised.clone(),
        })
        .await?;
        let (mut reader, mut writer) = conn.stream.into_split();
        // Never cancel a partially read encrypted frame to service a write.
        let receive = async {
            while let Some(data) = reader.read().await? {
                let p = wire::packet(&data)?;
                if p.kind == QRP {
                    ensure!(self.ultra, "leaf received routing table");
                    if !apply(&mut table, &data)? {
                        let patch = timeout(wait, reader.read())
                            .await??
                            .context("missing PATCH")?;
                        ensure!(apply(&mut table, &patch)?, "expected PATCH");
                    }
                    self.emit(Event::Table(table.clone().unwrap())).await?;
                } else {
                    self.emit(Event::Packet(data)).await?;
                }
            }
            Ok(())
        };
        let send = async {
            while let Some(data) = outgoing.recv().await {
                timeout(wait, writer.write(&data)).await??
            }
            Ok(())
        };
        tokio::select! {r=receive=>r,r=send=>r}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mandatory_role_and_routing() {
        assert!(role(CONNECT, &hello(CONNECT, true)).unwrap());
        assert!(!role(OK, &hello(OK, false)).unwrap());
        assert!(role(CONNECT, b"HYPERTELLA CONNECT/1.0\r\n\r\n").is_err());
        let mut table = None;
        let [reset, patch] = publish(&Table::default());
        assert!(apply(&mut table, &patch).is_err());
        assert!(
            apply(
                &mut table,
                &wire::encode([0; 16], wire::QUERY, 1, 0, b"\0\0test\0")
            )
            .is_err()
        );
        assert!(!apply(&mut table, &reset).unwrap());
        assert!(apply(&mut table, &patch).unwrap());
    }
}
