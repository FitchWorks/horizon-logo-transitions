//! Declarative 2D transition scenes, units, easing curves, tracks, and pool selection.
//! Ported from Horizon's prototype `reload_transition` module with added `Shuffle` bag mode
//! and Wasm-safe pseudo-random mixing (no `SystemTime::now()`).

use mod_api::LoadingOverlayStyle;
use std::sync::Arc;

pub const CONTEXT_RELOAD: u8 = 1;
pub const CONTEXT_SHADER: u8 = 2;
pub const CONTEXT_STARTUP: u8 = 4;
pub const CONTEXT_PREVIEW: u8 = 8;

/// Default fraction of the `exit` phase after which `block_input` releases so the player
/// regains control as the live world becomes visible.
pub const DEFAULT_INPUT_UNLOCK_AT: f32 = 0.35;

/// Horizon brand mark colors (`crates/horizon-client/src/game/interface/loading_mark.rs`).
pub const STEM_FALLBACK: u32 = 0xFFEC_EDF3;
pub const REFLECTION_FALLBACK: u32 = 0x5CEC_EDF3;
pub const ACCENT_FALLBACK: u32 = 0xFF9A_86FF;

/// Safe, bounded easing curves shared by built-in and resource-pack transitions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Easing {
    #[default]
    Linear,
    InQuad,
    OutQuad,
    InOutQuad,
    OutCubic,
    InOutCubic,
}

impl Easing {
    pub fn apply(self, x: f32) -> f32 {
        let x = finite_or(x, 0.0).clamp(0.0, 1.0);
        match self {
            Self::Linear => x,
            Self::InQuad => x * x,
            Self::OutQuad => 1.0 - (1.0 - x) * (1.0 - x),
            Self::InOutQuad => {
                if x < 0.5 {
                    2.0 * x * x
                } else {
                    1.0 - (-2.0 * x + 2.0).powi(2) / 2.0
                }
            }
            Self::OutCubic => 1.0 - (1.0 - x).powi(3),
            Self::InOutCubic => {
                if x < 0.5 {
                    4.0 * x * x * x
                } else {
                    1.0 - (-2.0 * x + 2.0).powi(3) / 2.0
                }
            }
        }
    }
}

pub fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

pub fn span(t: f32, start: f32, end: f32) -> f32 {
    if !t.is_finite() || !start.is_finite() || !end.is_finite() {
        return 0.0;
    }
    if end <= start {
        return if t >= end { 1.0 } else { 0.0 };
    }
    ((t - start) / (end - start)).clamp(0.0, 1.0)
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Phase timing bounds for a [`TransitionSpec`], in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingSpec {
    pub enter_ms: u32,
    pub min_total_ms: u32,
    pub wait_for_full_bar: bool,
    pub full_hold_ms: u32,
    pub bar_clear_ms: u32,
    pub exit_ms: u32,
}

impl TimingSpec {
    /// Clamp durations so no pack spec can stall the loading overlay indefinitely.
    pub const fn validated(self) -> Self {
        const fn clamp_u32(v: u32, hi: u32) -> u32 {
            if v > hi { hi } else { v }
        }
        Self {
            enter_ms: clamp_u32(self.enter_ms, 1500),
            min_total_ms: clamp_u32(self.min_total_ms, 2000),
            wait_for_full_bar: self.wait_for_full_bar,
            full_hold_ms: clamp_u32(self.full_hold_ms, 500),
            bar_clear_ms: clamp_u32(self.bar_clear_ms, 1500),
            exit_ms: clamp_u32(self.exit_ms, 2000),
        }
    }
}

/// Progress-bar fade timing for [`BarMode::Default`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarSpec {
    pub enter_start_ms: f32,
    pub enter_end_ms: f32,
    pub enter_ease: Easing,
    pub clear_ease: Easing,
}

/// Lifecycle phase evaluated uniformly for every [`TransitionSpec`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OverlayPhase {
    Enter { elapsed_ms: f32 },
    Hold,
    BarClear { t: f32 },
    Exit { t: f32 },
}

