//! Scene evaluation and `mod_api::DrawContext` emission for `TransitionScene`.
//!
//! `DrawContext` takes straight-alpha **ARGB** (`0xAARRGGBB`) directly — never swap R/B here.

use crate::scene::{
    ACCENT_FALLBACK, BarMode, Dim, Layer, LayerKind, OverlayPhase, PhaseTracks,
    REFLECTION_FALLBACK, STEM_FALLBACK, SpriteKey, TimingSpec, Track, TransitionSpec, lerp,
};
use mod_api::{DrawContext, LoadingOverlayLogo, LoadingOverlayStyle};

pub struct FrameSnapshot<'a> {
    pub spec: &'a TransitionSpec,
    pub phase: OverlayPhase,
    pub progress: f32,
    pub bar_alpha: Option<u8>,
    pub scene_alpha: f32,
    pub hold_elapsed_ms: f32,
    pub elapsed_total_ms: f32,
    pub stalled_ms: f32,
    pub style: &'a LoadingOverlayStyle,
    pub line: &'a str,
}

#[derive(Clone, Copy)]
struct EvalCtx<'a> {
    vw: f32,
    vh: f32,
    cx: f32,
    cy: f32,
    unit: f32,
    lh: f32,
    line_top: f32,
    line_bottom: f32,
    z_clear: f32,
    phase: OverlayPhase,
    phase_ms: f32,
    elapsed_total_ms: f32,
    progress: f32,
    vanilla_alpha: bool,
    style: &'a LoadingOverlayStyle,
}

#[derive(Clone, Copy)]
struct Inherited {
    alpha: f32,
    dx: f32,
    dy: f32,
    zoom: f32,
}

impl Default for Inherited {
    fn default() -> Self {
        Self {
            alpha: 1.0,
            dx: 0.0,
            dy: 0.0,
            zoom: 1.0,
        }
    }
}

/// Vanilla `LoadingOverlay` logo box geometry: `(left, top, half_width, logo_height)`.
pub fn logo_layout(w: f32, h: f32) -> (i32, i32, i32, i32) {
    let (w, h) = (f64::from(w), f64::from(h));
    let (content_x, logo_y) = ((w * 0.5) as i32, (h * 0.5) as i32);
    let logo_height = (w * 0.75).min(h) * 0.25;
    let half_height = (logo_height * 0.5) as i32;
    let half_width = (logo_height * 4.0 * 0.5) as i32;
    (
        content_x - half_width,
        logo_y - half_height,
        half_width,
        logo_height as i32,
    )
}

/// Horizon's 5-rect brand mark (`[x, y, w, h]`, ARGB color).
pub fn horizon_brand_rects(w: f32, h: f32) -> [([f32; 4], u32); 5] {
    let (_, _, _, logo_height) = logo_layout(w, h);
    let (cx, cy) = ((w as i32) / 2, (h as i32) / 2);
    let unit = (logo_height / 6).max(1);
    let line_top = cy - unit / 2;
    let stem = |dx: i32, top: i32, color| {
        (
            [
                (cx + dx * unit) as f32,
                top as f32,
                (2 * unit) as f32,
                (4 * unit) as f32,
            ],
            color,
        )
    };
    [
        stem(-4, line_top - 4 * unit, STEM_FALLBACK),
        stem(2, line_top - 4 * unit, STEM_FALLBACK),
        stem(-4, line_top + unit, REFLECTION_FALLBACK),
        stem(2, line_top + unit, REFLECTION_FALLBACK),
        ([0.0, line_top as f32, w, unit as f32], ACCENT_FALLBACK),
    ]
}

pub fn portal_z_clear(w: f32, h: f32, unit: f32) -> f32 {
    let cy = ((h as i32) / 2) as f32;
    let line_top = ((h as i32) / 2 - (unit as i32) / 2) as f32;
    let line_bottom = line_top + unit;
    let top_dist = (cy - line_top).max(1.0);
    let bot_dist = (line_bottom - cy).max(1.0);
    (cy / top_dist)
        .max((h - cy) / bot_dist)
        .max((w * 0.5) / (2.0 * unit.max(1.0)))
        * 1.02
}

