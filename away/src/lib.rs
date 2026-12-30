//! The road between a phone outside the house and the pc: straight through routers if possible, otherwise by way of the
//! guide. Built on iroh, and only with a key exchange that also withstands a quantum computer.
//!
//! This is the outer lock. It passes bytes on and does not understand them: inside is the line of Sidekid itself, with its
//! own lock (`proto/src/link.rs`). On the pc it runs apart, without the rights of an administrator.

mod bell;
mod keeper;
mod names;
mod wire;

pub use keeper::{Keeper, Told};
pub use wire::Rang;

use anyhow::{Context, Result, bail};
use iroh::dns::DnsResolver;
use iroh::endpoint::{Connection, PortmapperConfig, QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, SecretKey, Watcher};
use iroh_relay::RelayConfig;
use rustls::NamedGroup;
use rustls::crypto::CryptoProvider;
use serde::{Deserialize, Serialize};
use sidekid_proto::Guide;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::runtime::Runtime;
use tokio::sync::{Semaphore, mpsc};
use wire::{PIECE, Word};

const WHAT: &[u8] = b"sidekid/away/1";
/// A family has a few phones, not dozens.
const AT_ONCE: usize = 4;
/// Connections that have not shown yet who they are.
const ON_THE_PORCH: usize = 32;
const PATIENCE: Duration = Duration::from_secs(10);
const LOOK: Duration = Duration::from_secs(2);
/// Without a guide we start all over after this many looks at most.
const MOST_LOOKS: u32 = 15;

/// The public half of an identity. Others may know this.
pub fn public(identity: &[u8; 32]) -> [u8; 32] {
    *SecretKey::from_bytes(identity).public().as_bytes()
}

/// Could this be the address of a guide?
pub fn is_address(url: &str) -> bool {
    url.parse::<iroh::RelayUrl>().is_ok_and(|u| u.host_str().is_some_and(|h| !h.is_empty()))
}

pub fn new_identity() -> [u8; 32] {
    SecretKey::generate().to_bytes()
}

/// Without a side door to the old way: whoever cannot do ML-KEM gets no connection, the guide included.
fn only_post_quantum() -> Arc<CryptoProvider> {
    let mut provider = (*iroh_relay::tls::default_provider()).clone();
    provider.kx_groups.retain(|g| g.name() == NamedGroup::X25519MLKEM768);
    assert_eq!(provider.kx_groups.len(), 1, "iroh was built without ML-KEM");
    Arc::new(provider)
}

async fn endpoint(identity: &[u8; 32], guide: &Guide, straight: bool) -> Result<Endpoint> {
    let relay = RelayConfig::new(guide.url.parse().context("that is not the address of a guide")?, None).with_auth_token(&guide.token);
    // A road can be open in one direction only, for instance because of a firewall. Then the other roads have to take over
    // before anyone in a call notices much, and before either side gives up.
    let road = QuicTransportConfig::builder()
        .default_path_keep_alive_interval(Duration::from_millis(1200))
        .default_path_max_idle_timeout(Duration::from_secs(4))
        .max_idle_timeout(Some(Duration::from_secs(15).try_into()?))
        .build();
    // Nothing is looked up or published anywhere: both sides already know each other's key and the guide.
    let mut builder = Endpoint::builder(presets::Empty)
        .crypto_provider(only_post_quantum())
        .secret_key(SecretKey::from_bytes(identity))
        .dns_resolver(DnsResolver::custom(names::Names))
        .relay_mode(RelayMode::Custom(RelayMap::from_iter([relay])))
        .transport_config(road)
        // The router stays closed: we do not ask it to open a port to the internet.
        .portmapper_config(PortmapperConfig::Disabled)
        .alpns(vec![WHAT.to_vec()]);
    if !straight {
        builder = builder.clear_ip_transports();
    }
    Ok(builder.bind().await?)
}

/// Does everything start that we need, here and with the rights we have? Nothing goes over the network yet.
pub fn can_start() -> Result<()> {
    let guide = Guide { url: "https://guide.example".into(), token: String::new() };
    Runtime::new()?.block_on(async {
        endpoint(&new_identity(), &guide, true).await?.close().await;
        Ok(())
    })
}

/// What the pc needs to be reachable from outside.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Door {
    pub identity: Secret,
    pub guide: Guide,
    /// The public keys of the devices that may come in. The rest is hung up on before it can say anything.
    pub allowed: Vec<[u8; 32]>,
}

/// The private half of an identity. Never in a log.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Secret(pub [u8; 32]);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret")
    }
}

