//! The Immich client and its limits (ROUTE-PLAN-IMMICH sections 3 and 6). HTTP/1.1 through hyper's
//! own client over a tokio socket, one connection per request, `Connection: close`. It can do two
//! things only: `get` one of three fixed read paths, and `search` (a POST, fixed to
//! `/api/search/metadata`). There is no general request function, so no PUT, PATCH, DELETE or
//! other POST can be sent. No redirect is followed, no compression is asked for, and every 200 must
//! be JSON of at most 32 MiB. Every wait is async on tokio inside a time limit: it holds none of
//! the runtime's threads. The address is checked to be on the home network before every ask,
//! and TidyDrive connects to that checked socket address, never to a name looked up again.

use super::key::Settings;
use super::{CONNECT, Fault, MOST_BODY, REQUEST, Secret};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::header::{ACCEPT, CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, HOST};
use hyper::{Method, Request, StatusCode};
use serde_json::Value;
use std::net::{IpAddr, SocketAddr};

/// The header Immich reads the key from (`securitySchemes.api_key` in v4.0.0's spec).
const KEY_HEADER: &str = "x-api-key";

/// An address as the owner enters it: `http://<host>[:port]`, nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// The host as typed (an IPv6 address without its brackets).
    pub host: String,
    pub port: u16,
    /// The Host header: the host as typed, with the port.
    pub head: String,
}

/// Checks the form of an address: `http://`, a host, an optional port, and no path, query,
/// fragment or user part. `https://` is refused in this version (planning ruling 2).
pub fn parse_address(text: &str) -> Result<Address, Fault> {
    let rest = text.strip_prefix("http://").ok_or(Fault::Address)?;
    if rest.is_empty()
        || rest
            .bytes()
            .any(|b| matches!(b, b'/' | b'?' | b'#' | b'@' | b'\\') || !b.is_ascii_graphic())
    {
        return Err(Fault::Address);
    }
    let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
        let (inside, after) = v6.split_once(']').ok_or(Fault::Address)?;
        inside
            .parse::<std::net::Ipv6Addr>()
            .map_err(|_| Fault::Address)?;
        let port = match after {
            "" => None,
            p => Some(p.strip_prefix(':').ok_or(Fault::Address)?),
        };
        (inside, port)
    } else {
        match rest.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (rest, None),
        }
    };
    let name_ok = !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b':'));
    if !name_ok {
        return Err(Fault::Address);
    }
    let port = match port {
        None => 80,
        Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.len() <= 5 => p
            .parse::<u16>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or(Fault::Address)?,
        Some(_) => return Err(Fault::Address),
    };
    Ok(Address {
        host: host.to_string(),
        port,
        head: rest.to_string(),
    })
}

/// The home network: loopback, or a private range (IPv4 10/8, 172.16/12, 192.168/16; IPv6
/// fc00::/7 and fe80::/10).
pub fn on_home_network(ip: IpAddr) -> bool {
    match crate::web::plain_ip(ip) {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// Every address a name gave must be on the home network; the first is used.
pub fn checked(found: &[SocketAddr]) -> Result<SocketAddr, Fault> {
    match found.first() {
        Some(first) if found.iter().all(|a| on_home_network(a.ip())) => Ok(*first),
        _ => Err(Fault::Address),
    }
}

/// Looks the host up (an address as typed needs no lookup) and checks every answer.
pub async fn resolve(address: &Address) -> Result<SocketAddr, Fault> {
    let found = tokio::time::timeout(
        CONNECT,
        tokio::net::lookup_host((address.host.as_str(), address.port)),
    )
    .await
    .map_err(|_| Fault::Address)?
    .map_err(|_| Fault::Address)?;
    checked(&found.collect::<Vec<_>>())
}

/// The three paths `get` may ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Get {
    /// `GET /api/server/version`, sent without the key (it needs none).
    Version,
    /// `GET /api/api-keys/me`: the key's own permissions.
    KeyMe,
    /// `GET /api/albums?name=To%20delete`: the album by its exact name.
    Album,
}

impl Get {
    fn path(self) -> &'static str {
        match self {
            Get::Version => "/api/server/version",
            Get::KeyMe => "/api/api-keys/me",
            Get::Album => "/api/albums?name=To%20delete",
        }
    }
}

/// What an answer was, before the caller says it in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// A 200 with a JSON body of at most 32 MiB, not parsed yet: each caller parses it into its
    /// own typed answer (`immich::wire`), never into a generic JSON value (security S1).
    Json(Bytes),
    /// A status other than 200 (a redirect too: none is followed).
    Status(u16),
}

/// The client for one ask: the checked socket address, the Host header and the key.
pub struct Client {
    to: SocketAddr,
    head: String,
    key: Secret,
}

impl Client {
    /// Reads the address again and checks it; refuses when nothing is set up.
    pub async fn new(settings: &Settings) -> Result<Client, Fault> {
        let key = settings.key.clone().ok_or(Fault::NotSetUp)?;
        if settings.address.is_empty() {
            return Err(Fault::NotSetUp);
        }
        let address = parse_address(&settings.address)?;
        let to = resolve(&address).await?;
        Ok(Client {
            to,
            head: address.head,
            key,
        })
    }

    pub async fn get(&self, what: Get) -> Result<Answer, Fault> {
        self.ask(Method::GET, what.path(), None, what != Get::Version)
            .await
    }

    /// `POST /api/search/metadata` with this body; the only POST there is.
    pub async fn search(&self, body: &Value) -> Result<Answer, Fault> {
        let body = serde_json::to_vec(body).map_err(|_| Fault::Unknown("body"))?;
        self.ask(Method::POST, "/api/search/metadata", Some(body), true)
            .await
    }

