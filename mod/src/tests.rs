use crate::draw::{FrameSnapshot, draw_scene};
use crate::parser::{
    BUILTIN_POOL_JSON, CANONICAL_NS, MAX_DEPTH, MAX_KEYFRAMES, MAX_LAYERS, MAX_WEIGHT, MOD_ID,
    POOL_FILE, ResourceReader, embedded_preset, load_pool, parse_transition_bytes,
    parse_transition_value,
};
use crate::scene::{
    Anchor, BarMode, BorderSpec, CONTEXT_PREVIEW, CONTEXT_RELOAD, CONTEXT_SHADER, ColorSource,
    DEFAULT_INPUT_UNLOCK_AT, Dim, FlipbookFrames, Layer, LayerKind, OverlayPhase, Pivot, PoolEntry,
    PoolSelectorState, ProgressBind, SelectionMode, SpriteKey, TimingSpec, TrackLoop,
    TransitionContext, TransitionPool, TransitionScene, TransitionSpec,
};
use crate::settings::{PRESET_NAMES, SELECTION_NAMES, build_specs};
use crate::timeline::{ActiveSession, KEEP_ALIVE_BUDGET_MS};
use mod_api::serde_json::{self, Value};
use mod_api::{
    DrawContext, LoadingOverlayLogo, LoadingOverlayStyle, MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS,
    ReloadOverlayCause, ReloadOverlayState,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

struct MemoryResources {
    stacks: BTreeMap<(String, String), Vec<Vec<u8>>>,
    files: BTreeMap<(String, String), Vec<u8>>,
}

impl MemoryResources {
    fn new() -> Self {
        Self {
            stacks: BTreeMap::new(),
            files: BTreeMap::new(),
        }
    }

    fn push_stack(&mut self, ns: &str, path: &str, bytes: &[u8]) {
        self.stacks
            .entry((ns.to_owned(), path.to_owned()))
            .or_default()
            .push(bytes.to_vec());
    }

    fn put_file(&mut self, ns: &str, path: &str, bytes: &[u8]) {
        self.files
            .insert((ns.to_owned(), path.to_owned()), bytes.to_vec());
    }
}

impl ResourceReader for MemoryResources {
    fn read_stack(&self, namespace: &str, path: &str) -> Vec<Vec<u8>> {
        self.stacks
            .get(&(namespace.to_owned(), path.to_owned()))
            .cloned()
            .unwrap_or_default()
    }

    fn read_resource(&self, namespace: &str, path: &str) -> Option<Vec<u8>> {
        self.files
            .get(&(namespace.to_owned(), path.to_owned()))
            .cloned()
    }

    fn list_resources(&self, directory: &str, suffix: &str) -> Vec<(String, String)> {
        let prefix = format!("{directory}/");
        self.stacks
            .keys()
            .chain(self.files.keys())
            .filter(|(_, path)| path.starts_with(&prefix) && path.ends_with(suffix))
            .cloned()
            .collect()
    }
}

type SpriteCall = (String, [[f32; 2]; 4], [[f32; 2]; 4], Option<u32>);

#[derive(Default)]
struct RecordingDraw {
    size: [f32; 2],
    fills: Vec<([f32; 4], u32)>,
    sprites: Vec<SpriteCall>,
    texts: Vec<(String, [f32; 2], u32, bool)>,
    known_sprites: BTreeSet<String>,
}

impl RecordingDraw {
    fn new(w: f32, h: f32) -> Self {
        Self {
            size: [w, h],
            ..Default::default()
        }
    }
}

impl DrawContext for RecordingDraw {
    fn size(&self) -> [f32; 2] {
        self.size
    }

    fn fill(&mut self, rect: [f32; 4], argb: u32) {
        self.fills.push((rect, argb));
    }

    fn sprite_quad(
        &mut self,
        name: &str,
        corners: [[f32; 2]; 4],
        uv: [[f32; 2]; 4],
        tint: Option<u32>,
    ) -> bool {
        if !self.known_sprites.contains(name) {
            return false;
        }
        self.sprites.push((name.to_owned(), corners, uv, tint));
        true
    }

    fn text(&mut self, text: &str, at: [f32; 2], argb: u32, shadow: bool) {
        self.texts.push((text.to_owned(), at, argb, shadow));
    }

    fn text_width(&self, text: &str) -> f32 {
        (text.len() * 6) as f32
    }
}

#[test]
fn bundled_transitions_match_resource_pack_and_parse_cleanly() {
    let mod_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mod_tr = mod_dir.join("assets/reload_transitions/transitions");
    let pack_tr = mod_dir.join("../resource-pack/assets/horizon/transitions");

    let expected = [
        "portal_passthrough",
        "horizon_rise",
        "weighted_settle",
        "charging_up",
        "piston_door",
        "bar_only",
    ];
    for name in expected {
        let mod_bytes = fs::read(mod_tr.join(format!("{name}.json"))).expect("mod preset");
        let pack_bytes = fs::read(pack_tr.join(format!("{name}.json"))).expect("pack preset");
        assert_eq!(
            mod_bytes, pack_bytes,
            "preset {name}.json drifted from resource-pack/"
        );
        let embedded = embedded_preset(name).expect("embedded preset");
        assert_eq!(embedded, mod_bytes.as_slice());
        parse_transition_bytes(&mod_bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
    }

    let pool = load_pool(&MemoryResources::new(), true).expect("built-in pool loads");
    assert_eq!(pool.selection, SelectionMode::Shuffle);
    assert_eq!(pool.entries.len(), 5);
}

#[test]
fn dual_namespace_stacking_replace_and_include_builtin() {
    let tr_json = br#"{"timing":{"enter_ms":200,"min_dwell_ms":100},"layers":[]}"#;
    let mut res = MemoryResources::new();
    res.push_stack(MOD_ID, POOL_FILE, BUILTIN_POOL_JSON);
    res.push_stack(
        CANONICAL_NS,
        POOL_FILE,
        br#"{"entries":[{"id":"horizon:custom","weight":2,"contexts":["reload"]}]}"#,
    );
    res.put_file(CANONICAL_NS, "transitions/custom.json", tr_json);

    let stacked = load_pool(&res, true).expect("stacked pool");
    assert_eq!(stacked.entries.len(), 6);
    assert_eq!(stacked.entries[5].id, "horizon:custom");

    let custom_only = load_pool(&res, false).expect("custom only");
    assert_eq!(custom_only.entries.len(), 1);
    assert_eq!(custom_only.entries[0].id, "horizon:custom");

    let mut replace_res = MemoryResources::new();
    replace_res.push_stack(MOD_ID, POOL_FILE, BUILTIN_POOL_JSON);
    replace_res.push_stack(
        CANONICAL_NS,
        POOL_FILE,
        br#"{"replace":true,"selection":"first","entries":[{"id":"horizon:portal_passthrough"}]}"#,
    );
    let replaced = load_pool(&replace_res, true).expect("replaced pool");
    assert_eq!(replaced.selection, SelectionMode::First);
    assert_eq!(replaced.entries.len(), 1);
    // Cross-namespace fallback resolves horizon:portal_passthrough to bundled preset.
    assert_eq!(replaced.entries[0].id, "horizon:portal_passthrough");
}

#[test]
fn validates_safety_caps_and_clips() {
    let oversized = br#"{
        "timing":{"enter_ms":99999,"min_total_ms":99999,"full_hold_ms":99999,"bar_clear_ms":99999,"exit_ms":99999},
        "layers":[]
    }"#;
    let spec = parse_transition_bytes(oversized).unwrap();
    assert_eq!(spec.timing.enter_ms, 1500);
    assert_eq!(spec.timing.min_total_ms, 2000);
    assert_eq!(spec.timing.full_hold_ms, 500);
    assert_eq!(spec.timing.bar_clear_ms, 1500);
    assert_eq!(spec.timing.exit_ms, 2000);

    let too_many_layers = serde_json::json!({
        "layers": vec![serde_json::json!({"type":"rect","w":"1u","h":"1u"}); MAX_LAYERS + 1]
    });
    assert!(parse_transition_value(&too_many_layers).is_err());

    let too_deep = (0..=MAX_DEPTH + 1).fold(
        serde_json::json!({"type":"rect","w":"1u","h":"1u"}),
        |child, _| serde_json::json!({"type":"group","children":[child]}),
    );
    assert!(parse_transition_value(&serde_json::json!({"layers":[too_deep]})).is_err());

    let too_many_kfs = (0..=MAX_KEYFRAMES)
        .map(|i| serde_json::json!({"ms": i * 10, "v": 1.0}))
        .collect::<Vec<_>>();
    assert!(
        parse_transition_value(&serde_json::json!({
            "layers":[{"type":"rect","w":"1u","h":"1u","enter":{"alpha":too_many_kfs}}]
        }))
        .is_err()
    );

    let clip_doc = br#"{
        "clips": {"drop": {"alpha": [0, 1, 0, 50, "linear"], "dy": [{"ms":0,"v":"-2u"},{"ms":100,"v":"0","ease":"in_quad"}]}},
        "layers": [{"type":"rect","color":"$stem","w":"2u","h":"2u","enter":{"clip":"drop","delay_ms":110}}]
    }"#;
    let clip_spec = parse_transition_bytes(clip_doc).unwrap();
    let dy = clip_spec.scene.layers[0]
        .enter
        .as_ref()
        .unwrap()
        .dy
        .as_ref()
        .unwrap();
    assert_eq!(dy.0[0].ms, 110.0);
    assert_eq!(dy.0[1].ms, 210.0);

    let mut res = MemoryResources::new();
    res.push_stack(
        CANONICAL_NS,
        POOL_FILE,
        br#"{"entries":[{"id":"horizon:zero","weight":0},{"id":"horizon:big","weight":999999}]}"#,
    );
    res.put_file(CANONICAL_NS, "transitions/zero.json", br#"{"layers":[]}"#);
    res.put_file(
        CANONICAL_NS,
        "transitions/big.json",
        br#"{"opaque_during_hold":false,"block_input":false,"layers":[]}"#,
    );
    let pool = load_pool(&res, false).unwrap();
    assert_eq!(pool.entries.len(), 1);
    assert_eq!(pool.entries[0].weight, MAX_WEIGHT);
    assert!(!pool.entries[0].spec.scene.opaque_during_hold);
    assert!(!pool.entries[0].spec.scene.block_input);
}

#[test]
fn parses_all_doc_json_examples() {
    let doc_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/reload-transitions.md");
    let doc = fs::read_to_string(doc_path)
        .expect("docs/reload-transitions.md exists")
        .replace("\r\n", "\n");
    let mut count = 0usize;
    for chunk in doc.split("```json\n").skip(1) {
        let body = chunk.split("\n```").next().unwrap();
        let val: Value = serde_json::from_str(body).expect("valid JSON in docs");
        if val.get("pack").is_some() {
            assert!(val["pack"]["min_format"].is_array());
        } else if val.get("entries").is_some() {
            assert!(val.get("selection").is_some());
        } else {
            parse_transition_value(&val).expect("doc transition example parses");
        }
        count += 1;
    }
    assert!(
        count >= 5,
        "expected at least 5 JSON examples in docs/reload-transitions.md, got {count}"
    );
}

#[test]
fn shuffle_bag_cycles_all_entries_without_boundary_repeat() {
    let mk = |id: &str, ms: u32, contexts: u8| PoolEntry {
        id: id.into(),
        weight: 1,
        contexts,
        spec: TransitionSpec {
            timing: TimingSpec {
                enter_ms: ms,
                min_total_ms: 0,
                wait_for_full_bar: false,
                full_hold_ms: 0,
                bar_clear_ms: 0,
                exit_ms: 0,
            },
            scene: Arc::new(TransitionScene {
                layers: Vec::new(),
                bar: BarMode::Hidden,
                opaque_during_hold: false,
                block_input: false,
                input_unlock_at: DEFAULT_INPUT_UNLOCK_AT,
                vanilla_alpha_rounding: false,
            }),
        },
    };
    let pool = TransitionPool {
        selection: SelectionMode::Shuffle,
        entries: vec![
            mk("a", 1, CONTEXT_RELOAD | CONTEXT_PREVIEW),
            mk("b", 2, CONTEXT_RELOAD),
            mk("c", 3, CONTEXT_RELOAD | CONTEXT_SHADER),
            mk("d", 4, CONTEXT_RELOAD),
        ],
    };
    let mut sel = PoolSelectorState::default();
    let mut prev: Option<usize> = None;
    for cycle in 0..10u64 {
        let mut seen = BTreeSet::new();
        for step in 0..4u64 {
            let (idx, _) = pool
                .select(TransitionContext::Reload, None, &mut sel, cycle * 31 + step)
                .unwrap();
            if let Some(p) = prev {
                assert_ne!(idx, p, "back-to-back repeat across shuffle refill");
            }
            assert!(seen.insert(idx), "duplicate within a single shuffle bag");
            prev = Some(idx);
        }
        assert_eq!(seen.len(), 4);
    }
    // Preview matches both "preview" and "reload" contexts.
    let mut psel = PoolSelectorState::default();
    let (idx, _) = pool
        .select(TransitionContext::Preview, None, &mut psel, 7)
        .unwrap();
    assert_ne!(
        pool.entries[idx].contexts & (CONTEXT_PREVIEW | CONTEXT_RELOAD),
        0
    );
}

#[test]
fn settings_and_lang_keys_are_valid_and_complete() {
    let lang_bytes = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/reload_transitions/lang/en_us.json"),
    )
    .expect("en_us.json");
    let lang: Value = serde_json::from_slice(&lang_bytes).expect("valid lang JSON");
    let lang = lang.as_object().expect("lang object");

    let specs = build_specs();
    assert_eq!(specs.len(), 5);
    for built in specs {
        built.spec.check().expect("valid SettingSpec");
        assert!(lang.contains_key(&built.spec.label), "missing label {}", built.spec.label);
        if let Some(tip) = &built.spec.tooltip {
            assert!(lang.contains_key(tip), "missing tooltip {tip}");
        }
        if let Some(cat) = &built.category {
            assert!(lang.contains_key(cat), "missing category {cat}");
        }
        if let mod_api::SettingKind::Choice { options, .. } = &built.spec.kind {
            for opt in options {
                assert!(lang.contains_key(opt), "missing choice option {opt}");
            }
        }
    }
    assert_eq!(PRESET_NAMES.len(), 7);
    assert_eq!(SELECTION_NAMES.len(), 6);
}

