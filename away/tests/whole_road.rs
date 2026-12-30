//! A phone, a guide and a pc, for real, on this computer.

use sidekid_away::{Caller, Door, Keeper, Rang, Secret, Told, new_identity, public, stand_guard};
use sidekid_proto::{Bell, DeviceId, DeviceKey, Guide, Offer, ToMac, ToPc, accept_from_afar, connect_from_afar, introduce};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// The part for outside, with its keeper, as they run on the pc.
struct Post {
    keeper: Arc<Keeper>,
    online: Receiver<bool>,
    rang: Receiver<(Bell, Rang)>,
}

impl Post {
    fn open(door: Door, come: impl Fn(TcpStream) + Send + 'static) -> Self {
        let ((orders, ours), (said, words)) = (std::io::pipe().unwrap(), std::io::pipe().unwrap());
        std::thread::spawn(move || stand_guard(orders, words).unwrap());
        let keeper = Arc::new(Keeper::new(Box::new(ours), door).unwrap());
        let ((tell, online), (tell_rang, rang), k) = (channel(), channel(), keeper.clone());
        std::thread::spawn(move || {
            k.listen(said, come, |t| match t {
                Told::Online(on) => _ = tell.send(on),
                Told::Rang(bell, how) => _ = tell_rang.send((bell, how)),
            })
        });
        Self { keeper, online, rang }
    }

    fn until(&self, want: bool, secs: u64) {
        let start = Instant::now();
        while self.online.recv_timeout(Duration::from_secs(40)).unwrap() != want {
            assert!(start.elapsed() < Duration::from_secs(secs), "still not {want} after {secs} seconds");
        }
    }
}

impl Drop for Post {
    fn drop(&mut self) {
        self.keeper.close();
    }
}

struct House {
    guide: Guide,
    pc: [u8; 32],
    post: Post,
    _road: tokio::runtime::Runtime,
    _server: sidekid_guide::Guide,
}

/// A pc behind its door. It says `hello` to whoever comes in, and answers what is said to it.
fn house(phones: Vec<[u8; 32]>, known: Vec<DeviceKey>) -> House {
    let road = tokio::runtime::Runtime::new().unwrap();
    let token = sidekid_guide::new_token().unwrap();
    let server = road.block_on(sidekid_guide::open("127.0.0.1:0".parse().unwrap(), &[token.clone()], None)).unwrap();
    let guide = Guide { url: format!("http://{}", server.at()), token };
    let identity = new_identity();
    let door = Door { identity: Secret(identity), guide: guide.clone(), allowed: phones };
    let post = Post::open(door, move |stream| {
        let known = known.clone();
        std::thread::spawn(move || {
            let find = |id: &DeviceId| known.iter().find(|k| k.id == *id).cloned();
            let Ok((mut tx, mut rx, _, _)) = accept_from_afar::<ToPc>(stream, find) else { return };
            tx.send(&ToMac::Note("hello".into())).unwrap();
            while let Ok(message) = rx.recv::<ToPc>() {
                if let ToPc::Voice(sound) = message {
                    tx.send(&ToMac::Voice(sound)).unwrap();
                }
            }
        });
    });
    post.until(true, 40);
    House { guide, pc: public(&identity), post, _road: road, _server: server }
}

fn introduced() -> (DeviceKey, DeviceKey) {
    let offer = Offer::new().unwrap();
    let (pc, answer) = introduce(&offer.public).unwrap();
    (offer.introduced(pc.id, &answer).unwrap(), pc)
}

#[test]
fn a_phone_talks_with_the_pc_straight_and_through_the_guide() {
    let (me, (key, known)) = (new_identity(), introduced());
    let house = house(vec![public(&me)], vec![known]);
    for straight in [false, true] {
        let caller = Caller::new(&me, &house.guide, &house.pc, straight).unwrap();
        // Twice, because a phone loses its connection now and then.
        for _ in 0..2 {
            let (mut tx, mut rx) = connect_from_afar(caller.dial().unwrap(), &key).unwrap();
            tx.send(&ToPc::Ping).unwrap();
            assert_eq!(rx.recv::<ToMac>().unwrap(), ToMac::Note("hello".into()));
            // Two seconds of a call, all there and in the right order.
            let start = Instant::now();
            for i in 0..100u8 {
                tx.send(&ToPc::Voice(vec![i; 1920])).unwrap();
            }
            for i in 0..100u8 {
                assert_eq!(rx.recv::<ToMac>().unwrap(), ToMac::Voice(vec![i; 1920]));
            }
            assert!(start.elapsed() < Duration::from_secs(2), "{:?}, straight: {straight}", start.elapsed());
        }
    }
}

