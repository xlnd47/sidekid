#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(not(windows), test))]
mod demo;
mod apps;
mod asks;
mod away;
mod duck;
mod engine;
mod gate;
#[cfg(any(windows, test))]
mod guard;
#[cfg(windows)]
mod doorwin;
#[cfg(windows)]
mod guardwin;
#[cfg(windows)]
mod install;
mod platform;
mod server;
mod takeover;
mod video;
#[cfg(windows)]
mod pointer;
#[cfg(windows)]
mod rights;
#[cfg(windows)]
mod session;
#[cfg(windows)]
mod win;
#[cfg(windows)]
mod winsound;
#[cfg(windows)]
mod winsys;

#[cfg(windows)]
fn main() {
    install::main();
}

#[cfg(windows)]
use install::log;
#[cfg(not(windows))]
fn log(line: &str) {
    eprintln!("{line}");
}

/// Outside Windows only the simulated pc runs, to test the Mac app with.
#[cfg(not(windows))]
fn main() -> anyhow::Result<()> {
    if std::env::args().nth(1).as_deref() == Some(away::DOOR_ARG) {
        return sidekid_away::stand_guard(std::io::stdin(), std::io::stdout());
    }
    let code = match std::env::var("SIDEKID_CODE") {
        Ok(text) => sidekid_proto::PairCode::parse(&text)?,
        Err(_) => sidekid_proto::PairCode::generate()?,
    };
    println!("Simulated pc. Pairing code: {code}");
    sidekid_codec::prepare(std::env::temp_dir().join("sidekid-codec"), log);
    let listener = std::net::TcpListener::bind(("0.0.0.0", sidekid_proto::PORT))?;
    let _mdns = server::announce("TestPC", sidekid_proto::PORT)?;
    let info = sidekid_proto::PcInfo { name: "TestPC".into(), mac: Some([2, 0, 0, 0, 0, 1]) };
    server::Server::new(std::sync::Arc::new(demo::Demo::new()), info, None).run(listener, code)
}
