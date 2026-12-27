//! Phase B: Deterministic Rust `RemoteExpressionPlayer` driving `Animator::SetInteger`
//! (`0x2ADA030`) and `Animator::SetLayerWeight` (`0x2ADA0E0`) on cloned dummy avatars without
//! relying on disabled-`MonoBehaviour` Unity coroutines.

use crate::protocol::ExpressionAction;
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject};
use fots_modloader_sdk::generated::{offsets, types};
use fots_modloader_sdk::il2cpp::{
    CachedMethod, CachedRvaMethod, Il2CppString, read_field, resolve_class,
};
use fots_modloader_sdk::unity::is_unity_object_alive;
use std::sync::atomic::{AtomicI32, Ordering};

/// `Proto.BodyExpression.Type` discriminant values (`dump.cs`).
pub const TYPE_FACIAL_FULL: u8 = 2;
pub const TYPE_FACIAL_PARTIAL: u8 = 3;
pub const TYPE_VISEME: u8 = 4;
pub const TYPE_HEAD: u8 = 5;
pub const TYPE_BODY_FULL: u8 = 6;

/// Verified `Repository.ExpressionDescriptor` field offsets (`dump.cs` TypeDefIndex 2604).
pub const OFFSET_EXPR_DESC_ID: usize = 0x10;
pub const OFFSET_EXPR_DESC_MAX_WEIGHT_UNDER_VISEME: usize = 0x14;
pub const OFFSET_EXPR_DESC_FADE_IN: usize = 0x1C;
pub const OFFSET_EXPR_DESC_EXEC_DURATION: usize = 0x20;
pub const OFFSET_EXPR_DESC_FADE_OUT: usize = 0x24;

/// Verified `Proto.Character` private animator layer index offsets for the 5 expression tracks.
pub const OFFSET_LAYER_BODY_FULL: usize = 0xDC0;
pub const OFFSET_LAYER_FACIAL_FULL: usize = 0xDC4;
pub const OFFSET_LAYER_FACIAL_PARTIAL: usize = 0xDC8;
pub const OFFSET_LAYER_VISEME: usize = 0xDCC;
pub const OFFSET_LAYER_HEAD: usize = 0xDD0;

/// Verified RVAs for descriptor lookup and Animator driving (SetInteger is ICF-shared: invoke-only!).
pub const RVA_CHARACTER_GET_BODY_EXPRESSION_DESCRIPTOR: usize = 0x72EA40;
pub const RVA_ANIMATOR_SET_INTEGER_ID: usize = 0x2ADA030;
pub const RVA_ANIMATOR_SET_LAYER_WEIGHT: usize = 0x2ADA0E0;

static METHOD_GET_BODY_EXPRESSION_DESCRIPTOR: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetBodyExpressionDescriptor\0",
    2,
    RVA_CHARACTER_GET_BODY_EXPRESSION_DESCRIPTOR,
    "Proto.Character::GetBodyExpressionDescriptor",
);
// Note: `Animator::SetIntegerID` shares RVA 0x2ADA030 with `SetInteger(int, int)` via ICF,
// so resolve strictly by exact method name + arity via `CachedMethod::new` (never RVA scan).
static METHOD_ANIMATOR_SET_INTEGER_ID: CachedMethod = CachedMethod::new(
    types::unity_engine::ANIMATOR,
    b"SetIntegerID\0",
    2,
    "UnityEngine.Animator::SetIntegerID",
);
static METHOD_ANIMATOR_SET_LAYER_WEIGHT: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"SetLayerWeight\0",
    2,
    RVA_ANIMATOR_SET_LAYER_WEIGHT,
    "UnityEngine.Animator::SetLayerWeight",
);

static CACHED_HASH_FACIAL_FULL: AtomicI32 = AtomicI32::new(0);
static CACHED_HASH_FACIAL_PARTIAL: AtomicI32 = AtomicI32::new(0);
static CACHED_HASH_VISEME: AtomicI32 = AtomicI32::new(0);
static CACHED_HASH_HEAD: AtomicI32 = AtomicI32::new(0);
static CACHED_HASH_BODY_FULL: AtomicI32 = AtomicI32::new(0);

/// Channel index for each synced `Proto.BodyExpression.Type`.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ExpressionSlot {
    FacialFull = 0,
    FacialPartial = 1,
    Viseme = 2,
    Head = 3,
    BodyFull = 4,
}