/// Resolution-independent length expressed as a linear combination of:
/// `u` (logo grid unit `max(1, floor(logoHeight / 6))`), `lh` (`logoHeight`),
/// `w` / `h` (viewport percentage, e.g. `100w` = full width, `50h` = half height),
/// and `px` (GUI pixels).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Dim {
    pub u: f32,
    pub lh: f32,
    pub w: f32,
    pub h: f32,
    pub px: f32,
}

impl Dim {
    pub const ZERO: Self = Self {
        u: 0.0,
        lh: 0.0,
        w: 0.0,
        h: 0.0,
        px: 0.0,
    };

    pub const fn w(w: f32) -> Self {
        Self { w, ..Self::ZERO }
    }

    pub const fn px(px: f32) -> Self {
        Self { px, ..Self::ZERO }
    }

    pub fn eval(self, vw: f32, vh: f32, unit: f32, lh: f32) -> f32 {
        finite_or(
            self.u * unit + self.lh * lh + self.w * 0.01 * vw + self.h * 0.01 * vh + self.px,
            0.0,
        )
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        Self {
            u: lerp(self.u, other.u, t),
            lh: lerp(self.lh, other.lh, t),
            w: lerp(self.w, other.w, t),
            h: lerp(self.h, other.h, t),
            px: lerp(self.px, other.px, t),
        }
    }

    /// Parse additive linear terms such as `"-4u"`, `"100w"`, `"50h + 0.5u"`,
    /// `"4lh - 4px"`, `"6px"`, or `"0"`.
    pub fn parse(input: &str) -> Option<Self> {
        let mut out = Self::ZERO;
        let mut rest = input.trim();
        if rest.is_empty() {
            return None;
        }
        let mut saw_term = false;
        while !rest.is_empty() {
            let mut sign = 1.0_f32;
            let mut saw_sign = false;
            loop {
                rest = rest.trim_start();
                if let Some(after) = rest.strip_prefix('+') {
                    saw_sign = true;
                    rest = after;
                } else if let Some(after) = rest.strip_prefix('-') {
                    saw_sign = true;
                    sign = -sign;
                    rest = after;
                } else {
                    break;
                }
            }
            if saw_term && !saw_sign {
                return None;
            }
            let num_end = rest
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(rest.len());
            if num_end == 0 {
                return None;
            }
            let num: f32 = rest[..num_end].parse().ok()?;
            if !num.is_finite() {
                return None;
            }
            let val = sign * num;
            rest = &rest[num_end..];
            let unit_end = rest
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(rest.len());
            let unit = &rest[..unit_end];
            rest = &rest[unit_end..];
            match unit {
                "" | "px" => out.px += val,
                "u" => out.u += val,
                "lh" => out.lh += val,
                "w" => out.w += val,
                "h" => out.h += val,
                _ => return None,
            }
            saw_term = true;
            rest = rest.trim_start();
        }
        saw_term.then_some(out)
    }
}

/// Anchor point on the viewport where a layer's `(x, y)` offset originates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    #[default]
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
    HorizonTop,
    HorizonBottom,
    Bar,
}

impl Anchor {
    pub fn resolve(self, vw: f32, vh: f32, line_top: f32, line_bottom: f32) -> (f32, f32) {
        let cx = ((vw as i32) / 2) as f32;
        let cy = ((vh as i32) / 2) as f32;
        let bar_y = (f64::from(vh) * 0.8325) as i32 as f32;
        match self {
            Self::TopLeft => (0.0, 0.0),
            Self::Top => (cx, 0.0),
            Self::TopRight => (vw, 0.0),
            Self::Left => (0.0, cy),
            Self::Center => (cx, cy),
            Self::Right => (vw, cy),
            Self::BottomLeft => (0.0, vh),
            Self::Bottom => (cx, vh),
            Self::BottomRight => (vw, vh),
            Self::HorizonTop => (cx, line_top),
            Self::HorizonBottom => (cx, line_bottom),
            Self::Bar => (cx, bar_y),
        }
    }
}

