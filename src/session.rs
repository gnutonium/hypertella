use crate::{
    catalog::Catalog,
    config::Config,
    qrp::Table,
    routing::Capacity,
    transfer::{self, read, send},
    transport::{Connection, Key, Transport},
    wire::{self, ERROR, HELLO, ROUTE, VERSION},
};
use anyhow::{Context, Result, ensure};
use std::sync::Arc;
use tokio::{sync::mpsc, time::timeout};

pub enum Event {
    Open {
        ultra: bool,
        capacity: Capacity,
        hint: Option<Key>,
        out: mpsc::Sender<Vec<u8>>,
        table: Table,
        published: Table,
    },
    Table(Table),
    Capacity(Capacity),
    Packet(Vec<u8>),
    Closed(Option<String>),
}
pub type Events = mpsc::Sender<(u64, Event)>;
pub struct Session {
    pub id: u64,
    pub local: Key,
    pub ultra: bool,
    pub capacity: Capacity,
    pub rotate: bool,
    pub hint: Option<Key>,
    pub advertised: Table,
    pub cfg: Config,
    pub tx: Events,
}
pub fn hello(ultra: bool, c: Capacity) -> [u8; 5] {
    [HELLO, VERSION, ultra as u8, c.leaves, c.mesh]
}
fn role(data: &[u8]) -> Result<(bool, Capacity)> {
    let &[HELLO, VERSION, role @ 0..=1, leaves, mesh] = data else {
        anyhow::bail!("invalid hello")
    };
    ensure!(role == 1 || leaves == 0, "leaf advertised leaf slots");
    Ok((role == 1, Capacity { leaves, mesh }))
}
fn initial(data: &[u8]) -> Result<(bool, Capacity, Option<Key>)> {
    let (header, extra) = data.split_at_checked(5).context("short hello")?;
    let (ultra, cap) = role(header)?;
    let hint = if extra.is_empty() {
        None
    } else {
        ensure!(ultra, "leaf sent referral");
        Some(extra.try_into()?)
    };
    Ok((ultra, cap, hint))
}
fn table(data: &[u8]) -> Result<Table> {
    Table::decode(
        data.strip_prefix(&[ROUTE])
            .context("expected routing summary")?,
    )
}
pub fn publish(t: &Table) -> Vec<u8> {
    [&[ROUTE][..], t.bytes()].concat()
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
            let wait = self.cfg.wait();
            let mut conn = match incoming {
                Some(c) => c,
                None => net.connect(key, wait).await?,
            };
            let mut greeting = hello(self.ultra, self.capacity).to_vec();
            if let Some(hint) = self.hint {
                greeting.extend(hint)
            }
            if outbound {
                send(&mut conn, &greeting, wait).await?
            }
            let first = read(&mut conn, wait).await?;
            if !outbound && first.first() != Some(&HELLO) {
                let result =
                    transfer::serve(&mut conn, first, catalog, self.local, self.cfg.idle()).await;
                let _ = timeout(wait, conn.stream.shutdown()).await;
                return result;
            }
            drop(catalog);
            let (ultra, cap, hint) = initial(&first)?;
            ensure!(self.ultra || ultra, "leaf-to-leaf session");
            if !outbound {
                let full = if ultra {
                    self.capacity.mesh == 0 && !(self.rotate && cap.mesh > 0)
                } else {
                    self.capacity.leaves == 0
                };
                if full {
                    send(&mut conn, &[ERROR, 4], wait).await?;
                    let _ = timeout(wait, conn.stream.shutdown()).await;
                    anyhow::bail!("role full")
                }
                send(&mut conn, &greeting, wait).await?
            }
            self.search(conn, ultra, cap, hint).await
        }
        .await;
        let _ = self
            .emit(Event::Closed(result.err().map(|e| e.to_string())))
            .await;
    }
    async fn search(
        &self,
        mut conn: Connection,
        ultra: bool,
        capacity: Capacity,
        hint: Option<Key>,
    ) -> Result<()> {
        let wait = self.cfg.wait();
        if ultra {
            send(&mut conn, &publish(&self.advertised), wait).await?
        }
        let initial = if self.ultra {
            table(&read(&mut conn, wait).await?)?
        } else {
            Table::default()
        };
        let (out, mut outgoing) = mpsc::channel::<Vec<u8>>(64);
        self.emit(Event::Open {
            ultra,
            capacity,
            hint,
            out,
            table: initial,
            published: self.advertised.clone(),
        })
        .await?;
        let (mut reader, mut writer) = conn.stream.into_split();
        let receive = async {
            while let Some(data) = reader.read().await? {
                match data.first() {
                    Some(&ROUTE) => {
                        ensure!(self.ultra, "leaf received route");
                        self.emit(Event::Table(table(&data)?)).await?
                    }
                    Some(&HELLO) => {
                        let (role, cap) = role(&data)?;
                        ensure!(role && ultra, "unexpected role change");
                        self.emit(Event::Capacity(cap)).await?
                    }
                    _ => {
                        wire::packet(&data)?;
                        self.emit(Event::Packet(data)).await?
                    }
                }
            }
            Ok(())
        };
        let send = async {
            while let Some(data) = outgoing.recv().await {
                timeout(wait, writer.write(&data)).await??
            }
            timeout(wait, writer.shutdown()).await??;
            Ok(())
        };
        tokio::select! {
            result = receive => result,
            result = send => result,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versioned_hello_and_route() {
        let cap = Capacity {
            leaves: 45,
            mesh: 3,
        };
        assert_eq!(hello(true, cap), [HELLO, 1, 1, 45, 3]);
        assert_eq!(role(&hello(true, cap)).unwrap(), (true, cap));
        assert!(role(&[HELLO, VERSION + 1, 1, 2, 3]).is_err());
        assert!(role(&hello(false, cap)).is_err());
        let mut greeting = hello(true, cap).to_vec();
        greeting.extend([8; 32]);
        assert_eq!(initial(&greeting).unwrap().2, Some([8; 32]));
        greeting.pop();
        assert!(initial(&greeting).is_err());
        assert!(table(&[wire::QUERY]).is_err());
        let mut t = Table::default();
        t.add("hello");
        assert!(table(&publish(&t)).unwrap() == t);
    }
}