impl ExpressionSlot {
    pub const ALL: [Self; 5] = [
        Self::FacialFull,
        Self::FacialPartial,
        Self::Viseme,
        Self::Head,
        Self::BodyFull,
    ];

    #[inline]
    pub const fn from_expr_type(expr_type: u8) -> Option<Self> {
        match expr_type {
            TYPE_FACIAL_FULL => Some(Self::FacialFull),
            TYPE_FACIAL_PARTIAL => Some(Self::FacialPartial),
            TYPE_VISEME => Some(Self::Viseme),
            TYPE_HEAD => Some(Self::Head),
            TYPE_BODY_FULL => Some(Self::BodyFull),
            _ => None,
        }
    }

    #[inline]
    pub const fn layer_field_offset(self) -> usize {
        match self {
            Self::FacialFull => OFFSET_LAYER_FACIAL_FULL,
            Self::FacialPartial => OFFSET_LAYER_FACIAL_PARTIAL,
            Self::Viseme => OFFSET_LAYER_VISEME,
            Self::Head => OFFSET_LAYER_HEAD,
            Self::BodyFull => OFFSET_LAYER_BODY_FULL,
        }
    }

    #[inline]
    const fn static_hash_meta(self) -> (&'static AtomicI32, &'static core::ffi::CStr) {
        match self {
            Self::FacialFull => (&CACHED_HASH_FACIAL_FULL, c"HashFacialFull"),
            Self::FacialPartial => (&CACHED_HASH_FACIAL_PARTIAL, c"HashFacialPartial"),
            Self::Viseme => (&CACHED_HASH_VISEME, c"HashViseme"),
            Self::Head => (&CACHED_HASH_HEAD, c"HashHead"),
            Self::BodyFull => (&CACHED_HASH_BODY_FULL, c"HashBodyFull"),
        }
    }
}

/// Resolved descriptor parameters extracted from `Repository.ExpressionDescriptor`.
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct ResolvedExpressionDesc {
    pub id: i32,
    pub max_weight_under_viseme: f32,
    pub default_fade_in: f32,
    pub default_exec_duration: f32,
    pub default_fade_out: f32,
}

/// Lifecycle phase of a single expression channel.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub enum ExpressionPhase {
    #[default]
    Idle,
    FadeIn,
    Hold,
    FadeOut,
}

/// Active state for one `BodyExpression` Animator layer track.
#[derive(Debug, Copy, Clone, Default)]
pub struct ExpressionTrack {
    pub expr_id: i32,
    pub priority: i32,
    pub target_weight: f32,
    pub current_weight: f32,
    pub fade_in: f32,
    pub hold_remaining: f32,
    pub fade_out: f32,
    pub max_weight_under_viseme: f32,
    pub phase: ExpressionPhase,
    pub dirty_id: bool,
    pub pulse_zero_before_id: bool,
    pub dirty_weight: bool,
}

/// Per-frame Animator output for a single expression channel.
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct ExpressionStepOutput {
    pub slot: ExpressionSlot,
    pub set_expr_id: Option<i32>,
    pub layer_weight: Option<f32>,
}

/// Deterministic Rust expression state machine driving `Animator::SetInteger` + `SetLayerWeight`
/// on cloned remote avatars (zero Unity coroutines required while `Character.enabled == false`).
#[derive(Debug, Clone)]
pub struct RemoteExpressionPlayer {
    tracks: [ExpressionTrack; 5],
}

impl Default for RemoteExpressionPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteExpressionPlayer {
    pub fn new() -> Self {
        Self {
            tracks: [ExpressionTrack::default(); 5],
        }
    }

    /// Clear all expression tracks cleanly (e.g. on peer unbind).
    pub fn clear(&mut self) {
        self.tracks = [ExpressionTrack::default(); 5];
    }

    /// Read current track state for `slot` (for diagnostics and unit tests).
    #[inline]
    pub fn track(&self, slot: ExpressionSlot) -> &ExpressionTrack {
        &self.tracks[slot as usize]
    }

