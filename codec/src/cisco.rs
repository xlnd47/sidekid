//! Gets the codec from Cisco, once. The connection is not encrypted, just like in Firefox: what counts is that the file
//! is exactly the one we know, and that is checked before it is written and again before it is used.

use anyhow::{Context, Result, bail, ensure};
use openh264::OpenH264API;
use sha2::{Digest, Sha256};
use sidekid_lang::t;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const HOST: &str = "ciscobinary.openh264.org:80";
const PATIENCE: Duration = Duration::from_secs(20);
/// The real files are far smaller. This stops an endless answer.
const MOST: u64 = 8 * 1024 * 1024;

#[cfg(all(windows, target_arch = "x86_64"))]
const FILE: (&str, &str) =
    ("openh264-2.7.0-win64.dll", "0ef5e7f3b38753b15c13afa0418d4d7805fa228e6adfd3e425bbf758cff1c288");
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const FILE: (&str, &str) =
    ("libopenh264-2.7.0-mac-arm64.dylib", "2e1ae3cd10c08328ca03a1f304fd2a1a2a7e5658c6d5a8582101a963f7995ef0");
#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
const FILE: (&str, &str) =
    ("libopenh264-2.7.0-mac-x64.dylib", "31d38bcbe9348e9b44ca38dd08fa1e2af79ffce6521276449ef05e3cd39136f4");

enum State {
    Fetching,
    /// Not there yet, but we keep trying.
    NotFetched,
    /// It is there, but the computer does not want to use it.
    Refused(String),
    Ready,
}

static PLACE: OnceLock<PathBuf> = OnceLock::new();
static STATE: Mutex<State> = Mutex::new(State::Fetching);

/// Makes sure the codec is in this folder. Only administrators should be able to write there if the program has their
/// rights. `log` hears it when something goes wrong.
pub fn prepare(folder: PathBuf, log: fn(&str)) {
    let mut first = false;
    let file = PLACE.get_or_init(|| {
        first = true;
        folder.join(FILE.0)
    });
    // Usually it is there already, and then the picture can start right away.
    if !first || arrange(file, false).is_ok() {
        return;
    }
    std::thread::spawn(move || {
        let mut wait = Duration::from_secs(5);
        while let Err(e) = arrange(file, true) {
            log(&format!("no codec from Cisco: {e:#}"));
            std::thread::sleep(wait);
            wait = (wait * 2).min(Duration::from_secs(600));
        }
        log("the codec of Cisco is here");
    });
}

fn arrange(file: &Path, may_fetch: bool) -> Result<()> {
    let is_there = std::fs::read(file).is_ok_and(|bytes| is_right(&bytes, FILE.1));
    let done = match is_there {
        true => Ok(()),
        false if may_fetch => fetch(HOST, FILE.0, FILE.1, file),
        false => bail!("not here yet"),
    };
    let done = done.map_err(|e| (State::NotFetched, e));
    let done = done.and_then(|()| match OpenH264API::from_blob_path(file) {
        Ok(_) => Ok(()),
        Err(e) => Err((State::Refused(e.to_string()), e.into())),
    });
    let (state, answer) = match done {
        Ok(()) => (State::Ready, Ok(())),
        Err((state, e)) => (state, Err(e)),
    };
    *STATE.lock().unwrap() = state;
    answer
}

/// Why there can be no picture yet, for on the screen.
pub fn problem() -> Option<String> {
    match &*STATE.lock().unwrap() {
        State::Ready => None,
        State::Fetching => Some(t!("Getting the part for the picture from Cisco. That happens only once.")),
        State::NotFetched => Some(t!("The part for the picture could not be fetched from Cisco. Is there internet? We keep trying.")),
        State::Refused(why) => Some(t!("This computer does not accept the part for the picture: {}", why)),
    }
}

pub fn api() -> Result<OpenH264API> {
    if let Some(why) = problem() {
        bail!("{why}");
    }
    // This checks the file once more.
    Ok(OpenH264API::from_blob_path(PLACE.get().context("prepare was not called")?)?)
}

fn is_right(bytes: &[u8], sum: &str) -> bool {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>() == sum
}