#[test]
fn icon_is_valid_512_png_under_size_limit() {
    let bytes =
        fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("icon.png")).expect("icon.png");
    assert!(bytes.len() <= 256 * 1024);
    assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n");
    let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    assert_eq!((w, h), (512, 512));
}

#[test]
fn timeline_clamps_fast_reload_inside_keep_alive_budget() {
    let rise = parse_transition_bytes(embedded_preset("horizon_rise").unwrap()).unwrap();
    let mut session = ActiveSession::new(rise, ReloadOverlayCause::ResourceReload);

    let style = LoadingOverlayStyle::new(0xFF16_181F);
    // Fast reload completes at elapsed_ms = 120 ms (finishing_ms = 0).
    let s0 = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, 120.0, 16.0, Some(0.0));
    let out0 = session.step(&s0);
    assert!(!out0.done);
    assert!(out0.policy.keep_alive);

    // At KEEP_ALIVE_BUDGET_MS (2450 ms) after finishing_ms started, the session completes cleanly.
    let s_end = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, 120.0 + KEEP_ALIVE_BUDGET_MS, 16.0, Some(KEEP_ALIVE_BUDGET_MS));
    let out_end = session.step(&s_end);
    assert!(out_end.done);
    assert!(!out_end.policy.keep_alive);
    assert!(KEEP_ALIVE_BUDGET_MS < MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS as f32);
}

