//! Someone who does as if they are Apple, for tests.

use crate::Apple;
use data_encoding::BASE64;
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http2;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioExecutor, TokioIo};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use tokio::net::TcpListener;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

pub struct Asked {
    pub path: String,
    pub head: hyper::HeaderMap,
    pub body: Bytes,
}

/// Phones whose number ends in `a` or `b` are gone, and `c` is a key that it does not know.
pub async fn apple() -> (String, UnboundedReceiver<Asked>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let (tell, heard) = unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (line, _) = listener.accept().await.unwrap();
            let tell = tell.clone();
            let answer = service_fn(move |r: Request<Incoming>| {
                let tell = tell.clone();
                async move {
                    let (path, head) = (r.uri().path().to_string(), r.headers().clone());
                    let (status, why) = match path.as_bytes().last() {
                        Some(b'a') => (410, "Unregistered"),
                        Some(b'b') => (400, "BadDeviceToken"),
                        Some(b'c') => (403, "InvalidProviderToken"),
                        _ => (200, ""),
                    };
                    let body = r.into_body().collect().await.unwrap().to_bytes();
                    let _ = tell.send(Asked { path, head, body });
                    Response::builder().status(status).body(Full::new(Bytes::from(format!(r#"{{"reason":"{why}"}}"#))))
                }
            });
            tokio::spawn(http2::Builder::new(TokioExecutor::new()).serve_connection(TokioIo::new(line), answer));
        }
    });
    (at, heard)
}

/// What `Apple::new` wants, and the public half to check with.
pub fn key() -> (String, Vec<u8>) {
    let random = SystemRandom::new();
    let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &random).unwrap();
    let public = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, made.as_ref(), &random).unwrap();
    (format!("TEAM123456:KEY1234567:{}", BASE64.encode(made.as_ref())), public.public_key().as_ref().to_vec())
}

/// Everything together: the right to make phones ring, and what Apple hears of it.
pub async fn phones() -> (Apple, UnboundedReceiver<Asked>) {
    let (at, heard) = apple().await;
    (Apple::at(&key().0, &at, &at).unwrap(), heard)
}
