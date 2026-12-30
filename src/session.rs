use crate::{
    catalog::Catalog,
    direct::{self, DirectRequest, IncomingDirect},
    qrp::Table,
    routing::Capacity,
    transfer,
    transport::framing::{receive, reject, send},
    transport::{Connection, Key, Relays, Transport, transfer_limits},
    wire::{self, DIRECT, Frame, HELLO, Id, PUSH, ROUTE, Software, VERSION, frame},
};
use anyhow::{Result, ensure};
use std::{sync::Arc, time::Duration};
use tokio::{sync::mpsc, time::timeout};

pub(crate) enum Start {
    Dial(Relays),
    Incoming(Box<Connection>),
    Callback(Id),
    Direct(DirectRequest, direct::Reply),
}

pub(crate) enum Event {
    Open {
        hello: Hello,
        out: mpsc::Sender<Vec<u8>>,
        table: Table,
        published: Table,
    },
    Table(Table),
    Capacity(Hello),
    Packet(Vec<u8>),
    Callback(Id, Box<Connection>),
    Direct(IncomingDirect),
    Closed(Option<String>),
}
pub type Events = mpsc::Sender<(u64, Event)>;
pub struct Session {
    pub id: u64,
    pub local: Key,
    pub ultra: bool,
    pub capacity: Capacity,
    pub rotate: bool,
    pub connect_timeout: Duration,
    pub idle_timeout: Duration,
    pub tx: Events,
    pub uploads: crate::uploads::Uploads,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Hello {
    pub ultra: bool,
    pub capacity: Capacity,
    pub software: Software,
}

pub fn hello(ultra: bool, c: Capacity) -> Vec<u8> {
    let mut data = frame(HELLO, &[VERSION, ultra as u8, c.leaves, c.mesh]);
    data.extend(wire::LOCAL_SOFTWARE.vendor);
    data.extend(wire::LOCAL_SOFTWARE.version);
    data
}

fn role(mut data: &[u8]) -> Result<Hello> {
    let [VERSION, role @ 0..=1, leaves, mesh] = wire::take(&mut data)? else {
        anyhow::bail!("invalid hello")
    };
    ensure!(role == 1 || leaves == 0, "leaf advertised leaf slots");
    let vendor = wire::take(&mut data)?;
    ensure!(
        vendor.iter().all(|b| (32..=126).contains(b)),
        "invalid vendor code"
    );
    let version = wire::take(&mut data)?;
    ensure!(data.is_empty(), "trailing hello data");
    Ok(Hello {
        ultra: role == 1,
        capacity: Capacity { leaves, mesh },
        software: Software { vendor, version },
    })
}

fn table(frame: &Frame<'_>) -> Result<Table> {
    ensure!(frame.kind == ROUTE, "expected routing summary");
    Table::decode(frame.payload)
}

pub fn publish(t: &Table) -> Vec<u8> {
    frame(ROUTE, t.bytes())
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
        start: Start,
        net: Transport,
        key: Key,
        catalog: Arc<Catalog>,
        advertised: Table,
    ) {
        let result = self.start(start, net, key, catalog, advertised).await;
        let _ = self
            .emit(Event::Closed(result.err().map(|e| e.to_string())))
            .await;
    }

    async fn start(
        &self,
        start: Start,
        net: Transport,
        key: Key,
        catalog: Arc<Catalog>,
        advertised: Table,
    ) -> Result<()> {
        let outbound = matches!(start, Start::Dial(_));
        let wait = self.connect_timeout;
        let mut bytes = Vec::new();
        let mut conn = match start {
            Start::Incoming(c) => *c,
            Start::Dial(relays) => net.connect_search(key, wait, &relays).await?,
            Start::Direct(request, reply) => {
                drop((catalog, advertised));
                let result = direct::open(&net, key, &request, wait).await;
                direct::hand_off(reply, result).await;
                return Ok(());
            }
            Start::Callback(id) => {
                let mut conn = net.dial_transfer(key, wait).await?;
                let mut callback = frame(PUSH, &[VERSION]);
                callback.extend(id);
                send(&mut conn, &callback, wait).await?;
                let first = receive(&mut conn, wait, &mut bytes).await?;
                return self.serve(conn, first, catalog).await;
            }
        };
        let greeting = hello(self.ultra, self.capacity);
        if outbound {
            send(&mut conn, &greeting, wait).await?
        }
        let first = receive(&mut conn, wait, &mut bytes).await?;
        if !outbound {
            match first.kind {
                DIRECT => {
                    drop((catalog, advertised));
                    return direct::incoming(conn, first, wait, async |request| {
                        self.emit(Event::Direct(request)).await
                    })
                    .await;
                }
                PUSH => {
                    let [VERSION, id @ ..] = first.payload else {
                        return reject(&mut conn, wire::MALFORMED, wait).await;
                    };
                    let Ok(id) = id.try_into() else {
                        return reject(&mut conn, wire::MALFORMED, wait).await;
                    };
                    transfer_limits(&conn);
                    return self.emit(Event::Callback(id, Box::new(conn))).await;
                }
                HELLO => {}
                _ => return self.serve(conn, first, catalog).await,
            }
        }
        drop(catalog);
        let peer = match role(first.payload) {
            Ok(peer) if first.kind == HELLO => peer,
            _ => {
                let _ = reject(&mut conn, wire::MALFORMED, wait).await;
                anyhow::bail!("invalid hello")
            }
        };
        if !self.ultra && !peer.ultra {
            let _ = reject(&mut conn, wire::DENIED, wait).await;
            anyhow::bail!("leaf-to-leaf session");
        }
        if !outbound {
            let full = if peer.ultra {
                self.capacity.mesh == 0 && !(self.rotate && peer.capacity.mesh > 0)
            } else {
                self.capacity.leaves == 0
            };
            if full {
                return reject(&mut conn, wire::BUSY, wait).await;
            }
            send(&mut conn, &greeting, wait).await?
        }
        self.search(conn, peer, advertised).await
    }

