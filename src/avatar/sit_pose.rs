//! Bed / chair furniture sustained `"Sit"` Animator layer pose sampling and remote clone
//! playback (`#428` §2 / `#430`).
//!
//! Safety invariants:
//! - Reads `localChar.sittingOn (+0xCF0)` -> `Sittable::GetCurrentConfig()` (`0x8C6160`) /
//!   `GetCurrentTemplate()` (`0x8C6220`) without ever binding `clone_char` into `Sittable.character`.
//! - Drives `clone_char`'s `"Sit"` Animator layer weight and `Proto.Sittable`'s 6 static hashes
//!   strictly on the Unity main thread via `il2cpp_runtime_invoke`.

use crate::avatar::action_anim::RVA_ANIMATOR_GET_LAYER_INDEX;
use crate::avatar::expressions::{RVA_ANIMATOR_SET_INTEGER_ID, RVA_ANIMATOR_SET_LAYER_WEIGHT};
use crate::avatar::peer_actions::OFFSET_CHARACTER_SITTING_ON;
use crate::game_sync::METHOD_ANIMATOR_SET_FLOAT_ID;
use crate::protocol::CharacterSitState;
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject};
use fots_modloader_sdk::generated::{TypeMeta, types};
use fots_modloader_sdk::il2cpp::{CachedRvaMethod, Il2CppArray, read_field, resolve_class};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{create_il2cpp_string, is_unity_object_alive};
use std::sync::{Mutex, OnceLock};

/// Verified `Proto.Sittable` metadata (`dump.cs` TypeDefIndex 2632).
pub const TYPE_PROTO_SITTABLE: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "Sittable",
    typedef_index: 2632,
};

/// Verified `Proto.Sittable`, `Sittable.Config`, and `SitTemplate` field offsets (`dump.cs`).
pub const OFFSET_SITTABLE_VARIATIONS: usize = 0x3C0;
pub const OFFSET_SITTABLE_SPEED_FACTOR: usize = 0x3D4;
pub const OFFSET_SITTABLE_CONFIG_TEMPLATE: usize = 0x20;
pub const OFFSET_SITTABLE_CONFIG_MIRROR: usize = 0x58;
pub const OFFSET_SITTABLE_CONFIG_SPEED: usize = 0x5C;
pub const OFFSET_SIT_TEMPLATE_SITTING_ID: usize = 0x20;

/// Verified non-ICF (`count=1`) `Proto.Sittable` query RVAs and invoke-only `UnityEngine.Animator`
/// parameter-writer RVAs (`dump.cs`).
pub const RVA_SITTABLE_GET_CURRENT_CONFIG: usize = 0x8C6160;
pub const RVA_SITTABLE_GET_CURRENT_TEMPLATE: usize = 0x8C6220;
pub const RVA_ANIMATOR_SET_BOOL_ID: usize = 0x2AD9A70;
pub const RVA_ANIMATOR_SET_TRIGGER_ID: usize = 0x2ADA310;

static METHOD_SITTABLE_GET_CURRENT_CONFIG: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_PROTO_SITTABLE,
    b"GetCurrentConfig\0",
    0,
    RVA_SITTABLE_GET_CURRENT_CONFIG,
    "Proto.Sittable::GetCurrentConfig",
);
static METHOD_SITTABLE_GET_CURRENT_TEMPLATE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_PROTO_SITTABLE,
    b"GetCurrentTemplate\0",
    0,
    RVA_SITTABLE_GET_CURRENT_TEMPLATE,
    "Proto.Sittable::GetCurrentTemplate",
);
static METHOD_ANIMATOR_GET_LAYER_INDEX_SIT: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"GetLayerIndex\0",
    1,
    RVA_ANIMATOR_GET_LAYER_INDEX,
    "UnityEngine.Animator::GetLayerIndex",
);
static METHOD_ANIMATOR_SET_LAYER_WEIGHT_SIT: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"SetLayerWeight\0",
    2,
    RVA_ANIMATOR_SET_LAYER_WEIGHT,
    "UnityEngine.Animator::SetLayerWeight",
);
static METHOD_ANIMATOR_SET_INTEGER_ID_SIT: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"SetInteger\0",
    2,
    RVA_ANIMATOR_SET_INTEGER_ID,
    "UnityEngine.Animator::SetInteger(int, int)",
);
static METHOD_ANIMATOR_SET_BOOL_ID_SIT: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"SetBool\0",
    2,
    RVA_ANIMATOR_SET_BOOL_ID,
    "UnityEngine.Animator::SetBool(int, bool)",
);
static METHOD_ANIMATOR_SET_TRIGGER_ID_SIT: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"SetTrigger\0",
    1,
    RVA_ANIMATOR_SET_TRIGGER_ID,
    "UnityEngine.Animator::SetTrigger(int)",
);