/// Point within a layer's box aligned to `(anchor + x + dx, anchor + y + dy)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pivot {
    TopLeft,
    Top,
    TopRight,
    Left,
    #[default]
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Pivot {
    pub fn factors(self) -> (f32, f32) {
        match self {
            Self::TopLeft => (0.0, 0.0),
            Self::Top => (0.5, 0.0),
            Self::TopRight => (1.0, 0.0),
            Self::Left => (0.0, 0.5),
            Self::Center => (0.5, 0.5),
            Self::Right => (1.0, 0.5),
            Self::BottomLeft => (0.0, 1.0),
            Self::Bottom => (0.5, 1.0),
            Self::BottomRight => (1.0, 1.0),
        }
    }
}

/// Semantic color token (automatically follows Monochrome Logo and mod style hooks)
/// or a literal ARGB value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSource {
    Background,
    Stem,
    Reflection,
    Accent,
    BarBackground,
    BarFill,
    BarBorder,
    Literal(u32),
}

impl ColorSource {
    pub fn is_brand_mark(self) -> bool {
        matches!(self, Self::Stem | Self::Reflection | Self::Accent)
    }

    pub fn resolve(self, style: &LoadingOverlayStyle) -> Option<u32> {
        match self {
            Self::Background => Some(style.background),
            Self::Stem => Some(STEM_FALLBACK),
            Self::Reflection => Some(REFLECTION_FALLBACK),
            Self::Accent => Some(ACCENT_FALLBACK),
            Self::BarBackground => style.bar_background,
            Self::BarFill => Some(style.bar_fill),
            Self::BarBorder => Some(style.bar_border),
            Self::Literal(c) => Some(c),
        }
    }
}

/// Endpoint of a zoom track (`"clear"` resolves dynamically to clear the viewport).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoomTarget {
    Factor(f32),
    Clear,
}

impl ZoomTarget {
    pub fn resolve(self, z_clear: f32) -> f32 {
        match self {
            Self::Factor(v) => finite_or(v, 1.0).max(0.001),
            Self::Clear => z_clear,
        }
    }
}

/// Whether zoom interpolates linearly or exponentially (constant apparent speed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ZoomCurve {
    #[default]
    Linear,
    Exp,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keyframe<T> {
    pub ms: f32,
    pub value: T,
    pub ease: Easing,
}

