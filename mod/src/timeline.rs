//! Deterministic lifecycle state machine for an active `reload_overlay_v2` session.
//!
//! Works within PR #31718's `MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS` cap (2,500 ms) by clamping
//! post-finish hold waits and scaling exit phases if needed so exit animations never clip mid-way.

use crate::scene::{BarMode, OverlayPhase, TransitionContext, TransitionSpec, finite_or, span};
use mod_api::{
    MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS, ReloadOverlayCause, ReloadOverlayReplacement,
    ReloadOverlayState,
};

/// Keep a 50 ms safety margin under the engine's hard cap so the final exit frame draws cleanly.
pub const KEEP_ALIVE_BUDGET_MS: f32 = (MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS - 50) as f32;
/// Maximum time a `ShaderCompile` hold stays opaque before smoothly fading the curtain
/// away into a live-world `bar_only` view (e.g. for heavy shader packs like RPhoton).
pub const SHADER_HOLD_REVEAL_MS: f32 = 4_000.0;
/// Duration of the curtain fade-out when auto-revealing a long `ShaderCompile`.
pub const SHADER_REVEAL_FADE_MS: f32 = 500.0;

#[derive(Clone, Copy, Debug)]
pub struct StepOutput {
    pub phase: OverlayPhase,
    pub progress: f32,
    pub bar_alpha: Option<u8>,
    pub scene_alpha: f32,
    pub hold_elapsed_ms: f32,
    pub elapsed_total_ms: f32,
    pub stalled_ms: f32,
    pub policy: ReloadOverlayReplacement,
    #[cfg(test)]
    pub done: bool,
}

#[derive(Clone, Debug)]
pub struct ActiveSession {
    pub spec: TransitionSpec,
    pub cause: ReloadOverlayCause,
    local_progress: Option<f32>,
    last_raw_progress: f32,
    progress_stalled_ms: f32,
    last_elapsed_ms: f32,
    saw_finishing: bool,
    finishing_origin_elapsed_ms: Option<f32>,
    hold_started_ms: Option<f32>,
    shader_revealed: bool,
    full_at_elapsed_ms: Option<f32>,
    clear_started_finishing_ms: Option<f32>,
    effective_bar_clear_ms: f32,
    effective_exit_ms: f32,
    completed: bool,
}

impl ActiveSession {
    pub fn new(spec: TransitionSpec, cause: ReloadOverlayCause) -> Self {
        let mut bar_clear_ms = spec.timing.bar_clear_ms as f32;
        let mut exit_ms = spec.timing.exit_ms as f32;
        let total = bar_clear_ms + exit_ms;
        if total > KEEP_ALIVE_BUDGET_MS {
            let scale = KEEP_ALIVE_BUDGET_MS / total;
            bar_clear_ms *= scale;
            exit_ms *= scale;
        }
        Self {
            spec,
            cause,
            local_progress: None,
            last_raw_progress: -1.0,
            progress_stalled_ms: 0.0,
            last_elapsed_ms: -1.0,
            saw_finishing: false,
            finishing_origin_elapsed_ms: None,
            hold_started_ms: None,
            shader_revealed: false,
            full_at_elapsed_ms: None,
            clear_started_finishing_ms: None,
            effective_bar_clear_ms: bar_clear_ms,
            effective_exit_ms: exit_ms,
            completed: false,
        }
    }

    /// Heuristic until PR #31718 provides a monotonic `overlay_id`: detect when a brand-new
    /// overlay has started versus a continuous `ShaderCompile -> ResourceReload` handoff.
    pub fn is_new_overlay(&self, state: &ReloadOverlayState) -> bool {
        if self.completed {
            return true;
        }
        let elapsed = finite_or(state.elapsed_ms, 0.0).max(0.0);
        if self.last_elapsed_ms >= 0.0 && elapsed + 1.0 < self.last_elapsed_ms {
            return true;
        }
        if self.saw_finishing && state.finishing_ms.is_none() {
            return true;
        }
        false
    }

