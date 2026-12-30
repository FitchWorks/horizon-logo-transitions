# Reload Transitions (`reload_transitions`)

A standalone **WebAssembly client mod** for Horizon (`Hooks::reload_overlay_v2`) that brings custom, data-driven reload-screen transitions to resource-pack reloads, shader compiles/toggles, and overlay previews.

- **Live interactive preview:** https://fitchworks.github.io/horizon-logo-transitions/
- **Pack format spec & AI authoring prompt:** https://github.com/FitchWorks/horizon-logo-transitions/blob/main/docs/reload-transitions.md

## Included transitions

All five play in a **Shuffle Bag** by default (every transition plays once before repeating):

- `portal_passthrough` — horizon line opens directly onto the world while curtains and pillars zoom past
- `horizon_rise` — curtains close and the mark rises along the horizon line
- `weighted_settle` — mark drops into place with impact dust particles
- `charging_up` — integrates the loading bar into the transition
- `piston_door` — split curtain/pillar wipe

Optional preset (selectable in **Options → Mods → Reload Transitions → Config** or via a custom pool):

- `bar_only` — transparent passthrough with only the progress bar (`opaque: false`, `block_input: false`)

## Settings (**Options → Mods → Reload Transitions → Config**)

- **Enable Transitions** — switch custom transitions on/off.
- **Include Built-in Transitions** — include or exclude the 5 bundled transitions below resource packs.
- **Animate Shader Compiles** — apply custom transitions to shader-pack compiles/toggles.
- **Transition Preset** — play from the active pool or force a specific preset (including **Bar Only**).
- **Pool Selection** — override selection (`pack_default`, `shuffle`, `random_no_repeat`, `random`, `sequential`, `first`).

## Custom resource packs

Add a resource pack containing `assets/horizon/transitions.json` and `assets/<namespace>/transitions/<name>.json`. Set `"replace": false` to stack with the built-in transitions or `"replace": true` to replace them.

Other `.hmod` mods can also bundle transitions without a separate `.zip`: either expose an optional pack in **Options → Resource Packs...** via Horizon's `Hooks::add_pack_finders`, or place a pool directly at `assets/<mod_id>/reload_transitions/transitions.json`. See the pack format spec above for both layouts.

## License

LGPL-3.0-or-later — see `LICENSE`.