    /// Start an already-resolved expression on `slot`, enforcing priority preemption.
    #[allow(clippy::too_many_arguments)]
    pub fn start_resolved(
        &mut self,
        slot: ExpressionSlot,
        desc: ResolvedExpressionDesc,
        priority: i32,
        weight: f32,
        fade_in: f32,
        exec_duration: f32,
        fade_out: f32,
    ) -> bool {
        let track = &mut self.tracks[slot as usize];
        let active_higher = matches!(track.phase, ExpressionPhase::FadeIn | ExpressionPhase::Hold)
            && priority < track.priority;
        if active_higher {
            return false;
        }

        let eff_weight = if weight.is_finite() && weight > 0.0 {
            weight.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let eff_fade_in = if fade_in.is_finite() && fade_in > 0.0 {
            fade_in
        } else {
            desc.default_fade_in.max(0.0)
        };
        let eff_exec = if exec_duration.is_finite() && exec_duration != 0.0 {
            exec_duration
        } else {
            desc.default_exec_duration
        };
        let eff_fade_out = if fade_out.is_finite() && fade_out > 0.0 {
            fade_out
        } else {
            desc.default_fade_out.max(0.0)
        };
        let max_under_viseme =
            if desc.max_weight_under_viseme.is_finite() && desc.max_weight_under_viseme > 0.0 {
                desc.max_weight_under_viseme.clamp(0.0, 1.0)
            } else {
                1.0
            };

        let prev_id = track.expr_id;
        let is_one_shot = (0.0..=1e-4).contains(&eff_exec);
        // Match vanilla `BodyExpression.<Start>d__13::MoveNext` (`0x785920` lines 59-70):
        // pulse `SetIntegerID(hash, 0)` on the start frame and apply `desc.id` on the next frame
        // when re-triggering the same ID or starting a one-shot (`eff_exec == 0.0`) so repeated
        // breathing/moaning/viseme cycles transition cleanly in the Animator state machine (`#606`).
        let needs_zero_pulse = desc.id != 0 && (prev_id == desc.id || is_one_shot);

        track.expr_id = desc.id;
        track.priority = priority;
        track.target_weight = eff_weight;
        track.fade_in = eff_fade_in;
        track.hold_remaining = eff_exec;
        track.fade_out = eff_fade_out;
        track.max_weight_under_viseme = max_under_viseme;
        track.dirty_id = true;
        track.pulse_zero_before_id = needs_zero_pulse;
        track.dirty_weight = true;

        if eff_fade_in <= 1e-4 {
            track.current_weight = eff_weight;
            track.phase = ExpressionPhase::Hold;
        } else {
            track.phase = ExpressionPhase::FadeIn;
        }
        true
    }

    /// Stop an active expression track on `expr_type`, ramping smoothly to `0.0`.
    pub fn stop_slot(&mut self, expr_type: u8, fade_out: f32) {
        let Some(slot) = ExpressionSlot::from_expr_type(expr_type) else {
            return;
        };
        let track = &mut self.tracks[slot as usize];
        if track.phase == ExpressionPhase::Idle {
            return;
        }
        if fade_out.is_finite() && fade_out >= 0.0 {
            track.fade_out = fade_out;
        }
        track.phase = ExpressionPhase::FadeOut;
        track.dirty_weight = true;
    }

    /// Resolve a descriptor on `clone_char` via `Character::GetBodyExpressionDescriptor` (`0x72EA40`)
    /// and start it in this player.
    ///
    /// # Safety
    /// Must be called on the Unity main thread with a live `Proto.Character`.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn start_named(
        &mut self,
        clone_char: *mut Il2CppObject,
        expr_type: u8,
        name: &str,
        priority: i32,
        weight: f32,
        fade_in: f32,
        exec_duration: f32,
        fade_out: f32,
    ) -> bool {
        unsafe {
            let Some(slot) = ExpressionSlot::from_expr_type(expr_type) else {
                return false;
            };
            let Some(desc) = resolve_expression_descriptor(clone_char, expr_type, name) else {
                return false;
            };
            self.start_resolved(
                slot,
                desc,
                priority,
                weight,
                fade_in,
                exec_duration,
                fade_out,
            )
        }
    }

    /// Apply a received [`ExpressionAction`] onto `clone_char`'s expression player.
    ///
    /// # Safety
    /// Must be called on the Unity main thread with a live `Proto.Character`.
    pub unsafe fn apply_action(
        &mut self,
        clone_char: *mut Il2CppObject,
        action: &ExpressionAction,
    ) -> bool {
        unsafe {
            match action {
                ExpressionAction::Start {
                    expr_type,
                    name,
                    priority,
                    weight,
                    fade_in,
                    exec_duration,
                    fade_out,
                } => self.start_named(
                    clone_char,
                    *expr_type,
                    name,
                    *priority,
                    *weight,
                    *fade_in,
                    *exec_duration,
                    *fade_out,
                ),
                ExpressionAction::Stop {
                    expr_type,
                    fade_out,
                } => {
                    self.stop_slot(*expr_type, *fade_out);
                    true
                }
            }
        }
    }

