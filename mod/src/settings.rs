//! Mod settings registered under **Options → Mods → Reload Transitions → Config**.

use crate::parser::MOD_ID;
use crate::scene::SelectionMode;
use mod_api::{ClientHost, Registrar, SettingSpecBuilder, SettingValue};

pub const KEY_ENABLED: &str = "general.enabled";
pub const KEY_INCLUDE_BUILTIN: &str = "general.include_builtin";
pub const KEY_APPLY_TO_SHADERS: &str = "general.apply_to_shaders";
pub const KEY_PRESET: &str = "general.preset";
pub const KEY_SELECTION: &str = "general.selection";

pub const PRESET_NAMES: &[&str] = &[
    "automatic",
    "portal_passthrough",
    "horizon_rise",
    "weighted_settle",
    "charging_up",
    "piston_door",
    "bar_only",
];

pub const SELECTION_NAMES: &[&str] = &[
    "pack_default",
    "shuffle",
    "random_no_repeat",
    "random",
    "sequential",
    "first",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModSettings {
    pub enabled: bool,
    pub include_builtin: bool,
    pub apply_to_shaders: bool,
    /// `None` for Automatic (Pool), or `Some("portal_passthrough" | ...)`.
    pub preset_override: Option<&'static str>,
    /// `None` for Pack Default, or a forced [`SelectionMode`].
    pub selection_override: Option<SelectionMode>,
}

impl Default for ModSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            include_builtin: true,
            apply_to_shaders: true,
            preset_override: None,
            selection_override: None,
        }
    }
}

pub fn build_specs() -> Vec<mod_api::BuiltSettingSpec> {
    let mut builder = SettingSpecBuilder::new(MOD_ID);
    builder.group("general", |g| {
        g.toggle("enabled", true);
        g.toggle("include_builtin", true);
        g.toggle("apply_to_shaders", true);
        g.choice(
            "preset",
            PRESET_NAMES
                .iter()
                .map(|name| format!("{MOD_ID}.setting.{KEY_PRESET}.{name}")),
            0,
        );
        g.choice(
            "selection",
            SELECTION_NAMES
                .iter()
                .map(|name| format!("{MOD_ID}.setting.{KEY_SELECTION}.{name}")),
            0,
        );
    });
    builder.build()
}

pub fn register_all(registrar: &mut dyn Registrar) {
    for built in build_specs() {
        let key = built.spec.key.clone();
        if registrar.register_setting(built.spec).is_ok()
            && let Some(category) = built.category
        {
            let _ = registrar.categorize_setting(&key, &category);
        }
    }
    let _ = registrar.show_setting_when_choice(KEY_SELECTION, KEY_PRESET, SettingValue::Choice(0));
}

impl ModSettings {
    pub fn read(host: &dyn ClientHost) -> Self {
        let enabled = host.setting_bool(KEY_ENABLED).unwrap_or(true);
        let include_builtin = host.setting_bool(KEY_INCLUDE_BUILTIN).unwrap_or(true);
        let apply_to_shaders = host.setting_bool(KEY_APPLY_TO_SHADERS).unwrap_or(true);
        let preset_override = host
            .setting_choice(KEY_PRESET)
            .and_then(|idx| PRESET_NAMES.get(idx as usize).copied())
            .filter(|&name| name != "automatic");
        let selection_override = match host.setting_choice(KEY_SELECTION).unwrap_or(0) {
            1 => Some(SelectionMode::Shuffle),
            2 => Some(SelectionMode::RandomNoRepeat),
            3 => Some(SelectionMode::Random),
            4 => Some(SelectionMode::Sequential),
            5 => Some(SelectionMode::First),
            _ => None,
        };
        Self {
            enabled,
            include_builtin,
            apply_to_shaders,
            preset_override,
            selection_override,
        }
    }
}