pub fn mix_argb(a: u32, b: u32, t: f32) -> u32 {
    let mut out = 0u32;
    for shift in [0, 8, 16, 24] {
        let ca = ((a >> shift) & 0xFF) as f32;
        let cb = ((b >> shift) & 0xFF) as f32;
        let v = lerp(ca, cb, t).round().clamp(0.0, 255.0) as u32;
        out |= v << shift;
    }
    out
}

/// Multiply two straight-alpha ARGB colors channel by channel.
pub fn modulate_argb(a: u32, b: u32) -> u32 {
    (0..4).fold(0, |out, i| {
        let (x, y) = ((a >> (i * 8)) & 0xFF, (b >> (i * 8)) & 0xFF);
        out | ((x * y + 127) / 255) << (i * 8)
    })
}

/// Scale the alpha channel of straight-alpha ARGB `color` by `alpha` (`0..=255`).
pub fn faded(color: u32, alpha: u8) -> u32 {
    let opacity = (color >> 24) * u32::from(alpha) / 255;
    (color & 0x00FF_FFFF) | (opacity << 24)
}

/// Approximate `LoadingOverlayLogo::ChannelDeltas` on CPU against `background` so Monochrome Logo
/// / custom style hooks still look faithful without `Blend::AlphaSubtract` / `AlphaAdd`.
pub fn resolve_brand_color(style: &LoadingOverlayStyle, color: u32) -> Option<u32> {
    match style.logo {
        LoadingOverlayLogo::Original => Some(color),
        LoadingOverlayLogo::Hidden => None,
        LoadingOverlayLogo::Tint(tint) => Some(modulate_argb(color, tint)),
        LoadingOverlayLogo::ChannelDeltas { darken, lighten } => {
            if color >> 24 == 0 {
                return None;
            }
            let bg = style.background;
            let src_a = ((color >> 24) & 0xFF) as f32 / 255.0;
            let d_a = ((darken >> 24) & 0xFF) as f32 / 255.0;
            let l_a = ((lighten >> 24) & 0xFF) as f32 / 255.0;
            let mut out = 0u32;
            for shift in [0, 8, 16] {
                let b = ((bg >> shift) & 0xFF) as f32;
                let s = ((color >> shift) & 0xFF) as f32 / 255.0;
                let d = ((darken >> shift) & 0xFF) as f32;
                let l = ((lighten >> shift) & 0xFF) as f32;
                let v = (b - d * d_a * s * src_a + l * l_a * s * src_a)
                    .round()
                    .clamp(0.0, 255.0) as u32;
                out |= v << shift;
            }
            // Output the composited RGB at full alpha so it replaces the background visibly.
            Some(0xFF00_0000 | out)
        }
    }
}

fn phase_ms(phase: OverlayPhase, timing: TimingSpec, hold_elapsed_ms: f32) -> f32 {
    match phase {
        OverlayPhase::Enter { elapsed_ms } => elapsed_ms,
        OverlayPhase::Hold => hold_elapsed_ms,
        OverlayPhase::BarClear { t } => t * timing.bar_clear_ms as f32,
        OverlayPhase::Exit { t } => t * timing.exit_ms as f32,
    }
}

fn active_tracks(layer: &Layer, phase: OverlayPhase) -> Option<&PhaseTracks> {
    match phase {
        OverlayPhase::Enter { .. } => layer.enter.as_ref(),
        OverlayPhase::Hold => layer.hold.as_ref(),
        OverlayPhase::BarClear { .. } => layer.bar_clear.as_ref(),
        OverlayPhase::Exit { .. } => layer.exit.as_ref(),
    }
}

fn to_u8_alpha(alpha: f32, ceil_mode: bool) -> u8 {
    let a = f64::from(alpha.clamp(0.0, 1.0)) * 255.0;
    if ceil_mode {
        a.ceil() as u8
    } else {
        a.round() as u8
    }
}

