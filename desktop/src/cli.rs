#[derive(clap::Parser)]
#[clap(name = "graphite", version)]
pub struct Cli {
	#[arg(help = "Files to open on startup", value_parser = |path: &str| std::path::absolute(path))]
	pub files: Vec<std::path::PathBuf>,

	/// Enable local MCP IPC server for real-time co-editing.
	/// Optionally pass an explicit Unix socket path; when omitted, binds `$XDG_RUNTIME_DIR/graphite-desktop-<pid>.sock`.
	#[arg(long = "mcp-ipc", num_args = 0..=1, default_missing_value = "auto", value_name = "SOCKET_PATH")]
	pub mcp_ipc: Option<String>,

	/// Optional discovery JSON output path (defaults to `$XDG_RUNTIME_DIR/graphite-desktop.json` when `--mcp-ipc` is active).
	#[arg(long = "mcp-ipc-discovery", value_name = "JSON_PATH")]
	pub mcp_ipc_discovery: Option<std::path::PathBuf>,

	/// Optional explicit bearer token for MCP IPC authentication.
	/// When `--mcp-ipc` is enabled and this is omitted, a random per-session token is generated (pass empty string to disable token auth).
	#[arg(long = "mcp-ipc-token", value_name = "TOKEN")]
	pub mcp_ipc_token: Option<String>,

	/// Disable single-instance lock & forwarding (useful for isolated desktop instances and automated IPC tests).
	#[arg(long = "no-single-instance")]
	pub no_single_instance: bool,
}
