//! Universal one-shot & action animation playback (`RemoteActionAnimPlayer`) for cloned remote
//! avatars, covering 100% of `Proto.Operation::PlayAnimation` (`0x888690`) and
//! `Proto.Character::PlayAnimationCoro` (`0x745350`) gameplay animations (pickup, drop, equip,
//! unlock, tie/untie, gag, struggle, recoil, hit reactions, ragdoll getup) with zero Unity
//! coroutines or DOTween allocations.

use crate::protocol::{AnimEventKind, CharacterAnimEventData, dequantize_unit_u8};
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject};
use fots_modloader_sdk::generated::{offsets, types};
use fots_modloader_sdk::il2cpp::{CachedMethod, CachedRvaMethod, Il2CppString, read_field};
use fots_modloader_sdk::unity::is_unity_object_alive;

/// Verified Animator RVAs for universal one-shot & operation action replay (`#128`).
pub const RVA_ANIMATOR_GET_LAYER_INDEX: usize = 0x2AD9270;
pub const RVA_ANIMATOR_PLAY_STATE_LAYER: usize = 0x2AD9930;
pub const RVA_ANIMATOR_SET_INTEGER_STRING: usize = 0x2ADA080; // ICF-shared: resolve by exact name!
pub const RVA_ANIMATOR_SET_BOOL_STRING: usize = 0x2AD9AD0; // ICF-shared: resolve by exact name!
const RVA_ANIMATOR_SET_LAYER_WEIGHT: usize = 0x2ADA0E0;

/// Maximum hold duration (seconds) before an unclosed operation layer safely fades out to `0.0`.
pub const MAX_ACTION_HOLD_SECS: f32 = 12.0;

static METHOD_ANIMATOR_GET_LAYER_INDEX: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"GetLayerIndex\0",
    1,
    RVA_ANIMATOR_GET_LAYER_INDEX,
    "UnityEngine.Animator::GetLayerIndex",
);
static METHOD_ANIMATOR_PLAY: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"Play\0",
    2,
    RVA_ANIMATOR_PLAY_STATE_LAYER,
    "UnityEngine.Animator::Play(string,int)",
);
static METHOD_ANIMATOR_SET_LAYER_WEIGHT: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"SetLayerWeight\0",
    2,
    RVA_ANIMATOR_SET_LAYER_WEIGHT,
    "UnityEngine.Animator::SetLayerWeight",
);
// ICF-shared (`0x2ADA080` / `0x2AD9AD0`): resolve strictly by exact method name + arity!
static METHOD_ANIMATOR_SET_INTEGER_STR: CachedMethod = CachedMethod::new(
    types::unity_engine::ANIMATOR,
    b"SetIntegerString\0",
    2,
    "UnityEngine.Animator::SetIntegerString",
);
static METHOD_ANIMATOR_SET_BOOL_STR: CachedMethod = CachedMethod::new(
    types::unity_engine::ANIMATOR,
    b"SetBoolString\0",
    2,
    "UnityEngine.Animator::SetBoolString",
);

/// Canonical action animation layers (`Operation`/`Single`/`Hit` x `FullBody`/`LowerBody`/`UpperBody`).
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ActionLayerSlot {
    OperationFullBody = 0,
    OperationLowerBody = 1,
    OperationUpperBody = 2,
    SingleFullBody = 3,
    SingleLowerBody = 4,
    SingleUpperBody = 5,
    HitFullBody = 6,
    HitLowerBody = 7,
    HitUpperBody = 8,
}

impl ActionLayerSlot {
    pub const COUNT: usize = 9;

    pub const ALL: [Self; Self::COUNT] = [
        Self::OperationFullBody,
        Self::OperationLowerBody,
        Self::OperationUpperBody,
        Self::SingleFullBody,
        Self::SingleLowerBody,
        Self::SingleUpperBody,
        Self::HitFullBody,
        Self::HitLowerBody,
        Self::HitUpperBody,
    ];

