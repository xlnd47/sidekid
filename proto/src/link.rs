//! A TCP connection with Noise on top (NNpsk0, key from the pairing code).
//!
//! On the wire: `u16 length | encrypted part`. Each part starts with one byte
//! (1 = last part of the message) followed by a piece of the message itself.

use crate::PairCode;
use anyhow::{Context, Result, bail};
use serde::{Serialize, de::DeserializeOwned};
use sidekid_lang::t;
use snow::{Builder, HandshakeState, StatelessTransportState};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PATTERN: &str = "Noise_NNpsk0_25519_ChaChaPoly_SHA256";
/// Stays like this from now on; differences between versions are handled by `Hello`.
const PROLOGUE: &[u8] = b"sidekid/1";
const TAG: usize = 16;
const MAX_WIRE: usize = 65_535;
const MAX_PART: usize = MAX_WIRE - TAG - 1;
/// Large enough for an update, small enough not to fill up memory.
const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Both messages of the handshake are a key and a seal.
const HANDSHAKE: usize = 32 + TAG;
/// The greeting is short.
const MAX_FIRST: usize = 128;

pub struct Sender {
    noise: Arc<StatelessTransportState>,
    stream: TcpStream,
    nonce: u64,
}

pub struct Receiver {
    noise: Arc<StatelessTransportState>,
    stream: TcpStream,
    nonce: u64,
}

/// The Mac's side.
pub fn connect(stream: TcpStream, code: &PairCode) -> Result<(Sender, Receiver)> {
    initiate(stream, code)
}

fn initiate(mut stream: TcpStream, code: &PairCode) -> Result<(Sender, Receiver)> {
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    prepare(&stream)?;
    let mut hs = builder(&code.key())?.build_initiator()?;
    write_handshake(&mut stream, &mut hs)?;
    read_handshake(&mut stream, &mut hs, deadline).context(t!("The pairing code is wrong, or this is a different PC."))?;
    split(stream, hs)
}

/// The side of the pc, up to and including the first message. A handshake can be replayed by someone who once saw it;
/// only that first message proves that the other side knows the code. So one deadline covers both.
pub fn accept<T: DeserializeOwned>(mut stream: TcpStream, code: &PairCode) -> Result<(Sender, Receiver, T)> {
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    prepare(&stream)?;
    let mut hs = builder(&code.key())?.build_responder()?;
    read_handshake(&mut stream, &mut hs, deadline).context(t!("wrong pairing code"))?;
    write_handshake(&mut stream, &mut hs)?;
    let (tx, mut rx) = split(stream, hs)?;
    let first = rx.recv_first(deadline).context("no valid first message")?;
    Ok((tx, rx, first))
}

fn prepare(stream: &TcpStream) -> Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    Ok(())
}

fn builder(key: &[u8; 32]) -> Result<Builder<'_>> {
    Ok(Builder::new(PATTERN.parse()?).prologue(PROLOGUE)?.psk(0, key)?)
}

fn write_handshake(stream: &mut TcpStream, hs: &mut HandshakeState) -> Result<()> {
    let mut buf = [0u8; 256];
    let n = hs.write_message(&[], &mut buf)?;
    write_part(stream, &buf[..n])
}

/// Whoever does not know the code gets no further than this, so it may cost next to nothing.
fn read_handshake(stream: &mut TcpStream, hs: &mut HandshakeState, deadline: Instant) -> Result<()> {
    let mut len = [0u8; 2];
    read_by(stream, &mut len, deadline)?;
    if u16::from_be_bytes(len) as usize != HANDSHAKE {
        bail!("unexpected handshake");
    }
    let mut part = [0u8; HANDSHAKE];
    read_by(stream, &mut part, deadline)?;
    hs.read_message(&part, &mut [0u8; 256])?;
    Ok(())
}

/// Fills the buffer before the deadline. A timeout per read would not do: one byte now and then would keep it alive.
fn read_by(stream: &mut TcpStream, buf: &mut [u8], deadline: Instant) -> Result<()> {
    let mut have = 0;
    while have < buf.len() {
        let left = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()).context("too slow")?;
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut buf[have..])? {
            0 => bail!("the other side hung up"),
            n => have += n,
        }
    }
    Ok(stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?)
}