    async fn serve(
        &self,
        mut conn: Connection,
        first: Frame<'_>,
        catalog: Arc<Catalog>,
    ) -> Result<()> {
        transfer_limits(&conn);
        let result = transfer::serve_inner(
            &mut conn,
            first,
            catalog,
            self.local,
            self.idle_timeout,
            Some((&self.uploads, self.id)),
        )
        .await;
        let shutdown = timeout(self.connect_timeout, conn.stream.shutdown()).await;
        if result.is_ok() && matches!(shutdown, Ok(Ok(()))) {
            self.uploads.acknowledge(self.id);
        }
        result
    }

    async fn search(&self, mut conn: Connection, peer: Hello, advertised: Table) -> Result<()> {
        let wait = self.connect_timeout;
        let ultra = peer.ultra;
        if ultra {
            send(&mut conn, &publish(&advertised), wait).await?
        }
        let initial = if self.ultra {
            let mut bytes = Vec::new();
            let summary = receive(&mut conn, wait, &mut bytes).await?;
            let Ok(t) = table(&summary) else {
                let _ = reject(&mut conn, wire::MALFORMED, wait).await;
                anyhow::bail!("invalid routing summary");
            };
            t
        } else {
            Table::default()
        };
        let (out, mut outgoing) = mpsc::channel::<Vec<u8>>(64);
        let replies = out.downgrade();
        self.emit(Event::Open {
            hello: peer,
            out,
            table: initial,
            published: advertised,
        })
        .await?;
        let (mut reader, mut writer) = conn.stream.into_split();
        let mut malformed = false;
        let receive = async {
            while let Some(data) = reader.read().await? {
                let event = self.search_event(ultra, data).inspect_err(|e| {
                    malformed = !e.is::<wire::PeerError>();
                })?;
                self.emit(event).await?
            }
            Ok::<_, anyhow::Error>(())
        };
        let send = async {
            while let Some(data) = outgoing.recv().await {
                timeout(wait, writer.write(&data)).await??;
                if data.first() == Some(&wire::ERROR) {
                    break;
                }
            }
            timeout(wait, writer.shutdown()).await??;
            Ok(())
        };
        // Continue the same writer through the final ERROR. Cancelling a
        // partially written encrypted message would corrupt the next one.
        tokio::pin!(send);
        tokio::select! {
            result = receive => {
                if malformed
                    && let Some(out) = replies.upgrade()
                    && out.try_send(wire::PeerError::from(wire::MALFORMED).encode()).is_ok()
                {
                    let _ = timeout(wait, send).await;
                }
                result
            },
            result = &mut send => result,
        }
    }

    fn search_event(&self, ultra: bool, data: Vec<u8>) -> Result<Event> {
        let frame = Frame::parse(&data)?;
        frame.check_error()?;
        match frame.kind {
            ROUTE => {
                ensure!(self.ultra, "leaf received route");
                Ok(Event::Table(table(&frame)?))
            }
            HELLO => {
                let peer = role(frame.payload)?;
                ensure!(peer.ultra && ultra, "unexpected role change");
                Ok(Event::Capacity(peer))
            }
            _ => {
                wire::routed(frame)?;
                Ok(Event::Packet(data))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versioned_hello_and_route() -> Result<()> {
        let cap = Capacity {
            leaves: 45,
            mesh: 3,
        };
        let greeting = hello(true, cap);
        let example = Frame::parse(b"\x01\0\0\x01\x01\x2d\x03HYPR\0\x07\0")?;
        assert_eq!(role(example.payload)?.software.version, [0, 7, 0]);
        assert_eq!(&greeting[..11], b"\x01\0\0\x01\x01\x2d\x03HYPR");
        let payload = Frame::parse(&greeting)?.payload;
        assert_eq!(
            role(payload)?,
            Hello {
                ultra: true,
                capacity: cap,
                software: wire::LOCAL_SOFTWARE
            }
        );
        assert!(role(Frame::parse(&hello(false, cap))?.payload).is_err());
        for end in 0..payload.len() {
            assert!(role(&payload[..end]).is_err());
        }
        for (offset, byte) in [(0, VERSION + 1), (1, 2), (4, 31), (7, 127), (6, 255)] {
            let mut bad = payload.to_vec();
            bad[offset] = byte;
            assert!(role(&bad).is_err());
        }
        let mut other = payload.to_vec();
        other[4..].copy_from_slice(b"Test\xff\0\x03");
        let software = role(&other)?.software;
        assert_eq!(software.vendor, *b"Test");
        assert_eq!(software.version, [255, 0, 3]);
        other.push(1);
        assert!(role(&other).is_err());
        let mut t = Table::default();
        t.add("hello");
        assert!(table(&Frame::parse(&publish(&t))?)? == t);
        let ext = wire::Extensions::parse(b"\x01\0x")?;
        assert!(table(&Frame::parse(&ext.frame(ROUTE, t.bytes()))?)? == t);
        Ok(())
    }
}
