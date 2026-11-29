//! On-demand remote WebSocket (`wss://` or `ws://`) listener backed by the
//! embedded Host and a one-time in-memory access key.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use minicore_host_core::{Host, NetworkStatus};
use minicore_host_protocol::OperationId;
use minicore_host_transport::{load_tls_server_config, serve_ws, serve_wss};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::app::{Msg, Tx};
use crate::config::Remote;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:8443";

/// Explicit WebSocket transport protocol selected for `/remote`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteProtocol {
    Ws,
    Wss,
}

impl RemoteProtocol {
    pub fn scheme(self) -> &'static str {
        match self {
            Self::Ws => "ws",
            Self::Wss => "wss",
        }
    }
}

/// Parsed `/remote` listen target (`ws://ip:port`, `wss://ip:port`, or bare `ip:port`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteEndpoint {
    pub protocol: Option<RemoteProtocol>,
    pub addr: SocketAddr,
}

/// Parses `[ws(s)://]ip:port` for IPv4 (including `0.0.0.0:port`) and IPv6
/// (including `[::]:port` and `[::1]:port`), accepting an optional trailing `/`
/// after a scheme-qualified endpoint.
pub fn parse_remote_endpoint(raw: &str) -> Result<RemoteEndpoint, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            "remote listen address is empty; expected [ws(s)://]ip:port (e.g. ws://0.0.0.0:8443 or wss://[::]:8443)"
                .to_owned(),
        );
    }
    let (protocol, authority) = if let Some((scheme, rest)) = trimmed.split_once("://") {
        let proto = match scheme.to_ascii_lowercase().as_str() {
            "ws" => RemoteProtocol::Ws,
            "wss" => RemoteProtocol::Wss,
            other => {
                return Err(format!(
                    "unsupported remote protocol {other:?}; expected ws:// or wss:// (e.g. ws://0.0.0.0:8443 or wss://[::]:8443)"
                ));
            }
        };
        let authority = rest.strip_suffix('/').unwrap_or(rest);
        if authority.contains('@') {
            return Err("remote listen address cannot include credentials".to_owned());
        }
        if authority.contains('/') || authority.contains('?') || authority.contains('#') {
            return Err(
                "remote listen address cannot include a path, query, or fragment".to_owned(),
            );
        }
        (Some(proto), authority)
    } else {
        (None, trimmed)
    };
    let addr: SocketAddr = authority.parse().map_err(|_| {
        format!(
            "invalid remote listen address {raw:?}; expected [ws(s)://]ip:port (e.g. ws://0.0.0.0:8443, wss://[::]:8443, or 127.0.0.1:8443)"
        )
    })?;
    Ok(RemoteEndpoint { protocol, addr })
}

/// Live remote listener started by `/remote`. Dropping stops the
/// listener and clears the runtime access key override on the embedded Host.
pub struct RemoteServer {
    host: Arc<Host>,
    pub listen_addr: SocketAddr,
    pub display_url: String,
    pub used_public_url: bool,
    pub tls: bool,
    pub access_key: String,
    pub status: NetworkStatus,
    pub workspace_roots_empty: bool,
    server_task: JoinHandle<()>,
    watch_task: JoinHandle<()>,
}

impl RemoteServer {
    pub fn is_external(&self) -> bool {
        !self.listen_addr.ip().is_loopback()
    }

    pub fn is_wildcard(&self) -> bool {
        self.listen_addr.ip().is_unspecified()
    }

