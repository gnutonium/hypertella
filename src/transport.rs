//! HyperDHT listener. Search, transfers and DIRECT each get their own encrypted stream.
//! A swarm's one-connection-per-key policy would reject concurrent GETs.
pub(crate) mod framing;
pub(crate) mod push;

use anyhow::{Context, Result, ensure};
use libudx::UdxRuntime;
use peeroxide_dht::{
    crypto::hash,
    holepuncher::Holepuncher,
    hyperdht::{
        self, ConnectOpts, HyperDhtConfig, HyperDhtHandle, KeyPair, PeerConnection, ServerEvent,
        StreamLimits,
    },
    hyperdht_messages::*,
    messages::Ipv4Peer,
    noise::Keypair,
    noise_wrap::NoiseWrap,
    secret_stream::SecretStream,
    secure_payload::SecurePayload,
    socket_pool::SocketPool,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{Semaphore, mpsc, oneshot},
    time::timeout,
};

pub type Key = [u8; 32];
pub type Connection = PeerConnection;
pub(crate) type Relays = Vec<Ipv4Peer>;
pub(crate) type Candidates = HashMap<Key, Relays>;
const SEARCH: StreamLimits = StreamLimits::constrained();
const TRANSFER: StreamLimits = StreamLimits::mobile();

pub(crate) fn transfer_limits(conn: &Connection) {
    let stream = conn.stream.get_ref();
    stream.set_read_buffer_limit(TRANSFER.read_buffer_limit);
    stream.set_write_buffer_limit(TRANSFER.write_buffer_limit);
}

type Reply = oneshot::Sender<Option<Vec<u8>>>;
const SETUP: Duration = Duration::from_secs(30);
fn topic() -> Key {
    Sha256::digest(crate::wire::domain("public")).into()
}

#[derive(Clone)]
pub struct Transport {
    dht: HyperDhtHandle,
    runtime: Arc<UdxRuntime>,
    identity: Arc<KeyPair>,
    push: Option<mpsc::Sender<push::Request>>,
}
impl Transport {
    pub async fn start(
        seed: Key,
        bootstrap: Option<Vec<String>>,
        limit: usize,
    ) -> Result<(Self, mpsc::Receiver<Connection>)> {
        let mut config = HyperDhtConfig::with_public_bootstrap();
        if let Some(nodes) = bootstrap {
            if !nodes.is_empty() && nodes.iter().all(|n| n.starts_with("127.0.0.1:")) {
                config.dht.firewalled = false;
            }
            config.dht.bootstrap = nodes;
        }
        let runtime = Arc::new(UdxRuntime::new()?);
        let (_, dht, events) = hyperdht::spawn(&runtime, config).await?;
        let identity = Arc::new(KeyPair::from_seed(seed));
        dht.register_server(&hash(&identity.public_key));
        let net = Self {
            dht,
            runtime,
            identity,
            push: None,
        };
        let (tx, rx) = mpsc::channel(16);
        tokio::spawn(net.clone().listen(events, tx, limit));
        Ok((net, rx))
    }
    pub fn key(&self) -> Key {
        self.identity.public_key
    }
    pub async fn discover(&self, ultra: bool) -> Result<Vec<Key>> {
        self.refresh(ultra, true).await
    }
    pub async fn retire(&self) {
        let _ = self.dht.unannounce(topic(), &self.identity).await;
    }
    pub async fn refresh(&self, ultra: bool, lookup: bool) -> Result<Vec<Key>> {
        Ok(self
            .discover_peers(ultra, lookup)
            .await?
            .unwrap_or_default()
            .into_keys()
            .collect())
    }