impl<T> Keyframe<T> {
    pub const fn new(ms: f32, value: T, ease: Easing) -> Self {
        Self { ms, value, ease }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track<T>(pub Vec<Keyframe<T>>);

impl<T> Default for Track<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T: Copy> Track<T> {
    pub fn two(from: T, to: T, start_ms: f32, end_ms: f32, ease: Easing) -> Self {
        Self(vec![
            Keyframe::new(start_ms, from, Easing::Linear),
            Keyframe::new(end_ms, to, ease),
        ])
    }

    pub fn end_ms(&self) -> f32 {
        self.0.last().map_or(0.0, |k| k.ms)
    }

    pub fn shifted(&self, delay_ms: f32) -> Self {
        Self(
            self.0
                .iter()
                .map(|kf| Keyframe {
                    ms: kf.ms + delay_ms,
                    value: kf.value,
                    ease: kf.ease,
                })
                .collect(),
        )
    }

    pub fn sample_with(&self, ms: f32, interp: impl Fn(T, T, f32) -> T) -> Option<T> {
        let first = self.0.first()?;
        if ms <= first.ms {
            return Some(first.value);
        }
        for pair in self.0.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if ms <= b.ms {
                let u = span(ms, a.ms, b.ms);
                return Some(interp(a.value, b.value, b.ease.apply(u)));
            }
        }
        self.0.last().map(|k| k.value)
    }
}

impl Track<f32> {
    pub fn sample(&self, ms: f32) -> Option<f32> {
        self.sample_with(ms, lerp)
    }
}

impl Track<Dim> {
    pub fn sample(&self, ms: f32, vw: f32, vh: f32, unit: f32, lh: f32) -> Option<f32> {
        self.sample_with(ms, Dim::lerp)
            .map(|d| d.eval(vw, vh, unit, lh))
    }
}

impl Track<ZoomTarget> {
    pub fn sample(&self, ms: f32, z_clear: f32, curve: ZoomCurve) -> Option<f32> {
        self.sample_with(ms, |a, b, t| {
            let (va, vb) = (a.resolve(z_clear), b.resolve(z_clear));
            let v = match curve {
                ZoomCurve::Linear => lerp(va, vb, t),
                ZoomCurve::Exp => {
                    let ratio = (vb / va).max(1e-6);
                    finite_or(va * ratio.powf(t), vb)
                }
            };
            ZoomTarget::Factor(v)
        })
        .map(|z| z.resolve(z_clear))
    }
}

impl Track<ColorSource> {
    pub fn sample(
        &self,
        ms: f32,
        style: &LoadingOverlayStyle,
        mix_argb: impl Fn(u32, u32, f32) -> u32,
    ) -> Option<(u32, bool)> {
        let first = self.0.first()?;
        if ms <= first.ms {
            return first
                .value
                .resolve(style)
                .map(|c| (c, first.value.is_brand_mark()));
        }
        for pair in self.0.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if ms <= b.ms {
                let ca = a.value.resolve(style)?;
                let cb = b.value.resolve(style)?;
                let t = b.ease.apply(span(ms, a.ms, b.ms));
                let mixed = mix_argb(ca, cb, t);
                return Some((mixed, a.value.is_brand_mark() && b.value.is_brand_mark()));
            }
        }
        let last = self.0.last()?;
        last.value
            .resolve(style)
            .map(|c| (c, last.value.is_brand_mark()))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ZoomTrack {
    pub track: Track<ZoomTarget>,
    pub curve: ZoomCurve,
}

impl ZoomTrack {
    pub fn shifted(&self, delay_ms: f32) -> Self {
        Self {
            track: self.track.shifted(delay_ms),
            curve: self.curve,
        }
    }
}

/// Playback wrapping mode for a [`PhaseTracks`] block (useful for unbounded `hold` phases).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrackLoop {
    #[default]
    Clamp,
    Repeat,
    PingPong,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PhaseTracks {
    pub alpha: Option<Track<f32>>,
    pub dx: Option<Track<Dim>>,
    pub dy: Option<Track<Dim>>,
    pub scale_x: Option<Track<f32>>,
    pub scale_y: Option<Track<f32>>,
    pub zoom: Option<ZoomTrack>,
    pub color: Option<Track<ColorSource>>,
    pub loop_mode: TrackLoop,
    pub period_ms: Option<f32>,
}

impl PhaseTracks {
    /// Merge `overlay` onto `self`, keeping any tracks not replaced by `overlay`.
    pub fn merge_shifted(&self, delay_ms: f32, overlay: &Self) -> Self {
        let pick = |base: &Option<Track<f32>>, over: &Option<Track<f32>>| {
            over.clone()
                .or_else(|| base.as_ref().map(|t| t.shifted(delay_ms)))
        };
        let pick_d = |base: &Option<Track<Dim>>, over: &Option<Track<Dim>>| {
            over.clone()
                .or_else(|| base.as_ref().map(|t| t.shifted(delay_ms)))
        };
        let loop_mode = if overlay.loop_mode != TrackLoop::Clamp {
            overlay.loop_mode
        } else {
            self.loop_mode
        };
        Self {
            alpha: pick(&self.alpha, &overlay.alpha),
            dx: pick_d(&self.dx, &overlay.dx),
            dy: pick_d(&self.dy, &overlay.dy),
            scale_x: pick(&self.scale_x, &overlay.scale_x),
            scale_y: pick(&self.scale_y, &overlay.scale_y),
            zoom: overlay
                .zoom
                .clone()
                .or_else(|| self.zoom.as_ref().map(|z| z.shifted(delay_ms))),
            color: overlay
                .color
                .clone()
                .or_else(|| self.color.as_ref().map(|t| t.shifted(delay_ms))),
            loop_mode,
            period_ms: overlay.period_ms.or(self.period_ms),
        }
    }