/// The whole life of the part for outside, in a process of its own: it hears its orders, lets people in, and stops when the
/// orders stop.
pub fn stand_guard(mut orders: impl Read + Send + 'static, mut words: impl Write + Send + 'static) -> Result<()> {
    let Word::Orders(door) = wire::read(&mut orders)? else { bail!("no orders") };
    let (hear, mut heard) = mpsc::channel::<Word>(64);
    std::thread::spawn(move || {
        while let Ok(word) = wire::read(&mut orders) {
            if hear.blocking_send(word).is_err() {
                return;
            }
        }
    });
    let (say, mut said) = mpsc::channel::<Word>(64);
    std::thread::spawn(move || {
        while let Some(word) = said.blocking_recv() {
            if wire::write(&mut words, &word).is_err() {
                return;
            }
        }
    });
    let road = Runtime::new()?;
    let ended = road.block_on(async {
        let mut guard = Guard { guide: door.guide.clone(), allowed: door.allowed, lines: BTreeMap::new(), next: 0, say };
        // How many looks without a guide before we start all over. Longer every time, but never very long.
        let mut patience = 3;
        loop {
            let endpoint = endpoint(&door.identity.0, &door.guide, true).await?;
            let next = guard.receive(&endpoint, &mut heard, &mut patience).await;
            endpoint.close().await;
            if next.is_break() {
                return anyhow::Ok(());
            }
            patience = (patience * 2).min(MOST_LOOKS);
        }
    });
    road.shutdown_timeout(Duration::from_secs(1));
    ended
}

struct Guard {
    guide: Guide,
    allowed: Vec<[u8; 32]>,
    /// The conversations that are going on: who it is, and what the program still has to say to them.
    lines: BTreeMap<u32, ([u8; 32], mpsc::Sender<Vec<u8>>)>,
    next: u32,
    say: mpsc::Sender<Word>,
}

impl Guard {
    /// Lets people in. `Continue` when the guide has been away for so long that it is better to start all over: iroh itself
    /// takes minutes to look again, for instance when the pc was up before the network.
    async fn receive(&mut self, endpoint: &Endpoint, heard: &mut mpsc::Receiver<Word>, patience: &mut u32) -> ControlFlow<()> {
        let mut look = tokio::time::interval(LOOK);
        let (mut alone, mut last) = (0, None);
        // Whoever has not shown yet who they are only fills these places, never those of a phone.
        let porch = Arc::new(Semaphore::new(ON_THE_PORCH));
        let (known, mut arrived) = mpsc::channel::<Connection>(AT_ONCE);
        loop {
            tokio::select! {
                _ = look.tick() => {
                    let online = endpoint.home_relay_status().get().iter().any(|l| l.is_connected());
                    if last.replace(online) != Some(online) && self.say.send(Word::Online(online)).await.is_err() {
                        return ControlFlow::Break(());
                    }
                    self.lines.retain(|_, (_, out)| !out.is_closed());
                    alone = if online { 0 } else { alone + 1 };
                    if online {
                        *patience = 3;
                    }
                    // Whoever is here now can have a straight road, and does not need the guide any more.
                    if alone > *patience && self.lines.is_empty() {
                        return ControlFlow::Continue(());
                    }
                }
                word = heard.recv() => match word {
                    None => return ControlFlow::Break(()),
                    Some(Word::Allow(allowed)) => {
                        // Dropping what we still had to say ends the conversation.
                        self.lines.retain(|_, (line, _)| allowed.contains(line));
                        self.allowed = allowed;
                    }
                    Some(Word::Data { id, bytes }) => {
                        // Someone who does not listen must not hold up the others.
                        if self.lines.get(&id).is_some_and(|(_, out)| out.try_send(bytes).is_err()) {
                            self.lines.remove(&id);
                        }
                    }
                    Some(Word::Gone { id }) => drop(self.lines.remove(&id)),
                    Some(Word::Ring(bell)) => {
                        // Apart, so a guide that takes its time does not hold up anyone.
                        let (say, guide) = (self.say.clone(), self.guide.clone());
                        tokio::spawn(async move {
                            let how = bell::ring(&guide, &bell).await;
                            let _ = say.send(Word::Rang { bell, how }).await;
                        });
                    }
                    Some(_) => {}
                },
                Some(line) = arrived.recv() => {
                    let who = *line.remote_id().as_bytes();
                    if !self.allowed.contains(&who) {
                        line.close(1u32.into(), b"");
                        continue;
                    }
                    // One conversation per phone. The new one counts: the old one is usually a line that dropped.
                    self.lines.retain(|_, (w, out)| *w != who && !out.is_closed());
                    if self.lines.len() >= AT_ONCE {
                        line.close(2u32.into(), b"");
                        continue;
                    }
                    self.next = self.next.wrapping_add(1);
                    let (out, rest) = mpsc::channel(256);
                    self.lines.insert(self.next, (who, out));
                    tokio::spawn(converse(line, self.next, rest, self.say.clone()));
                }
                knock = endpoint.accept() => {
                    let Some(knock) = knock else { return ControlFlow::Continue(()) };
                    // An address that someone made up costs us nothing but this answer.
                    if !knock.remote_addr_validated() {
                        let _ = knock.retry();
                        continue;
                    }
                    let Ok(place) = porch.clone().try_acquire_owned() else { continue };
                    let known = known.clone();
                    tokio::spawn(async move {
                        let _place = place;
                        if let Ok(Ok(line)) = tokio::time::timeout(PATIENCE, async { knock.await }).await {
                            let _ = known.send(line).await;
                        }
                    });
                }
            }
        }
    }
}