#[derive(Debug, Clone, Copy)]
struct SittableAnimatorHashes {
    trigger: i32,
    id: i32,
    speed: i32,
    mirror: i32,
    vars: [i32; 3],
}

static CACHED_SIT_HASHES: OnceLock<SittableAnimatorHashes> = OnceLock::new();
static SIT_LAYER_INDEX_CACHE: Mutex<[(usize, i32); 8]> = Mutex::new([(0, -1); 8]);

unsafe fn read_sittable_static_i32(
    api: &Il2CppApi,
    klass: *mut fots_modloader_il2cpp::Il2CppClass,
    name: &core::ffi::CStr,
) -> i32 {
    unsafe {
        let field = (api.il2cpp_class_get_field_from_name)(klass, name.as_ptr());
        if field.is_null() {
            return 0;
        }
        let mut val: i32 = 0;
        (api.il2cpp_field_static_get_value)(field, (&mut val as *mut i32).cast::<c_void>());
        val
    }
}

unsafe fn read_sittable_animator_hashes() -> Option<SittableAnimatorHashes> {
    unsafe {
        if let Some(&cached) = CACHED_SIT_HASHES.get() {
            return Some(cached);
        }
        let api = Il2CppApi::get()?;
        let klass = resolve_class(TYPE_PROTO_SITTABLE).ok()?;
        let trigger = read_sittable_static_i32(api, klass, c"HashSittingTrigger");
        let id = read_sittable_static_i32(api, klass, c"HashSittingId");
        let speed = read_sittable_static_i32(api, klass, c"HashSittingSpeed");
        let mirror = read_sittable_static_i32(api, klass, c"HashSittingMirror");
        if id == 0 {
            return None;
        }

        let mut vars = [0i32; 3];
        let vars_field = (api.il2cpp_class_get_field_from_name)(klass, c"HashSittingVars".as_ptr());
        if !vars_field.is_null() {
            let mut arr_ptr: *mut Il2CppObject = core::ptr::null_mut();
            (api.il2cpp_field_static_get_value)(
                vars_field,
                (&mut arr_ptr as *mut *mut Il2CppObject).cast::<c_void>(),
            );
            if let Some(arr) = Il2CppArray::<i32>::from_raw(arr_ptr) {
                for (slot, &h) in vars.iter_mut().zip(arr.as_slice().iter()) {
                    *slot = h;
                }
            }
        }

        let hashes = SittableAnimatorHashes {
            trigger,
            id,
            speed,
            mirror,
            vars,
        };
        let _ = CACHED_SIT_HASHES.set(hashes);
        Some(hashes)
    }
}

unsafe fn cached_sit_layer_index(animator: *mut Il2CppObject) -> i32 {
    unsafe {
        if !is_unity_object_alive(animator) {
            return -1;
        }
        let key = animator as usize;
        {
            let cache = SIT_LAYER_INDEX_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for &(ptr, idx) in cache.iter() {
                if ptr == key {
                    return idx;
                }
            }
        }

        let mut idx = -1i32;
        for candidate in ["Sit", "Sitting"] {
            if let Ok(name_str) = create_il2cpp_string(candidate)
                && let Ok(boxed) = METHOD_ANIMATOR_GET_LAYER_INDEX_SIT
                    .invoke_instance(animator, &mut il2cpp_args![name_str])
                && !boxed.is_null()
            {
                let found = read_field::<i32>(boxed, core::mem::size_of::<Il2CppObject>());
                if found >= 0 {
                    idx = found;
                    break;
                }
            }
        }

        if idx >= 0 {
            let mut cache = SIT_LAYER_INDEX_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let slot = cache.iter().position(|&(p, _)| p == 0).unwrap_or(0);
            cache[slot] = (key, idx);
        }
        idx
    }
}