    // None means a renewal without a lookup. An empty map means the DHT
    // actually answered and had no other ultrapeers to offer.
    pub(crate) async fn discover_peers(
        &self,
        ultra: bool,
        lookup: bool,
    ) -> Result<Option<Candidates>> {
        self.dht.bootstrapped().await?;
        self.dht
            .announce(hash(&self.key()), &self.identity, &[])
            .await?;
        if ultra {
            self.dht
                .announce(topic(), &self.identity, &self.dht.current_relay_addresses())
                .await?;
        }
        if !lookup {
            return Ok(None);
        }
        let found = self.dht.lookup_with_replies(topic()).await?;
        ensure!(found.replies > 0, "no DHT nodes answered the lookup");
        let mut candidates = Candidates::new();
        for peer in found.results.into_iter().flat_map(|r| r.peers) {
            if peer.public_key == self.key() {
                continue;
            }
            let relays = candidates.entry(peer.public_key).or_default();
            for addr in peer.relay_addresses {
                if relays.len() == 3 {
                    break;
                }
                if !relays.contains(&addr) {
                    relays.push(addr);
                }
            }
        }
        Ok(Some(candidates))
    }
    pub async fn connect(&self, key: Key, wait: Duration) -> Result<Connection> {
        let direct = self.dial_transfer(key, wait);
        match &self.push {
            Some(requests) => push::connect(key, wait, requests, direct).await,
            None => direct.await,
        }
    }
    pub(crate) async fn dial_direct(&self, key: Key, wait: Duration) -> Result<Connection> {
        self.open(key, wait, &[], SEARCH).await
    }
    pub(crate) async fn dial_transfer(&self, key: Key, wait: Duration) -> Result<Connection> {
        self.open(key, wait, &[], TRANSFER).await
    }
    pub(crate) async fn connect_search(
        &self,
        key: Key,
        wait: Duration,
        relays: &[Ipv4Peer],
    ) -> Result<Connection> {
        self.open(key, wait, relays, SEARCH).await
    }
    async fn open(
        &self,
        key: Key,
        wait: Duration,
        relays: &[Ipv4Peer],
        limits: StreamLimits,
    ) -> Result<Connection> {
        ensure!(self.key() != key, "cannot dial self");
        let options = ConnectOpts::default().with_limits(limits);
        let c = timeout(
            wait,
            self.dht
                .connect_with_options(&self.identity, key, relays, &self.runtime, options),
        )
        .await
        .context("connection timed out")??;
        ensure!(c.remote_public_key == key, "wrong peer");
        Ok(c)
    }
    pub async fn stop(&self) {
        let _ = timeout(Duration::from_secs(2), async {
            tokio::join!(
                self.dht.unannounce(topic(), &self.identity),
                self.dht.unannounce(hash(&self.key()), &self.identity)
            )
        })
        .await;
        let _ = self.dht.destroy().await;
    }
    async fn listen(
        self,
        mut events: mpsc::UnboundedReceiver<ServerEvent>,
        tx: mpsc::Sender<Connection>,
        limit: usize,
    ) {
        let slots = Arc::new(Semaphore::new(limit));
        let mut replies = HashMap::<Key, (Instant, Vec<u8>)>::new();
        let mut punches = HashMap::<u64, mpsc::Sender<ServerEvent>>::new();
        loop {
            let event = tokio::select! {
                _ = tx.closed() => break,
                Some(event) = events.recv() => event,
                else => break,
            };
            match event {
                ServerEvent::PeerHandshake {
                    msg,
                    from,
                    peer_address,
                    reply_tx,
                    ..
                } => {
                    // The same Noise handshake may arrive via several relays.
                    let digest = hash(&msg.noise);
                    replies.retain(|_, (t, _)| t.elapsed() < SETUP);
                    punches.retain(|_, tx| !tx.is_closed());
                    if let Some((_, noise)) = replies.get(&digest) {
                        answer(msg.mode, peer_address, noise.clone(), reply_tx);
                        continue;
                    }
                    let Ok(permit) = slots.clone().try_acquire_owned() else {
                        continue;
                    };
                    let id = hyperdht::alloc_stream_id();
                    let (send, receive) = mpsc::channel(8);
                    let Ok((noise, setup)) =
                        self.respond(id, &msg, &from, peer_address.as_ref()).await
                    else {
                        continue;
                    };
                    if replies.len() < limit * 8 {
                        replies.insert(digest, (Instant::now(), noise.clone()));
                    }
                    if setup.puncher.is_some() {
                        punches.insert(id.into(), send);
                    }
                    answer(msg.mode, peer_address, noise, reply_tx);
                    let tx = tx.clone();
                    let net = self.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        if let Ok(Ok(c)) = timeout(SETUP, setup.finish(net, receive)).await {
                            let _ = tx.send(c).await;
                        }
                    });
                }
                ServerEvent::PeerHolepunch { ref msg, .. } => {
                    if let Some(tx) = punches.get(&msg.id) {
                        let _ = tx.try_send(event);
                    }
                }
                _ => {}
            }
        }
    }
    async fn respond(
        &self,
        id: u32,
        msg: &HandshakeMessage,
        from: &Ipv4Peer,
        forwarded: Option<&Ipv4Peer>,
    ) -> Result<(Vec<u8>, Setup)> {
        let mut noise = NoiseWrap::new_responder(Keypair {
            public_key: self.key(),
            secret_key: self.identity.secret_key,
        });
        let client = noise.recv(&msg.noise)?;
        ensure!(client.error == 0, "peer rejected");
        let remote = u32::try_from(client.udx.context("missing UDX")?.id)?;
        let firewall = self.dht.firewalled().await?;
        let dial = forwarded.is_none() || client.firewall == FIREWALL_OPEN;
        let behind_nat = matches!(firewall, FIREWALL_CONSISTENT | FIREWALL_RANDOM);
        let mut puncher = None;
        let socket = if !dial && behind_nat {
            let pool = SocketPool::new("0.0.0.0".into());
            let (tx, _) = mpsc::unbounded_channel();
            let p =
                Holepuncher::new(&pool, &self.runtime, true, false, client.firewall, tx).await?;
            let socket = p
                .primary_socket()
                .context("no punch socket")?
                .socket
                .clone();
            puncher = Some(p);
            socket
        } else {
            self.dht
                .server_socket()
                .await?
                .context("missing DHT socket")?
        };
        let port = socket.local_addr().await?.port();
        let reply = noise.send(&NoisePayload {
            version: 1,
            error: 0,
            firewall,
            holepunch: behind_nat.then(|| HolepunchInfo {
                id: id.into(),
                relays: self.dht.current_relays(),
            }),
            addresses4: self.dht.noise_addresses4(port).await,
            addresses6: vec![],
            udx: Some(UdxInfo {
                version: 1,
                reusable_socket: true,
                id: id.into(),
                seq: 0,
            }),
            secret_stream: Some(SecretStreamInfo { version: 1 }),
            relay_through: None,
            relay_addresses: None,
        })?;
        let noise = noise.finalize()?;
        ensure!(noise.remote_public_key != self.key(), "self connection");
        let stream = self.runtime.create_stream(id).await?;
        // Start small until the first message identifies a transfer.
        stream.set_read_buffer_limit(SEARCH.read_buffer_limit);
        stream.set_write_buffer_limit(SEARCH.write_buffer_limit);
        let (tx, rx) = oneshot::channel();
        if dial {
            let addr = forwarded.unwrap_or(from);
            stream
                .connect(
                    &socket,
                    remote,
                    (addr.host.parse::<std::net::IpAddr>()?, addr.port).into(),
                )
                .await?;
        } else {
            stream.set_firewall_hook(&socket, remote, move |_, _, _| {
                let _ = tx.send(());
                true
            })?;
        }
        Ok((
            reply,
            Setup {
                noise,
                stream,
                socket,
                puncher,
                landed: rx,
                port,
                firewall,
            },
        ))
    }
}
fn mode(m: u64) -> u64 {
    match m {
        MODE_FROM_RELAY | MODE_FROM_SECOND_RELAY => MODE_FROM_SERVER,
        _ => MODE_REPLY,
    }
}
fn answer(m: u64, peer_address: Option<Ipv4Peer>, noise: Vec<u8>, tx: Reply) {
    let _ = tx.send(
        encode_handshake_to_bytes(&HandshakeMessage {
            mode: mode(m),
            noise,
            peer_address,
            relay_address: None,
        })
        .ok(),
    );
}