    async fn ask(
        &self,
        method: Method,
        path: &'static str,
        body: Option<Vec<u8>>,
        with_key: bool,
    ) -> Result<Answer, Fault> {
        let stream = tokio::time::timeout(CONNECT, tokio::net::TcpStream::connect(self.to))
            .await
            .map_err(|_| Fault::NoAnswer)?
            .map_err(|_| Fault::NoAnswer)?;
        tokio::time::timeout(REQUEST, self.exchange(stream, method, path, body, with_key))
            .await
            .map_err(|_| Fault::TooLong)?
    }

    async fn exchange(
        &self,
        stream: tokio::net::TcpStream,
        method: Method,
        path: &'static str,
        body: Option<Vec<u8>>,
        with_key: bool,
    ) -> Result<Answer, Fault> {
        let io = hyper_util::rt::TokioIo::new(stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake::<_, Full<Bytes>>(io)
            .await
            .map_err(|_| Fault::NoAnswer)?;
        // The connection is driven by its own task, which ends with this ask whatever happens.
        let task = Abort(tokio::spawn(conn));
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, &self.head)
            .header(ACCEPT, "application/json")
            .header(CONNECTION, "close");
        if with_key {
            request = request.header(KEY_HEADER, self.key.expose());
        }
        if body.is_some() {
            request = request.header(CONTENT_TYPE, "application/json");
        }
        let request = request
            .body(Full::new(Bytes::from(body.unwrap_or_default())))
            .map_err(|_| Fault::Unknown("request"))?;
        let answer = sender
            .send_request(request)
            .await
            .map_err(|_| Fault::Unknown("broken answer"))?;
        let status = answer.status();
        if status != StatusCode::OK {
            drop(task);
            return Ok(Answer::Status(status.as_u16()));
        }
        let json = answer
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"))
            });
        if !json {
            return Err(Fault::Unknown("not json"));
        }
        let said: Option<u64> = answer
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        if said.is_some_and(|n| n > MOST_BODY as u64) {
            return Err(Fault::Unknown("too big"));
        }
        let bytes = Limited::new(answer.into_body(), MOST_BODY)
            .collect()
            .await
            .map_err(|e| {
                if e.is::<http_body_util::LengthLimitError>() {
                    Fault::Unknown("too big")
                } else {
                    Fault::Unknown("broken answer")
                }
            })?
            .to_bytes();
        drop(task);
        Ok(Answer::Json(bytes))
    }
}

/// Stops the connection's task when the ask ends, also when its time runs out.
struct Abort(tokio::task::JoinHandle<Result<(), hyper::Error>>);

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn address_forms() {
        let a = parse_address("http://127.0.0.1:2283").unwrap();
        assert_eq!(
            (a.host.as_str(), a.port, a.head.as_str()),
            ("127.0.0.1", 2283, "127.0.0.1:2283")
        );
        assert_eq!(parse_address("http://localhost").unwrap().port, 80);
        let v6 = parse_address("http://[::1]:2283").unwrap();
        assert_eq!((v6.host.as_str(), v6.port), ("::1", 2283));
        for bad in [
            "https://127.0.0.1:2283",
            "http://127.0.0.1:2283/",
            "http://127.0.0.1:2283/api",
            "http://127.0.0.1:2283?a",
            "http://127.0.0.1:2283#a",
            "http://sam@127.0.0.1",
            "http://127.0.0.1:0",
            "http://127.0.0.1:65536",
            "http://127.0.0.1:",
            "http://",
            "127.0.0.1:2283",
            "http://[::1",
            "http://[not]:1",
            "http://a b",
        ] {
            assert_eq!(parse_address(bad), Err(Fault::Address), "{bad}");
        }
    }

    #[test]
    fn home_network_only() {
        let v4 = |a, b, c, d| IpAddr::V4(Ipv4Addr::new(a, b, c, d));
        // Loopback and the three private ranges, at their edges; numbers, not addresses of a
        // real network.
        for ok in [
            v4(127, 0, 0, 1),
            v4(10, 0, 0, 1),
            v4(10, 255, 255, 254),
            v4(172, 16, 0, 1),
            v4(172, 31, 255, 254),
            v4(192, 168, 0, 1),
        ] {
            assert!(on_home_network(ok), "{ok}");
        }
        for no in [
            v4(172, 15, 255, 254),
            v4(172, 32, 0, 1),
            v4(192, 169, 0, 1),
            v4(11, 0, 0, 1),
            v4(203, 0, 113, 7),
            v4(0, 0, 0, 0),
        ] {
            assert!(!on_home_network(no), "{no}");
        }
        let v6 = |s: [u16; 8]| {
            IpAddr::V6(Ipv6Addr::new(
                s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
            ))
        };
        assert!(on_home_network(v6([0, 0, 0, 0, 0, 0, 0, 1])));
        assert!(on_home_network(v6([0xfd00, 0, 0, 0, 0, 0, 0, 1])));
        assert!(on_home_network(v6([0xfe80, 0, 0, 0, 0, 0, 0, 1])));
        assert!(!on_home_network(v6([0x2001, 0xdb8, 0, 0, 0, 0, 0, 1])));
        // A mapped IPv4 address is judged as IPv4.
        assert!(!on_home_network(v6([
            0, 0, 0, 0, 0, 0xffff, 0xcb00, 0x7107
        ])));
    }

    #[test]
    fn a_name_with_one_public_answer_is_refused() {
        let at = |ip: IpAddr| SocketAddr::new(ip, 2283);
        let home = at(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let public = at(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)));
        assert_eq!(checked(&[home]), Ok(home));
        assert_eq!(checked(&[home, public]), Err(Fault::Address));
        assert_eq!(checked(&[public]), Err(Fault::Address));
        assert_eq!(checked(&[]), Err(Fault::Address));
    }
}
