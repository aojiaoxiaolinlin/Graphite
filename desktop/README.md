# Graphite desktop

The desktop crate and platform launchers use egui by default. Run the commands below from the repository root.

## First build

Use the repository launcher once per checkout to prepare the embedded fonts, icons and third-party license notices. The launcher checks for `cargo-about` and builds the debug desktop app.

```sh
cargo run --locked -- build desktop debug
```

Use `cargo run desktop` to build and open a window. The existing `desktop-egui` launcher name also works.

## Development

After setup, Cargo can build and test the desktop crate directly without CEF or the web frontend toolchain.

```sh
cargo build -p graphite-desktop --locked
cargo run -p graphite-desktop --locked
cargo test -p graphite-desktop --locked
cargo test -p graphite-desktop-ui-egui --lib --locked
```

For [live MCP acceptance tests](../tools/graphite-mcp/README.md#desktop-ipc-acceptance-tests), build both binaries and run the suite in a Linux graphical session. Keep the same `CARGO_TARGET_DIR` for Cargo and Python.

```sh
cargo build --locked -p graphite-desktop -p graphite-mcp
python3 tools/graphite-mcp/tests/e2e_desktop_ipc.py
```

The interaction benchmark needs the `fast-bench` profile and opt-in instrumentation. Use `python3 -B tools/graphite-mcp/tests/egui_interaction_bench.py --help` for the build command and scene argument.

## Compatibility

Both explicit egui commands remain supported.

```sh
cargo check -p graphite-desktop --features ui_egui --locked
cargo check -p graphite-desktop --no-default-features --features ui_egui --locked
```

Use `cargo run desktop-cef` for the legacy Chromium frontend. The launcher prepares the web assets and builds the platform crate with `--no-default-features --features cef`. For direct builds of `graphite-desktop` with those assets, `--no-default-features --features cef_bundle` selects CEF with the former default resource and paint options.