    /// Update the active session for the current frame and compute the phase + host policy.
    pub fn step(&mut self, state: &ReloadOverlayState) -> StepOutput {
        let elapsed_ms = finite_or(state.elapsed_ms, 0.0).max(0.0);
        let finishing_ms = state.finishing_ms.map(|v| finite_or(v, 0.0).max(0.0));
        self.last_elapsed_ms = elapsed_ms;
        self.cause = state.cause;

        let timing = self.spec.timing;
        let enter_ms = timing.enter_ms as f32;
        let raw_progress = finite_or(state.progress, 0.0).clamp(0.0, 1.0);
        let delta_ms = finite_or(state.delta_ms, 16.0).max(0.0);
        let delta_ticks = (delta_ms / 50.0).clamp(0.0, 7.0);
        let decay = if finishing_ms.is_some() {
            0.62_f32
        } else {
            0.85_f32
        };
        let ease = 1.0 - decay.powf(delta_ticks);
        let target = if finishing_ms.is_some() {
            1.0
        } else {
            raw_progress
        };
        let mut progress = match self.local_progress {
            Some(prev) => (prev + ease * (target - prev)).clamp(prev, 1.0),
            None => finite_or(state.smoothed_progress, raw_progress).clamp(0.0, 1.0),
        };
        if (raw_progress >= 1.0 || finishing_ms.is_some()) && progress >= 0.988 {
            progress = 1.0;
            self.full_at_elapsed_ms.get_or_insert(elapsed_ms);
        }
        self.local_progress = Some(progress);

        if finishing_ms.is_some()
            || elapsed_ms < enter_ms
            || self.hold_started_ms.is_none()
            || (raw_progress - self.last_raw_progress).abs() > 1e-4
        {
            self.last_raw_progress = raw_progress;
            self.progress_stalled_ms = 0.0;
        } else {
            self.progress_stalled_ms += delta_ms;
        }

        if let Some(fin_ms) = finishing_ms {
            self.saw_finishing = true;
            let origin = *self
                .finishing_origin_elapsed_ms
                .get_or_insert((elapsed_ms - fin_ms).max(0.0));
            let remaining_budget =
                (KEEP_ALIVE_BUDGET_MS - (self.effective_bar_clear_ms + self.effective_exit_ms))
                    .max(0.0);

            let clear_start_fin = match self.clear_started_finishing_ms {
                Some(start) => Some(start),
                None => {
                    let hold_ready = if self.cause == ReloadOverlayCause::ShaderCompile {
                        elapsed_ms >= origin.max(enter_ms)
                    } else {
                        let bar_ready =
                            !timing.wait_for_full_bar || self.full_at_elapsed_ms.is_some();
                        let mut target = (timing.min_total_ms as f32).max(enter_ms);
                        if timing.wait_for_full_bar
                            && let Some(full_at) = self.full_at_elapsed_ms
                        {
                            target = target.max(full_at + timing.full_hold_ms as f32);
                        }
                        bar_ready && elapsed_ms >= target
                    };
                    if hold_ready || fin_ms >= remaining_budget {
                        let start = fin_ms.min(remaining_budget);
                        self.clear_started_finishing_ms = Some(start);
                        Some(start)
                    } else {
                        None
                    }
                }
            };

            if let Some(clear_start_fin) = clear_start_fin
                && fin_ms >= clear_start_fin
            {
                // Once the bar begins clearing, snap the smoothed bar to 100% cleanly.
                if timing.wait_for_full_bar && progress < 1.0 {
                    progress = 1.0;
                    self.local_progress = Some(1.0);
                }
                let out_ms = fin_ms - clear_start_fin;
                let clear_ms = self.effective_bar_clear_ms;
                let exit_ms = if self.shader_revealed {
                    0.0
                } else {
                    self.effective_exit_ms
                };
                let phase = if out_ms < clear_ms {
                    OverlayPhase::BarClear {
                        t: span(out_ms, 0.0, clear_ms),
                    }
                } else {
                    OverlayPhase::Exit {
                        t: span(out_ms - clear_ms, 0.0, exit_ms),
                    }
                };
                let done = out_ms >= clear_ms + exit_ms;
                if done {
                    self.completed = true;
                }
                return self.build_output(state, phase, progress, elapsed_ms, done);
            }
        }

        let phase = if elapsed_ms < enter_ms {
            OverlayPhase::Enter { elapsed_ms }
        } else {
            let start = *self.hold_started_ms.get_or_insert(elapsed_ms);
            if self.cause == ReloadOverlayCause::ShaderCompile
                && (elapsed_ms - start) >= SHADER_HOLD_REVEAL_MS
            {
                self.shader_revealed = true;
            }
            OverlayPhase::Hold
        };
        self.build_output(state, phase, progress, elapsed_ms, false)
    }

