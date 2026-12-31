//! Reload Transitions — standalone Wasm client mod for Horizon (`Hooks::reload_overlay_v2`).
//!
//! Renders custom data-driven reload-screen transitions from both its built-in
//! `reload_transitions:transitions.json` pool and player/server resource packs using
//! `assets/horizon/transitions.json` (or `assets/reload_transitions/transitions.json`).

mod draw;
mod parser;
mod scene;
mod settings;
mod timeline;

#[cfg(test)]
mod tests;

use draw::FrameSnapshot;
use mod_api::{
    ClientHost, ClientResourcesReloadedEvent, ClientSetupEvent, Hooks, Identifier, PackType,
    Registrar, RegistrationContext, ReloadOverlayCause, ReloadOverlayReplacement,
    ReloadOverlayV2Event, SettingChangedEvent,
};
use parser::{MOD_ID, ResourceReader, load_builtin_preset, load_pool};
use scene::{PoolSelectorState, TransitionPool, TransitionSpec, frame_entropy};
use settings::{KEY_ENABLED, KEY_INCLUDE_BUILTIN, KEY_PRESET, ModSettings};
use std::sync::Mutex;
use timeline::{ActiveSession, cause_to_context};

struct HostResources<'a>(&'a dyn ClientHost);

impl ResourceReader for HostResources<'_> {
    fn read_stack(&self, namespace: &str, path: &str) -> Vec<Vec<u8>> {
        let Ok(id) = Identifier::parse(&format!("{namespace}:{path}")) else {
            return Vec::new();
        };
        self.0.resource_stack(PackType::ClientResources, &id)
    }

    fn read_resource(&self, namespace: &str, path: &str) -> Option<Vec<u8>> {
        let id = Identifier::parse(&format!("{namespace}:{path}")).ok()?;
        self.0.resource(PackType::ClientResources, &id)
    }

    fn list_resources(&self, directory: &str, suffix: &str) -> Vec<(String, String)> {
        self.0
            .list_resources(PackType::ClientResources, directory, suffix)
            .into_iter()
            .map(|id| (id.namespace().to_owned(), id.path().to_owned()))
            .collect()
    }
}

#[derive(Default)]
struct EngineState {
    pool: Option<TransitionPool>,
    pool_version: Option<u64>,
    pool_include_builtin: bool,
    pool_dirty: bool,
    selector: PoolSelectorState,
    session: Option<ActiveSession>,
    entropy_counter: u64,
}

impl EngineState {
    fn ensure_pool(&mut self, host: &dyn ClientHost, include_builtin: bool) {
        let version = host.block_sprites_version();
        let stale = self.pool_dirty
            || self.pool_version != Some(version)
            || self.pool_include_builtin != include_builtin;
        if !stale {
            return;
        }
        let reader = HostResources(host);
        self.pool = load_pool(&reader, include_builtin);
        self.pool_version = Some(version);
        self.pool_include_builtin = include_builtin;
        self.pool_dirty = false;
        self.selector.reset();
    }

    fn pick_spec(
        &mut self,
        host: &dyn ClientHost,
        settings: ModSettings,
        cause: ReloadOverlayCause,
        entropy: u64,
    ) -> Option<TransitionSpec> {
        let mut spec = if let Some(preset_name) = settings.preset_override {
            let reader = HostResources(host);
            load_builtin_preset(&reader, preset_name)
        } else {
            let context = cause_to_context(cause);
            self.pool
                .as_ref()
                .and_then(|pool| {
                    pool.select(context, settings.selection_override, &mut self.selector, entropy)
                })
                .map(|(_, spec)| spec)
        }?;

        if cause == ReloadOverlayCause::ShaderCompile {
            spec = spec.for_shader_compile();
        }
        Some(spec)
    }
}

#[derive(Default)]
pub struct Mod {
    state: Mutex<EngineState>,
}

impl Mod {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, EngineState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, registrar: &mut dyn Registrar, _cx: &RegistrationContext) {
        settings::register_all(registrar);
    }

    fn client_setup(&self, host: &mut dyn ClientHost, _event: &mut ClientSetupEvent) {
        // Setup phase cannot read WorldOnly mod settings; preload with default built-ins and
        // let reload_overlay_v2 reconcile once World phase begins.
        let mut state = self.lock_state();
        state.ensure_pool(host, true);
    }

    fn client_resources_reloaded(
        &self,
        host: &mut dyn ClientHost,
        _event: &mut ClientResourcesReloadedEvent,
    ) {
        let mut state = self.lock_state();
        state.pool_dirty = true;
        state.pool_version = Some(host.block_sprites_version());
    }

    fn setting_changed(&self, _host: &mut dyn ClientHost, event: &mut SettingChangedEvent<'_>) {
        if event.mod_id != MOD_ID {
            return;
        }
        let mut state = self.lock_state();
        match event.key {
            KEY_INCLUDE_BUILTIN => {
                state.pool_dirty = true;
                state.selector.reset();
                state.session = None;
            }
            KEY_ENABLED | KEY_PRESET => {
                state.session = None;
            }
            _ => {}
        }
    }

    fn reload_overlay_v2(
        &self,
        host: &dyn ClientHost,
        event: &mut ReloadOverlayV2Event<'_>,
    ) -> Option<ReloadOverlayReplacement> {
        if !host.on(MOD_ID) {
            return None;
        }
        let settings = ModSettings::read(host);
        if !settings.enabled {
            return None;
        }
        if event.state.cause == ReloadOverlayCause::ShaderCompile && !settings.apply_to_shaders {
            return None;
        }

        let mut state = self.lock_state();
        state.ensure_pool(host, settings.include_builtin);
        state.entropy_counter = state.entropy_counter.wrapping_add(1);
        let entropy = frame_entropy(
            event.state.elapsed_ms,
            event.state.delta_ms,
            event.draw.size(),
            host.block_sprites_version(),
            state.entropy_counter,
        );

        let needs_new = state
            .session
            .as_ref()
            .is_none_or(|s| s.is_new_overlay(&event.state));
        if needs_new {
            let Some(spec) = state.pick_spec(host, settings, event.state.cause, entropy) else {
                state.session = None;
                return None;
            };
            state.session = Some(ActiveSession::new(spec, event.state.cause));
        }

        let session = state.session.as_mut()?;
        let step = session.step(&event.state);
        let snapshot = FrameSnapshot {
            spec: &session.spec,
            phase: step.phase,
            progress: step.progress,
            bar_alpha: step.bar_alpha,
            scene_alpha: step.scene_alpha,
            hold_elapsed_ms: step.hold_elapsed_ms,
            elapsed_total_ms: step.elapsed_total_ms,
            stalled_ms: step.stalled_ms,
            style: &event.state.style,
            line: event.line,
        };
        draw::draw_scene(&snapshot, event.draw);
        Some(step.policy)
    }
}
