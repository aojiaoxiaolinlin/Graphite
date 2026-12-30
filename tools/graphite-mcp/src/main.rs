//! Graphite stdio MCP Server binary.
//!
//! Reads newline-delimited JSON-RPC 2.0 MCP requests from stdin and writes JSON-RPC 2.0 responses to stdout.
//! All diagnostics are emitted to stderr so stdout remains a clean MCP transport stream.

use graphite_mcp::backend::{DesktopIpcBackend, DesktopIpcTarget, EngineBackend, HeadlessBackend};
use graphite_mcp::mcp::McpServer;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;

struct CliConfig {
	timeout: Duration,
	connect: Option<PathBuf>,
	token: Option<String>,
}

fn parse_cli() -> Result<CliConfig, String> {
	let mut args = std::env::args().skip(1);
	let mut timeout_secs = 30u64;
	let mut connect = None;
	let mut token = None;
	while let Some(arg) = args.next() {
		match arg.as_str() {
			"-h" | "--help" => {
				eprintln!("graphite-mcp {}", env!("CARGO_PKG_VERSION"));
				eprintln!("Standard stdio MCP Server for Graphite vector editing (headless or live desktop IPC).");
				eprintln!();
				eprintln!("Usage: graphite-mcp [--timeout-secs <SECONDS>] [--connect <SOCKET_OR_DISCOVERY_JSON>] [--token <BEARER_TOKEN>]");
				std::process::exit(0);
			}
			"-V" | "--version" => {
				eprintln!("graphite-mcp {}", env!("CARGO_PKG_VERSION"));
				std::process::exit(0);
			}
			"--timeout-secs" => {
				let val = args.next().ok_or_else(|| "--timeout-secs requires a positive integer".to_string())?;
				timeout_secs = val.parse::<u64>().map_err(|_| format!("Invalid --timeout-secs value: {val}"))?;
				if timeout_secs == 0 {
					return Err("--timeout-secs must be greater than 0".into());
				}
			}
			"--connect" => {
				let val = args.next().ok_or_else(|| "--connect requires a socket path or discovery JSON file".to_string())?;
				if val.trim().is_empty() {
					return Err("--connect path must be nonempty".into());
				}
				connect = Some(PathBuf::from(val));
			}
			"--token" => {
				let val = args.next().ok_or_else(|| "--token requires a bearer token string".to_string())?;
				if val.trim().is_empty() {
					return Err("--token must be nonempty".into());
				}
				token = Some(val);
			}
			other => return Err(format!("Unknown argument: {other}")),
		}
	}
	Ok(CliConfig {
		timeout: Duration::from_secs(timeout_secs),
		connect,
		token,
	})
}

async fn run_stdio_loop<B: EngineBackend>(mut server: McpServer<B>) {
	let stdin = io::stdin();
	let mut stdout = io::stdout().lock();

	for line in stdin.lock().lines() {
		let line = match line {
			Ok(l) => l,
			Err(err) => {
				eprintln!("graphite-mcp: stdin read error: {err}");
				std::process::exit(1);
			}
		};
		let trimmed = line.trim();
		if trimmed.is_empty() {
			continue;
		}
		if let Some(response) = server.handle_line(trimmed).await {
			if let Err(err) = writeln!(stdout, "{response}").and_then(|()| stdout.flush()) {
				eprintln!("graphite-mcp: stdout write error: {err}");
				std::process::exit(1);
			}
		}
	}
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
	let config = match parse_cli() {
		Ok(cfg) => cfg,
		Err(err) => {
			eprintln!("graphite-mcp: {err}");
			std::process::exit(2);
		}
	};

	if let Some(connect_path) = config.connect {
		#[cfg(unix)]
		{
			let target = match DesktopIpcTarget::resolve(&connect_path, config.token) {
				Ok(t) => t,
				Err(err) => {
					eprintln!("graphite-mcp: {err}");
					std::process::exit(1);
				}
			};
			let backend = match DesktopIpcBackend::connect(target).await {
				Ok(b) => b,
				Err(err) => {
					eprintln!("graphite-mcp: {err}");
					std::process::exit(1);
				}
			};
			run_stdio_loop(McpServer::new(backend, config.timeout)).await;
		}
		#[cfg(not(unix))]
		{
			let _ = (connect_path, config.token);
			eprintln!("graphite-mcp: --connect desktop IPC is currently supported on Unix targets");
			std::process::exit(2);
		}
	} else {
		let engine = match HeadlessBackend::new().await {
			Ok(e) => e,
			Err(err) => {
				eprintln!("graphite-mcp: failed to initialize headless engine: {err}");
				std::process::exit(1);
			}
		};
		run_stdio_loop(McpServer::new(engine, config.timeout)).await;
	}
}