    /// Resolve a layer slot from `(AnimEventKind, layer_suffix)` (`0=FullBody`, `10=LowerBody`, `20=UpperBody`).
    pub const fn from_event(kind: AnimEventKind, layer_suffix: u8) -> Option<Self> {
        let suffix_idx = match layer_suffix {
            0 => 0,
            10 => 1,
            20 => 2,
            _ => return None,
        };
        let prefix_base = match kind {
            AnimEventKind::Operation { .. } | AnimEventKind::OneShot { layer_prefix: 2 } => 0,
            AnimEventKind::OneShot { layer_prefix: 0 } => 3,
            AnimEventKind::OneShot { layer_prefix: 1 } => 6,
            AnimEventKind::OneShot { .. } => return None,
        };
        Some(Self::ALL[prefix_base + suffix_idx])
    }

    /// Canonical Unity Animator layer name (`"OperationUpperBody"`, `"SingleFullBody"`, etc.).
    pub const fn layer_name(self) -> &'static str {
        match self {
            Self::OperationFullBody => "OperationFullBody",
            Self::OperationLowerBody => "OperationLowerBody",
            Self::OperationUpperBody => "OperationUpperBody",
            Self::SingleFullBody => "SingleFullBody",
            Self::SingleLowerBody => "SingleLowerBody",
            Self::SingleUpperBody => "SingleUpperBody",
            Self::HitFullBody => "HitFullBody",
            Self::HitLowerBody => "HitLowerBody",
            Self::HitUpperBody => "HitUpperBody",
        }
    }

    pub const fn phase_param_name(self) -> Option<&'static str> {
        match self {
            Self::OperationFullBody => Some("OperationFullBodyPhase"),
            Self::OperationLowerBody => Some("OperationLowerBodyPhase"),
            Self::OperationUpperBody => Some("OperationUpperBodyPhase"),
            _ => None,
        }
    }

    pub const fn mirror_param_name(self) -> Option<&'static str> {
        match self {
            Self::OperationFullBody => Some("OperationFullBodyMirror"),
            Self::OperationLowerBody => Some("OperationLowerBodyMirror"),
            Self::OperationUpperBody => Some("OperationUpperBodyMirror"),
            _ => None,
        }
    }
}

/// Format the fully qualified Animator state path (`"<LayerName>.<state_name>"`).
pub fn format_action_state_path(slot: ActionLayerSlot, state_name: &str) -> String {
    let trimmed = state_name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains('.') {
        trimmed.to_string()
    } else {
        format!("{}.{trimmed}", slot.layer_name())
    }
}

/// Lifecycle phase of a single action animation layer track.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub enum ActionAnimPhase {
    #[default]
    Idle,
    FadeIn,
    Hold,
    WaitFadeOut,
    FadeOut,
}

/// Queued Animator commands emitted when a `CharacterAnimEventData` arrives.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PendingActionCmd {
    pub set_phase: Option<i32>,
    pub set_mirror: Option<bool>,
    pub play_state: Option<String>,
}

/// Per-layer weight tween & command state.
#[derive(Debug, Clone, Default)]
pub struct ActionLayerTrack {
    pub phase: ActionAnimPhase,
    pub target_weight: f32,
    pub current_weight: f32,
    pub ease_in: f32,
    pub hold_remaining: f32,
    pub ease_out: f32,
    pub dirty_weight: bool,
    pub pending_cmd: Option<PendingActionCmd>,
}

/// Per-frame output for one action layer slot.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionAnimStepOutput {
    pub slot: ActionLayerSlot,
    pub cmd: Option<PendingActionCmd>,
    pub layer_weight: Option<f32>,
}

/// Deterministic Rust action-animation player for all 9 `Operation`/`Single`/`Hit` Animator layers.
#[derive(Debug, Clone)]
pub struct RemoteActionAnimPlayer {
    tracks: [ActionLayerTrack; ActionLayerSlot::COUNT],
    cached_animator_ptr: usize,
    layer_indices: [Option<i32>; ActionLayerSlot::COUNT],
    pub received_count: u32,
}