    /// Advance all 5 expression tracks by `dt_secs` and return the Animator updates to apply,
    /// including `FacialFull` weight ducking when `Viseme` layer weight `> 0.05`.
    pub fn step(&mut self, dt_secs: f32) -> [ExpressionStepOutput; 5] {
        let dt = dt_secs.clamp(0.0, 0.25);

        for slot in ExpressionSlot::ALL {
            let track = &mut self.tracks[slot as usize];
            match track.phase {
                ExpressionPhase::Idle => {}
                ExpressionPhase::FadeIn => {
                    let rate = if track.fade_in > 1e-4 {
                        track.target_weight / track.fade_in
                    } else {
                        f32::INFINITY
                    };
                    track.current_weight =
                        (track.current_weight + rate * dt).min(track.target_weight);
                    track.dirty_weight = true;
                    if track.current_weight >= track.target_weight - 1e-4 {
                        track.current_weight = track.target_weight;
                        track.phase = ExpressionPhase::Hold;
                    }
                }
                ExpressionPhase::Hold => {
                    if track.hold_remaining >= 0.0 {
                        track.hold_remaining -= dt;
                        if track.hold_remaining <= 0.0 {
                            track.phase = ExpressionPhase::FadeOut;
                            track.dirty_weight = true;
                        }
                    }
                }
                ExpressionPhase::FadeOut => {
                    if track.fade_out <= 1e-4 {
                        track.current_weight = 0.0;
                    } else {
                        let rate = track.target_weight.max(0.1) / track.fade_out;
                        track.current_weight = (track.current_weight - rate * dt).max(0.0);
                    }
                    track.dirty_weight = true;
                    if track.current_weight <= 1e-4 {
                        track.current_weight = 0.0;
                        track.priority = i32::MIN;
                        track.phase = ExpressionPhase::Idle;
                    }
                }
            }
        }

        let viseme_active = self.tracks[ExpressionSlot::Viseme as usize].current_weight > 0.05;
        let mut out = [ExpressionStepOutput {
            slot: ExpressionSlot::FacialFull,
            set_expr_id: None,
            layer_weight: None,
        }; 5];

        for slot in ExpressionSlot::ALL {
            let idx = slot as usize;
            let track = &mut self.tracks[idx];
            let set_expr_id = if track.pulse_zero_before_id {
                track.pulse_zero_before_id = false;
                Some(0)
            } else if track.dirty_id {
                track.dirty_id = false;
                Some(track.expr_id)
            } else {
                None
            };

            let mut eff_weight = track.current_weight;
            let ducked = slot == ExpressionSlot::FacialFull && viseme_active && eff_weight > 0.0;
            if ducked {
                eff_weight = eff_weight.min(track.max_weight_under_viseme);
            }

            let layer_weight =
                if track.dirty_weight || ducked || track.phase != ExpressionPhase::Idle {
                    track.dirty_weight = false;
                    Some(eff_weight.clamp(0.0, 1.0))
                } else {
                    None
                };

            out[idx] = ExpressionStepOutput {
                slot,
                set_expr_id,
                layer_weight,
            };
        }

        out
    }

    /// Step this player and apply any Animator parameter/weight updates to `clone_char`'s
    /// `Animator` (strictly refusing to touch `local_anim`).
    ///
    /// # Safety
    /// Must be called on the Unity main thread with a live `clone_char`.
    pub unsafe fn tick_on_character(
        &mut self,
        clone_char: *mut Il2CppObject,
        local_anim: *mut Il2CppObject,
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

            let steps = self.step(dt_secs);
            for item in steps {
                if let Some(mut expr_id) = item.set_expr_id
                    && let Some(mut hash) = read_expression_param_hash(item.slot)
                {
                    let _ = METHOD_ANIMATOR_SET_INTEGER_ID.call2(animator, &mut hash, &mut expr_id);
                }
                if let Some(mut weight) = item.layer_weight {
                    let mut layer_idx: i32 = read_field(clone_char, item.slot.layer_field_offset());
                    if layer_idx > 0 {
                        let _ = METHOD_ANIMATOR_SET_LAYER_WEIGHT.call2(
                            animator,
                            &mut layer_idx,
                            &mut weight,
                        );
                    }
                }
            }
        }
    }
}