#[test]
fn timeline_handles_bar_only_passthrough_and_new_session_detection() {
    let bar_only = parse_transition_bytes(embedded_preset("bar_only").unwrap()).unwrap();
    let mut session = ActiveSession::new(bar_only, ReloadOverlayCause::ResourceReload);
    let style = LoadingOverlayStyle::new(0xFF16_181F);

    let s = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 0.5, style)
        .with_timing(0.5, 200.0, 16.0, None);
    let out = session.step(&s);
    assert!(!out.policy.opaque);
    assert!(!out.policy.block_input);
    assert!(out.policy.keep_alive);

    // Monotonic handoff stays in the same session.
    let s_next = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 0.7, style)
        .with_timing(0.7, 216.0, 16.0, None);
    assert!(!session.is_new_overlay(&s_next));

    // Elapsed resetting back to 0 starts a new session.
    let s_reset = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 0.0, style)
        .with_timing(0.0, 0.0, 16.0, None);
    assert!(session.is_new_overlay(&s_reset));
}

#[test]
fn draw_preserves_argb_and_emits_sprites_and_bar() {
    let mut style = LoadingOverlayStyle::new(0xFF16_181F);
    style.bar_fill = 0xFF11_2233;
    style.bar_border = 0xFF44_5566;
    style.logo = LoadingOverlayLogo::Tint(0xFFFF_8000);

    let scene = Arc::new(TransitionScene {
        layers: vec![
            Layer {
                kind: LayerKind::Rect {
                    color: Some(ColorSource::Literal(0xFFAA_BBCC)),
                    border: Some(BorderSpec {
                        width: Dim::px(1.0),
                        color: ColorSource::BarBorder,
                    }),
                },
                anchor: Anchor::TopLeft,
                pivot: Pivot::TopLeft,
                w: Dim::px(20.0),
                h: Dim::px(10.0),
                ..Default::default()
            },
            Layer {
                kind: LayerKind::Sprite {
                    sprite: SpriteKey::new("test:gui/bar"),
                    tint: ColorSource::Literal(u32::MAX),
                    uv: [0.0, 0.0, 1.0, 1.0],
                    frames: Some(FlipbookFrames {
                        count: 4,
                        frametime_ms: None,
                        bind_progress: true,
                        loop_frames: false,
                    }),
                },
                anchor: Anchor::Center,
                pivot: Pivot::Left,
                w: Dim::px(100.0),
                h: Dim::px(10.0),
                bind: ProgressBind {
                    clip_x: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        ],
        bar: BarMode::Default(crate::scene::BarSpec {
            enter_start_ms: 0.0,
            enter_end_ms: 0.0,
            enter_ease: crate::scene::Easing::Linear,
            clear_ease: crate::scene::Easing::Linear,
        }),
        opaque_during_hold: true,
        block_input: true,
        input_unlock_at: DEFAULT_INPUT_UNLOCK_AT,
        vanilla_alpha_rounding: false,
    });
    let spec = TransitionSpec {
        timing: TimingSpec {
            enter_ms: 0,
            min_total_ms: 0,
            wait_for_full_bar: false,
            full_hold_ms: 0,
            bar_clear_ms: 0,
            exit_ms: 0,
        },
        scene,
    };
    let mut rec = RecordingDraw::new(320.0, 240.0);
    rec.known_sprites.insert("test:gui/bar".into());

    let snap = FrameSnapshot {
        spec: &spec,
        phase: OverlayPhase::Hold,
        progress: 0.5,
        bar_alpha: Some(255),
        scene_alpha: 1.0,
        hold_elapsed_ms: 0.0,
        elapsed_total_ms: 0.0,
        stalled_ms: 0.0,
        style: &style,
        line: "Loading assets",
    };
    draw_scene(&snap, &mut rec);

    // First fill must preserve exact ARGB (no red/blue swap).
    assert_eq!(rec.fills[0].1, 0xFFAA_BBCC);
    // Sprite clipped to 50 px width, frame 2 (v: 0.5..0.75), u: 0..0.5.
    assert_eq!(rec.sprites.len(), 1);
    let (_, corners, uvs, tint) = &rec.sprites[0];
    assert_eq!(*tint, Some(0xFFFF_FFFF));
    assert!(((corners[2][0] - corners[0][0]) - 50.0).abs() < 0.01);
    assert!((uvs[0][0] - 0.0).abs() < 1e-4 && (uvs[2][0] - 0.5).abs() < 1e-4);
    assert!((uvs[0][1] - 0.5).abs() < 1e-4 && (uvs[1][1] - 0.75).abs() < 1e-4);
    // Status line emitted with built-in progress bar.
    assert_eq!(rec.texts.len(), 1);
    assert_eq!(rec.texts[0].0, "Loading assets");
}

#[test]
fn resolve_brand_color_honors_all_logo_modes() {
    use crate::draw::resolve_brand_color;

    let mut style = LoadingOverlayStyle::new(0xFF20_3040);
    style.logo = LoadingOverlayLogo::Original;
    assert_eq!(resolve_brand_color(&style, 0xFFEC_EDF3), Some(0xFFEC_EDF3));

    style.logo = LoadingOverlayLogo::Hidden;
    assert_eq!(resolve_brand_color(&style, 0xFFEC_EDF3), None);

    style.logo = LoadingOverlayLogo::Tint(0xFFFF_8000);
    assert_eq!(resolve_brand_color(&style, 0xFFFF_FFFF), Some(0xFFFF_8000));

    style.logo = LoadingOverlayLogo::ChannelDeltas {
        darken: 0xFF10_2030,
        lighten: 0xFF00_0000,
    };
    assert_eq!(resolve_brand_color(&style, 0xFFFF_FFFF), Some(0xFF10_1010));
    assert_eq!(resolve_brand_color(&style, 0x00FF_FFFF), None);
}

#[test]
fn empty_pool_and_smooth_progress_glide() {
    use crate::EngineState;
    use crate::settings::ModSettings;
    use mod_api::testing::FakeHost;

    // Empty resource stack with include_builtin = false must return None (no fallback hijack).
    let host = FakeHost::new();
    let mut engine = EngineState::default();
    let settings = ModSettings {
        include_builtin: false,
        ..ModSettings::default()
    };
    assert!(
        engine
            .pick_spec(&host, settings, ReloadOverlayCause::ResourceReload, 1)
            .is_none()
    );

    // Fast reload glides progress smoothly toward 1.0 instead of snapping on frame 1.
    let rise = parse_transition_bytes(embedded_preset("horizon_rise").unwrap()).unwrap();
    let mut session = ActiveSession::new(rise, ReloadOverlayCause::ResourceReload);
    let style = LoadingOverlayStyle::new(0xFF16_181F);
    let s0 = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 0.2, style)
        .with_timing(0.2, 0.0, 16.0, None);
    let out0 = session.step(&s0);
    assert!((out0.progress - 0.2).abs() < 1e-4);

    let s1 = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(0.2, 50.0, 50.0, Some(0.0));
    let out1 = session.step(&s1);
    assert!(out1.progress > 0.2 && out1.progress < 1.0);
}

#[test]
fn input_unlock_at_releases_block_input_during_exit() {
    let style = LoadingOverlayStyle::new(0xFF16_181F);

    // horizon_rise uses the default input_unlock_at (0.35).
    let rise = parse_transition_bytes(embedded_preset("horizon_rise").unwrap()).unwrap();
    assert!((rise.scene.input_unlock_at - DEFAULT_INPUT_UNLOCK_AT).abs() < 1e-6);
    let clear_ms = rise.timing.bar_clear_ms as f32;
    let exit_ms = rise.timing.exit_ms as f32;
    let rise_min = rise.timing.min_total_ms.max(rise.timing.enter_ms) as f32;
    let rise_ready = rise_min + rise.timing.full_hold_ms as f32;
    let mut s = ActiveSession::new(rise, ReloadOverlayCause::ResourceReload);
    let hold = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, rise_min, 16.0, None);
    assert!(s.step(&hold).policy.block_input);
    let clear_start = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, rise_ready, 16.0, Some(0.0));
    assert!(s.step(&clear_start).policy.block_input);
    let early_exit = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, rise_ready + clear_ms + exit_ms * 0.20, 16.0, Some(clear_ms + exit_ms * 0.20));
    assert!(s.step(&early_exit).policy.block_input);
    let unlocked = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, rise_ready + clear_ms + exit_ms * 0.35, 16.0, Some(clear_ms + exit_ms * 0.35));
    assert!(!s.step(&unlocked).policy.block_input);

    // piston_door delays unlock until 0.55 of exit.
    let door = parse_transition_bytes(embedded_preset("piston_door").unwrap()).unwrap();
    assert!((door.scene.input_unlock_at - 0.55).abs() < 1e-6);
    let d_clear = door.timing.bar_clear_ms as f32;
    let d_exit = door.timing.exit_ms as f32;
    let d_min = door.timing.min_total_ms.max(door.timing.enter_ms) as f32;
    let d_ready = d_min + door.timing.full_hold_ms as f32;
    let mut sd = ActiveSession::new(door, ReloadOverlayCause::ResourceReload);
    let d_hold = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, d_min, 16.0, None);
    assert!(sd.step(&d_hold).policy.block_input);
    let d0 = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, d_ready, 16.0, Some(0.0));
    assert!(sd.step(&d0).policy.block_input);
    let d_mid = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, d_ready + d_clear + d_exit * 0.40, 16.0, Some(d_clear + d_exit * 0.40));
    assert!(sd.step(&d_mid).policy.block_input);
    let d_open = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, d_ready + d_clear + d_exit * 0.60, 16.0, Some(d_clear + d_exit * 0.60));
    assert!(!sd.step(&d_open).policy.block_input);

    // Explicit input_unlock_at: 1.0 keeps input blocked until exit finishes.
    let locked = parse_transition_bytes(
        br#"{"input_unlock_at":1.0,"timing":{"enter_ms":100,"bar_clear_ms":100,"exit_ms":500,"wait_for_full_bar":false},"layers":[]}"#,
    )
    .unwrap();
    let mut sl = ActiveSession::new(locked, ReloadOverlayCause::ResourceReload);
    let l0 = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, 600.0, 16.0, Some(0.0));
    assert!(sl.step(&l0).policy.block_input);
    let l_late = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, 1150.0, 16.0, Some(550.0));
    assert!(sl.step(&l_late).policy.block_input);
    let l_done = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 1.0, style)
        .with_timing(1.0, 1200.0, 16.0, Some(600.0));
    assert!(!sl.step(&l_done).policy.block_input);
}

