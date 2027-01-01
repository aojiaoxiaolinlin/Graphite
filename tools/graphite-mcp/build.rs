// The desktop event loop and the headless MCP engine both run editor operations on
// the main thread. Unoptimized Windows builds can exceed the default PE stack reserve.
fn main() {
	println!("cargo::rerun-if-changed=Cargo.toml");
	if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
		let reserve = 8 * 1024 * 1024;
		if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
			println!("cargo::rustc-link-arg-bins=/STACK:{reserve}");
		} else {
			println!("cargo::rustc-link-arg-bins=-Wl,--stack,{reserve}");
		}
	}
}
