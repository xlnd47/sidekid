//! Asks the guide to make a phone ring. That is an ordinary question over https, with the same lock as the rest.

use crate::only_post_quantum;
use crate::wire::Rang;
use anyhow::Result;
use iroh_relay::tls::CaTlsConfig;
use reqwest::{Client, StatusCode, redirect};
use sidekid_proto::{Bell, Guide};
use std::time::Duration;

/// The child is waiting, and after this nobody picks up any more.
const PATIENCE: Duration = Duration::from_secs(12);

pub async fn ring(guide: &Guide, bell: &Bell) -> Rang {
    match ask(guide, bell).await {
        Ok(status) if status.is_success() => Rang::Yes,
        Ok(StatusCode::GONE) => Rang::Gone,
        // An older guide does not know this place at all.
        Ok(StatusCode::NOT_IMPLEMENTED | StatusCode::NOT_FOUND) => Rang::NoBell,
        _ => Rang::No,
    }
}

async fn ask(guide: &Guide, bell: &Bell) -> Result<StatusCode> {
    let lock = CaTlsConfig::embedded().client_config(only_post_quantum())?;
    let line = Client::builder().tls_backend_preconfigured(lock).no_proxy().redirect(redirect::Policy::none()).timeout(PATIENCE).build()?;
    let phone: String = bell.token.iter().map(|b| format!("{b:02x}")).collect();
    let words = format!(r#"{{"bell":"{phone}","sandbox":{}}}"#, bell.sandbox);
    let place = format!("{}/ring", guide.url.trim_end_matches('/'));
    Ok(line.post(place).bearer_auth(&guide.token).body(words).send().await?.status())
}
