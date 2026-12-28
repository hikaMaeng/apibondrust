//! Dedicated HTTP listener for a reverse proxy. Only its configured socket
//! address and one domain marker are accepted. Forwarded IPs confer no trust.
use crate::Gateway;
use axum::Router;
use axum::extract::{ConnectInfo, Request};
use axum::http::StatusCode;
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) struct ProxyPeer;

pub(crate) const DOMAIN: &str = "x-apibond-domain";

fn admit(request: &mut Request, proxy_ip: IpAddr) -> Result<(), StatusCode> {
    let Some(ConnectInfo(peer)) = request.extensions().get::<ConnectInfo<SocketAddr>>() else {
        return Err(StatusCode::FORBIDDEN);
    };
    if peer.ip().to_canonical() != proxy_ip.to_canonical() || !request.uri().path().starts_with("/v1/") {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut markers = request.headers().get_all(DOMAIN).iter();
    if markers.next().is_none_or(|value| value != "1") {
        return Err(StatusCode::FORBIDDEN);
    }
    if markers.next().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    request.extensions_mut().insert(ProxyPeer);
    Ok(())
}

pub fn router(gateway: Arc<Gateway>, proxy_ip: IpAddr) -> Router {
    crate::router(gateway).layer(from_fn(move |mut request: Request, next: Next| async move {
        admit(&mut request, proxy_ip)?;
        Ok::<Response, StatusCode>(next.run(request).await)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    #[test]
    fn proxy_only_accepts_the_configured_socket_peer_and_domain_api() {
        let target = "192.168.0.6".parse().unwrap();
        for (source, path, domain, expected) in [
            ("192.168.0.6:8080", "/v1/models", true, true),
            ("192.168.0.5:8080", "/v1/models", true, false),
            ("192.168.0.6:8080", "/v1/models", false, false),
            ("192.168.0.6:8080", "/admin/status", true, false),
            ("192.168.0.6:8080", "/status", true, false),
        ] {
            let mut r = Request::builder().uri(path).extension(ConnectInfo(source.parse::<SocketAddr>().unwrap())).header("x-forwarded-for", "192.168.0.6");
            if domain {
                r = r.header("x-apibond-domain", "1");
            }
            let mut r = r.body(Body::empty()).unwrap();
            assert_eq!(admit(&mut r, target).is_ok(), expected);
            assert_eq!(r.extensions().get::<ProxyPeer>().is_some(), expected);
        }
        let mut duplicate = Request::builder()
            .uri("/v1/models")
            .extension(ConnectInfo("192.168.0.6:8080".parse::<SocketAddr>().unwrap()))
            .header("x-apibond-domain", "1")
            .header("x-apibond-domain", "1")
            .body(Body::empty())
            .unwrap();
        assert_eq!(admit(&mut duplicate, target), Err(StatusCode::BAD_REQUEST));
        assert!(duplicate.extensions().get::<ProxyPeer>().is_none());
        for marker in ["", "0", "true", "1, 1", " 1"] {
            let mut invalid = Request::builder().uri("/v1/models").extension(ConnectInfo("192.168.0.6:8080".parse::<SocketAddr>().unwrap())).header(DOMAIN, marker).body(Body::empty()).unwrap();
            assert_eq!(admit(&mut invalid, target), Err(StatusCode::FORBIDDEN));
        }
    }
}