pub fn draw_scene(frame: &FrameSnapshot<'_>, draw: &mut dyn DrawContext) {
    let scene = &frame.spec.scene;
    let timing = frame.spec.timing;
    let phase = frame.phase;
    let [vw, vh] = draw.size();
    if vw <= 0.0 || vh <= 0.0 || !vw.is_finite() || !vh.is_finite() {
        return;
    }
    let (_, _, half_width, logo_height) = logo_layout(vw, vh);
    let cx = ((vw as i32) / 2) as f32;
    let cy = ((vh as i32) / 2) as f32;
    let unit = (logo_height / 6).max(1) as f32;
    let line_top = ((vh as i32) / 2 - (unit as i32) / 2) as f32;
    let line_bottom = line_top + unit;
    let ctx = EvalCtx {
        vw,
        vh,
        cx,
        cy,
        unit,
        lh: logo_height as f32,
        line_top,
        line_bottom,
        z_clear: portal_z_clear(vw, vh, unit),
        phase,
        phase_ms: phase_ms(phase, timing, frame.hold_elapsed_ms),
        elapsed_total_ms: frame.elapsed_total_ms,
        progress: frame.progress.clamp(0.0, 1.0),
        vanilla_alpha: scene.vanilla_alpha_rounding,
        style: frame.style,
    };
    let inh = Inherited {
        alpha: frame.scene_alpha.clamp(0.0, 1.0),
        ..Inherited::default()
    };
    if inh.alpha > 0.001 {
        for layer in &scene.layers {
            draw_layer(layer, inh, &ctx, draw);
        }
    }
    if matches!(scene.bar, BarMode::Default(_))
        && let Some(alpha) = frame.bar_alpha
    {
        draw_bar(
            draw,
            half_width,
            ctx.progress,
            frame.style,
            alpha,
            frame.line,
            frame.stalled_ms,
        );
    }
}

fn draw_styled_rect(
    draw: &mut dyn DrawContext,
    style: &LoadingOverlayStyle,
    rect: [f32; 4],
    color: u32,
    alpha: u8,
) {
    if alpha == 0 || rect[2] <= 0.0 || rect[3] <= 0.0 {
        return;
    }
    let Some(resolved) = resolve_brand_color(style, color) else {
        return;
    };
    let out = faded(resolved, alpha);
    if out >> 24 != 0 {
        draw.fill(rect, out);
    }
}

