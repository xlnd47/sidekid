//! The language between the normal program and the helper that can reach the secure screen of Windows
//! (the consent prompt, the sign-in screen). There are only two requests: show it, and pass on this input.

use crate::takeover::Raw;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

#[derive(Serialize, Deserialize)]
enum Ask {
    Show,
    Input(Vec<Raw>),
}

/// Larger than any screen; a reply promising more is wrong.
const MAX_SIDE: u32 = 16_384;
const MAX_ASK: u32 = 64 * 1024;

pub struct Picture {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

/// The normal program's side.
pub struct Link<S>(pub S);

impl<S: Read + Write> Link<S> {
    pub fn show(&mut self) -> Result<Picture> {
        self.ask(&Ask::Show)?;
        let (w, h) = (read_u32(&mut self.0)?, read_u32(&mut self.0)?);
        if w == 0 {
            let mut why = vec![0; h.min(1000) as usize];
            self.0.read_exact(&mut why)?;
            bail!("{}", String::from_utf8_lossy(&why));
        }
        if w > MAX_SIDE || h > MAX_SIDE {
            bail!("impossible picture");
        }
        let mut bgra = vec![0; w as usize * h as usize * 4];
        self.0.read_exact(&mut bgra)?;
        Ok(Picture { w, h, bgra })
    }

    pub fn input(&mut self, events: &[Raw]) -> Result<()> {
        // In parts, so that a long piece of text fits too.
        events.chunks(500).try_for_each(|part| self.ask(&Ask::Input(part.to_vec())))
    }

    fn ask(&mut self, ask: &Ask) -> Result<()> {
        let bytes = postcard::to_stdvec(ask)?;
        self.0.write_all(&(bytes.len() as u32).to_le_bytes())?;
        Ok(self.0.write_all(&bytes)?)
    }
}

fn read_u32(s: &mut impl Read) -> Result<u32> {
    let mut b = [0; 4];
    s.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

/// The helper's side: answers until the other side goes away.
pub fn serve<S: Read + Write>(
    s: &mut S,
    mut show: impl FnMut() -> Result<Picture>,
    mut input: impl FnMut(&[Raw]),
) -> Result<()> {
    loop {
        // When the parent gives the pc back, the normal program closes the channel and we are done.
        let Ok(len) = read_u32(s) else { return Ok(()) };
        if len > MAX_ASK {
            bail!("incomprehensible request");
        }
        let mut bytes = vec![0; len as usize];
        s.read_exact(&mut bytes)?;
        match postcard::from_bytes(&bytes)? {
            Ask::Input(events) => input(&events),
            Ask::Show => match show() {
                Ok(p) => {
                    s.write_all(&p.w.to_le_bytes())?;
                    s.write_all(&p.h.to_le_bytes())?;
                    s.write_all(&p.bgra)?;
                }
                Err(e) => {
                    let why = format!("{e:#}").into_bytes();
                    s.write_all(&0u32.to_le_bytes())?;
                    s.write_all(&(why.len().min(1000) as u32).to_le_bytes())?;
                    s.write_all(&why[..why.len().min(1000)])?;
                }
            },
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use sidekid_proto::MouseButton;
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, Mutex};

    #[test]
    fn picture_and_input_get_across_and_the_helper_stops_by_itself() {
        let (a, mut b) = UnixStream::pair().unwrap();
        let seen = Arc::new(Mutex::new(vec![]));
        let (s, turn) = (seen.clone(), Mutex::new(0));
        let helper = std::thread::spawn(move || {
            serve(
                &mut b,
                || {
                    *turn.lock().unwrap() += 1;
                    if *turn.lock().unwrap() == 2 {
                        bail!("that screen just disappeared");
                    }
                    Ok(Picture { w: 3, h: 2, bgra: (0..24).collect() })
                },
                |e| s.lock().unwrap().extend_from_slice(e),
            )
        });
        let mut link = Link(a);
        let p = link.show().unwrap();
        assert_eq!((p.w, p.h, p.bgra.len(), p.bgra[23]), (3, 2, 24, 23));
        let click = [Raw::Move { x: 9, y: 8 }, Raw::Button { button: MouseButton::Left, down: true }];
        link.input(&click).unwrap();
        // An error is no reason to hang up: the next picture works again.
        assert!(link.show().err().unwrap().to_string().contains("just disappeared"));
        assert!(link.show().is_ok());
        let long: Vec<Raw> = (0..1300).map(|unit| Raw::Char { unit, down: true }).collect();
        link.input(&long).unwrap();
        assert!(link.show().is_ok());
        assert_eq!(seen.lock().unwrap().len(), 2 + 1300);
        drop(link);
        assert!(helper.join().unwrap().is_ok(), "stops by itself when the normal program is gone");
    }

    #[test]
    fn nonsense_is_rejected() {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        a.write_all(&u32::MAX.to_le_bytes()).unwrap();
        assert!(serve(&mut b, || bail!("no"), |_| panic!("not allowed")).is_err());
        let (mut a, b) = UnixStream::pair().unwrap();
        a.write_all(&99_999u32.to_le_bytes()).unwrap();
        a.write_all(&1u32.to_le_bytes()).unwrap();
        assert!(Link(b).show().is_err());
    }
}