/// The guide gives everyone half a minute to come to the point. After that it has to leave them alone.
#[test]
fn whoever_is_connected_stays_connected() {
    let (me, (key, known)) = (new_identity(), introduced());
    let house = house(vec![public(&me)], vec![known]);
    let caller = Caller::new(&me, &house.guide, &house.pc, false).unwrap();
    let (mut tx, mut rx) = connect_from_afar(caller.dial().unwrap(), &key).unwrap();
    tx.send(&ToPc::Ping).unwrap();
    rx.recv::<ToMac>().unwrap();
    for i in 0..34 {
        std::thread::sleep(Duration::from_secs(1));
        tx.send(&ToPc::Voice(vec![i; 1920])).unwrap();
        assert_eq!(rx.recv::<ToMac>().unwrap(), ToMac::Voice(vec![i; 1920]), "after {i} seconds");
        assert!(house.post.online.try_recv().is_err(), "the pc lost the guide after {i} seconds");
    }
}

#[test]
fn a_phone_rings_by_way_of_the_guide() {
    let road = tokio::runtime::Runtime::new().unwrap();
    let token = sidekid_guide::new_token().unwrap();
    let (apple, mut heard) = road.block_on(sidekid_guide::fake::phones());
    let bell = |end: u8| Bell { token: [vec![0; 31], vec![end]].concat(), sandbox: true };
    let ring = |post: &Post, end: u8| {
        assert!(post.keeper.ring(bell(end)));
        let (rang, how) = post.rang.recv_timeout(Duration::from_secs(20)).unwrap();
        assert_eq!(rang, bell(end));
        how
    };
    let open = |apple| road.block_on(sidekid_guide::open("127.0.0.1:0".parse().unwrap(), &[token.clone()], apple)).unwrap();
    let post = |guide: Guide| Post::open(Door { identity: Secret(new_identity()), guide, allowed: vec![[1; 32]] }, drop);

    let server = open(Some(apple));
    let guide = Guide { url: format!("http://{}", server.at()), token: token.clone() };
    let pc = post(guide.clone());
    assert_eq!((ring(&pc, 1), ring(&pc, 0x0a)), (Rang::Yes, Rang::Gone));
    assert_eq!(heard.blocking_recv().unwrap().path, format!("/3/device/{}01", "0".repeat(62)));
    // Someone without the token of the guide makes nobody ring.
    let stranger = post(Guide { token: "x".repeat(64), ..guide });
    assert_eq!(ring(&stranger, 1), Rang::No);
    heard.blocking_recv().unwrap();
    assert!(heard.try_recv().is_err());

    // A guide without a key of Apple, and one that is gone.
    let server = open(None);
    let pc = post(Guide { url: format!("http://{}/", server.at()), token: token.clone() });
    assert_eq!(ring(&pc, 1), Rang::NoBell);
    road.block_on(server.close()).unwrap();
    assert_eq!(ring(&pc, 1), Rang::No);
    pc.keeper.close();
    assert!(!pc.keeper.ring(bell(1)));
}

#[test]
fn the_pc_finds_the_guide_again_after_a_restart() {
    let road = tokio::runtime::Runtime::new().unwrap();
    let token = sidekid_guide::new_token().unwrap();
    let at = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let guide = Guide { url: format!("http://{at}"), token: token.clone() };
    let post = Post::open(Door { identity: Secret(new_identity()), guide, allowed: vec![[1; 32]] }, drop);
    // The pc is there first, as when the power comes back.
    std::thread::sleep(Duration::from_secs(5));
    let server = road.block_on(sidekid_guide::open(at, &[token.clone()], None)).unwrap();
    post.until(true, 20);
    road.block_on(server.close()).unwrap();
    post.until(false, 30);
    let _server = road.block_on(sidekid_guide::open(at, &[token], None)).unwrap();
    post.until(true, 30);
}