fn draw_layer(layer: &Layer, inh: Inherited, ctx: &EvalCtx<'_>, draw: &mut dyn DrawContext) {
    if !layer.phases.contains(ctx.phase) {
        return;
    }
    let tracks = active_tracks(layer, ctx.phase);
    let mut local_alpha = layer.alpha;
    let (mut local_dx, mut local_dy, mut scale_x, mut scale_y, mut local_zoom) =
        (0.0, 0.0, 1.0, 1.0, 1.0);
    let mut track_ms = ctx.phase_ms;
    if let Some(tr) = tracks {
        track_ms = tr.sample_ms(ctx.phase_ms);
        let sf = |t: &Option<Track<f32>>| t.as_ref().and_then(|t| t.sample(track_ms));
        let sd = |t: &Option<Track<Dim>>| {
            t.as_ref()
                .and_then(|t| t.sample(track_ms, ctx.vw, ctx.vh, ctx.unit, ctx.lh))
        };
        if let Some(a) = sf(&tr.alpha) {
            local_alpha *= a;
        }
        local_dx = sd(&tr.dx).unwrap_or(0.0);
        local_dy = sd(&tr.dy).unwrap_or(0.0);
        scale_x = sf(&tr.scale_x).unwrap_or(1.0);
        scale_y = sf(&tr.scale_y).unwrap_or(1.0);
        local_zoom = tr
            .zoom
            .as_ref()
            .and_then(|z| z.track.sample(track_ms, ctx.z_clear, z.curve))
            .unwrap_or(1.0);
    }
    if layer.bind.alpha {
        local_alpha *= ctx.progress;
    }
    if layer.bind.scale_x {
        scale_x *= ctx.progress;
    }
    if layer.bind.scale_y {
        scale_y *= ctx.progress;
    }

    let eff_alpha = (inh.alpha * local_alpha).clamp(0.0, 1.0);
    if eff_alpha <= 0.001 {
        return;
    }
    let eff = Inherited {
        alpha: eff_alpha,
        dx: inh.dx + local_dx,
        dy: inh.dy + local_dy,
        zoom: inh.zoom * local_zoom,
    };

    if let LayerKind::Group { children } = &layer.kind {
        for child in children {
            draw_layer(child, eff, ctx, draw);
        }
        return;
    }

    if let LayerKind::LogoFills = layer.kind {
        let logo_alpha = if ctx.vanilla_alpha {
            (eff.alpha * 255.0) as u8
        } else {
            to_u8_alpha(eff.alpha, false)
        };
        if logo_alpha == 0 {
            return;
        }
        for ([x, y, rw, rh], color) in horizon_brand_rects(ctx.vw, ctx.vh) {
            let rect = [
                ctx.cx + (x + eff.dx - ctx.cx) * eff.zoom,
                ctx.cy + (y + eff.dy - ctx.cy) * eff.zoom,
                rw * eff.zoom,
                rh * eff.zoom,
            ];
            draw_styled_rect(draw, ctx.style, rect, color, logo_alpha);
        }
        return;
    }

    let (ax, ay) = layer
        .anchor
        .resolve(ctx.vw, ctx.vh, ctx.line_top, ctx.line_bottom);
    let (px_f, py_f) = layer.pivot.factors();
    let ox = layer.x.eval(ctx.vw, ctx.vh, ctx.unit, ctx.lh);
    let oy = layer.y.eval(ctx.vw, ctx.vh, ctx.unit, ctx.lh);
    let base_w = layer.w.eval(ctx.vw, ctx.vh, ctx.unit, ctx.lh) * scale_x;
    let base_h = layer.h.eval(ctx.vw, ctx.vh, ctx.unit, ctx.lh) * scale_y;
    if base_w <= 0.0 || base_h <= 0.0 {
        return;
    }

    // Full-width centered layers stay flush to [0, vw] even on odd GUI widths (e.g. 427 px).
    let ax = if layer.w == Dim::w(100.0) && layer.x == Dim::ZERO && px_f == 0.5 {
        ctx.vw * 0.5
    } else {
        ax
    };
    let anchor_x = ax + ox + eff.dx;
    let anchor_y = ay + oy + eff.dy;
    let mut x0 = anchor_x - px_f * base_w;
    let mut x1 = x0 + base_w;
    let mut y0 = anchor_y - py_f * base_h;
    let mut y1 = y0 + base_h;

    let mut uv_clip = [0.0_f32, 0.0, 1.0, 1.0];
    if layer.bind.clip_x {
        let p = ctx.progress;
        let full_w = x1 - x0;
        let kept = full_w * p;
        let cut_left = px_f * (full_w - kept);
        let cut_right = (1.0 - px_f) * (full_w - kept);
        x0 += cut_left;
        x1 -= cut_right;
        uv_clip[0] = px_f * (1.0 - p);
        uv_clip[2] = 1.0 - (1.0 - px_f) * (1.0 - p);
    }
    if layer.bind.clip_y {
        let p = ctx.progress;
        let full_h = y1 - y0;
        let kept = full_h * p;
        let cut_top = py_f * (full_h - kept);
        let cut_bot = (1.0 - py_f) * (full_h - kept);
        y0 += cut_top;
        y1 -= cut_bot;
        uv_clip[1] = py_f * (1.0 - p);
        uv_clip[3] = 1.0 - (1.0 - py_f) * (1.0 - p);
    }
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let zx0 = ctx.cx + (x0 - ctx.cx) * eff.zoom;
    let zx1 = ctx.cx + (x1 - ctx.cx) * eff.zoom;
    let zy0 = ctx.cy + (y0 - ctx.cy) * eff.zoom;
    let zy1 = ctx.cy + (y1 - ctx.cy) * eff.zoom;

    let override_color = tracks
        .and_then(|t| t.color.as_ref())
        .and_then(|c| c.sample(track_ms, ctx.style, mix_argb));

    match &layer.kind {
        LayerKind::Rect { color, border } => {
            let alpha_u8 = to_u8_alpha(eff.alpha, ctx.vanilla_alpha);
            if alpha_u8 == 0 {
                return;
            }
            let (fill_argb, is_brand) = if let Some(pair) = override_color {
                Some(pair)
            } else {
                color.and_then(|c| c.resolve(ctx.style).map(|argb| (argb, c.is_brand_mark())))
            }
            .unzip();
            if let (Some(argb), Some(is_brand)) = (fill_argb, is_brand) {
                let rect = [zx0, zy0, zx1 - zx0, zy1 - zy0];
                if is_brand {
                    draw_styled_rect(draw, ctx.style, rect, argb, alpha_u8);
                } else {
                    let out = faded(argb, alpha_u8);
                    if out >> 24 != 0 {
                        draw.fill(rect, out);
                    }
                }
            }
            if let Some(border) = border
                && let Some(b_argb) = border.color.resolve(ctx.style)
            {
                let bw = border.width.eval(ctx.vw, ctx.vh, ctx.unit, ctx.lh) * eff.zoom;
                if bw > 0.0 {
                    let c = faded(b_argb, alpha_u8);
                    if c >> 24 != 0 {
                        let w = zx1 - zx0;
                        let h = zy1 - zy0;
                        let inner_h = (h - 2.0 * bw).max(0.0);
                        draw.fill([zx0, zy0, w, bw], c);
                        draw.fill([zx0, zy1 - bw, w, bw], c);
                        if inner_h > 0.0 {
                            draw.fill([zx0, zy0 + bw, bw, inner_h], c);
                            draw.fill([zx1 - bw, zy0 + bw, bw, inner_h], c);
                        }
                    }
                }
            }
        }
        LayerKind::Sprite {
            sprite,
            tint,
            uv,
            frames,
        } => {
            let alpha_u8 = to_u8_alpha(eff.alpha, false);
            if alpha_u8 == 0 {
                return;
            }
            let argb = override_color
                .map(|(c, _)| c)
                .or_else(|| tint.resolve(ctx.style))
                .unwrap_or(u32::MAX);
            let tinted = faded(argb, alpha_u8);
            if tinted >> 24 == 0 {
                return;
            }
            let u0 = lerp(uv[0], uv[2], uv_clip[0]).clamp(0.0, 1.0);
            let u1 = lerp(uv[0], uv[2], uv_clip[2]).clamp(0.0, 1.0);
            let mut v_lo = uv[1];
            let mut v_hi = uv[3];
            if let Some(fb) = frames
                && fb.count > 1
            {
                let idx = if fb.bind_progress {
                    ((ctx.progress * fb.count as f32).floor() as u32).min(fb.count - 1)
                } else {
                    let ft = fb.frametime_ms.unwrap_or(50).max(1) as f32;
                    let step = (ctx.elapsed_total_ms / ft).floor().max(0.0) as u32;
                    if fb.loop_frames {
                        step % fb.count
                    } else {
                        step.min(fb.count - 1)
                    }
                };
                let span_v = (v_hi - v_lo) / fb.count as f32;
                v_lo += span_v * idx as f32;
                v_hi = v_lo + span_v;
            }
            let v0 = lerp(v_lo, v_hi, uv_clip[1]).clamp(0.0, 1.0);
            let v1 = lerp(v_lo, v_hi, uv_clip[3]).clamp(0.0, 1.0);
            let corners = [[zx0, zy0], [zx0, zy1], [zx1, zy1], [zx1, zy0]];
            let uvs = [[u0, v0], [u0, v1], [u1, v1], [u1, v0]];
            draw_sprite_candidates(draw, sprite, corners, uvs, Some(tinted));
        }
        LayerKind::Group { .. } | LayerKind::LogoFills => unreachable!(),
    }
}

