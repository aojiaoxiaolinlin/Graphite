# Animation-Friendly `.graphite` Layer Naming & Structure Conventions

This specification defines the standard layer hierarchy, naming conventions, coordinate system, and styling rules for AI-generated `.graphite` vector assets produced via `graphite-mcp`. It serves as the contract between **Track A (AI procedural authoring via MCP)** and **Track B4 (`.graphite` → G2DA binary 2D animation asset bridge)**.

## 1. Coordinate System & Layout

- **Units**: Graphite document units (`X` right, `Y` down, positive rotation clockwise in radians in animation runtime / degrees in MCP transforms).
- **Origin & Anchor Alignment**:
  - The primary grip/hand pivot sits near `(0, 120)` so the weapon hilt and character hand align cleanly.
  - The sword extends vertically along `X = 0` from the pommel (`Y ≈ +212`) through the hilt and crossguard (`Y ≈ +46`) to the blade tip (`Y ≈ -252`).
  - The character forearm and sleeve extend from the left (`X ≈ -255..+20`) into the grip.
  - Exaggerated hand-drawn smear frames (`smear`) and VFX (`glow` / `flame`) occupy clearly separated regions or dedicated layers so each part can be inspected independently and mapped to distinct animation slots or exposures.

## 2. Standard Group & Layer Hierarchy

Layer panel order is **front-to-back** (topmost layer renders in front). Track B4 exporters should match semantic targets by **group/layer name** (case-sensitive lowercase snake_case identifiers) rather than ephemeral numeric IDs, while preserving intra-group draw order.

```text
├── glow                    [Group]   Semi-transparent sword aura & flame VFX
│   ├── flame               [Path]    Stylized sword flame (linear gradient, Screen, opacity < 1)
│   └── glow_aura           [Ellipse] Soft radial blade glow (radial gradient, Screen, opacity < 1)
├── sword                   [Group]   Layered short sword prop (maps to `sword` definition)
│   ├── guard               [Boolean] Sculpted golden crossguard (Boolean Subtract + gradient/stroke)
│   ├── blade_fuller        [Path]    Central blade highlight ridge
│   ├── blade               [Path]    Metallic sword blade (linear gradient + path-refined tip)
│   ├── hilt_wrap           [Shape]   Procedurally repeated hilt wrap (`Repeat Array` modifier)
│   ├── hilt_core           [Shape]   Base grip body
│   └── pommel              [Shape]   Ornate sword pommel
└── arm                     [Group]   Character arm & replacement frames (maps to `armArt` slot)
    ├── smear               [Path]    Independent hand-drawn exaggerated slash replacement frame
    └── sleeve              [Group]   Default `armArt` attachment (`sleeve`)
        ├── sleeve_cuff     [Path]    Embroidered cuff trim
        ├── sleeve_cloth    [Path]    Draped tunic sleeve (linear gradient + ink outline)
        └── forearm         [Path]    Wrist / gloved hand gripping the hilt
```

### Mapping to `animation-runtime` (`swing.json` / G2DA v1)

| `.graphite` Group / Layer | Animation Runtime Role | Notes for Track B4 Exporter |
| --- | --- | --- |
| `arm` | Parent group for `armArt` slot attachments | Contains mutually exclusive or layered attachments (`sleeve`, `smear`). |
| `arm/sleeve` | Default attachment (`sleeve`) for slot `armArt` | Composite vector group (`sleeve_cuff`, `sleeve_cloth`, `forearm`). |
| `arm/smear` | Hand-drawn replacement frame (`smear`) for `armArt` | Bound to discrete exposure interval (e.g. `[12000, 14000)` in `swing`). |
| `sword` | Child definition / instance (`sword`) parented to `hand` joint | Contains rigid/metallic prop parts (`guard`, `blade`, `blade_fuller`, `hilt_wrap`, `hilt_core`, `pommel`). |
| `sword/blade` | Primary blade geometry (`steel` attachment in `bladeArt`) | Native vector path with refined tip anchor; tip anchor is a natural surface socket candidate (`tip`). |
| `sword/hilt_wrap` | Procedural hilt wraps (`Repeat Array`) | Retains live `Repeat Array` parameters (`Count`, `Direction`, `Angle`) in `.graphite`; bake evaluated geometry on export to G2DA. |
| `sword/guard` | Crossguard geometry | Native `Boolean Operation` (`Subtract`) node; bake evaluated outline on export to G2DA. |
| `glow` | VFX group (`glow` clip / `flameArt` slot) | Uses `opacity` and `blendMode` (`Screen` / `Add`) with linear/radial gradients. |
| `glow/flame` | Flame attachment (`fire` in `flameArt`) | Driven by `flameTilt` / `wind` scalar parameter in animation clips. |

## 3. Authoring & Procedural Rules

1. **Stable Semantic Names**: Every exportable group and leaf layer MUST have a unique, non-empty lowercase `snake_case` name (`arm`, `sleeve`, `smear`, `sword`, `blade`, `guard`, `hilt_wrap`, `glow`, `flame`, etc.).
2. **Non-Destructive Procedural Modifiers**: Repeating details such as hilt wraps MUST use native procedural modifiers (e.g. `Repeat Array`) instead of manually duplicated static shapes, so artists and AI can adjust `Count` and `Direction` non-destructively after saving and reopening `.graphite`.
3. **Optimistic Concurrency & Idempotency**: Automated MCP scripts MUST pass `documentId` + `revision` on every write and attach deterministic `requestId` values so retries replay safely without duplicating geometry.
4. **Atomic Grouping & Single-Step Undo**: Related creation steps should be bundled in `apply_document_batch` using `clientId` / `$ref` so each logical authoring stage corresponds to one undoable transaction.

## 4. Reproducible Generation & Verification

Build `graphite-mcp` (using the WSL2 build cache settings):

```sh
CARGO_TARGET_DIR=/home/linlin/.cache/graphite-target \
CARGO_PROFILE_DEV_DEBUG=0 \
CARGO_PROFILE_DEV_OPT_LEVEL=0 \
cargo build --locked -j 4 -p graphite-mcp
```

A pre-generated reference fixture produced by this script is checked in at `tools/graphite-mcp/examples/animation_sword_sample.graphite` so Track B4 (`AOJIAO-8`) can consume it directly or regenerate it deterministically.

Run the automated MCP generation & closed-loop verification script:

```sh
CARGO_TARGET_DIR=/home/linlin/.cache/graphite-target \
python3 tools/graphite-mcp/examples/generate_animation_sample.py \
  --output /tmp/graphite-animation-sample
```

The script drives `graphite-mcp` over standard stdio JSON-RPC 2.0, produces `animation_sword_sample.graphite`, exports global and per-part PNG previews, writes `manifest.json`, and verifies:
- Procedural parameter edits (`Repeat Array` `Count` & `Direction`)
- Incremental path anchor/bezier refinement (`blade` tip) and gradient/opacity tuning (`flame`)
- `requestId` idempotency, stale `revision` conflict rejection, and artist selection preservation
- Single-step `undo` / `redo` byte-for-byte PNG consistency
- `.graphite` save & reopen full structure, parameter, gradient, path anchor, and pixel-level consistency
- Automated PNG quality checks (dimensions, non-empty alpha coverage, color diversity)