impl Default for RemoteActionAnimPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteActionAnimPlayer {
    pub fn new() -> Self {
        Self {
            tracks: core::array::from_fn(|_| ActionLayerTrack::default()),
            cached_animator_ptr: 0,
            layer_indices: [None; ActionLayerSlot::COUNT],
            received_count: 0,
        }
    }

    pub fn track(&self, slot: ActionLayerSlot) -> &ActionLayerTrack {
        &self.tracks[slot as usize]
    }

    /// Enqueue a received `CharacterAnimEventData` into its canonical Animator layer track.
    pub fn apply_event(&mut self, ev: &CharacterAnimEventData) -> bool {
        let Some(slot) = ActionLayerSlot::from_event(ev.kind, ev.layer_suffix) else {
            return false;
        };
        let target_w = dequantize_unit_u8(ev.layer_weight).clamp(0.0, 1.0);
        let ease_in = (f32::from(ev.ease_in_ms) / 1000.0).clamp(0.0, 5.0);
        let ease_out = (f32::from(ev.ease_out_ms) / 1000.0).clamp(0.0, 5.0);
        let duration = (f32::from(ev.duration_ms) / 1000.0).clamp(0.0, MAX_ACTION_HOLD_SECS);
        let state_path = format_action_state_path(slot, &ev.state_name);

        let track = &mut self.tracks[slot as usize];
        match ev.kind {
            AnimEventKind::Operation { phase, mirror } => match phase {
                1 => {
                    if state_path.is_empty() {
                        return false;
                    }
                    track.target_weight = if target_w > 0.0 { target_w } else { 1.0 };
                    track.ease_in = ease_in;
                    track.ease_out = ease_out;
                    track.hold_remaining = MAX_ACTION_HOLD_SECS;
                    track.dirty_weight = true;
                    track.pending_cmd = Some(PendingActionCmd {
                        set_phase: Some(0),
                        set_mirror: Some(mirror),
                        play_state: Some(state_path),
                    });
                    if ease_in <= 1e-4 {
                        track.current_weight = track.target_weight;
                        track.phase = ActionAnimPhase::Hold;
                    } else {
                        track.phase = ActionAnimPhase::FadeIn;
                    }
                }
                2 => {
                    let play_if_idle =
                        if track.phase == ActionAnimPhase::Idle && !state_path.is_empty() {
                            track.target_weight = if target_w > 0.0 { target_w } else { 1.0 };
                            track.current_weight = track.target_weight;
                            track.ease_out = ease_out;
                            track.phase = ActionAnimPhase::Hold;
                            track.dirty_weight = true;
                            Some(state_path)
                        } else {
                            None
                        };
                    track.hold_remaining = MAX_ACTION_HOLD_SECS;
                    let cmd = track
                        .pending_cmd
                        .get_or_insert_with(PendingActionCmd::default);
                    cmd.set_phase = Some(1);
                    if play_if_idle.is_some() {
                        cmd.set_mirror = Some(mirror);
                        cmd.play_state = play_if_idle;
                    }
                }
                3 => {
                    let cmd = track
                        .pending_cmd
                        .get_or_insert_with(PendingActionCmd::default);
                    cmd.set_phase = Some(2);
                    if ease_out > 0.0 {
                        track.ease_out = ease_out;
                    }
                    let wait = (duration - track.ease_out).max(0.0);
                    if track.phase == ActionAnimPhase::Idle && track.current_weight <= 1e-4 {
                        // Already idle; still deliver phase=2 command cleanly.
                    } else if wait <= 1e-4 {
                        track.phase = ActionAnimPhase::FadeOut;
                        track.dirty_weight = true;
                    } else {
                        track.hold_remaining = wait.min(MAX_ACTION_HOLD_SECS);
                        track.phase = ActionAnimPhase::WaitFadeOut;
                    }
                }
                _ => return false,
            },
            AnimEventKind::OneShot { .. } => {
                if state_path.is_empty() {
                    return false;
                }
                track.target_weight = if target_w > 0.0 { target_w } else { 1.0 };
                track.ease_in = ease_in;
                track.ease_out = ease_out;
                let hold = if duration > 0.0 {
                    (duration - ease_in - ease_out).max(0.0)
                } else {
                    0.5
                };
                track.hold_remaining = hold.min(MAX_ACTION_HOLD_SECS);
                track.dirty_weight = true;
                track.pending_cmd = Some(PendingActionCmd {
                    set_phase: None,
                    set_mirror: None,
                    play_state: Some(state_path),
                });
                if ease_in <= 1e-4 {
                    track.current_weight = track.target_weight;
                    track.phase = if track.hold_remaining <= 1e-4 {
                        ActionAnimPhase::FadeOut
                    } else {
                        ActionAnimPhase::WaitFadeOut
                    };
                } else {
                    track.phase = ActionAnimPhase::FadeIn;
                }
            }
        }

        self.received_count = self.received_count.saturating_add(1);
        true
    }