fn draw_sprite_candidates(
    draw: &mut dyn DrawContext,
    key: &SpriteKey,
    corners: [[f32; 2]; 4],
    uvs: [[f32; 2]; 4],
    tint: Option<u32>,
) {
    if draw.sprite_quad(&key.primary, corners, uvs, tint) {
        return;
    }
    if let Some(alt) = key.alt.as_deref()
        && draw.sprite_quad(alt, corners, uvs, tint)
    {
        return;
    }
    if let Some(fallback) = key.fallback.as_deref() {
        let _ = draw.sprite_quad(fallback, corners, uvs, tint);
    }
}

fn fill_corners(draw: &mut dyn DrawContext, [x0, y0, x1, y1]: [i32; 4], color: u32) {
    if color >> 24 == 0 {
        return;
    }
    let (left, right) = (x0.min(x1), x0.max(x1));
    let (top, bottom) = (y0.min(y1), y0.max(y1));
    let (w, h) = ((right - left) as f32, (bottom - top) as f32);
    if w > 0.0 && h > 0.0 {
        draw.fill([left as f32, top as f32, w, h], color);
    }
}

/// Stock progress bar at 83.25% height, matching `level_loading::draw_bar`.
pub fn draw_bar(
    draw: &mut dyn DrawContext,
    half_width: i32,
    progress: f32,
    style: &LoadingOverlayStyle,
    alpha: u8,
    line: &str,
    stalled_ms: f32,
) {
    if alpha == 0 {
        return;
    }
    let [w, h] = draw.size();
    let bar_y = (f64::from(h) * 0.8325) as i32;
    let x_center = (w as i32) / 2;
    let [x0, y0, x1, y1] = [
        x_center - half_width,
        bar_y - 5,
        x_center + half_width,
        bar_y + 5,
    ];
    let filled = (((x1 - x0) - 2) as f32 * progress.clamp(0.0, 1.0)).ceil() as i32;
    if let Some(background) = style.bar_background
        && x1 - x0 > 2
    {
        fill_corners(draw, [x0 + 1, y0 + 1, x1 - 1, y1 - 1], faded(background, alpha));
    }
    fill_corners(
        draw,
        [x0 + 2, y0 + 2, x0 + filled, y1 - 2],
        faded(style.bar_fill, alpha),
    );
    if stalled_ms > 900.0 {
        let fade = crate::scene::span(stalled_ms, 900.0, 1400.0);
        let (tx0, tx1) = ((x0 + 2) as f32, (x1 - 2) as f32);
        let (ty0, ty1) = ((y0 + 2) as f32, (y1 - 2) as f32);
        if tx1 > tx0 && ty1 > ty0 {
            let track_w = tx1 - tx0;
            let bw = (track_w * 0.22).max(12.0).min(track_w);
            let u = ((stalled_ms - 900.0) % 1600.0) / 1600.0;
            let bx0 = (tx0 - bw) + u * (track_w + bw);
            let bx1 = bx0 + bw;
            let fill_x = (x0 + filled).clamp(x0 + 2, x1 - 2) as f32;
            let (fl, fr) = (bx0.max(tx0), bx1.min(fill_x));
            if fr > fl {
                let a = (fade * 0.26 * f32::from(alpha)).round() as u8;
                let c = faded(style.background, a);
                if c >> 24 != 0 {
                    draw.fill([fl, ty0, fr - fl, ty1 - ty0], c);
                }
            }
            let (ul, ur) = (bx0.max(fill_x), bx1.min(tx1));
            if ur > ul {
                let a = (fade * 0.28 * f32::from(alpha)).round() as u8;
                let c = faded(style.bar_fill, a);
                if c >> 24 != 0 {
                    draw.fill([ul, ty0, ur - ul, ty1 - ty0], c);
                }
            }
        }
    }
    let border = faded(style.bar_border, alpha);
    fill_corners(draw, [x0 + 1, y0, x1 - 1, y0 + 1], border);
    fill_corners(draw, [x0 + 1, y1, x1 - 1, y1 - 1], border);
    fill_corners(draw, [x0, y0, x0 + 1, y1], border);
    fill_corners(draw, [x1, y0, x1 - 1, y1], border);
    if !line.is_empty() {
        let tw = draw.text_width(line) as i32;
        let text_top = (y0 - 9 - 3) as f32;
        draw.text(
            line,
            [(x_center - tw / 2) as f32, text_top],
            faded(u32::MAX, alpha),
            true,
        );
    }
}