#[test]
fn shader_compile_never_blocks_input_and_auto_reveals_after_hold_timeout() {
    use crate::timeline::{SHADER_HOLD_REVEAL_MS, SHADER_REVEAL_FADE_MS};

    let rise = parse_transition_bytes(embedded_preset("horizon_rise").unwrap())
        .unwrap()
        .for_shader_compile();
    let enter_ms = rise.timing.enter_ms as f32;
    let clear_ms = rise.timing.bar_clear_ms as f32;
    let mut s = ActiveSession::new(rise, ReloadOverlayCause::ShaderCompile);
    let style = LoadingOverlayStyle::new(0xFF16_181F);

    // Enter phase: non-blocking input, curtain full alpha.
    let enter = ReloadOverlayState::new(ReloadOverlayCause::ShaderCompile, 0.75, style)
        .with_timing(0.75, 200.0, 16.0, None);
    let out_enter = s.step(&enter);
    assert!(!out_enter.policy.block_input);
    assert!((out_enter.scene_alpha - 1.0).abs() < 1e-6);

    // Start of Hold: opaque curtain, non-blocking input.
    let hold_start = ReloadOverlayState::new(ReloadOverlayCause::ShaderCompile, 0.75, style)
        .with_timing(0.75, enter_ms, 16.0, None);
    let out_hold0 = s.step(&hold_start);
    assert!(!out_hold0.policy.block_input);
    assert!(out_hold0.policy.opaque);
    assert!((out_hold0.scene_alpha - 1.0).abs() < 1e-6);

    // Just before reveal timeout: still opaque.
    let hold_before = ReloadOverlayState::new(ReloadOverlayCause::ShaderCompile, 0.75, style)
        .with_timing(0.75, enter_ms + SHADER_HOLD_REVEAL_MS - 10.0, 16.0, None);
    let out_before = s.step(&hold_before);
    assert!(!out_before.policy.block_input);
    assert!(out_before.policy.opaque);
    assert!((out_before.scene_alpha - 1.0).abs() < 1e-6);

    // Mid fade-out (4,250 ms hold): non-opaque live world, scene fading, bar still full.
    let hold_mid = ReloadOverlayState::new(ReloadOverlayCause::ShaderCompile, 0.75, style)
        .with_timing(0.75, enter_ms + SHADER_HOLD_REVEAL_MS + SHADER_REVEAL_FADE_MS * 0.5, 16.0, None);
    let out_mid = s.step(&hold_mid);
    assert!(!out_mid.policy.block_input);
    assert!(!out_mid.policy.opaque);
    assert!(out_mid.scene_alpha > 0.0 && out_mid.scene_alpha < 1.0);
    assert_eq!(out_mid.bar_alpha, Some(255));

    // After fade-out (4,600 ms hold): curtain completely gone, bar still visible.
    let hold_open = ReloadOverlayState::new(ReloadOverlayCause::ShaderCompile, 0.75, style)
        .with_timing(0.75, enter_ms + SHADER_HOLD_REVEAL_MS + SHADER_REVEAL_FADE_MS + 100.0, 16.0, None);
    let out_open = s.step(&hold_open);
    assert!(!out_open.policy.block_input);
    assert!(!out_open.policy.opaque);
    assert_eq!(out_open.scene_alpha, 0.0);
    assert_eq!(out_open.bar_alpha, Some(255));

    // Once finishing begins after auto-reveal, curtain stays at 0 and finishes right at bar_clear_ms.
    let fin_base = enter_ms + SHADER_HOLD_REVEAL_MS + SHADER_REVEAL_FADE_MS + 200.0;
    let fin_start = ReloadOverlayState::new(ReloadOverlayCause::ShaderCompile, 1.0, style)
        .with_timing(1.0, fin_base, 16.0, Some(0.0));
    let out_fin_start = s.step(&fin_start);
    assert!(!out_fin_start.policy.block_input);
    assert!(!out_fin_start.policy.opaque);
    assert_eq!(out_fin_start.scene_alpha, 0.0);
    assert!(!out_fin_start.done);

    let fin_mid = ReloadOverlayState::new(ReloadOverlayCause::ShaderCompile, 1.0, style)
        .with_timing(1.0, fin_base + clear_ms * 0.5, 16.0, Some(clear_ms * 0.5));
    let out_fin_mid = s.step(&fin_mid);
    assert!(!out_fin_mid.policy.block_input);
    assert!(!out_fin_mid.policy.opaque);
    assert_eq!(out_fin_mid.scene_alpha, 0.0);
    assert!(!out_fin_mid.done);

    let fin_end = ReloadOverlayState::new(ReloadOverlayCause::ShaderCompile, 1.0, style)
        .with_timing(1.0, fin_base + clear_ms, 16.0, Some(clear_ms));
    let out_fin_end = s.step(&fin_end);
    assert!(out_fin_end.done);
    assert!(!out_fin_end.policy.keep_alive);
}