    /// Clear all active action layers back to `0.0` (e.g. when entering ragdoll `control_mode != 0`).
    pub fn clear_for_ragdoll(&mut self) -> Vec<(ActionLayerSlot, f32)> {
        let mut cleared = Vec::new();
        for slot in ActionLayerSlot::ALL {
            let track = &mut self.tracks[slot as usize];
            if track.phase != ActionAnimPhase::Idle || track.current_weight > 0.0 {
                track.phase = ActionAnimPhase::Idle;
                track.current_weight = 0.0;
                track.hold_remaining = 0.0;
                track.dirty_weight = false;
                track.pending_cmd = None;
                cleared.push((slot, 0.0));
            }
        }
        cleared
    }

    /// Advance all 9 tracks by `dt_secs` and return any Animator commands / weight updates to apply.
    pub fn step(&mut self, dt_secs: f32) -> Vec<ActionAnimStepOutput> {
        let dt = dt_secs.clamp(0.0, 0.25);
        let mut out = Vec::new();

        for slot in ActionLayerSlot::ALL {
            let track = &mut self.tracks[slot as usize];
            let cmd = track.pending_cmd.take();

            match track.phase {
                ActionAnimPhase::Idle => {}
                ActionAnimPhase::FadeIn => {
                    let rate = if track.ease_in > 1e-4 {
                        track.target_weight / track.ease_in
                    } else {
                        f32::INFINITY
                    };
                    track.current_weight =
                        (track.current_weight + rate * dt).min(track.target_weight);
                    track.dirty_weight = true;
                    if track.current_weight >= track.target_weight - 1e-4 {
                        track.current_weight = track.target_weight;
                        track.phase = if slot.phase_param_name().is_some() {
                            ActionAnimPhase::Hold
                        } else if track.hold_remaining <= 1e-4 {
                            ActionAnimPhase::FadeOut
                        } else {
                            ActionAnimPhase::WaitFadeOut
                        };
                    }
                }
                ActionAnimPhase::Hold | ActionAnimPhase::WaitFadeOut => {
                    track.hold_remaining -= dt;
                    if track.hold_remaining <= 0.0 {
                        track.hold_remaining = 0.0;
                        track.phase = ActionAnimPhase::FadeOut;
                        track.dirty_weight = true;
                    }
                }
                ActionAnimPhase::FadeOut => {
                    if track.ease_out <= 1e-4 {
                        track.current_weight = 0.0;
                    } else {
                        let rate = track.target_weight.max(0.1) / track.ease_out;
                        track.current_weight = (track.current_weight - rate * dt).max(0.0);
                    }
                    track.dirty_weight = true;
                    if track.current_weight <= 1e-4 {
                        track.current_weight = 0.0;
                        track.phase = ActionAnimPhase::Idle;
                    }
                }
            }

            let layer_weight = if track.dirty_weight {
                track.dirty_weight = false;
                Some(track.current_weight.clamp(0.0, 1.0))
            } else {
                None
            };

            if cmd.is_some() || layer_weight.is_some() {
                out.push(ActionAnimStepOutput {
                    slot,
                    cmd,
                    layer_weight,
                });
            }
        }

        out
    }

