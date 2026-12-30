//! The side of the program itself: gives the part for outside its orders and turns what comes in into ordinary lines.
//! That part may have been taken over by someone from the internet, so nothing it says is trusted here either, and nothing
//! here waits for it.

use crate::wire::{self, PIECE, Rang, Word};
use crate::{Door, loopback};
use anyhow::Result;
use sidekid_proto::Bell;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Mutex;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant};

/// A family has a few phones. The part for outside keeps to a limit as well, but that is no reason to count on it.
const AT_ONCE: usize = 4;
/// Comings and goings in one stretch of time. More than this is not a few phones on a bad connection any more.
const MOST_NEWS: u32 = 100;
const STRETCH: Duration = Duration::from_secs(10);

/// What it has to tell, apart from who comes in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Told {
    /// Whether there is a line to the guide.
    Online(bool),
    /// How it went with making a phone ring.
    Rang(Bell, Rang),
}

pub struct Keeper {
    orders: Mutex<Option<SyncSender<Word>>>,
    lines: Mutex<BTreeMap<u32, TcpStream>>,
}

impl Keeper {
    pub fn new(mut orders: Box<dyn Write + Send>, door: Door) -> Result<Self> {
        let (say, said) = sync_channel(64);
        std::thread::Builder::new().name("orders".into()).spawn(move || {
            let first = std::iter::once(Word::Orders(door));
            // Ends when nobody has anything more to say, or when the other side is gone.
            let _ = first.chain(said).try_for_each(|word| wire::write(&mut orders, &word));
        })?;
        Ok(Self { orders: Mutex::new(Some(say)), lines: Mutex::default() })
    }

    /// Reads what the part for outside says until it stops. `come` gets every new line, and `tell` the rest.
    pub fn listen(&self, mut words: impl Read, come: impl Fn(TcpStream), tell: impl Fn(Told)) {
        let (mut since, mut news) = (Instant::now(), 0);
        while let Ok(word) = wire::read(&mut words) {
            if since.elapsed() > STRETCH {
                (since, news) = (Instant::now(), 0);
            }
            news += u32::from(!matches!(word, Word::Data { .. }));
            if news > MOST_NEWS {
                break;
            }
            let Some(orders) = self.orders.lock().unwrap().clone() else { break };
            match word {
                Word::Online(online) => tell(Told::Online(online)),
                Word::Rang { bell, how } => tell(Told::Rang(bell, how)),
                Word::Come { id } => match self.connect(id, &orders) {
                    Ok(line) => come(line),
                    Err(_) => drop(orders.try_send(Word::Gone { id })),
                },
                Word::Data { id, bytes } => {
                    let line = self.lines.lock().unwrap().get(&id).and_then(|l| l.try_clone().ok());
                    if line.is_some_and(|mut l| l.write_all(&bytes).is_err()) {
                        self.end(id);
                    }
                }
                Word::Gone { id } => self.end(id),
                // That is not for it to say.
                Word::Orders(_) | Word::Allow(_) | Word::Ring(_) => break,
            }
        }
        self.close();
        tell(Told::Online(false));
    }

    /// An ordinary line for the program, that comes out on the other side.
    fn connect(&self, id: u32, orders: &SyncSender<Word>) -> Result<TcpStream> {
        let mut lines = self.lines.lock().unwrap();
        anyhow::ensure!(lines.len() < AT_ONCE && !lines.contains_key(&id), "too many");
        let (ours, theirs) = loopback()?;
        ours.set_write_timeout(Some(Duration::from_secs(3)))?;
        let (mut from, orders) = (ours.try_clone()?, orders.clone());
        std::thread::Builder::new().name("back".into()).spawn(move || {
            let mut buf = vec![0; PIECE];
            while let Ok(n @ 1..) = from.read(&mut buf) {
                if orders.send(Word::Data { id, bytes: buf[..n].to_vec() }).is_err() {
                    return;
                }
            }
            let _ = orders.send(Word::Gone { id });
        })?;
        lines.insert(id, ours);
        Ok(theirs)
    }

    fn end(&self, id: u32) {
        if let Some(l) = self.lines.lock().unwrap().remove(&id) {
            let _ = l.shutdown(Shutdown::Both);
        }
    }

    /// `false` when it does not listen any more. Then it is better to end it.
    pub fn allow(&self, lines: Vec<[u8; 32]>) -> bool {
        self.orders.lock().unwrap().as_ref().is_some_and(|o| o.try_send(Word::Allow(lines)).is_ok())
    }

