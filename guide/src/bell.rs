//! Makes a phone ring by way of Apple, because an app that is closed hears nothing. Only the owner of the app has the key for
//! that, so it is here and not on the pc of the child.
//!
//! Apple and this guide learn that some phone rings, and when. Not who calls, and not which phone belongs to whom.

use crate::Tokens;
use anyhow::{Context, Result, ensure};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use hyper::header::AUTHORIZATION;
use hyper::{Method, Request, StatusCode};
use iroh_relay::tls::{CaTlsConfig, default_provider};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use serde::Deserialize;
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const PLACE: &str = "/ring";
/// The app that may ring; Apple wants this ending for calls.
const APP: &str = "io.github.xlnd47.sidekid.phone.voip";
const REAL: &str = "https://api.push.apple.com";
/// For an app that did not come from the App Store.
const SANDBOX: &str = "https://api.sandbox.push.apple.com";
/// Apple wants a pass of at most an hour old, and not a new one all the time.
const PASS_LASTS: Duration = Duration::from_secs(40 * 60);
/// If the phone cannot be reached, Apple keeps trying for this long. After that nobody is calling any more.
const STILL_CALLING: u64 = 25;
const PATIENCE: Duration = Duration::from_secs(8);
/// A child that keeps clicking makes a phone ring this often at most, in a minute and in an hour. After that it still rings,
/// but only now and then: it could be important.
const MOST_A_MINUTE: usize = 4;
const MOST_AN_HOUR: usize = 30;
const NOW_AND_THEN: Duration = Duration::from_secs(3 * 60);
/// For all phones together that Apple has never let ring for us. Whoever makes up numbers must not be in the way of the
/// real ones.
const MOST_STRANGERS: usize = 30;
const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);
/// So many real ones that something else is going on.
const MOST_KNOWN: usize = 10_000;
const MOST_WORDS: usize = 1024;

/// What the pc asks for.
#[derive(Deserialize)]
struct Ask {
    /// The phone, as Apple calls it.
    bell: String,
    #[serde(default)]
    sandbox: bool,
}

impl Ask {
    /// It becomes part of an address, so nothing else may be in there.
    fn is_right(&self) -> bool {
        (32..=200).contains(&self.bell.len()) && self.bell.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }
}

/// The right to make phones ring.
pub struct Apple {
    team: String,
    key_id: String,
    key: EcdsaKeyPair,
    pass: Mutex<Option<(Instant, String)>>,
    line: reqwest::Client,
    real: String,
    sandbox: String,
}

impl Apple {
    /// `team:key id:key`, with as key what is between the lines of the .p8 file of Apple.
    pub fn new(what: &str) -> Result<Self> {
        Self::at(what, REAL, SANDBOX)
    }

