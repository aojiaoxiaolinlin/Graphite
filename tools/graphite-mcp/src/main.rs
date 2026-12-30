//! Graphite stdio MCP Server binary.
//!
//! Reads newline-delimited JSON-RPC 2.0 MCP requests from stdin and writes JSON-RPC 2.0 responses to stdout.
//! All diagnostics are emitted to stderr so stdout remains a clean MCP transport stream.

use graphite_mcp::engine::HeadlessEngine;
use graphite_mcp::mcp::McpServer;
use std::io::{self, BufRead, Write};
use std::time::Duration;

fn parse_timeout() -> Result<Duration, String> {
	let mut args = std::env::args().skip(1);
	let mut timeout_secs = 30u64;
	while let Some(arg) = args.next() {
		match arg.as_str() {
			"-h" | "--help" => {
				eprintln!("graphite-mcp {}", env!("CARGO_PKG_VERSION"));
				eprintln!("Standard stdio MCP Server for Graphite headless vector editing.");
				eprintln!();
				eprintln!("Usage: graphite-mcp [--timeout-secs <SECONDS>]");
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
			other => return Err(format!("Unknown argument: {other}")),
		}
	}
	Ok(Duration::from_secs(timeout_secs))
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
	let timeout = match parse_timeout() {
		Ok(t) => t,
		Err(err) => {
			eprintln!("graphite-mcp: {err}");
			std::process::exit(2);
		}
	};

	let engine = match HeadlessEngine::new().await {
		Ok(e) => e,
		Err(err) => {
			eprintln!("graphite-mcp: failed to initialize headless engine: {err}");
			std::process::exit(1);
		}
	};

	let mut server = McpServer::new(engine, timeout);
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
