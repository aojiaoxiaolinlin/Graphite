//! Wire endpoint shared by the desktop listener and the stdio bridge.

use serde::{Deserialize, Serialize};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncRead, AsyncWrite};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryInfo {
	pub pid: u32,
	pub socket_path: PathBuf,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub token: Option<String>,
}

pub(crate) trait IpcStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl IpcStream for tokio::net::TcpStream {}
#[cfg(unix)]
impl IpcStream for tokio::net::UnixStream {}

pub(crate) fn runtime_dir() -> PathBuf {
	std::env::var("XDG_RUNTIME_DIR")
		.ok()
		.filter(|dir| !dir.trim().is_empty())
		.map(PathBuf::from)
		.unwrap_or_else(std::env::temp_dir)
}

/// Only the literal IPv4 loopback address is valid. Never resolve an endpoint through DNS.
pub(crate) fn tcp_address(endpoint: &Path) -> io::Result<Option<SocketAddrV4>> {
	let Some(uri) = endpoint.to_str().filter(|s| s.contains("://")) else {
		return Ok(None);
	};
	let port = uri
		.strip_prefix("tcp://127.0.0.1:")
		.filter(|port| port.bytes().all(|b| b.is_ascii_digit()))
		.and_then(|port| port.parse::<u16>().ok())
		.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Expected tcp://127.0.0.1:<port>"))?;
	Ok(Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)))
}
