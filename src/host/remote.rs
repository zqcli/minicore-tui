//! On-demand remote WebSocket (`wss://` or `ws://`) listener backed by the
//! embedded Host and a configured or per-start access key.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use minicore_host::{load_tls_server_config, serve_ws, serve_wss};
use minicore_host_core::{DollarValue, Host, NetworkStatus};
use minicore_host_protocol::OperationId;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::app::{Msg, Tx};
use crate::config::Remote;

pub const DEFAULT_LISTEN: &str = "ws://127.0.0.1:8443";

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

/// Parsed `/remote` listen target (`ws://ip:port` or `wss://ip:port`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteEndpoint {
    pub protocol: RemoteProtocol,
    pub addr: SocketAddr,
}

/// Parses `ws://ip:port` or `wss://ip:port` for IPv4 (including `0.0.0.0:port`)
/// and IPv6 (including `[::]:port` and `[::1]:port`), accepting an optional trailing `/`.
pub fn parse_remote_endpoint(raw: &str) -> Result<RemoteEndpoint, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            "remote listen address is empty; expected ws://ip:port or wss://ip:port (e.g. ws://0.0.0.0:8443 or wss://[::]:8443)"
                .to_owned(),
        );
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(format!(
            "remote listen address {raw:?} must specify ws:// or wss:// (e.g. ws://127.0.0.1:8443 or wss://[::]:8443)"
        ));
    };
    let protocol = match scheme.to_ascii_lowercase().as_str() {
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
        return Err("remote listen address cannot include a path, query, or fragment".to_owned());
    }
    let addr: SocketAddr = authority.parse().map_err(|_| {
        format!(
            "invalid remote listen address {raw:?}; expected ws://ip:port or wss://ip:port (e.g. ws://0.0.0.0:8443 or wss://[::]:8443)"
        )
    })?;
    Ok(RemoteEndpoint { protocol, addr })
}

/// Validates that TLS certificate and key paths match the requested protocol.
pub fn validate_tls_config(
    protocol: RemoteProtocol,
    config: &Remote,
) -> Result<Option<(PathBuf, PathBuf)>, String> {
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
    match (protocol, cert, key) {
        (RemoteProtocol::Ws, _, _) => Ok(None),
        (RemoteProtocol::Wss, Some(cert), Some(key)) => {
            Ok(Some((PathBuf::from(cert), PathBuf::from(key))))
        }
        (RemoteProtocol::Wss, ..) => Err(
            "wss:// requires remote.tls_cert and remote.tls_key in tui.json (or use ws:// for plain WebSocket / reverse proxy)"
                .to_owned(),
        ),
    }
}

/// Resolves the effective listen endpoint from an optional `/remote` override,
/// `tui.json.remote.listen`, or [`DEFAULT_LISTEN`].
pub fn resolve_remote_endpoint(
    config: &Remote,
    listen_override: Option<&str>,
) -> Result<(RemoteEndpoint, bool), String> {
    let override_trimmed = listen_override.map(str::trim).filter(|s| !s.is_empty());
    let has_override = override_trimmed.is_some();
    let listen_raw = match override_trimmed {
        Some(raw) => raw,
        None => match config.listen.as_deref() {
            Some(raw) => raw.trim(),
            None => DEFAULT_LISTEN,
        },
    };
    Ok((parse_remote_endpoint(listen_raw)?, has_override))
}

type ServeFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>;
type ServeFn = Box<dyn FnOnce(Arc<Host>, TcpListener) -> ServeFuture + Send>;

/// Remote server configuration prepared asynchronously (including TLS cert/key
/// loading once off the reducer thread) before stopping any active listener.
pub struct PreparedRemote {
    generation: u64,
    host: Arc<Host>,
    addr: SocketAddr,
    scheme: &'static str,
    public_url: Option<String>,
    tls: bool,
    access_key: String,
    fixed_key: bool,
    tx: Tx,
    workspace_roots_empty: bool,
    serve: ServeFn,
}