/// Sample `local_char`'s active bed/chair `Proto.Sittable` posture state (`sittingOn +0xCF0` ->
/// `GetCurrentConfig()` / `GetCurrentTemplate()` + `variations +0x3C0`) for `Packet::CharacterSitSync`.
/// Returns `None` when not sitting or when `sittingId == 0`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn read_local_character_sit_state(
    local_char: *mut Il2CppObject,
) -> Option<CharacterSitState> {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return None;
        }
        let sitting_on: *mut Il2CppObject = read_field(local_char, OFFSET_CHARACTER_SITTING_ON);
        if !is_unity_object_alive(sitting_on) {
            return None;
        }

        let config = METHOD_SITTABLE_GET_CURRENT_CONFIG
            .call0(sitting_on)
            .ok()
            .filter(|p| !p.is_null());

        let tmpl = config
            .map(|cfg| read_field::<*mut Il2CppObject>(cfg, OFFSET_SITTABLE_CONFIG_TEMPLATE))
            .filter(|&t| is_unity_object_alive(t))
            .or_else(|| {
                METHOD_SITTABLE_GET_CURRENT_TEMPLATE
                    .call0(sitting_on)
                    .ok()
                    .filter(|&t| is_unity_object_alive(t))
            })?;

        let sitting_id: i32 = read_field(tmpl, OFFSET_SIT_TEMPLATE_SITTING_ID);
        if sitting_id == 0 {
            return None;
        }

        let (mirror, cfg_speed) = match config {
            Some(cfg) => {
                let m = read_field::<u8>(cfg, OFFSET_SITTABLE_CONFIG_MIRROR) != 0;
                let s = read_field::<f32>(cfg, OFFSET_SITTABLE_CONFIG_SPEED);
                (m, s)
            }
            None => (false, 1.0),
        };
        let speed_factor: f32 = read_field(sitting_on, OFFSET_SITTABLE_SPEED_FACTOR);
        let raw_speed = if cfg_speed.is_finite() && cfg_speed > 0.0 {
            cfg_speed
        } else {
            1.0
        } * if speed_factor.is_finite() && speed_factor > 0.0 {
            speed_factor
        } else {
            1.0
        };
        let speed = if raw_speed.is_finite() && raw_speed > 0.0 {
            raw_speed.clamp(0.05, 8.0)
        } else {
            1.0
        };

        let mut variations = [0.0f32; 3];
        let vars_ptr: *mut Il2CppObject = read_field(sitting_on, OFFSET_SITTABLE_VARIATIONS);
        if let Some(arr) = Il2CppArray::<f32>::from_raw(vars_ptr) {
            for (slot, &v) in variations.iter_mut().zip(arr.as_slice().iter()) {
                if v.is_finite() {
                    *slot = v;
                }
            }
        }

        Some(CharacterSitState {
            sitting_id,
            speed,
            mirror,
            variations,
        })
    }
}

/// Per-peer sustained furniture `"Sit"` Animator layer state stored in `RemoteAvatarRegistry`.
#[derive(Debug, Default, Clone, Copy)]
pub struct RemoteSitPoseState {
    pub target: Option<CharacterSitState>,
    pub last_applied_sitting_id: i32,
    pub sit_layer_active: bool,
}

/// Pure, unit-testable frame command produced for a remote clone's `"Sit"` Animator layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SitLayerStep {
    pub layer_weight: f32,
    pub sitting_id: i32,
    pub fire_trigger: bool,
    pub speed: f32,
    pub mirror: bool,
    pub variations: [f32; 3],
}

/// Pure state-transition helper computing the `"Sit"` layer weight, parameters, and whether
/// `HashSittingTrigger` must fire on this frame (`#428` §2 / `#430`).
pub fn compute_sit_layer_step(
    target: Option<CharacterSitState>,
    control_mode: u8,
    last_applied_sitting_id: i32,
) -> SitLayerStep {
    if control_mode == 0
        && let Some(sit) = target
        && sit.sitting_id != 0
    {
        let speed = if sit.speed.is_finite() && sit.speed > 0.0 {
            sit.speed.clamp(0.05, 8.0)
        } else {
            1.0
        };
        let variations = [
            if sit.variations[0].is_finite() {
                sit.variations[0]
            } else {
                0.0
            },
            if sit.variations[1].is_finite() {
                sit.variations[1]
            } else {
                0.0
            },
            if sit.variations[2].is_finite() {
                sit.variations[2]
            } else {
                0.0
            },
        ];
        return SitLayerStep {
            layer_weight: 1.0,
            sitting_id: sit.sitting_id,
            fire_trigger: sit.sitting_id != last_applied_sitting_id,
            speed,
            mirror: sit.mirror,
            variations,
        };
    }
    SitLayerStep {
        layer_weight: 0.0,
        sitting_id: 0,
        fire_trigger: false,
        speed: 1.0,
        mirror: false,
        variations: [0.0; 3],
    }
}