    pub async fn start(
        host: Arc<Host>,
        config: &Remote,
        listen_override: Option<String>,
        tx: Tx,
        workspace_roots_empty: bool,
    ) -> Result<Self, String> {
        let override_trimmed = listen_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let has_override = override_trimmed.is_some();
        let listen_raw = override_trimmed
            .or_else(|| {
                config
                    .listen
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(DEFAULT_LISTEN);
        let endpoint = parse_remote_endpoint(listen_raw)?;

        let cert = config
            .tls_cert
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let key = config
            .tls_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let tls_config = match endpoint.protocol {
            Some(RemoteProtocol::Ws) => None,
            Some(RemoteProtocol::Wss) => match (cert, key) {
                (Some(cert), Some(key)) => {
                    let cert = PathBuf::from(cert);
                    let key = PathBuf::from(key);
                    let loaded =
                        tokio::task::spawn_blocking(move || load_tls_server_config(&cert, &key))
                            .await
                            .map_err(|_| "TLS preparation worker failed".to_owned())?
                            .map_err(str::to_owned)?;
                    Some(loaded)
                }
                _ => {
                    return Err(
                        "wss:// requires remote.tls_cert and remote.tls_key in tui.json (or use ws:// for plain WebSocket / reverse proxy)"
                            .to_owned(),
                    );
                }
            },
            None => match (cert, key) {
                (Some(cert), Some(key)) => {
                    let cert = PathBuf::from(cert);
                    let key = PathBuf::from(key);
                    let loaded =
                        tokio::task::spawn_blocking(move || load_tls_server_config(&cert, &key))
                            .await
                            .map_err(|_| "TLS preparation worker failed".to_owned())?
                            .map_err(str::to_owned)?;
                    Some(loaded)
                }
                (None, None) => None,
                _ => {
                    return Err(
                        "remote.tls_cert and remote.tls_key must both be set for WSS, or both omitted for plain WS"
                            .to_owned(),
                    );
                }
            },
        };

        let listener = TcpListener::bind(endpoint.addr).await.map_err(|error| {
            format!("cannot bind remote listener on {}: {error}", endpoint.addr)
        })?;
        let listen_addr = listener
            .local_addr()
            .map_err(|error| format!("cannot inspect bound remote address: {error}"))?;
        let access_key = generate_access_key()?;
        host.set_network_access_override(Some(access_key.clone()))
            .map_err(|fault| fault.to_string())?;

        let tls = tls_config.is_some();
        let scheme = if tls {
            RemoteProtocol::Wss.scheme()
        } else {
            RemoteProtocol::Ws.scheme()
        };
        let public_url = (!has_override)
            .then(|| {
                config
                    .public_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .flatten();
        let used_public_url = public_url.is_some();
        let display_url = public_url.unwrap_or_else(|| format!("{scheme}://{listen_addr}/"));

        let status = host.network_status();
        let mut status_rx = host.subscribe_network_status();

        let server_host = Arc::clone(&host);
        let server_tx = tx.clone();
        let server_task = tokio::spawn(async move {
            let result = match tls_config {
                Some(tls) => serve_wss(server_host, listener, tls).await,
                None => serve_ws(server_host, listener).await,
            };
            if let Err(error) = result {
                let _ = server_tx.send(Msg::RemoteFailed(error.to_string())).await;
            }
        });

        let watch_task = tokio::spawn(async move {
            while status_rx.changed().await.is_ok() {
                let next = *status_rx.borrow();
                if tx.send(Msg::RemoteStatus(next)).await.is_err() {
                    break;
                }
            }
        });

        Ok(Self {
            host,
            listen_addr,
            display_url,
            used_public_url,
            tls,
            access_key,
            status,
            workspace_roots_empty,
            server_task,
            watch_task,
        })
    }

    pub fn rotate_key(&mut self) -> Result<(), String> {
        let next = generate_access_key()?;
        self.host
            .set_network_access_override(Some(next.clone()))
            .map_err(|fault| fault.to_string())?;
        self.access_key = next;
        self.status = self.host.network_status();
        Ok(())
    }

    pub fn stop(self) {
        // Drop handles abort + revoking the override key.
        drop(self);
    }
}

impl Drop for RemoteServer {
    fn drop(&mut self) {
        self.server_task.abort();
        self.watch_task.abort();
        let _ = self.host.set_network_access_override(None);
    }
}

/// Generates a 24-character Crockford Base32 one-time key (120 bits of OS CSPRNG).
pub fn generate_access_key() -> Result<String, String> {
    let a = OperationId::new().map_err(|error| error.to_string())?;
    let b = OperationId::new().map_err(|error| error.to_string())?;
    let combined = format!("{a}{b}");
    Ok(combined[..24].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_protocol_ipv4_ipv6_and_legacy_endpoints() {
        let v4_all = parse_remote_endpoint("ws://0.0.0.0:8443").unwrap();
        assert_eq!(v4_all.protocol, Some(RemoteProtocol::Ws));
        assert_eq!(v4_all.addr, "0.0.0.0:8443".parse::<SocketAddr>().unwrap());

        let v4_slash = parse_remote_endpoint("ws://0.0.0.0:8443/").unwrap();
        assert_eq!(v4_slash, v4_all);

        let v6_all = parse_remote_endpoint("WSS://[::]:9443/").unwrap();
        assert_eq!(v6_all.protocol, Some(RemoteProtocol::Wss));
        assert_eq!(v6_all.addr, "[::]:9443".parse::<SocketAddr>().unwrap());

        let v6_loop = parse_remote_endpoint("ws://[::1]:8443").unwrap();
        assert_eq!(v6_loop.protocol, Some(RemoteProtocol::Ws));
        assert_eq!(v6_loop.addr, "[::1]:8443".parse::<SocketAddr>().unwrap());

        let legacy = parse_remote_endpoint("[::]:8443").unwrap();
        assert_eq!(legacy.protocol, None);
        assert_eq!(legacy.addr, "[::]:8443".parse::<SocketAddr>().unwrap());

        let legacy_v4 = parse_remote_endpoint("127.0.0.1:8443").unwrap();
        assert_eq!(legacy_v4.protocol, None);
        assert_eq!(
            legacy_v4.addr,
            "127.0.0.1:8443".parse::<SocketAddr>().unwrap()
        );
    }

    #[test]
    fn rejects_unsupported_protocols_paths_credentials_and_malformed_addresses() {
        assert!(
            parse_remote_endpoint("http://0.0.0.0:8443")
                .unwrap_err()
                .contains("unsupported remote protocol")
        );
        assert!(
            parse_remote_endpoint("ws://user:pass@127.0.0.1:8443")
                .unwrap_err()
                .contains("credentials")
        );
        assert!(
            parse_remote_endpoint("ws://127.0.0.1:8443/ws")
                .unwrap_err()
                .contains("path")
        );
        assert!(parse_remote_endpoint("ws://::1:8443").is_err());
        assert!(parse_remote_endpoint("   ").is_err());
    }
}