fn fetch(host: &str, name: &str, sum: &str, to: &Path) -> Result<()> {
    let packed = get(host, &format!("/{name}.bz2"))?;
    let mut bytes = vec![];
    bzip2::read::BzDecoder::new(&packed[..]).take(MOST).read_to_end(&mut bytes).context("the file is damaged")?;
    ensure!(is_right(&bytes, sum), "this is not the file we expect");
    // Under another name first, so there is never half a file.
    let half = to.with_extension("part");
    std::fs::create_dir_all(to.parent().context("no folder")?)?;
    std::fs::write(&half, bytes).and_then(|()| std::fs::rename(&half, to)).with_context(|| format!("cannot write {}", to.display()))
}

/// The simplest version of the language of the web, so the answer always comes in one piece.
fn get(host: &str, path: &str) -> Result<Vec<u8>> {
    let mut last = None;
    for address in host.to_socket_addrs().context("cannot find Cisco")? {
        match TcpStream::connect_timeout(&address, PATIENCE) {
            Ok(line) => return ask(line, host, path),
            Err(e) => last = Some(e),
        }
    }
    Err(last.context("cannot find Cisco")?).context("cannot reach Cisco")
}

fn ask(mut line: TcpStream, host: &str, path: &str) -> Result<Vec<u8>> {
    line.set_read_timeout(Some(PATIENCE))?;
    line.set_write_timeout(Some(PATIENCE))?;
    let name = host.split(':').next().unwrap_or(host);
    // In one go: `write!` would send every part on its own.
    line.write_all(format!("GET {path} HTTP/1.0\r\nHost: {name}\r\nConnection: close\r\n\r\n").as_bytes())?;
    let mut answer = vec![];
    line.take(MOST).read_to_end(&mut answer)?;
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n").context("a strange answer")?;
    let head = String::from_utf8_lossy(&answer[..end]).into_owned();
    let status = head.lines().next().unwrap_or_default();
    ensure!(status.split(' ').nth(1) == Some("200"), "the answer is: {status}");
    Ok(answer.split_off(end + 4))
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::encoder::EncoderConfig;
    use openh264::formats::{YUVBuffer, YUVSource};
    use std::net::TcpListener;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("sidekid-codec-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    /// Someone who claims to be Cisco, and gives this answer.
    fn stand_in(answer: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let (mut line, _) = listener.accept().unwrap();
            // The whole question first; hanging up earlier can cost the answer.
            let (mut question, mut byte) = (vec![], [0]);
            while !question.ends_with(b"\r\n\r\n") && line.read_exact(&mut byte).is_ok() {
                question.push(byte[0]);
            }
            let _ = line.write_all(&answer);
        });
        host
    }

    fn page(status: &str, body: &[u8]) -> Vec<u8> {
        [format!("HTTP/1.0 {status}\r\nServer: test\r\n\r\n").as_bytes(), body].concat()
    }

    fn packed(bytes: &[u8]) -> Vec<u8> {
        let mut out = vec![];
        bzip2::read::BzEncoder::new(bytes, bzip2::Compression::fast()).read_to_end(&mut out).unwrap();
        out
    }

    #[test]
    fn only_the_right_file_is_kept() {
        let folder = folder("right");
        let sum = Sha256::digest(b"good").iter().map(|b| format!("{b:02x}")).collect::<String>();
        let to = folder.join("codec.dll");
        for wrong in [
            page("200 OK", &packed(b"evil")),
            page("200 OK", b"not packed"),
            page("404 Not Found", &packed(b"good")),
            b"nonsense".to_vec(),
            vec![],
        ] {
            assert!(fetch(&stand_in(wrong), "codec.dll", &sum, &to).is_err());
            assert!(!to.exists());
        }
        fetch(&stand_in(page("200 OK", &packed(b"good"))), "codec.dll", &sum, &to).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"good");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "nothing is left behind");
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// For real: from Cisco, and then a picture there and back.
    #[test]
    fn the_codec_of_cisco_works() {
        let folder = folder("real");
        assert!(problem().is_some() && crate::decoder().is_err());
        prepare(folder.clone(), |line| eprintln!("{line}"));
        for _ in 0..600 {
            if problem().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(problem(), None);
        let picture = YUVBuffer::new(320, 240);
        let sent = crate::encoder(EncoderConfig::new()).unwrap().encode(&picture).unwrap().to_vec();
        let mut decoder = crate::decoder().unwrap();
        let mut seen = decoder.decode(&sent).unwrap().map(|p| p.dimensions());
        if seen.is_none() {
            seen = decoder.flush_remaining().unwrap().first().map(|p| p.dimensions());
        }
        assert_eq!(seen, Some((320, 240)));
        let _ = std::fs::remove_dir_all(folder);
    }
}
