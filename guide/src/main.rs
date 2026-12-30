//! `sidekid-guide` starts the guide, `sidekid-guide new-token` makes a token with its fingerprint, and `sidekid-guide healthy` checks whether
//! the one on this computer answers.
//!
//! Settings come from the environment: `SIDEKID_GUIDE_TOKENS` (one or more tokens, or better their fingerprints, with commas
//! in between) and `PORT` (3340). With `SIDEKID_GUIDE_APPLE` it can also make phones ring, see `guide/README.md`.

use anyhow::{Context, Result, bail, ensure};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::time::Duration;

fn port() -> Result<u16> {
    std::env::var("PORT").ok().map_or(Ok(3340), |p| p.parse()).context("PORT is not a number")
}

fn healthy(port: u16) -> Result<()> {
    let mut line = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    line.set_read_timeout(Some(Duration::from_secs(3)))?;
    line.write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut answer = [0; 12];
    line.read_exact(&mut answer)?;
    ensure!(answer.ends_with(b" 200"), "it does not answer as it should");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("new-token") => {
            let token = sidekid_guide::new_token()?;
            println!("{token}");
            // Apart, so a script gets only the token.
            eprintln!("For on the server: {}", sidekid_guide::fingerprint(&token));
            return Ok(());
        }
        Some("healthy") => return healthy(port()?),
        Some(_) => bail!("sidekid-guide [new-token | healthy]"),
    }
    let tokens = std::env::var("SIDEKID_GUIDE_TOKENS").context("SIDEKID_GUIDE_TOKENS is missing")?;
    let tokens: Vec<String> = tokens.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
    let port = port()?;
    let apple = std::env::var("SIDEKID_GUIDE_APPLE").ok().filter(|a| !a.trim().is_empty());
    // A mistake in there is no reason to stay closed. It says what is wrong, never what it says.
    let apple = apple.and_then(|a| sidekid_guide::Apple::new(&a).inspect_err(|e| println!("Phones do not ring: {e:#}")).ok());
    println!("The guide opens on port {port}, for {} token(s). Phones {}.", tokens.len(), if apple.is_some() { "can ring" } else { "do not ring" });
    let guide = sidekid_guide::open((Ipv4Addr::UNSPECIFIED, port).into(), &tokens, apple).await?;
    let mut stop = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = stop.recv() => {}
    }
    guide.close().await
}