unsafe fn read_expression_param_hash(slot: ExpressionSlot) -> Option<i32> {
    unsafe {
        let (cache, name) = slot.static_hash_meta();
        let cached = cache.load(Ordering::Acquire);
        if cached != 0 {
            return Some(cached);
        }
        let api = Il2CppApi::get()?;
        let klass = resolve_class(types::proto::CHARACTER).ok()?;
        let field = (api.il2cpp_class_get_field_from_name)(klass, name.as_ptr());
        if field.is_null() {
            return None;
        }
        let mut hash: i32 = 0;
        (api.il2cpp_field_static_get_value)(field, (&mut hash as *mut i32).cast::<c_void>());
        if hash != 0 {
            cache.store(hash, Ordering::Release);
            Some(hash)
        } else {
            None
        }
    }
}

/// Resolve `Repository.ExpressionDescriptor` on `character` for `(expr_type, name)`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn resolve_expression_descriptor(
    character: *mut Il2CppObject,
    expr_type: u8,
    name: &str,
) -> Option<ResolvedExpressionDesc> {
    unsafe {
        if !is_unity_object_alive(character) || name.trim().is_empty() {
            return None;
        }
        let name_str = Il2CppString::new(name.trim()).ok()?;
        let mut ty_i32 = i32::from(expr_type);
        let desc_ptr = METHOD_GET_BODY_EXPRESSION_DESCRIPTOR
            .call2(character, &mut ty_i32, name_str)
            .ok()?;
        if desc_ptr.is_null() {
            return None;
        }
        Some(ResolvedExpressionDesc {
            id: read_field(desc_ptr, OFFSET_EXPR_DESC_ID),
            max_weight_under_viseme: read_field(desc_ptr, OFFSET_EXPR_DESC_MAX_WEIGHT_UNDER_VISEME),
            default_fade_in: read_field(desc_ptr, OFFSET_EXPR_DESC_FADE_IN),
            default_exec_duration: read_field(desc_ptr, OFFSET_EXPR_DESC_EXEC_DURATION),
            default_fade_out: read_field(desc_ptr, OFFSET_EXPR_DESC_FADE_OUT),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_shot_and_same_id_retrigger_emit_one_frame_zero_pulse_before_expr_id() {
        let mut player = RemoteExpressionPlayer::new();
        let breath_desc = ResolvedExpressionDesc {
            id: 42,
            max_weight_under_viseme: 1.0,
            default_fade_in: 0.5,
            default_exec_duration: 0.0,
            default_fade_out: 0.25,
        };

        // One-shot (`exec_duration == 0.0`) pulses 0 on frame 1 and sets id=42 on frame 2.
        assert!(player.start_resolved(
            ExpressionSlot::FacialPartial,
            breath_desc,
            1,
            0.8,
            0.5,
            0.0,
            0.25,
        ));
        let f1 = player.step(0.016);
        assert_eq!(
            f1[ExpressionSlot::FacialPartial as usize].set_expr_id,
            Some(0)
        );
        let f2 = player.step(0.016);
        assert_eq!(
            f2[ExpressionSlot::FacialPartial as usize].set_expr_id,
            Some(42)
        );
        let f3 = player.step(0.016);
        assert_eq!(f3[ExpressionSlot::FacialPartial as usize].set_expr_id, None);

        // Sustained viseme (`exec_duration < 0.0`): first start sets id immediately, same-ID
        // re-trigger pulses 0 on frame 1 and id on frame 2.
        let viseme_desc = ResolvedExpressionDesc {
            id: 9,
            max_weight_under_viseme: 1.0,
            default_fade_in: 0.0,
            default_exec_duration: -1.0,
            default_fade_out: 0.05,
        };
        assert!(player.start_resolved(
            ExpressionSlot::Viseme,
            viseme_desc,
            10,
            1.0,
            0.0,
            -1.0,
            0.05,
        ));
        let v1 = player.step(0.016);
        assert_eq!(v1[ExpressionSlot::Viseme as usize].set_expr_id, Some(9));

        assert!(player.start_resolved(
            ExpressionSlot::Viseme,
            viseme_desc,
            10,
            1.0,
            0.0,
            -1.0,
            0.05,
        ));
        let v2 = player.step(0.016);
        assert_eq!(v2[ExpressionSlot::Viseme as usize].set_expr_id, Some(0));
        let v3 = player.step(0.016);
        assert_eq!(v3[ExpressionSlot::Viseme as usize].set_expr_id, Some(9));
    }
}