struct Setup {
    noise: peeroxide_dht::noise_wrap::NoiseWrapResult,
    socket: libudx::UdxSocket,
    stream: libudx::UdxStream,
    puncher: Option<Holepuncher>,
    landed: oneshot::Receiver<()>,
    port: u16,
    firewall: u64,
}
impl Setup {
    async fn finish(
        mut self,
        net: Transport,
        mut requests: mpsc::Receiver<ServerEvent>,
    ) -> Result<Connection> {
        if let Some(mut puncher) = self.puncher.take() {
            puncher.auto_sample(net.dht.dht()).await;
            let payload = SecurePayload::new(self.noise.holepunch_secret);
            let addresses = puncher.punch_addresses(self.port);
            let mut tasks = tokio::task::JoinSet::new();
            let mut staged = Some(puncher);
            loop {
                let event = tokio::select! {
                    landed=&mut self.landed=>{landed?;break},
                    req=requests.recv()=>req.context("DHT closed")?,
                };
                let ServerEvent::PeerHolepunch {
                    msg,
                    peer_address,
                    reply_tx,
                    ..
                } = event
                else {
                    continue;
                };
                let Ok(hp) = payload.decrypt(&msg.payload) else {
                    continue;
                };
                if let Some(p) = &mut staged {
                    p.update_remote(
                        hp.punching,
                        hp.firewall,
                        hp.addresses.as_deref().unwrap_or_default(),
                        Some(&peer_address.host),
                    );
                }
                if hp.punching
                    && let Some(mut p) = staged.take()
                {
                    let runtime = net.runtime.clone();
                    let pool = SocketPool::new("0.0.0.0".into());
                    tasks.spawn(async move {
                        p.punch(&pool, &runtime).await;
                        p
                    });
                }
                let encrypted = payload.encrypt(&HolepunchPayload {
                    error: 0,
                    firewall: self.firewall,
                    round: hp.round,
                    connected: false,
                    punching: hp.punching,
                    addresses: Some(addresses.clone()),
                    remote_address: Some(peer_address.clone()),
                    token: Some(payload.token(&peer_address.host)),
                    remote_token: hp.token,
                })?;
                let _ = reply_tx.send(
                    encode_holepunch_msg_to_bytes(&HolepunchMessage {
                        mode: mode(msg.mode),
                        id: msg.id,
                        payload: encrypted,
                        peer_address: Some(peer_address),
                    })
                    .ok(),
                );
            }
        }
        let n = self.noise;
        let stream = SecretStream::from_session(
            false,
            self.stream.into_async_stream(),
            n.tx,
            n.rx,
            n.handshake_hash,
            n.remote_public_key,
        )
        .await?;
        Ok(Connection::new(
            stream,
            n.remote_public_key,
            self.socket,
            None,
        ))
    }
}