/// Measures how long it takes before a pc can be reached. `cargo test -- --ignored --nocapture`
#[test]
#[ignore = "takes a minute, and only tells something"]
fn how_long_until_the_pc_is_reachable() {
    let road = tokio::runtime::Runtime::new().unwrap();
    let token = sidekid_guide::new_token().unwrap();
    let server = road.block_on(sidekid_guide::open("127.0.0.1:0".parse().unwrap(), &[token.clone()], None)).unwrap();
    let guide = Guide { url: format!("http://{}", server.at()), token };
    let mut took: Vec<u64> = vec![];
    for _ in 0..5 {
        let all: Vec<_> = (0..10)
            .map(|_| {
                let door = Door { identity: Secret(new_identity()), guide: guide.clone(), allowed: vec![[1; 32]] };
                std::thread::spawn(move || {
                    let start = Instant::now();
                    Post::open(door, drop).until(true, 90);
                    start.elapsed().as_secs()
                })
            })
            .collect();
        took.extend(all.into_iter().map(|t| t.join().unwrap()));
    }
    took.sort();
    println!("seconds: {took:?}");
}

#[test]
fn nobody_else_gets_through_the_door() {
    let (me, (key, known)) = (new_identity(), introduced());
    let house = house(vec![public(&me)], vec![known]);
    // Someone the pc does not know, even with the right secret: the outer lock.
    let other = Caller::new(&new_identity(), &house.guide, &house.pc, false).unwrap();
    assert!(other.dial().and_then(|s| connect_from_afar(s, &key)).is_err());
    // Someone with the right phone but the wrong secret: the inner lock.
    let caller = Caller::new(&me, &house.guide, &house.pc, false).unwrap();
    assert!(caller.dial().and_then(|s| connect_from_afar(s, &introduced().0)).is_err());
    // Without the token the guide does not pass anything on.
    let guide = Guide { token: sidekid_guide::new_token().unwrap(), ..house.guide.clone() };
    let caller = Caller::new(&me, &guide, &house.pc, false).unwrap();
    assert!(caller.dial().is_err());
}

type Line = (sidekid_proto::Sender, sidekid_proto::Receiver);

fn greeted(caller: &Caller, key: &DeviceKey) -> Line {
    let (mut tx, mut rx) = connect_from_afar(caller.dial().unwrap(), key).unwrap();
    tx.send(&ToPc::Ping).unwrap();
    assert_eq!(rx.recv::<ToMac>().unwrap(), ToMac::Note("hello".into()));
    (tx, rx)
}

fn works((tx, rx): &mut Line) -> bool {
    tx.send(&ToPc::Voice(vec![7; 100])).is_ok() && matches!(rx.recv::<ToMac>(), Ok(ToMac::Voice(v)) if v == [7; 100])
}

#[test]
fn a_phone_that_is_removed_is_cut_off_and_the_others_notice_nothing() {
    let (a, b) = (new_identity(), new_identity());
    let ((key_a, known_a), (key_b, known_b)) = (introduced(), introduced());
    let house = house(vec![public(&a), public(&b)], vec![known_a, known_b]);
    let caller = |me| Caller::new(me, &house.guide, &house.pc, false).unwrap();
    let (call_a, call_b) = (caller(&a), caller(&b));
    let (mut line_a, mut line_b) = (greeted(&call_a, &key_a), greeted(&call_b, &key_b));
    assert!(works(&mut line_a) && works(&mut line_b));

    assert!(house.post.keeper.allow(vec![public(&b)]));
    while line_a.1.recv::<ToMac>().is_ok() {}
    assert!(works(&mut line_b), "the call of the other one goes on");
    assert!(call_a.dial().and_then(|s| connect_from_afar(s, &key_a)).is_err());

    // The door closes for everyone.
    house.post.keeper.close();
    while line_b.1.recv::<ToMac>().is_ok() {}
}