fn split(stream: TcpStream, hs: HandshakeState) -> Result<(Sender, Receiver)> {
    let noise = Arc::new(hs.into_stateless_transport_mode()?);
    let other = stream.try_clone()?;
    Ok((
        Sender { noise: noise.clone(), stream, nonce: 0 },
        Receiver { noise, stream: other, nonce: 0 },
    ))
}

impl Sender {
    pub fn send<T: Serialize>(&mut self, message: &T) -> Result<()> {
        let bytes = postcard::to_stdvec(message)?;
        let mut parts = bytes.chunks(MAX_PART).peekable();
        let mut plain = Vec::with_capacity(MAX_PART + 1);
        let mut sealed = vec![0u8; MAX_WIRE];
        while let Some(part) = parts.next() {
            plain.clear();
            plain.push(parts.peek().is_none() as u8);
            plain.extend_from_slice(part);
            let n = self.noise.write_message(self.nonce, &plain, &mut sealed)?;
            self.nonce += 1;
            write_part(&mut self.stream, &sealed[..n])?;
        }
        Ok(())
    }

    pub fn close(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

impl Receiver {
    /// How long we wait for a message before declaring the connection dead.
    pub fn set_timeout(&self, t: Duration) -> Result<()> {
        Ok(self.stream.set_read_timeout(Some(t))?)
    }

    fn recv_first<T: DeserializeOwned>(&mut self, deadline: Instant) -> Result<T> {
        let mut len = [0u8; 2];
        read_by(&mut self.stream, &mut len, deadline)?;
        let mut sealed = vec![0u8; u16::from_be_bytes(len) as usize];
        if sealed.len() > MAX_FIRST {
            bail!("too long");
        }
        read_by(&mut self.stream, &mut sealed, deadline)?;
        let mut plain = [0u8; MAX_FIRST];
        let n = self.noise.read_message(self.nonce, &sealed, &mut plain)?;
        self.nonce += 1;
        match plain[..n].split_first() {
            Some((1, message)) => Ok(postcard::from_bytes(message)?),
            _ => bail!("not one whole message"),
        }
    }

    pub fn recv<T: DeserializeOwned>(&mut self) -> Result<T> {
        let mut message = Vec::new();
        let mut plain = vec![0u8; MAX_WIRE];
        loop {
            let sealed = read_part(&mut self.stream)?;
            let n = self.noise.read_message(self.nonce, &sealed, &mut plain)?;
            self.nonce += 1;
            let Some((last, part)) = plain[..n].split_first() else { bail!("empty part") };
            if message.len() + part.len() > MAX_MESSAGE {
                bail!("message too large");
            }
            message.extend_from_slice(part);
            if *last == 1 {
                return Ok(postcard::from_bytes(&message)?);
            }
        }
    }
}

fn write_part(stream: &mut TcpStream, part: &[u8]) -> Result<()> {
    let mut wire = Vec::with_capacity(2 + part.len());
    wire.extend_from_slice(&u16::try_from(part.len())?.to_be_bytes());
    wire.extend_from_slice(part);
    Ok(stream.write_all(&wire)?)
}

fn read_part(stream: &mut TcpStream) -> Result<Vec<u8>> {
    let mut len = [0u8; 2];
    stream.read_exact(&mut len)?;
    let mut part = vec![0u8; u16::from_be_bytes(len) as usize];
    stream.read_exact(&mut part)?;
    Ok(part)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToMac, ToPc};
    use std::net::TcpListener;

    fn pair(mac: PairCode, pc: PairCode) -> (Result<(Sender, Receiver)>, Result<(Sender, Receiver)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let pc = std::thread::spawn(move || {
            accept::<ToPc>(listener.accept().unwrap().0, &pc).map(|(tx, rx, first)| {
                assert_eq!(first, ToPc::Ping);
                (tx, rx)
            })
        });
        let mut mac = connect(TcpStream::connect(addr).unwrap(), &mac);
        if let Ok((tx, _)) = &mut mac {
            tx.send(&ToPc::Ping).unwrap();
        }
        (mac, pc.join().unwrap())
    }

    #[test]
    fn someone_who_only_wastes_time_is_out_after_five_seconds() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let pc = std::thread::spawn(move || {
            let (start, code) = (Instant::now(), PairCode::generate().unwrap());
            (accept::<ToPc>(listener.accept().unwrap().0, &code).is_err(), start.elapsed())
        });
        let mut slow = TcpStream::connect(addr).unwrap();
        slow.write_all(&(HANDSHAKE as u16).to_be_bytes()).unwrap();
        // One byte now and then keeps a timeout per read alive forever.
        while slow.write_all(&[1]).is_ok() && !pc.is_finished() {
            std::thread::sleep(Duration::from_millis(400));
        }
        let (refused, took) = pc.join().unwrap();
        assert!(refused && took < Duration::from_secs(7), "{took:?}");

        // And someone who announces nonsense is out at once.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut loud = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        loud.write_all(&u16::MAX.to_be_bytes()).unwrap();
        let start = Instant::now();
        assert!(accept::<ToPc>(listener.accept().unwrap().0, &PairCode::generate().unwrap()).is_err());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_replayed_handshake_buys_no_extra_time() {
        let code = PairCode::generate().unwrap();
        // Someone pretends to be the pc and keeps what the Mac says first.
        let trap = TcpListener::bind("127.0.0.1:0").unwrap();
        let (addr, mac) = (trap.local_addr().unwrap(), code.clone());
        let mac = std::thread::spawn(move || drop(connect(TcpStream::connect(addr).unwrap(), &mac)));
        let mut caught = [0u8; 2 + HANDSHAKE];
        trap.accept().unwrap().0.read_exact(&mut caught).unwrap();
        mac.join().unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut again = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let pc = std::thread::spawn(move || {
            let start = Instant::now();
            (accept::<ToPc>(listener.accept().unwrap().0, &code).is_err(), start.elapsed())
        });
        again.write_all(&caught).unwrap();
        again.write_all(&100u16.to_be_bytes()).unwrap();
        while !pc.is_finished() && again.write_all(&[1]).is_ok() {
            std::thread::sleep(Duration::from_millis(400));
        }
        let (refused, took) = pc.join().unwrap();
        assert!(refused && took < Duration::from_secs(7), "{took:?}");
    }

    #[test]
    fn large_and_small_messages_arrive_intact() {
        let code = PairCode::generate().unwrap();
        let (mac, pc) = pair(code.clone(), code);
        let ((mut mac_tx, mut mac_rx), (mut pc_tx, mut pc_rx)) = (mac.unwrap(), pc.unwrap());

        mac_tx.send(&ToPc::Say("Dinner is ready!".into())).unwrap();
        assert_eq!(pc_rx.recv::<ToPc>().unwrap(), ToPc::Say("Dinner is ready!".into()));

        let frame = ToMac::Video { key: true, data: (0..400_000u32).map(|i| (i * 31) as u8).collect() };
        let sent = frame.clone();
        let t = std::thread::spawn(move || pc_tx.send(&sent).unwrap());
        assert_eq!(mac_rx.recv::<ToMac>().unwrap(), frame);
        t.join().unwrap();
    }

    #[test]
    fn a_wrong_code_does_not_get_in() {
        let (mac, pc) = pair(PairCode::generate().unwrap(), PairCode::generate().unwrap());
        assert!(mac.is_err());
        assert!(pc.is_err());
    }

    #[test]
    fn the_code_never_crosses_the_line_readably() {
        let code = PairCode::generate().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let shown = code.to_string();
        let t = std::thread::spawn(move || connect(TcpStream::connect(addr).unwrap(), &code).is_err());
        let (mut s, _) = listener.accept().unwrap();
        let mut seen = vec![0u8; 50];
        s.read_exact(&mut seen).unwrap();
        drop(s);
        assert!(t.join().unwrap());
        let seen = String::from_utf8_lossy(&seen).to_string();
        assert!(shown.split('-').all(|g| !seen.contains(g)));
    }
}
