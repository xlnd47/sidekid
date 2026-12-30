//! Looks up the address of the guide the way every program on this device does. Asking a server for names ourselves would
//! not work from the box we are in on Windows, and on a phone it would ignore what the provider expects.

use iroh::dns::{BoxIter, DnsError, Resolver, TxtRecordData};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::pin::Pin;

#[derive(Debug)]
pub struct Names;

type Found<T> = Pin<Box<dyn Future<Output = Result<BoxIter<T>, DnsError>> + Send>>;

async fn look_up<T: Send + 'static>(host: String, only: fn(IpAddr) -> Option<T>) -> Result<BoxIter<T>, DnsError> {
    let host = host.trim_end_matches('.').to_owned();
    let all = tokio::net::lookup_host((host, 0)).await.map_err(|_| nothing())?;
    let right: Vec<T> = all.filter_map(|a| only(a.ip())).collect();
    if right.is_empty() { Err(nothing()) } else { Ok(Box::new(right.into_iter())) }
}

fn nothing() -> DnsError {
    n0_error::AnyError::from_std(std::io::Error::other("no such name")).into()
}

impl Resolver for Names {
    fn lookup_ipv4(&self, host: String) -> Found<Ipv4Addr> {
        Box::pin(look_up(host, |a| if let IpAddr::V4(a) = a { Some(a) } else { None }))
    }

    fn lookup_ipv6(&self, host: String) -> Found<Ipv6Addr> {
        Box::pin(look_up(host, |a| if let IpAddr::V6(a) = a { Some(a) } else { None }))
    }

    /// We never use those.
    fn lookup_txt(&self, _: String) -> Found<TxtRecordData> {
        Box::pin(async { Err(nothing()) })
    }

    fn clear_cache(&self) {}

    fn reset(&self) -> Box<dyn Resolver> {
        Box::new(Names)
    }
}