#[test]
fn one_phone_cannot_take_all_the_places() {
    let (greedy, me) = (new_identity(), new_identity());
    let ((key_g, known_g), (key, known)) = (introduced(), introduced());
    let house = house(vec![public(&greedy), public(&me)], vec![known_g, known]);
    // It wants six lines at once, each through a connection of its own.
    let callers: Vec<_> = (0..6).map(|_| Caller::new(&greedy, &house.guide, &house.pc, false).unwrap()).collect();
    let _lines: Vec<_> = callers.iter().map(|c| c.dial().and_then(|s| connect_from_afar(s, &key_g))).collect();
    assert!(works(&mut greeted(&Caller::new(&me, &house.guide, &house.pc, false).unwrap(), &key)));
}

/// A guide that is really on the internet. `SIDEKID_INVITATION=https://...#token cargo test -- --ignored --nocapture real_guide`
#[test]
#[ignore = "needs a real guide"]
fn a_real_guide_does_its_work() {
    let invitation = std::env::var("SIDEKID_INVITATION").expect("SIDEKID_INVITATION");
    let (url, token) = invitation.split_once('#').expect("an address, a # and a token");
    let guide = Guide { url: url.into(), token: token.into() };
    let (me, pc, (key, known)) = (new_identity(), new_identity(), introduced());
    let began = Instant::now();
    let post = Post::open(Door { identity: Secret(pc), guide: guide.clone(), allowed: vec![public(&me)] }, move |stream| {
        let known = known.clone();
        std::thread::spawn(move || {
            let Ok((mut tx, mut rx, _, _)) = accept_from_afar::<ToPc>(stream, |_| Some(known.clone())) else { return };
            while let Ok(message) = rx.recv::<ToPc>() {
                if let ToPc::SmallVoice(sound) = message {
                    tx.send(&ToMac::SmallVoice(sound)).unwrap();
                }
            }
        });
    });
    post.until(true, 40);
    println!("the pc reaches the guide after {:?}", began.elapsed());

    // Someone with another token gets nowhere, on either side.
    let wrong = Guide { token: sidekid_guide::new_token().unwrap(), ..guide.clone() };
    assert!(Caller::new(&me, &wrong, &public(&pc), false).unwrap().dial().is_err());
    let stranger = Post::open(Door { identity: Secret(new_identity()), guide: wrong, allowed: vec![public(&me)] }, drop);
    let end = Instant::now() + Duration::from_secs(8);
    while let Ok(on) = stranger.online.recv_timeout(end.saturating_duration_since(Instant::now())) {
        assert!(!on, "let in with a wrong token");
    }
    println!("a wrong token is refused");

    let caller = Caller::new(&me, &guide, &public(&pc), false).unwrap();
    let began = Instant::now();
    let (mut tx, mut rx) = connect_from_afar(caller.dial().unwrap(), &key).unwrap();
    println!("a phone gets through after {:?}, {}", began.elapsed(), caller.how());
    // The first message is the greeting.
    tx.send(&ToPc::Ping).unwrap();
    // Half a minute of talking, there and back.
    let sent = Arc::new(std::sync::Mutex::new(vec![]));
    let when = sent.clone();
    let talks = std::thread::spawn(move || {
        for i in 0..1500u32 {
            when.lock().unwrap().push(Instant::now());
            tx.send(&ToPc::SmallVoice([&i.to_le_bytes()[..], &[7; 76]].concat())).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        tx
    });
    let mut took: Vec<u128> = (0..1500u32)
        .map(|i| {
            let ToMac::SmallVoice(back) = rx.recv::<ToMac>().unwrap() else { panic!("something else") };
            assert_eq!(back[..4], i.to_le_bytes());
            sent.lock().unwrap()[i as usize].elapsed().as_millis()
        })
        .collect();
    drop(talks.join().unwrap());
    took.sort();
    println!("there and back in milliseconds: usually {}, 1 in 100 over {}, at most {}", took[750], took[1485], took[1499]);
}