    unsafe fn resolve_layer_index(
        &mut self,
        animator: *mut Il2CppObject,
        slot: ActionLayerSlot,
    ) -> Option<i32> {
        unsafe {
            let addr = animator as usize;
            if self.cached_animator_ptr != addr {
                self.cached_animator_ptr = addr;
                self.layer_indices = [None; ActionLayerSlot::COUNT];
            }
            if let Some(idx) = self.layer_indices[slot as usize] {
                return (idx >= 0).then_some(idx);
            }
            let name_il = Il2CppString::new(slot.layer_name()).ok()?;
            let idx = METHOD_ANIMATOR_GET_LAYER_INDEX
                .call1_unbox::<i32, _>(animator, name_il)
                .unwrap_or(-1);
            self.layer_indices[slot as usize] = Some(idx);
            (idx >= 0).then_some(idx)
        }
    }

    /// Step this player and apply Animator calls onto `clone_char.animator` (refusing to touch
    /// `local_anim`). Clears active layers cleanly when `control_mode != 0`.
    ///
    /// # Safety
    /// Must be called on the Unity main thread with a live `clone_char`.
    pub unsafe fn tick_on_character(
        &mut self,
        clone_char: *mut Il2CppObject,
        local_anim: *mut Il2CppObject,
        control_mode: u8,
        dt_secs: f32,
    ) {
        unsafe {
            if !is_unity_object_alive(clone_char) || Il2CppApi::get().is_none() {
                return;
            }
            let animator: *mut Il2CppObject =
                read_field(clone_char, offsets::proto::character::instance::ANIMATOR);
            if !is_unity_object_alive(animator) || (!local_anim.is_null() && animator == local_anim)
            {
                return;
            }

            if control_mode != 0 {
                for (slot, mut zero) in self.clear_for_ragdoll() {
                    if let Some(mut layer_idx) = self.resolve_layer_index(animator, slot) {
                        let _ = METHOD_ANIMATOR_SET_LAYER_WEIGHT.call2(
                            animator,
                            &mut layer_idx,
                            &mut zero,
                        );
                    }
                }
                return;
            }

            for item in self.step(dt_secs) {
                let Some(mut layer_idx) = self.resolve_layer_index(animator, item.slot) else {
                    continue;
                };
                if let Some(cmd) = item.cmd {
                    if let (Some(param_name), Some(mut phase_val)) =
                        (item.slot.phase_param_name(), cmd.set_phase)
                        && let Ok(p_il) = Il2CppString::new(param_name)
                    {
                        let _ =
                            METHOD_ANIMATOR_SET_INTEGER_STR.call2(animator, p_il, &mut phase_val);
                    }
                    if let (Some(param_name), Some(mirror_val)) =
                        (item.slot.mirror_param_name(), cmd.set_mirror)
                        && let Ok(p_il) = Il2CppString::new(param_name)
                    {
                        let mut m_u8 = u8::from(mirror_val);
                        let _ = METHOD_ANIMATOR_SET_BOOL_STR.call2(animator, p_il, &mut m_u8);
                    }
                    if let Some(state_path) = cmd.play_state
                        && let Ok(s_il) = Il2CppString::new(&state_path)
                    {
                        let _ = METHOD_ANIMATOR_PLAY.call2(animator, s_il, &mut layer_idx);
                    }
                }
                if let Some(mut w) = item.layer_weight {
                    let _ =
                        METHOD_ANIMATOR_SET_LAYER_WEIGHT.call2(animator, &mut layer_idx, &mut w);
                }
            }
        }
    }
}
