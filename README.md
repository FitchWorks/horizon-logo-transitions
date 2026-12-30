# Horizon Reload Transitions

A standalone **WebAssembly client mod** (`reload_transitions`) for [Horizon](https://playhorizon.dev) built on `Hooks::reload_overlay_v2` ([horizon-rust/horizon#31718](https://github.com/horizon-rust/horizon/pull/31718)), plus the interactive browser preview and standalone example resource pack.

- **Live interactive preview:** https://fitchworks.github.io/horizon-logo-transitions/
- **Author guide & format spec (AI-ready):** [`docs/reload-transitions.md`](docs/reload-transitions.md)
- **Wasm mod source:** [`mod/`](mod/)
- **Standalone example resource pack (`v1.0.0`):** [`resource-pack/`](resource-pack/)
- **Mod release download:** <!-- TODO: upload reload_transitions-26.12.30.0.hmod manually to GitHub Release v26.12.30.0 and insert link -->
- **Preview video / screenshots:** `<!-- TODO: upload preview video / screenshots manually and embed here -->`

## Built-in transitions

Five transitions ship ready to use out of the box (using the new `"shuffle"` bag selection mode by default, so every animation plays before any repeats):

- `portal_passthrough` — horizon line opens directly onto the world while curtains and pillars zoom past
- `horizon_rise` — curtains close and the mark rises along the horizon line
- `weighted_settle` — mark drops into place with impact dust particles
- `charging_up` — integrates the loading bar into the transition
- `piston_door` — split curtain/pillar wipe

Plus one optional preset selectable from Mod Settings or custom pools:

- `bar_only` — no full-screen overlay curtain, just the progress bar (`opaque: false`, `block_input: false`)

## Installing the mod

1. Once published, install **Reload Transitions** from the Horizon launcher's mod browser, **or** drop `reload_transitions.hmod` into your instance's `horizon-mods/` folder and enable it.
2. No resource pack is required — all five transitions are built in.
3. Customize behavior under **Options → Mods → Reload Transitions → Config**:
   - **Enable Transitions** — toggle custom transitions on/off (falls back cleanly to Horizon's stock overlay).
   - **Include Built-in Transitions** — keep or hide the 5 bundled transitions when using custom packs.
   - **Animate Shader Compiles** — toggle transitions for shader-pack compiles and toggles.
   - **Transition Preset** — **Automatic (Pool)** or force any built-in preset (including **Bar Only**).
   - **Pool Selection** — **Pack Default**, **Shuffle Bag**, **Random (No Repeat)**, **Random**, **Sequential**, or **First Entry**.

## Authoring custom transition resource packs

Reload Transitions reads both `assets/reload_transitions/transitions.json` and `assets/horizon/transitions.json` across active resource packs, merging layers in priority order (`"replace": true` overrides lower pools, including the mod's built-in transitions).

Other `.hmod` mods can also bundle transitions without a separate `.zip`: either expose an optional pack in **Options → Resource Packs...** via Horizon's `Hooks::add_pack_finders`, or place a pool directly at `assets/<mod_id>/reload_transitions/transitions.json`.

See [`docs/reload-transitions.md`](docs/reload-transitions.md) for the complete file layout, 4 progressive mini-examples, layer/unit/track/easing reference, safety caps, and a ready-to-paste AI assistant prompt.

## Standalone example pack (`resource-pack/`)

The unpacked example pack remains in [`resource-pack/`](resource-pack/) (with `assets/horizon/transitions.json` and all 6 transition files kept byte-identical to `mod/assets/reload_transitions/transitions/`). A unit test in `mod/` asserts the two copies never drift.

## License

Licensed under **LGPL-3.0-or-later** — see [`LICENSE`](LICENSE).