    fn build_output(
        &self,
        state: &ReloadOverlayState,
        phase: OverlayPhase,
        progress: f32,
        elapsed_ms: f32,
        done: bool,
    ) -> StepOutput {
        let hold_elapsed_ms = match phase {
            OverlayPhase::Hold => self
                .hold_started_ms
                .map_or(0.0, |start| (elapsed_ms - start).max(0.0)),
            _ => 0.0,
        };
        let bar_alpha = match self.spec.scene.bar {
            BarMode::Hidden => None,
            BarMode::Default(bar) => match phase {
                OverlayPhase::Enter { elapsed_ms } => {
                    let t = bar
                        .enter_ease
                        .apply(span(elapsed_ms, bar.enter_start_ms, bar.enter_end_ms));
                    Some((t * 255.0).round() as u8)
                }
                OverlayPhase::Hold => Some(255),
                OverlayPhase::BarClear { t } => {
                    Some(((1.0 - bar.clear_ease.apply(t)) * 255.0).round() as u8)
                }
                OverlayPhase::Exit { .. } => None,
            },
        };
        let scene_alpha = if self.shader_revealed {
            match phase {
                OverlayPhase::Hold => {
                    let fade = crate::scene::Easing::OutCubic.apply(span(
                        hold_elapsed_ms,
                        SHADER_HOLD_REVEAL_MS,
                        SHADER_HOLD_REVEAL_MS + SHADER_REVEAL_FADE_MS,
                    ));
                    1.0 - fade
                }
                OverlayPhase::BarClear { .. } | OverlayPhase::Exit { .. } => 0.0,
                OverlayPhase::Enter { .. } => 1.0,
            }
        } else {
            1.0
        };
        let opaque_phase = matches!(phase, OverlayPhase::Hold)
            || matches!(phase, OverlayPhase::BarClear { t } if t < 0.80);
        let opaque = self.spec.scene.opaque_during_hold
            && !self.shader_revealed
            && (state.style.background >> 24 == 255)
            && opaque_phase;
        let exit_unlocked = matches!(
            phase,
            OverlayPhase::Exit { t } if t >= self.spec.scene.input_unlock_at
        );
        let mut policy = ReloadOverlayReplacement::passthrough().with_keep_alive(!done);
        policy.opaque = opaque;
        policy.block_input = self.spec.scene.block_input
            && self.cause != ReloadOverlayCause::ShaderCompile
            && !done
            && !exit_unlocked;
        let stalled_ms = if matches!(phase, OverlayPhase::Hold) {
            self.progress_stalled_ms
        } else {
            0.0
        };
        StepOutput {
            phase,
            progress,
            bar_alpha,
            scene_alpha,
            hold_elapsed_ms,
            elapsed_total_ms: elapsed_ms,
            stalled_ms,
            policy,
            #[cfg(test)]
            done,
        }
    }
}

pub fn cause_to_context(cause: ReloadOverlayCause) -> TransitionContext {
    match cause {
        ReloadOverlayCause::ResourceReload => TransitionContext::Reload,
        ReloadOverlayCause::ShaderCompile => TransitionContext::Shader,
        ReloadOverlayCause::Preview => TransitionContext::Preview,
        _ => TransitionContext::Reload,
    }
}