#[test]
fn hold_loop_repeat_and_ping_pong_sample_continuously() {
    let repeat_spec = parse_transition_bytes(
        br#"{"layers":[{"type":"rect","color":"$accent","w":"10u","h":"1u","hold":{"loop":"repeat","alpha":[0,1,0,1000,"linear"]}}]}"#,
    )
    .unwrap();
    let repeat_hold = repeat_spec.scene.layers[0].hold.as_ref().unwrap();
    assert_eq!(repeat_hold.loop_mode, TrackLoop::Repeat);
    assert!((repeat_hold.sample_ms(250.0) - 250.0).abs() < 1e-4);
    assert!((repeat_hold.sample_ms(1250.0) - 250.0).abs() < 1e-4);

    let pp_spec = parse_transition_bytes(
        br#"{"layers":[{"type":"rect","color":"$accent","w":"10u","h":"1u","hold":{"loop":"ping_pong","period_ms":500,"alpha":[1,0.5,0,400,"linear"]}}]}"#,
    )
    .unwrap();
    let pp_hold = pp_spec.scene.layers[0].hold.as_ref().unwrap();
    assert_eq!(pp_hold.loop_mode, TrackLoop::PingPong);
    assert!((pp_hold.sample_ms(250.0) - 250.0).abs() < 1e-4);
    assert!((pp_hold.sample_ms(750.0) - 250.0).abs() < 1e-4);
    assert!((pp_hold.sample_ms(1100.0) - 100.0).abs() < 1e-4);

    // Invalid loop modes and non-positive period_ms are rejected.
    assert!(
        parse_transition_bytes(
            br#"{"layers":[{"type":"rect","w":"1u","h":"1u","hold":{"loop":"bounce"}}]}"#,
        )
        .is_err()
    );
    assert!(
        parse_transition_bytes(
            br#"{"layers":[{"type":"rect","w":"1u","h":"1u","hold":{"loop":"repeat","period_ms":0}}]}"#,
        )
        .is_err()
    );
}