    /// Makes a phone ring. `false` when there is nobody to pass it on.
    pub fn ring(&self, bell: Bell) -> bool {
        self.orders.lock().unwrap().as_ref().is_some_and(|o| o.try_send(Word::Ring(bell)).is_ok())
    }

    /// Ends every conversation. Without orders the part for outside stops by itself.
    pub fn close(&self) {
        *self.orders.lock().unwrap() = None;
        std::mem::take(&mut *self.lines.lock().unwrap()).values().for_each(|l| _ = l.shutdown(Shutdown::Both));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Secret;
    use sidekid_proto::Guide;
    use std::sync::Arc;
    use std::sync::mpsc::channel;

    fn door() -> Door {
        Door { identity: Secret([1; 32]), guide: Guide { url: "https://guide.example".into(), token: "t".repeat(64) }, allowed: vec![] }
    }

    /// What a part for outside could do when someone from the internet has taken it over.
    #[test]
    fn a_part_that_was_taken_over_gets_nowhere() {
        let ((mut orders, ours), (said, mut words)) = (std::io::pipe().unwrap(), std::io::pipe().unwrap());
        let keeper = Arc::new(Keeper::new(Box::new(ours), door()).unwrap());
        let ((come, came), (tell, _told), k) = (channel(), channel(), keeper.clone());
        let listens = std::thread::spawn(move || k.listen(said, |l| come.send(l).unwrap(), |on| _ = tell.send(on)));
        assert!(matches!(wire::read(&mut orders).unwrap(), Word::Orders(_)));
        // More lines than allowed, the same one twice, and things about lines that are not there.
        for id in [1, 1, 2, 3, 4, 5, 6] {
            wire::write(&mut words, &Word::Come { id }).unwrap();
        }
        wire::write(&mut words, &Word::Data { id: 99, bytes: vec![1; PIECE] }).unwrap();
        wire::write(&mut words, &Word::Gone { id: 98 }).unwrap();
        let refused: Vec<_> = (0..3).map(|_| if let Word::Gone { id } = wire::read(&mut orders).unwrap() { id } else { 0 }).collect();
        assert_eq!(refused, [1, 5, 6]);
        let lines: Vec<TcpStream> = (0..4).map(|_| came.recv_timeout(Duration::from_secs(5)).unwrap()).collect();
        assert!(came.try_recv().is_err());

        // Now it does not listen any more, while the program has a lot to say. That may not hold up anything.
        for line in &lines {
            let mut line = line.try_clone().unwrap();
            std::thread::spawn(move || while line.write_all(&[0; 5000]).is_ok() {});
        }
        std::thread::sleep(Duration::from_millis(500));
        let start = Instant::now();
        keeper.allow(vec![[2; 32]]);
        keeper.close();
        assert!(start.elapsed() < Duration::from_millis(500), "{:?}", start.elapsed());
        assert!(!keeper.allow(vec![]));

        // And orders from below end it.
        let _ = wire::write(&mut words, &Word::Allow(vec![[9; 32]]));
        let end = Instant::now() + Duration::from_secs(5);
        while !listens.is_finished() {
            assert!(Instant::now() < end, "it keeps listening");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_flood_ends_it() {
        let rang = |_| Word::Rang { bell: Bell { token: vec![1; 32], sandbox: false }, how: Rang::Gone };
        for what in [|i| Word::Online(i % 2 == 0), |id| Word::Come { id }, |id| Word::Gone { id }, rang] {
            let mut flood = vec![];
            (0..5000).for_each(|i| wire::write(&mut flood, &what(i)).unwrap());
            let keeper = Keeper::new(Box::new(std::io::sink()), door()).unwrap();
            let told = std::cell::Cell::new(0);
            keeper.listen(&flood[..], drop, |_| told.set(told.get() + 1));
            assert!(told.get() <= MOST_NEWS + 1 && !keeper.allow(vec![]));
        }
    }

    #[test]
    fn nonsense_ends_it() {
        for junk in [vec![0xff; 4], vec![1, 0, 0, 0, 77], vec![0, 0, 0, 0], vec![5, 0, 0, 0, 1]] {
            let keeper = Keeper::new(Box::new(std::io::sink()), door()).unwrap();
            keeper.listen(&junk[..], |_| panic!("a line out of nothing"), |t| assert_eq!(t, Told::Online(false)));
            assert!(!keeper.allow(vec![]));
        }
    }
}