    pub fn max_end_ms(&self) -> f32 {
        let mut max_ms = 0.0_f32;
        for t in [&self.alpha, &self.scale_x, &self.scale_y]
            .into_iter()
            .flatten()
        {
            max_ms = max_ms.max(t.end_ms());
        }
        for t in [&self.dx, &self.dy].into_iter().flatten() {
            max_ms = max_ms.max(t.end_ms());
        }
        if let Some(z) = &self.zoom {
            max_ms = max_ms.max(z.track.end_ms());
        }
        if let Some(c) = &self.color {
            max_ms = max_ms.max(c.end_ms());
        }
        max_ms
    }

    pub fn sample_ms(&self, ms: f32) -> f32 {
        if self.loop_mode == TrackLoop::Clamp {
            return ms;
        }
        let period = self.period_ms.unwrap_or_else(|| self.max_end_ms());
        if !period.is_finite() || period <= 0.0 {
            return ms;
        }
        let t = finite_or(ms, 0.0).max(0.0);
        match self.loop_mode {
            TrackLoop::Clamp => ms,
            TrackLoop::Repeat => t % period,
            TrackLoop::PingPong => {
                let cycle = t % (2.0 * period);
                if cycle <= period {
                    cycle
                } else {
                    2.0 * period - cycle
                }
            }
        }
    }
}

/// Bindings that couple a layer's geometry or opacity directly to live reload progress.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProgressBind {
    pub scale_x: bool,
    pub scale_y: bool,
    pub clip_x: bool,
    pub clip_y: bool,
    pub alpha: bool,
}

/// Bitmask of lifecycle phases in which a layer is visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhaseMask(pub u8);

impl PhaseMask {
    pub const ENTER: u8 = 1;
    pub const HOLD: u8 = 2;
    pub const BAR_CLEAR: u8 = 4;
    pub const EXIT: u8 = 8;
    pub const ALL: Self = Self(Self::ENTER | Self::HOLD | Self::BAR_CLEAR | Self::EXIT);