impl PreparedRemote {
    pub async fn start(self) -> Result<RemoteServer, String> {
        let listener = TcpListener::bind(self.addr)
            .await
            .map_err(|error| format!("cannot bind remote listener on {}: {error}", self.addr))?;
        let listen_addr = listener
            .local_addr()
            .map_err(|error| format!("cannot inspect bound remote address: {error}"))?;
        self.host
            .set_network_access_override(Some(self.access_key.clone()))
            .map_err(|fault| format!("remote.access_key: {}", crate::fault::summary(&fault)))?;

        let used_public_url = self.public_url.is_some();
        let display_url = self
            .public_url
            .unwrap_or_else(|| format!("{}://{listen_addr}/", self.scheme));

        let mut status_rx = self.host.subscribe_network_status();
        let status = *status_rx.borrow_and_update();
        let (installed, mut listener_ready) = watch::channel(false);
        let mut watcher_ready = listener_ready.clone();

        let generation = self.generation;
        let serve = self.serve;
        let server_host = Arc::clone(&self.host);
        let server_tx = self.tx.clone();
        let server_task = tokio::spawn(async move {
            if listener_ready.wait_for(|&ready| ready).await.is_err() {
                return;
            }
            if let Err(error) = serve(server_host, listener).await {
                let _ = server_tx.send(Msg::RemoteFailed(generation, error)).await;
            }
        });

        let watch_tx = self.tx;
        let watch_task = tokio::spawn(async move {
            if watcher_ready.wait_for(|&ready| ready).await.is_err() {
                return;
            }
            while status_rx.changed().await.is_ok() {
                let next = *status_rx.borrow();
                if watch_tx
                    .send(Msg::RemoteStatus(generation, next))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        Ok(RemoteServer {
            generation,
            installed,
            host: self.host,
            listen_addr,
            display_url,
            used_public_url,
            tls: self.tls,
            access_key: self.access_key,
            fixed_key: self.fixed_key,
            status,
            workspace_roots_empty: self.workspace_roots_empty,
            server_task,
            watch_task,
        })
    }
}

/// Live remote listener started by `/remote`. Dropping stops the
/// listener and clears the runtime access key override on the embedded Host.
pub struct RemoteServer {
    pub generation: u64,
    installed: watch::Sender<bool>,
    host: Arc<Host>,
    pub listen_addr: SocketAddr,
    pub display_url: String,
    pub used_public_url: bool,
    pub tls: bool,
    pub access_key: String,
    pub fixed_key: bool,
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

    pub(crate) fn activate(&self) {
        self.installed.send_replace(true);
    }

    pub async fn prepare(
        generation: u64,
        host: Arc<Host>,
        config: &Remote,
        endpoint: RemoteEndpoint,
        has_override: bool,
        tx: Tx,
        workspace_roots_empty: bool,
    ) -> Result<PreparedRemote, String> {
        let source = config.access_key_source()?;
        let fixed_key = source.is_some();
        let access_key = match source {
            None => generate_access_key()?,
            Some(DollarValue::Literal(value)) => value.into_owned(),
            Some(DollarValue::Env(name)) => std::env::var(name)
                .map_err(|_| format!("remote.access_key: {name} is unavailable"))?,
        };

        let tls_paths = validate_tls_config(endpoint.protocol, config)?;
        let (tls, serve): (bool, ServeFn) = if let Some((cert, key)) = tls_paths {
            let tls_config =
                tokio::task::spawn_blocking(move || load_tls_server_config(&cert, &key))
                    .await
                    .map_err(|_| "TLS preparation worker failed".to_owned())?
                    .map_err(str::to_owned)?;
            (
                true,
                Box::new(move |host, listener| {
                    Box::pin(async move {
                        serve_wss(host, listener, tls_config)
                            .await
                            .map_err(|error| error.to_string())
                    })
                }),
            )
        } else {
            (
                false,
                Box::new(move |host, listener| {
                    Box::pin(async move {
                        serve_ws(host, listener)
                            .await
                            .map_err(|error| error.to_string())
                    })
                }),
            )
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
        Ok(PreparedRemote {
            generation,
            host,
            addr: endpoint.addr,
            scheme: endpoint.protocol.scheme(),
            public_url,
            tls,
            access_key,
            fixed_key,
            tx,
            workspace_roots_empty,
            serve,
        })
    }

    pub fn rotate_key(&mut self) -> Result<(), String> {
        if self.fixed_key {
            return Err("Fixed key: change remote.access_key and restart the TUI".into());
        }
        let next = generate_access_key()?;
        self.host
            .set_network_access_override(Some(next.clone()))
            .map_err(|fault| crate::fault::summary(&fault))?;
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
    fn parses_explicit_ws_and_wss_ipv4_and_ipv6_endpoints() {
        let v4_all = parse_remote_endpoint("ws://0.0.0.0:8443").unwrap();
        assert_eq!(v4_all.protocol, RemoteProtocol::Ws);
        assert_eq!(v4_all.addr, "0.0.0.0:8443".parse::<SocketAddr>().unwrap());

        let v4_slash = parse_remote_endpoint("ws://0.0.0.0:8443/").unwrap();
        assert_eq!(v4_slash, v4_all);

        let v6_all = parse_remote_endpoint("WSS://[::]:9443/").unwrap();
        assert_eq!(v6_all.protocol, RemoteProtocol::Wss);
        assert_eq!(v6_all.addr, "[::]:9443".parse::<SocketAddr>().unwrap());

        let v6_loop = parse_remote_endpoint("ws://[::1]:8443").unwrap();
        assert_eq!(v6_loop.protocol, RemoteProtocol::Ws);
        assert_eq!(v6_loop.addr, "[::1]:8443".parse::<SocketAddr>().unwrap());
    }

    #[test]
    fn rejects_bare_addresses_unsupported_protocols_paths_credentials_and_malformed_addresses() {
        assert!(
            parse_remote_endpoint("[::]:8443")
                .unwrap_err()
                .contains("ws:// or wss://")
        );
        assert!(
            parse_remote_endpoint("127.0.0.1:8443")
                .unwrap_err()
                .contains("ws:// or wss://")
        );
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