/// Apply the replicated furniture `"Sit"` Animator layer weight & parameters onto `animator`
/// right after `Character::UpdateAnimator` (`#428` §2 / `#430`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `clone_char` `Animator` distinct from `local_anim`.
pub(crate) unsafe fn drive_clone_sit_pose(
    animator: *mut Il2CppObject,
    control_mode: u8,
    state: &mut RemoteSitPoseState,
) {
    unsafe {
        let step =
            compute_sit_layer_step(state.target, control_mode, state.last_applied_sitting_id);
        if !state.sit_layer_active && step.sitting_id == 0 {
            state.last_applied_sitting_id = 0;
            return;
        }
        if !is_unity_object_alive(animator) {
            return;
        }

        let mut sit_layer = cached_sit_layer_index(animator);
        if sit_layer >= 0 {
            let mut weight = step.layer_weight;
            let _ =
                METHOD_ANIMATOR_SET_LAYER_WEIGHT_SIT.call2(animator, &mut sit_layer, &mut weight);
        }

        if let Some(hashes) = read_sittable_animator_hashes() {
            let mut h_id = hashes.id;
            let mut sit_id = step.sitting_id;
            let _ = METHOD_ANIMATOR_SET_INTEGER_ID_SIT.call2(animator, &mut h_id, &mut sit_id);

            if step.sitting_id != 0 {
                if hashes.speed != 0 {
                    let mut h_spd = hashes.speed;
                    let mut spd = step.speed;
                    let _ = METHOD_ANIMATOR_SET_FLOAT_ID
                        .invoke_instance(animator, &mut il2cpp_args![&mut h_spd, &mut spd]);
                }
                if hashes.mirror != 0 {
                    let mut h_mir = hashes.mirror;
                    let mut mir = u8::from(step.mirror);
                    let _ = METHOD_ANIMATOR_SET_BOOL_ID_SIT.call2(animator, &mut h_mir, &mut mir);
                }
                for (i, &h_var) in hashes.vars.iter().enumerate() {
                    if h_var != 0 {
                        let mut hv = h_var;
                        let mut val = step.variations[i];
                        let _ = METHOD_ANIMATOR_SET_FLOAT_ID
                            .invoke_instance(animator, &mut il2cpp_args![&mut hv, &mut val]);
                    }
                }
                if step.fire_trigger && hashes.trigger != 0 {
                    let mut h_trig = hashes.trigger;
                    let _ = METHOD_ANIMATOR_SET_TRIGGER_ID_SIT.call1(animator, &mut h_trig);
                }
            }
        }

        state.last_applied_sitting_id = step.sitting_id;
        state.sit_layer_active = step.layer_weight > 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn sit_pose_constants_and_state_transitions() {
        assert_eq!(TYPE_PROTO_SITTABLE.typedef_index, 2632);
        assert_eq!(OFFSET_SITTABLE_VARIATIONS, 0x3C0);
        assert_eq!(OFFSET_SITTABLE_SPEED_FACTOR, 0x3D4);
        assert_eq!(OFFSET_SITTABLE_CONFIG_TEMPLATE, 0x20);
        assert_eq!(OFFSET_SITTABLE_CONFIG_MIRROR, 0x58);
        assert_eq!(OFFSET_SITTABLE_CONFIG_SPEED, 0x5C);
        assert_eq!(OFFSET_SIT_TEMPLATE_SITTING_ID, 0x20);
        assert_eq!(RVA_SITTABLE_GET_CURRENT_CONFIG, 0x8C6160);
        assert_eq!(RVA_SITTABLE_GET_CURRENT_TEMPLATE, 0x8C6220);
        assert_eq!(RVA_ANIMATOR_SET_BOOL_ID, 0x2AD9A70);
        assert_eq!(RVA_ANIMATOR_SET_TRIGGER_ID, 0x2ADA310);

        // Standing -> lying on bed (id=14): weight 1.0 + trigger fired once.
        let bed = CharacterSitState {
            sitting_id: 14,
            speed: 1.2,
            mirror: true,
            variations: [0.5, -0.25, 0.0],
        };
        let s1 = compute_sit_layer_step(Some(bed), 0, 0);
        assert_eq!(s1.layer_weight, 1.0);
        assert_eq!(s1.sitting_id, 14);
        assert!(s1.fire_trigger);
        assert!(s1.mirror);
        assert!((s1.speed - 1.2).abs() < 1e-5);
        assert_eq!(s1.variations, [0.5, -0.25, 0.0]);

        // Subsequent frame with same sitting_id: holds layer weight 1.0 without re-firing trigger.
        let s2 = compute_sit_layer_step(Some(bed), 0, 14);
        assert_eq!(s2.layer_weight, 1.0);
        assert!(!s2.fire_trigger);

        // Changing pose config (14 -> 22): re-fires trigger.
        let pose2 = CharacterSitState {
            sitting_id: 22,
            speed: f32::NAN,
            mirror: false,
            variations: [f32::INFINITY, 0.3, 0.0],
        };
        let s3 = compute_sit_layer_step(Some(pose2), 0, 14);
        assert!(s3.fire_trigger);
        assert_eq!(s3.speed, 1.0);
        assert_eq!(s3.variations, [0.0, 0.3, 0.0]);

        // Ragdoll (control_mode != 0) or standing up (None) drops Sit weight to 0.0 and ID to 0.
        let s_rag = compute_sit_layer_step(Some(bed), 1, 22);
        assert_eq!(s_rag.layer_weight, 0.0);
        assert_eq!(s_rag.sitting_id, 0);
        assert!(!s_rag.fire_trigger);

        let s_stand = compute_sit_layer_step(None, 0, 22);
        assert_eq!(s_stand.layer_weight, 0.0);
        assert_eq!(s_stand.sitting_id, 0);
    }
}