    pub(crate) fn at(what: &str, real: &str, sandbox: &str) -> Result<Self> {
        let parts: Vec<&str> = what.trim().splitn(3, ':').collect();
        let [team, key_id, key] = parts[..] else { anyhow::bail!("it has to look like team:key id:key") };
        for id in [team, key_id] {
            ensure!(id.len() == 10 && id.bytes().all(|b| b.is_ascii_alphanumeric()), "the team and the key id have ten letters and digits");
        }
        // Never say what is wrong in there: that could give away a part of it.
        let key = BASE64.decode(key.as_bytes()).ok().context("the key is not complete")?;
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &key, &SystemRandom::new());
        let key = key.ok().context("that is not a key of Apple")?;
        let mut lock = CaTlsConfig::embedded().client_config(default_provider())?;
        lock.alpn_protocols = vec![b"h2".to_vec()];
        let line = reqwest::Client::builder().tls_backend_preconfigured(lock).http2_prior_knowledge();
        let line = line.no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(PATIENCE).build()?;
        Ok(Self {
            team: team.into(),
            key_id: key_id.into(),
            key,
            pass: Mutex::new(None),
            line,
            real: real.into(),
            sandbox: sandbox.into(),
        })
    }

    /// Shows Apple who we are, without giving the key away.
    fn pass(&self) -> Result<String> {
        let mut kept = self.pass.lock().unwrap();
        if let Some((made, pass)) = &*kept
            && made.elapsed() < PASS_LASTS
        {
            return Ok(pass.clone());
        }
        let head = format!(r#"{{"alg":"ES256","kid":"{}"}}"#, self.key_id);
        let body = format!(r#"{{"iss":"{}","iat":{}}}"#, self.team, now());
        let words = format!("{}.{}", BASE64URL_NOPAD.encode(head.as_bytes()), BASE64URL_NOPAD.encode(body.as_bytes()));
        let signed = self.key.sign(&SystemRandom::new(), words.as_bytes()).ok().context("no randomness available")?;
        let pass = format!("{words}.{}", BASE64URL_NOPAD.encode(signed.as_ref()));
        *kept = Some((Instant::now(), pass.clone()));
        Ok(pass)
    }

    async fn ring(&self, ask: &Ask) -> Result<StatusCode> {
        let apple = if ask.sandbox { &self.sandbox } else { &self.real };
        let answer = self
            .line
            .post(format!("{apple}/3/device/{}", ask.bell))
            .header("authorization", format!("bearer {}", self.pass()?))
            .header("apns-topic", APP)
            .header("apns-push-type", "voip")
            .header("apns-priority", "10")
            .header("apns-expiration", (now() + STILL_CALLING).to_string())
            // The phone finds out by itself who it is, over the closed line with the pc.
            .body(r#"{"aps":{}}"#)
            .send()
            .await?;
        let status = answer.status();
        if status.is_success() {
            return Ok(StatusCode::NO_CONTENT);
        }
        #[derive(Deserialize)]
        struct Why {
            reason: String,
        }
        let why = answer.bytes().await.unwrap_or_default();
        let why = serde_json::from_slice::<Why>(&why).map_or(String::new(), |w| w.reason);
        let why: String = why.chars().filter(char::is_ascii_alphanumeric).take(60).collect();
        // The app is gone from that phone, or it got another number.
        if status == StatusCode::GONE || matches!(why.as_str(), "BadDeviceToken" | "DeviceTokenNotForTopic" | "Unregistered") {
            return Ok(StatusCode::GONE);
        }
        if status == StatusCode::FORBIDDEN {
            *self.pass.lock().unwrap() = None;
        }
        // Which phone it was has no place here.
        println!("Apple does not let a phone ring: {} {why}", status.as_u16());
        Ok(StatusCode::BAD_GATEWAY)
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub(crate) struct Bells {
    tokens: Arc<Tokens>,
    apple: Option<Apple>,
    lately: Mutex<Lately>,
}

struct Rang {
    when: Instant,
    bell: String,
    /// Apple could not be reached. Then nothing rang, but it still was a question.
    failed: bool,
}

/// Who rang, only as long as the guide runs.
#[derive(Default)]
struct Lately {
    rang: VecDeque<Rang>,
    /// The phones that really exist.
    known: HashSet<String>,
}

impl Lately {
    /// Not more often than a child would call.
    fn may(&mut self, bell: &str) -> bool {
        while self.rang.front().is_some_and(|r| r.when.elapsed() > HOUR) {
            self.rang.pop_front();
        }
        let minute = || self.rang.iter().rev().take_while(|r| r.when.elapsed() < MINUTE);
        let rang = || self.rang.iter().filter(|r| r.bell == bell && !r.failed);
        let enough = minute().filter(|r| r.bell == bell).count() >= MOST_A_MINUTE
            || rang().count() >= MOST_AN_HOUR && rang().next_back().is_some_and(|r| r.when.elapsed() < NOW_AND_THEN);
        let known = self.known.contains(bell) || minute().filter(|r| !self.known.contains(&r.bell)).count() < MOST_STRANGERS;
        if enough || !known {
            return false;
        }
        self.rang.push_back(Rang { when: Instant::now(), bell: bell.into(), failed: false });
        true
    }

    fn failed(&mut self, bell: &str) {
        if let Some(r) = self.rang.iter_mut().rev().find(|r| r.bell == bell) {
            r.failed = true;
        }
    }

    fn exists(&mut self, bell: &str, yes: bool) {
        if !yes {
            self.known.remove(bell);
        } else if !self.known.contains(bell) {
            if self.known.len() >= MOST_KNOWN {
                self.known.clear();
            }
            self.known.insert(bell.into());
        }
    }
}

impl Bells {
    pub fn new(tokens: Arc<Tokens>, apple: Option<Apple>) -> Self {
        Self { tokens, apple, lately: Mutex::default() }
    }

    pub async fn answer(&self, request: Request<Incoming>) -> StatusCode {
        // First this: a stranger does not even hear whether there is a bell here.
        let token = request.headers().get(AUTHORIZATION).and_then(|h| h.to_str().ok()).and_then(|h| h.strip_prefix("Bearer "));
        if !self.tokens.know(token.map(String::from)) {
            return StatusCode::UNAUTHORIZED;
        }
        if request.method() != Method::POST {
            return StatusCode::METHOD_NOT_ALLOWED;
        }
        let Some(apple) = &self.apple else { return StatusCode::NOT_IMPLEMENTED };
        let words = Limited::new(request.into_body(), MOST_WORDS).collect();
        let Ok(Ok(words)) = tokio::time::timeout(PATIENCE, words).await else { return StatusCode::BAD_REQUEST };
        let ask = serde_json::from_slice::<Ask>(&words.to_bytes()).ok().filter(Ask::is_right);
        let Some(ask) = ask else { return StatusCode::BAD_REQUEST };
        if !self.lately.lock().unwrap().may(&ask.bell) {
            return StatusCode::TOO_MANY_REQUESTS;
        }
        let answer = apple.ring(&ask).await.unwrap_or_else(|e| {
            println!("Apple cannot be reached: {}", e.root_cause());
            StatusCode::BAD_GATEWAY
        });
        match answer {
            StatusCode::NO_CONTENT => self.lately.lock().unwrap().exists(&ask.bell, true),
            StatusCode::GONE => self.lately.lock().unwrap().exists(&ask.bell, false),
            // That says nothing about the phone.
            _ => self.lately.lock().unwrap().failed(&ask.bell),
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{apple, key};
    use crate::{fingerprint, new_token, open};
    use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};

    #[tokio::test]
    async fn a_phone_rings_only_for_who_may_and_not_all_day() {
        let ((real, mut heard), (sandbox, mut heard_sandbox)) = (apple().await, apple().await);
        let ((what, public), token) = (key(), new_token().unwrap());
        let rings = Apple::at(&what, &real, &sandbox).unwrap();
        let guide = open("127.0.0.1:0".parse().unwrap(), &[fingerprint(&token)], Some(rings)).await.unwrap();
        let line = reqwest::Client::builder().tls_backend_preconfigured(CaTlsConfig::embedded().client_config(default_provider()).unwrap());
        let line = line.no_proxy().build().unwrap();
        let at = format!("http://{}{PLACE}", guide.at());
        let ask = async |token: &str, body: String| line.post(&at).bearer_auth(token).body(body).send().await.unwrap().status().as_u16();
        let bell = |end: char, sandbox: bool| format!(r#"{{"bell":"{}{end}","sandbox":{sandbox}}}"#, "0".repeat(63));

        assert_eq!(ask(&token, bell('1', false)).await, 204);
        let asked = heard.recv().await.unwrap();
        assert_eq!(asked.path, format!("/3/device/{}1", "0".repeat(63)));
        let said = |name: &str| asked.head[name].to_str().unwrap().to_string();
        assert_eq!((said("apns-topic"), said("apns-push-type"), said("apns-priority")), (APP.into(), "voip".into(), "10".into()));
        assert!((now()..now() + 60).contains(&said("apns-expiration").parse().unwrap()));
        assert_eq!(asked.body, r#"{"aps":{}}"#, "nothing about who it is");
        // The pass is really signed with that key, and says what Apple wants to know.
        let pass = said("authorization").strip_prefix("bearer ").unwrap().to_string();
        let (words, signed) = pass.rsplit_once('.').unwrap();
        let signed = BASE64URL_NOPAD.decode(signed.as_bytes()).unwrap();
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, public).verify(words.as_bytes(), &signed).unwrap();
        let part = |n: usize| serde_json::from_slice::<serde_json::Value>(&BASE64URL_NOPAD.decode(words.split('.').nth(n).unwrap().as_bytes()).unwrap()).unwrap();
        assert!(part(0)["kid"] == "KEY1234567" && part(0)["alg"] == "ES256" && part(1)["iss"] == "TEAM123456");

        // An app from Xcode goes another way, with the same pass.
        assert_eq!(ask(&token, bell('1', true)).await, 204);
        assert_eq!(heard_sandbox.recv().await.unwrap().head["authorization"].to_str().unwrap(), format!("bearer {pass}"));

        // A phone that is no longer there, and a key that Apple does not know.
        assert_eq!([ask(&token, bell('a', false)).await, ask(&token, bell('b', false)).await, ask(&token, bell('c', false)).await], [410, 410, 502]);
        while heard.try_recv().is_ok() {}

        // Strangers, nonsense, and far too much.
        assert_eq!([ask("", bell('1', false)).await, ask(&fingerprint(&token), bell('1', false)).await], [401, 401]);
        let nonsense = ["".into(), "{}".into(), r#"{"bell":"../../x"}"#.into(), format!(r#"{{"bell":"{}"}}"#, "0".repeat(5000)), bell('G', false), bell('/', false)];
        for body in nonsense {
            assert_eq!(ask(&token, body).await, 400);
        }
        assert_eq!(line.get(&at).bearer_auth(&token).send().await.unwrap().status(), 405);
        assert!(heard.try_recv().is_err(), "Apple heard nothing of that");
        for _ in 0..MOST_A_MINUTE {
            assert_eq!(ask(&token, bell('2', false)).await, 204);
        }
        assert_eq!(ask(&token, bell('2', false)).await, 429);
        assert_eq!(ask(&token, bell('3', false)).await, 204, "another phone still rings");
        // Someone who makes up numbers fills only the places for strangers.
        let made_up = async |n: usize| ask(&token, format!(r#"{{"bell":"{n:063}a"}}"#)).await;
        let mut n = 1;
        while made_up(n).await == 410 {
            n += 1;
            assert!(n < 100, "no end to it");
        }
        assert_eq!([made_up(n).await, ask(&token, bell('4', false)).await], [429, 429]);
        assert_eq!(ask(&token, bell('3', false)).await, 204, "a phone that we know still rings");
        // And the rest of the guide is where it was.
        assert_eq!(line.get(format!("http://{}/healthz", guide.at())).send().await.unwrap().status(), 200);
        assert_eq!(line.get(format!("http://{}/ringing", guide.at())).send().await.unwrap().status(), 404);
        guide.close().await.unwrap();
    }

    /// The real one, with a key that it does not know: this only shows that we can reach it and that it understands us.
    #[tokio::test]
    #[ignore = "asks Apple itself"]
    async fn apple_itself_answers() {
        for sandbox in [true, false] {
            let apple = Apple::new(&key().0).unwrap();
            let ask = Ask { bell: "0".repeat(64), sandbox };
            assert_eq!(apple.ring(&ask).await.unwrap(), StatusCode::BAD_GATEWAY);
        }
    }

    #[test]
    fn a_child_that_keeps_calling_never_gets_silence_and_never_a_whole_day_of_ringing() {
        let mut lately = Lately::default();
        // As if that time really passes, with a click every so many seconds.
        let clicks = |lately: &mut Lately, secs: u64, every: u64| {
            let mut rang = 0;
            for _ in 0..secs / every {
                rang += usize::from(lately.may("phone"));
                lately.rang.iter_mut().for_each(|r| r.when -= Duration::from_secs(every));
            }
            rang
        };
        // The most that a pc asks for: once every 40 seconds.
        assert_eq!(clicks(&mut lately, 15 * 60, 40), 22, "a worried child gets through every time");
        let next = clicks(&mut lately, 45 * 60, 40);
        assert!((15..35).contains(&next), "and then now and then: {next}");
        let mut lately = Lately::default();
        assert!(clicks(&mut lately, 24 * 3600, 1) < 24 * 45, "someone who wants to be a nuisance");

        // While Apple cannot be reached nothing rings, so that does not count for the hour.
        let mut lately = Lately::default();
        for _ in 0..100 {
            assert!(lately.may("phone"));
            lately.failed("phone");
            lately.rang.iter_mut().for_each(|r| r.when -= Duration::from_secs(16));
        }
        assert!(lately.may("phone"));
    }

    #[test]
    fn a_wrong_key_says_nothing_about_itself() {
        let (good, _) = key();
        assert!(Apple::new(&good).is_ok() && Apple::new(&format!(" {good}\n")).is_ok());
        let secret = good.rsplit(':').next().unwrap();
        for wrong in ["", "TEAM123456", &good[..60], &good.replace("TEAM", "T/A"), &format!("TEAM123456:KEY1234567:{}", &secret[4..])] {
            let why = format!("{:#}", Apple::new(wrong).err().unwrap());
            assert!(!why.contains(&secret[8..16]), "{why}");
        }
    }
}