/// One conversation, byte for byte. We do not understand any of it: it is closed for us too.
async fn converse(line: Connection, id: u32, mut rest: mpsc::Receiver<Vec<u8>>, say: mpsc::Sender<Word>) {
    let Ok(Ok((mut out, mut back))) = tokio::time::timeout(PATIENCE, line.accept_bi()).await else { return };
    if say.send(Word::Come { id }).await.is_err() {
        return;
    }
    let mut buf = vec![0; PIECE];
    loop {
        tokio::select! {
            got = back.read(&mut buf) => match got {
                Ok(Some(n)) if n > 0 => {
                    if say.send(Word::Data { id, bytes: buf[..n].to_vec() }).await.is_err() {
                        break;
                    }
                }
                _ => break,
            },
            more = rest.recv() => match more {
                Some(bytes) => {
                    if !matches!(tokio::time::timeout(PATIENCE, out.write_all(&bytes)).await, Ok(Ok(()))) {
                        break;
                    }
                }
                None => break,
            },
        }
    }
    line.close(0u32.into(), b"");
    let _ = say.send(Word::Gone { id }).await;
}

/// Two ends of a pipe inside this program, as ordinary lines. Someone else on this computer could try to be first.
pub fn loopback() -> Result<(std::net::TcpStream, std::net::TcpStream)> {
    let door = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let ours = std::net::TcpStream::connect(door.local_addr()?)?;
    for _ in 0..8 {
        let (theirs, from) = door.accept()?;
        if from == ours.local_addr()? {
            ours.set_nodelay(true)?;
            theirs.set_nodelay(true)?;
            return Ok((ours, theirs));
        }
    }
    bail!("someone else keeps getting in between")
}

/// The side of the phone.
pub struct Caller {
    road: Runtime,
    endpoint: Endpoint,
    pc: EndpointAddr,
}

impl Caller {
    /// `pc` is the public key that the pc gave at home. With `straight` off everything goes by way of the guide.
    pub fn new(identity: &[u8; 32], guide: &Guide, pc: &[u8; 32], straight: bool) -> Result<Self> {
        let road = Runtime::new()?;
        let endpoint = road.block_on(endpoint(identity, guide, straight))?;
        let pc = EndpointAddr::new(EndpointId::from_bytes(pc)?).with_relay_url(guide.url.parse()?);
        Ok(Self { road, endpoint, pc })
    }

    /// Which roads are open now, to look into a problem.
    pub fn how(&self) -> String {
        self.road.block_on(async {
            let known = self.endpoint.remote_info(self.pc.id).await;
            known.map_or("no road".into(), |i| i.addrs().map(|a| format!("{:?} {:?}", a.addr(), a.usage())).collect::<Vec<_>>().join(", "))
        })
    }

    /// A line to the pc, as if it were on the same network.
    pub fn dial(&self) -> Result<std::net::TcpStream> {
        self.road.block_on(async {
            let line = tokio::time::timeout(PATIENCE, self.endpoint.connect(self.pc.clone(), WHAT)).await.context("no answer")??;
            let (mut out, back) = line.open_bi().await?;
            let (ours, theirs) = loopback()?;
            theirs.set_nonblocking(true)?;
            let mut inside = TcpStream::from_std(theirs)?;
            self.road.spawn(async move {
                let mut outside = tokio::io::join(back, &mut out);
                let _ = tokio::io::copy_bidirectional(&mut inside, &mut outside).await;
                line.close(0u32.into(), b"");
            });
            Ok(ours)
        })
    }
}

/// The pc hears it at once, instead of after a silence.
impl Drop for Caller {
    fn drop(&mut self) {
        self.road.block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(1), self.endpoint.close()).await;
        });
    }
}
