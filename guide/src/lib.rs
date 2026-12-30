//! The guide: introduces a phone and a pc to each other when they are not on the same network, and passes on closed
//! packets if there is no straight road. It cannot open those: the keys never come here.
//!
//! It knows random numbers and internet addresses, only as long as someone is connected, and writes nothing down.
//!
//! It can also ask Apple to make a phone ring when the child calls: only the owner of the app can do that.

mod bell;
#[cfg(any(test, feature = "fake"))]
pub mod fake;

use anyhow::{Context, Result, ensure};
pub use bell::Apple;
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::{Service, service_fn};
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use iroh_relay::server::http_server::{BytesBody, RelayServiceWithNotify};
use iroh_relay::server::streams::MaybeTlsStream;
use iroh_relay::server::{Access, AccessControl, ClientRateLimit, ClientRequest, RelayConfig, RelayService, Server, ServerConfig};
use sha2::{Digest, Sha256};
use std::net::{Ipv4Addr, SocketAddr};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::{JoinHandle, JoinSet};

/// Per device and per second. Enough for a call with a picture, not for passing on films.
const MOST_BYTES: u32 = 1_500_000;
const SHORTEST: usize = 32;
/// The guide does not need the token itself: with its fingerprint it recognizes it just as well, and there is nothing on the
/// server that someone could use.
const PRINT: &str = "sha256:";

/// Someone who connects has to come to the point within this time.
const PATIENCE: Duration = Duration::from_secs(30);

/// Whoever knows one of these may use the guide.
#[derive(Debug)]
struct Tokens(Vec<[u8; 32]>);

impl Tokens {
    fn new(tokens: &[String]) -> Result<Self> {
        ensure!(!tokens.is_empty(), "there is no token, so everyone could use this guide");
        let print = |t: &String| match t.strip_prefix(PRINT) {
            Some(hex) => {
                let mut print = [0; 32];
                hex::decode_to_slice(hex, &mut print).map_err(|_| anyhow::anyhow!("that is not a fingerprint of a token"))?;
                Ok(print)
            }
            None => {
                ensure!(t.len() >= SHORTEST, "a token is too short; make one with `sidekid-guide new-token`");
                Ok(Sha256::digest(t).into())
            }
        };
        Ok(Self(tokens.iter().map(print).collect::<Result<_>>()?))
    }

    /// Comparing what is left of the tokens after hashing gives away nothing about how close a guess was.
    fn know(&self, token: Option<String>) -> bool {
        token.is_some_and(|t| self.0.contains(&Sha256::digest(t).into()))
    }
}

impl AccessControl for Tokens {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        if self.know(request.auth_token()) { Access::Allow } else { Access::Deny { reason: None } }
    }
}

pub fn fingerprint(token: &str) -> String {
    format!("{PRINT}{}", hex::encode(Sha256::digest(token)))
}

pub fn new_token() -> Result<String> {
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(|e| anyhow::anyhow!("no randomness available: {e}"))?;
    Ok(hex::encode(raw))
}

pub struct Guide {
    at: SocketAddr,
    relay: Server,
    door: JoinHandle<()>,
}

impl Guide {
    pub fn at(&self) -> SocketAddr {
        self.at
    }

    pub async fn close(self) -> Result<()> {
        self.door.abort();
        let _ = self.door.await;
        Ok(self.relay.shutdown().await?)
    }
}

/// Listens without encryption of its own: put something with a certificate in front of it, like the proxy of Coolify.
/// Without `apple` everything works, only no phone rings.
pub async fn open(at: SocketAddr, tokens: &[String], apple: Option<Apple>) -> Result<Guide> {
    let tokens = Arc::new(Tokens::new(tokens)?);
    // This one listens too, but only here inside. We let everyone in ourselves, because it has no place for a bell.
    let mut relay = RelayConfig::new((Ipv4Addr::LOCALHOST, 0));
    relay.access = tokens.clone();
    let mut limit = ClientRateLimit::new(NonZeroU32::new(MOST_BYTES).expect("not zero"));
    limit.max_burst_bytes = NonZeroU32::new(4 * MOST_BYTES);
    relay.limits.client_rx = Some(limit);
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    let relay = Server::spawn(config).await?;
    let service = relay.relay_service().context("no guide")?.clone();
    let listener = TcpListener::bind(at).await?;
    let at = listener.local_addr()?;
    let bells = Arc::new(bell::Bells::new(tokens, apple));
    let door = tokio::spawn(async move {
        let mut here = JoinSet::new();
        loop {
            tokio::select! {
                Some(_) = here.join_next() => {}
                came = listener.accept() => match came {
                    Ok((line, _)) => drop(here.spawn(tokio::time::timeout(PATIENCE, receive(line, service.clone(), bells.clone())))),
                    // Too many at once, for instance. Trying again right away would only keep us busy.
                    Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
                }
            }
        }
    });
    Ok(Guide { at, relay, door })
}

/// One line. Whoever comes for the guide takes it along, and from then on the time that they have here no longer counts.
async fn receive(line: TcpStream, relay: RelayService, bells: Arc<bell::Bells>) {
    let relay = RelayServiceWithNotify::new(relay, Arc::new(Notify::new()));
    let all = service_fn(move |request: Request<Incoming>| {
        let (relay, bells) = (relay.clone(), bells.clone());
        async move {
            if request.uri().path() != bell::PLACE {
                return relay.call(request).await.map_err(std::io::Error::other);
            }
            let mut answer = Response::new(Box::new(Full::new(Bytes::new())) as BytesBody);
            *answer.status_mut() = bells.answer(request).await;
            Ok(answer)
        }
    });
    // One question per line. Otherwise the proxy uses a line again that is almost out of time.
    let _ = http1::Builder::new().keep_alive(false).serve_connection(TokioIo::new(MaybeTlsStream::Plain(line)), all).with_upgrades().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_real_token_counts() {
        let good = new_token().unwrap();
        assert!(good.len() == 64 && good != new_token().unwrap());
        assert!(Tokens::new(&[]).is_err() && Tokens::new(&["short".into()]).is_err());
        let tokens = Tokens::new(&[good.clone(), new_token().unwrap()]).unwrap();
        assert!(tokens.know(Some(good.clone())));
        assert!(!tokens.know(None) && !tokens.know(Some(String::new())) && !tokens.know(Some(good[1..].into())));
        assert!(!format!("{tokens:?}").contains(&good));

        // The same with only the fingerprint, which is no way in by itself.
        let print = fingerprint(&good);
        let tokens = Tokens::new(&[print.clone()]).unwrap();
        assert!(tokens.know(Some(good)) && !tokens.know(Some(print.clone())) && !tokens.know(Some(print[7..].into())));
        assert!(Tokens::new(&["sha256:".into()]).is_err() && Tokens::new(&["sha256:zz".repeat(8)]).is_err() && Tokens::new(&[print[..60].into()]).is_err());
    }
}
