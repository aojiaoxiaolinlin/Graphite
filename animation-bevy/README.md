# `animation-bevy`

Independent Cargo workspace providing the **Bevy 2D adapter** for Graphite's engine-agnostic 2D animation runtime (`animation-runtime/animation-asset` + `animation-runtime/animation-player`).

## Workspace Isolation Boundary

- `animation-bevy/` owns its own `[workspace]`, `Cargo.toml`, and `Cargo.lock`.
- It references `../animation-runtime/animation-asset` and `../animation-runtime/animation-player` via path dependencies.
- `animation-runtime/` stays 100% engine-agnostic with zero Bevy dependencies.
- The root Graphite editor workspace (`Cargo.toml`) is untouched.

## Architecture

| Module | Responsibility |
| --- | --- |
| `src/asset.rs` | `CompiledAnimation` (`Arc<Player>`) shared Bevy `Asset` + `CompiledAnimationLoader` supporting both `.g2da` (G2DA v1 binary) and `.json`. |
| `src/components.rs` | Per-entity `AnimationPlayer2d` (independent tick/speed/pause/looping/display scale, independent time channels like `flame`/`glow`, independent parameters like `wind`), `AnimationMarkerEvent` (`Message`), `AnimationSocketTracker`, `AnimationPoseState`, `AnimationMeshSlots`, `AnimationSlotSurface`. |
| `src/tessellation.rs` | Converts `SlotPose` into Bevy `Mesh` (`TriangleList` with positions, normals, linear RGBA vertex colors, and u32 indices): reuses deformed cached triangles on `MeshPose::Reuse`, and automatically falls back to `lyon_tessellation` (`FillRule::NonZero` / `FillRule::EvenOdd` + stroke tessellation) on `MeshPose::Retessellate` or `MeshPose::Uncached`. |
| `src/plugin.rs` | `AnimationBevyPlugin` registering `AnimationSystemSet::{Advance, Evaluate, SyncSockets}` in `Update`, updating `Assets<Mesh>` in authored slot draw order and syncing joint/socket/surface-socket transforms to Bevy `Transform`. |

## Verification Commands (WSL2)

Use an independent target directory to avoid Cargo lock contention with the main editor or `animation-runtime/`:

```sh
cd animation-bevy
CARGO_TARGET_DIR=/home/linlin/.cache/graphite-bevy-target \
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0 \
  cargo test --workspace --locked

CARGO_TARGET_DIR=/home/linlin/.cache/graphite-bevy-target \
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0 \
  cargo clippy --workspace --all-targets --locked -- -D warnings

CARGO_TARGET_DIR=/home/linlin/.cache/graphite-bevy-target \
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0 \
  cargo run --example headless_swing --locked
```

Verify core runtime isolation (zero Bevy dependencies):

```sh
cd animation-runtime
CARGO_TARGET_DIR=/home/linlin/.cache/graphite-anim-target \
  cargo test --workspace --locked
CARGO_TARGET_DIR=/home/linlin/.cache/graphite-anim-target \
  cargo tree --workspace | grep -i bevy || echo "OK: zero bevy crates"
```