#[test]
fn stalled_hold_emits_bar_sheen_after_threshold() {
    let rise = parse_transition_bytes(embedded_preset("horizon_rise").unwrap()).unwrap();
    let mut session = ActiveSession::new(rise.clone(), ReloadOverlayCause::ResourceReload);
    let style = LoadingOverlayStyle::new(0xFF16_181F);

    // Still in enter phase -> stalled_ms remains 0.
    let enter = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 0.3, style)
        .with_timing(0.3, 400.0, 400.0, None);
    assert_eq!(session.step(&enter).stalled_ms, 0.0);

    // First hold frame registers progress 0.3 -> stalled_ms resets to 0.
    let hold0 = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 0.3, style)
        .with_timing(0.3, 800.0, 400.0, None);
    assert_eq!(session.step(&hold0).stalled_ms, 0.0);

    // Progress stuck at 0.3 accumulates delta_ms.
    let hold1 = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 0.3, style)
        .with_timing(0.3, 1800.0, 1000.0, None);
    assert!((session.step(&hold1).stalled_ms - 1000.0).abs() < 1e-4);

    // Progress advancing resets stalled_ms.
    let hold2 = ReloadOverlayState::new(ReloadOverlayCause::ResourceReload, 0.6, style)
        .with_timing(0.6, 1900.0, 100.0, None);
    assert_eq!(session.step(&hold2).stalled_ms, 0.0);

    // draw_scene emits extra sheen fill rect(s) when stalled_ms > 900.
    let mut normal_draw = RecordingDraw::new(320.0, 240.0);
    draw_scene(
        &FrameSnapshot {
            spec: &rise,
            phase: OverlayPhase::Hold,
            progress: 0.5,
            bar_alpha: Some(255),
            scene_alpha: 1.0,
            hold_elapsed_ms: 1000.0,
            elapsed_total_ms: 1700.0,
            stalled_ms: 0.0,
            style: &style,
            line: "",
        },
        &mut normal_draw,
    );
    let mut stalled_draw = RecordingDraw::new(320.0, 240.0);
    draw_scene(
        &FrameSnapshot {
            spec: &rise,
            phase: OverlayPhase::Hold,
            progress: 0.5,
            bar_alpha: Some(255),
            scene_alpha: 1.0,
            hold_elapsed_ms: 2000.0,
            elapsed_total_ms: 2700.0,
            stalled_ms: 1700.0,
            style: &style,
            line: "",
        },
        &mut stalled_draw,
    );
    assert!(stalled_draw.fills.len() > normal_draw.fills.len());
}

