//! Tries the road between two computers: `road_check door <guide> <token>` on one, and what that prints on the other.

use sidekid_away::{Caller, Door, Keeper, Secret, new_identity, public, stand_guard};
use sidekid_proto::Guide;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

fn key(text: &str) -> [u8; 32] {
    std::array::from_fn(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap())
}

fn hex(key: [u8; 32]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

fn main() {
    // `RUST_LOG=iroh=debug` shows what happens underneath.
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).with_writer(std::io::stderr).with_ansi(false).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let guide = Guide { url: args[1].clone(), token: args[2].clone() };
    if args[0] == "door" {
        let (me, phone) = (new_identity(), new_identity());
        println!("road_check call {} {} {} {}", guide.url, guide.token, hex(public(&me)), hex(phone));
        let door = Door { identity: Secret(me), guide, allowed: vec![public(&phone)] };
        let ((orders, ours), (said, words)) = (std::io::pipe().unwrap(), std::io::pipe().unwrap());
        std::thread::spawn(move || stand_guard(orders, words).unwrap());
        let echo = |mut stream: std::net::TcpStream| {
            std::thread::spawn(move || {
                let mut buf = [0; 2000];
                while let Ok(n @ 1..) = stream.read(&mut buf) {
                    let _ = stream.write_all(&buf[..n]);
                }
            });
        };
        Keeper::new(Box::new(ours), door).unwrap().listen(said, echo, |t| eprintln!("guide: {t:?}"));
        return;
    }
    let straight = args.get(5).is_none_or(|a| a != "roundabout");
    let caller = Caller::new(&key(&args[4]), &guide, &key(&args[3]), straight).unwrap();
    let start = Instant::now();
    let mut line = caller.dial().unwrap();
    println!("connected after {:?}", start.elapsed());
    line.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    for i in 0..20 {
        let sent = Instant::now();
        line.write_all(&[i; 100]).unwrap();
        let mut back = [0; 100];
        match line.read_exact(&mut back) {
            Ok(()) => println!("{i}: {:?}  {}", sent.elapsed(), caller.how()),
            Err(e) => println!("{i}: nothing back, {e}  {}", caller.how()),
        }
        std::thread::sleep(Duration::from_millis(800));
    }
}