    pub const fn contains(self, phase: OverlayPhase) -> bool {
        let bit = match phase {
            OverlayPhase::Enter { .. } => Self::ENTER,
            OverlayPhase::Hold => Self::HOLD,
            OverlayPhase::BarClear { .. } => Self::BAR_CLEAR,
            OverlayPhase::Exit { .. } => Self::EXIT,
        };
        (self.0 & bit) != 0
    }
}

impl Default for PhaseMask {
    fn default() -> Self {
        Self::ALL
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BorderSpec {
    pub width: Dim,
    pub color: ColorSource,
}

/// Vertical sprite-sheet animation metadata (`count` stacked equal-height frames).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlipbookFrames {
    pub count: u32,
    pub frametime_ms: Option<u32>,
    pub bind_progress: bool,
    pub loop_frames: bool,
}

/// Pre-normalized atlas lookup keys for a sprite layer (zero allocation per draw frame).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpriteKey {
    pub primary: String,
    pub alt: Option<String>,
    pub fallback: Option<String>,
}

impl SpriteKey {
    pub fn new(raw: impl Into<String>) -> Self {
        let primary = raw.into();
        let stripped = primary.strip_prefix("minecraft:");
        let alt = stripped.map(str::to_owned);
        let base = stripped.unwrap_or(&primary);
        let fallback = (!base.starts_with("gui/sprites/")).then(|| format!("gui/sprites/{base}"));
        Self {
            primary,
            alt,
            fallback,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayerKind {
    /// Horizon's 5-rect brand mark (two stems, two reflections, horizon line).
    LogoFills,
    Rect {
        color: Option<ColorSource>,
        border: Option<BorderSpec>,
    },
    Sprite {
        sprite: SpriteKey,
        tint: ColorSource,
        uv: [f32; 4],
        frames: Option<FlipbookFrames>,
    },
    Group {
        children: Vec<Layer>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub kind: LayerKind,
    pub anchor: Anchor,
    pub pivot: Pivot,
    pub x: Dim,
    pub y: Dim,
    pub w: Dim,
    pub h: Dim,
    pub alpha: f32,
    pub phases: PhaseMask,
    pub bind: ProgressBind,
    pub enter: Option<PhaseTracks>,
    pub hold: Option<PhaseTracks>,
    pub bar_clear: Option<PhaseTracks>,
    pub exit: Option<PhaseTracks>,
}

impl Default for Layer {
    fn default() -> Self {
        Self {
            kind: LayerKind::Group {
                children: Vec::new(),
            },
            anchor: Anchor::Center,
            pivot: Pivot::Center,
            x: Dim::ZERO,
            y: Dim::ZERO,
            w: Dim::ZERO,
            h: Dim::ZERO,
            alpha: 1.0,
            phases: PhaseMask::ALL,
            bind: ProgressBind::default(),
            enter: None,
            hold: None,
            bar_clear: None,
            exit: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BarMode {
    Default(BarSpec),
    Hidden,
}

/// Complete declarative scene describing a reload transition.
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionScene {
    pub layers: Vec<Layer>,
    pub bar: BarMode,
    pub opaque_during_hold: bool,
    pub block_input: bool,
    pub input_unlock_at: f32,
    pub vanilla_alpha_rounding: bool,
}

/// How [`TransitionPool::select`] chooses among matching entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionMode {
    Random,
    #[default]
    RandomNoRepeat,
    /// Plays every matching entry once in shuffled order before refilling the bag,
    /// avoiding back-to-back repeats across refills when 2+ entries match.
    Shuffle,
    Sequential,
    First,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionContext {
    Reload,
    Shader,
    Preview,
}

impl TransitionContext {
    pub const fn bit(self) -> u8 {
        match self {
            Self::Reload => CONTEXT_RELOAD,
            Self::Shader => CONTEXT_SHADER,
            Self::Preview => CONTEXT_PREVIEW,
        }
    }

    pub const fn matches(self, entry_contexts: u8) -> bool {
        match self {
            // Existing packs often list only "reload" (or omit contexts); allow previews to play them.
            Self::Preview => (entry_contexts & (CONTEXT_PREVIEW | CONTEXT_RELOAD)) != 0,
            _ => (entry_contexts & self.bit()) != 0,
        }
    }
}

/// Declarative, bounded specification driving an overlay session.
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionSpec {
    pub timing: TimingSpec,
    pub scene: Arc<TransitionScene>,
}

impl TransitionSpec {
    /// Variant tuned for standalone shader-pack compiles so fast toggles never stall
    /// on the resource-pack minimum hold floor.
    pub fn for_shader_compile(mut self) -> Self {
        self.timing.min_total_ms = self.timing.min_total_ms.min(self.timing.enter_ms);
        self.timing.full_hold_ms = 0;
        self.timing.wait_for_full_bar = false;
        self.timing.bar_clear_ms = self.timing.bar_clear_ms.min(350);
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PoolEntry {
    pub id: String,
    pub weight: u32,
    pub contexts: u8,
    pub spec: TransitionSpec,
}

#[derive(Clone, Debug, Default)]
pub struct PoolSelectorState {
    pub last_index: Option<usize>,
    pub shuffle_bag: Vec<usize>,
    pub seq: u64,
}

impl PoolSelectorState {
    pub fn reset(&mut self) {
        self.last_index = None;
        self.shuffle_bag.clear();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TransitionPool {
    pub selection: SelectionMode,
    pub entries: Vec<PoolEntry>,
}

impl TransitionPool {
    pub fn select(
        &self,
        context: TransitionContext,
        mode_override: Option<SelectionMode>,
        selector: &mut PoolSelectorState,
        entropy: u64,
    ) -> Option<(usize, TransitionSpec)> {
        let candidates: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.weight > 0 && context.matches(e.contexts))
            .map(|(i, _)| i)
            .collect();
        if candidates.is_empty() {
            return None;
        }
        selector.seq = selector.seq.wrapping_add(1);
        let seed = entropy ^ selector.seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mode = mode_override.unwrap_or(self.selection);
        let chosen = match mode {
            SelectionMode::First => candidates[0],
            SelectionMode::Sequential => {
                let next_pos = selector
                    .last_index
                    .and_then(|prev| candidates.iter().position(|&i| i == prev))
                    .map_or(0, |pos| (pos + 1) % candidates.len());
                candidates[next_pos]
            }
            SelectionMode::Random => weighted_pick(&candidates, &self.entries, seed),
            SelectionMode::RandomNoRepeat => {
                let filtered: Vec<usize> = candidates
                    .iter()
                    .copied()
                    .filter(|&i| Some(i) != selector.last_index)
                    .collect();
                let pool = if filtered.is_empty() {
                    &candidates
                } else {
                    &filtered
                };
                weighted_pick(pool, &self.entries, seed)
            }
            SelectionMode::Shuffle => {
                selector
                    .shuffle_bag
                    .retain(|idx| candidates.contains(idx));
                if selector.shuffle_bag.is_empty() {
                    selector.shuffle_bag =
                        build_shuffle_bag(&candidates, &self.entries, selector.last_index, seed);
                }
                selector.shuffle_bag.pop().unwrap_or(candidates[0])
            }
        };
        selector.last_index = Some(chosen);
        Some((chosen, self.entries[chosen].spec.clone()))
    }
}

/// Build a weighted-without-replacement shuffle bag (pop order from the back).
/// If more than one candidate exists, ensures the first popped entry differs from `last_index`.
fn build_shuffle_bag(
    candidates: &[usize],
    entries: &[PoolEntry],
    last_index: Option<usize>,
    seed: u64,
) -> Vec<usize> {
    let mut remaining = candidates.to_vec();
    let mut order = Vec::with_capacity(remaining.len());
    let mut rng = seed;
    while !remaining.is_empty() {
        rng = mix_seed(rng.wrapping_add(0x9E37_79B9_7F4A_7C15));
        let idx = weighted_pick(&remaining, entries, rng);
        if let Some(pos) = remaining.iter().position(|&v| v == idx) {
            remaining.swap_remove(pos);
        }
        order.push(idx);
    }
    // `select` pops from the back, so reverse so `order[0]` is popped first.
    order.reverse();
    if order.len() > 1
        && let Some(prev) = last_index
        && order.last().copied() == Some(prev)
    {
        let swap_idx = (mix_seed(rng) as usize) % (order.len() - 1);
        let last = order.len() - 1;
        order.swap(last, swap_idx);
    }
    order
}

fn weighted_pick(candidates: &[usize], entries: &[PoolEntry], seed: u64) -> usize {
    let total: u64 = candidates
        .iter()
        .map(|&i| u64::from(entries[i].weight))
        .sum();
    if total == 0 {
        return candidates[0];
    }
    let mut pick = mix_seed(seed) % total;
    for &idx in candidates {
        let w = u64::from(entries[idx].weight);
        if pick < w {
            return idx;
        }
        pick -= w;
    }
    *candidates.last().unwrap()
}

/// Wasm-safe SplitMix64 entropy helper (no wall clock syscall).
pub fn frame_entropy(
    elapsed_ms: f32,
    delta_ms: f32,
    size: [f32; 2],
    sprites_version: u64,
    counter: u64,
) -> u64 {
    let a = (u64::from(elapsed_ms.to_bits()) << 32) | u64::from(delta_ms.to_bits());
    let b = (u64::from(size[0].to_bits()) << 32) | u64::from(size[1].to_bits());
    mix_seed(a ^ b.rotate_left(17) ^ sprites_version.wrapping_mul(0x517C_C1B7_2722_0A95) ^ counter)
}

pub fn mix_seed(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}
