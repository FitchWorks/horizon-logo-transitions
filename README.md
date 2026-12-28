# Horizon Logo Transitions

Interactive browser prototypes and a ready-to-drop example resource pack for custom reload-screen transitions in Horizon (introduced in [horizon-rust/horizon#30564](https://github.com/horizon-rust/horizon/pull/30564)).

- **Live interactive preview:** https://fitchworks.github.io/horizon-logo-transitions/
- **Download resource pack:** [horizon-logo-transitions-pack.zip](https://github.com/FitchWorks/horizon-logo-transitions/releases/latest/download/horizon-logo-transitions-pack.zip)

## Install

1. Download `horizon-logo-transitions-pack.zip` from the latest release (or zip the contents of [`resource-pack/`](resource-pack/)).
2. Drop it into your Horizon instance's `resourcepacks/` folder.
3. Enable the pack in-game under **Options → Resource Packs...**. If **Reload animation** is currently off, Horizon will prompt you to turn it on (**Options → Horizon Settings... → Extras... → Reload animation**).

## What's in `resource-pack/`

The unpacked pack lives in [`resource-pack/`](resource-pack/) and configures `assets/horizon/transitions.json` with `"selection": "random_no_repeat"` and equal weight (`1`) across all five transitions:

- `portal_passthrough.json` — horizon line opens directly onto the world while curtains and pillars zoom past
- `horizon_rise.json` — curtains close and the mark rises along the horizon line
- `weighted_settle.json` — mark drops into place with impact dust particles
- `charging_up.json` — integrates the loading bar into the transition
- `piston_door.json` — split curtain/pillar wipe

It also includes an optional preset not enabled in the default pool:

- `bar_only.json` — no full-screen overlay curtain, just the progress bar

### Customizing

Edit [`resource-pack/assets/horizon/transitions.json`](resource-pack/assets/horizon/transitions.json) to:

- adjust each entry's `"weight"` (default `1`),
- switch `"selection"` to `"sequential"` (or `"random"` / `"first"`), or
- add `horizon:bar_only` to `"entries"`.

Note: `"random_no_repeat"` only prevents the same transition from playing twice in a row (it does not cycle through all entries before repeating). Use `"sequential"` if you want to step through every transition in order.