#[test]
fn discovers_third_party_mod_namespace_pools_below_horizon_packs() {
    use crate::parser::MOD_POOL_PATH;

    let tr_json = br#"{"timing":{"enter_ms":200,"min_dwell_ms":100},"layers":[]}"#;
    let mut res = MemoryResources::new();
    res.push_stack(MOD_ID, POOL_FILE, BUILTIN_POOL_JSON);
    res.put_file(
        "other_mod",
        MOD_POOL_PATH,
        br#"{"entries":[{"id":"custom_spin","weight":3,"contexts":["reload"]}]}"#,
    );
    res.put_file("other_mod", "transitions/custom_spin.json", tr_json);
    res.put_file(
        "other_mod",
        "reload_transitions/ignored.json",
        br#"{"entries":[{"id":"should_not_load"}]}"#,
    );
    res.put_file("other_mod", "transitions/should_not_load.json", tr_json);

    let stacked = load_pool(&res, true).expect("stacked pool");
    assert_eq!(stacked.entries.len(), 6);
    assert_eq!(stacked.entries[5].id, "other_mod:custom_spin");
    assert_eq!(stacked.entries[5].weight, 3);

    // Without built-ins, the mod-namespace pool still loads cleanly.
    let mod_only = load_pool(&res, false).expect("mod only");
    assert_eq!(mod_only.entries.len(), 1);
    assert_eq!(mod_only.entries[0].id, "other_mod:custom_spin");

    // A horizon: resource pack (or enabled add_pack_finders optional pack) appends after it.
    res.push_stack(
        CANONICAL_NS,
        POOL_FILE,
        br#"{"entries":[{"id":"horizon:pack_entry"}]}"#,
    );
    res.put_file(CANONICAL_NS, "transitions/pack_entry.json", tr_json);
    let with_pack = load_pool(&res, true).expect("with pack");
    assert_eq!(with_pack.entries.len(), 7);
    assert_eq!(with_pack.entries[5].id, "other_mod:custom_spin");
    assert_eq!(with_pack.entries[6].id, "horizon:pack_entry");

    // And replace: true on a horizon: resource pack overrides both built-ins and mod pools.
    let mut replace_res = res;
    replace_res
        .stacks
        .get_mut(&(CANONICAL_NS.to_owned(), POOL_FILE.to_owned()))
        .unwrap()
        .push(br#"{"replace":true,"entries":[{"id":"horizon:pack_entry"}]}"#.to_vec());
    let replaced = load_pool(&replace_res, true).expect("replaced");
    assert_eq!(replaced.entries.len(), 1);
    assert_eq!(replaced.entries[0].id, "horizon:pack_entry");
}
