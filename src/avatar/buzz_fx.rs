//! Cute 3D floating `"buzz.."` world-space `TMPro.TextMeshPro` effects emitted from a character's
//! center (hips/pelvis — NOT above the head!) whenever a worn `ItemEgg` changes active vibe mode
//! or intensity (`#577`).
//!
//! Completely independent of overhead RP speech bubbles so it never overwrites RP chat.

use crate::avatar::clone::OFFSET_CHARACTER_HAS_RAGDOLL;
use crate::avatar::leash::{RVA_GAME_OBJECT_ADD_COMPONENT_TYPE, RVA_GAME_OBJECT_CTOR_STRING};
use crate::avatar::pose::rotate_vec_by_quat;
use crate::avatar::puppet::read_character_ragdoll;
use crate::avatar::ragdoll_pose::{BONE_HIPS, RVA_ANIMATOR_GET_BONE_TRANSFORM};
use crate::game_sync::{METHOD_OBJECT_DESTROY, METHOD_OBJECT_DONT_DESTROY_ON_LOAD};
use crate::protocol::{NetQuat, NetVec3};
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject};
use fots_modloader_sdk::generated::{TypeMeta, offsets, rvas, types};
use fots_modloader_sdk::il2cpp::{CachedRvaMethod, GcHandle, read_field, resolve_class};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    Component, Transform, create_il2cpp_string, is_unity_object_alive,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Verified `Proto.RagdollController.hip` `Transform` offset (`dump.cs`, TypeDefIndex 2551).
pub const OFFSET_RAGDOLL_CONTROLLER_TF_HIP: usize = 0x40;

/// Verified `TMPro.TextMeshPro` & `TMPro.TMP_Text` metadata and RVAs (`dump.cs`).
pub const TYPE_TMPRO_TEXT_MESH_PRO: TypeMeta = TypeMeta {
    assembly: "Unity.TextMeshPro.dll",
    namespace: "TMPro",
    name: "TextMeshPro",
    typedef_index: 12747,
};
pub const TYPE_TMPRO_TMP_TEXT: TypeMeta = TypeMeta {
    assembly: "Unity.TextMeshPro.dll",
    namespace: "TMPro",
    name: "TMP_Text",
    typedef_index: 12886,
};
pub const RVA_TMP_TEXT_SET_TEXT: usize = 0x2A64E70;
pub const RVA_TMP_TEXT_SET_COLOR: usize = 0x2A63C00;
pub const RVA_TMP_TEXT_SET_ALPHA: usize = 0x2A63A60;
pub const RVA_TMP_TEXT_SET_FONT_SIZE: usize = 0x2A64210;
pub const RVA_TMP_TEXT_SET_FONT_STYLE: usize = 0x2A64280;
pub const RVA_TMP_TEXT_SET_ALIGNMENT: usize = 0x2A63A10;
pub const RVA_TMP_TEXT_SET_ENABLE_WORD_WRAPPING: usize = 0x2A63DB0;
pub const RVA_TMP_SET_SORTING_ORDER: usize = 0x2A22E10;

/// `TMPro.TextAlignmentOptions.Center` (`dump.cs` TypeDefIndex 12869).
pub const TMP_ALIGNMENT_CENTER: i32 = 514;
/// `TMPro.FontStyles.Italic` (`dump.cs` TypeDefIndex 12878).
pub const TMP_FONT_STYLE_ITALIC: i32 = 2;

/// Visual tuning constants (`#577`).
pub const BUZZ_FX_LIFETIME_SECS: f32 = 2.0;
pub const BUZZ_FX_RISE_M: f32 = 0.55;
pub const BUZZ_FX_SWAY_AMPLITUDE_M: f32 = 0.06;
pub const BUZZ_FX_SWAY_FREQ: f32 = 5.0;
pub const BUZZ_FX_JITTER_X_M: f32 = 0.12;
pub const BUZZ_FX_COLOR_R: f32 = 1.0;
pub const BUZZ_FX_COLOR_G: f32 = 0.72;
pub const BUZZ_FX_COLOR_B: f32 = 0.92;
pub const ZAP_FX_COLOR_R: f32 = 0.45;
pub const ZAP_FX_COLOR_G: f32 = 0.90;
pub const ZAP_FX_COLOR_B: f32 = 1.0;
const MAX_ACTIVE_BUZZ_FX: usize = 16;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct TmpColor {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

static METHOD_GO_CTOR_BUZZ: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::GAME_OBJECT,
    b".ctor\0",
    1,
    RVA_GAME_OBJECT_CTOR_STRING,
    "UnityEngine.GameObject::.ctor(string)",
);
static METHOD_GO_ADD_COMPONENT_BUZZ: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::GAME_OBJECT,
    b"AddComponent\0",
    1,
    RVA_GAME_OBJECT_ADD_COMPONENT_TYPE,
    "UnityEngine.GameObject::AddComponent(Type)",
);
static METHOD_ANIMATOR_GET_BONE_BUZZ: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"GetBoneTransform\0",
    1,
    RVA_ANIMATOR_GET_BONE_TRANSFORM,
    "UnityEngine.Animator::GetBoneTransform",
);
static METHOD_CAMERA_GET_MAIN_BUZZ: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::CAMERA,
    b"get_main\0",
    0,
    rvas::unity_engine::camera::GET_MAIN.rva,
    "UnityEngine.Camera::get_main",
);
static METHOD_TMP_SET_TEXT: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_TMPRO_TMP_TEXT,
    b"set_text\0",
    1,
    RVA_TMP_TEXT_SET_TEXT,
    "TMPro.TMP_Text::set_text",
);
static METHOD_TMP_SET_COLOR: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_TMPRO_TMP_TEXT,
    b"set_color\0",
    1,
    RVA_TMP_TEXT_SET_COLOR,
    "TMPro.TMP_Text::set_color",
);
static METHOD_TMP_SET_ALPHA: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_TMPRO_TMP_TEXT,
    b"set_alpha\0",
    1,
    RVA_TMP_TEXT_SET_ALPHA,
    "TMPro.TMP_Text::set_alpha",
);
static METHOD_TMP_SET_FONT_SIZE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_TMPRO_TMP_TEXT,
    b"set_fontSize\0",
    1,
    RVA_TMP_TEXT_SET_FONT_SIZE,
    "TMPro.TMP_Text::set_fontSize",
);
static METHOD_TMP_SET_FONT_STYLE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_TMPRO_TMP_TEXT,
    b"set_fontStyle\0",
    1,
    RVA_TMP_TEXT_SET_FONT_STYLE,
    "TMPro.TMP_Text::set_fontStyle",
);
static METHOD_TMP_SET_ALIGNMENT: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_TMPRO_TMP_TEXT,
    b"set_alignment\0",
    1,
    RVA_TMP_TEXT_SET_ALIGNMENT,
    "TMPro.TMP_Text::set_alignment",
);
static METHOD_TMP_SET_WORD_WRAPPING: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_TMPRO_TMP_TEXT,
    b"set_enableWordWrapping\0",
    1,
    RVA_TMP_TEXT_SET_ENABLE_WORD_WRAPPING,
    "TMPro.TMP_Text::set_enableWordWrapping",
);
static METHOD_TMP_SET_SORTING_ORDER: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_TMPRO_TEXT_MESH_PRO,
    b"set_sortingOrder\0",
    1,
    RVA_TMP_SET_SORTING_ORDER,
    "TMPro.TextMeshPro::set_sortingOrder",
);

/// Pure per-frame animation sample for a floating `"buzz.."` text particle (`#577`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BuzzFxSample {
    /// Smooth ease-out vertical rise (`0..=BUZZ_FX_RISE_M`).
    pub rise_y: f32,
    /// Gentle horizontal sinusoidal sway (`-BUZZ_FX_SWAY_AMPLITUDE_M..=BUZZ_FX_SWAY_AMPLITUDE_M`).
    pub sway_x: f32,
    /// Smooth alpha envelope (`0..=1`, fade-in `0..0.15`, hold `0.15..0.35`, fade-out `0.35..1.0`).
    pub alpha: f32,
}

/// Select cute floating text tier & subtle TMP world `fontSize` (~65% of speech bubble size)
/// scaled gently by active intensity (`#577`).
#[inline]
pub fn select_buzz_text_and_font_size(intensity: f32) -> (&'static str, f32) {
    let v = if intensity.is_finite() {
        intensity.max(0.0)
    } else {
        2.0
    };
    if v <= 1.5 {
        ("bzz..", 1.15)
    } else if v <= 3.5 {
        ("buzz..", 1.35)
    } else {
        ("bzzzz~", 1.55)
    }
}

/// Alternating subtle horizontal jitter (`±0.12 m`) so back-to-back spawns never overlap.
#[inline]
pub fn alternating_buzz_jitter_x(seq: u64) -> f32 {
    if seq.is_multiple_of(2) {
        BUZZ_FX_JITTER_X_M
    } else {
        -BUZZ_FX_JITTER_X_M
    }
}

/// Pure animation curve evaluation for a floating `"buzz.."` effect (`#577`).
///
/// Returns `None` once `elapsed_secs >= lifetime_secs` (ready for `Object::Destroy`).
pub fn compute_buzz_fx_sample(
    elapsed_secs: f32,
    lifetime_secs: f32,
    sway_sign: f32,
) -> Option<BuzzFxSample> {
    if !elapsed_secs.is_finite()
        || !lifetime_secs.is_finite()
        || lifetime_secs <= 0.0
        || elapsed_secs >= lifetime_secs
    {
        return None;
    }
    let t = (elapsed_secs / lifetime_secs).clamp(0.0, 1.0);
    let one_minus_t = 1.0 - t;
    let rise_y = BUZZ_FX_RISE_M * (1.0 - one_minus_t * one_minus_t);
    let sign = if sway_sign < 0.0 { -1.0 } else { 1.0 };
    let sway_x = (t * BUZZ_FX_SWAY_FREQ).sin() * BUZZ_FX_SWAY_AMPLITUDE_M * sign;
    let alpha = if t < 0.15 {
        (t / 0.15).clamp(0.0, 1.0)
    } else if t > 0.35 {
        (1.0 - (t - 0.35) / 0.65).clamp(0.0, 1.0)
    } else {
        1.0
    };
    Some(BuzzFxSample {
        rise_y,
        sway_x,
        alpha,
    })
}

struct ActiveBuzzFx {
    go: GcHandle<Il2CppObject>,
    tmp: GcHandle<Il2CppObject>,
    origin: NetVec3,
    jitter_x: f32,
    sway_sign: f32,
    elapsed_secs: f32,
    lifetime_secs: f32,
}

// Safety: Unity handles are touched exclusively on the Unity main thread.
unsafe impl Send for ActiveBuzzFx {}

static ACTIVE_BUZZ_FX: OnceLock<Mutex<Vec<ActiveBuzzFx>>> = OnceLock::new();
static BUZZ_SPAWN_SEQ: AtomicU64 = AtomicU64::new(0);

fn active_buzz_fx() -> &'static Mutex<Vec<ActiveBuzzFx>> {
    ACTIVE_BUZZ_FX.get_or_init(|| Mutex::new(Vec::new()))
}

unsafe fn destroy_buzz_fx(fx: ActiveBuzzFx) {
    unsafe {
        let go = fx.go.target();
        if is_unity_object_alive(go) {
            let _ = METHOD_OBJECT_DESTROY.invoke_static(&mut il2cpp_args![go]);
        }
        drop(fx.tmp);
        drop(fx.go);
    }
}

unsafe fn resolve_character_center_world_pos(
    character: *mut Il2CppObject,
    is_local: bool,
) -> Option<NetVec3> {
    unsafe {
        if !is_unity_object_alive(character) {
            return None;
        }
        let control_mode: i32 =
            read_field(character, offsets::proto::character::instance::CONTROL_MODE);
        let has_ragdoll: u8 = read_field(character, OFFSET_CHARACTER_HAS_RAGDOLL);
        if is_local && control_mode != 0 && has_ragdoll != 0 {
            let rc = read_character_ragdoll(character);
            if is_unity_object_alive(rc) {
                let hip_tf: *mut Il2CppObject = read_field(rc, OFFSET_RAGDOLL_CONTROLLER_TF_HIP);
                if is_unity_object_alive(hip_tf)
                    && let Some(pos) = Transform::position(hip_tf).map(NetVec3::from)
                    && pos.x.is_finite()
                    && pos.y.is_finite()
                    && pos.z.is_finite()
                {
                    return Some(pos);
                }
            }
        }

        let anim: *mut Il2CppObject =
            read_field(character, offsets::proto::character::instance::ANIMATOR);
        if is_unity_object_alive(anim) {
            let mut hips_bone = BONE_HIPS;
            if let Ok(tf) = METHOD_ANIMATOR_GET_BONE_BUZZ.call1(anim, &mut hips_bone)
                && is_unity_object_alive(tf)
                && let Some(pos) = Transform::position(tf).map(NetVec3::from)
                && pos.x.is_finite()
                && pos.y.is_finite()
                && pos.z.is_finite()
            {
                return Some(pos);
            }
        }

        let root_tf = Component::transform(character)?;
        let root = Transform::position(root_tf).map(NetVec3::from)?;
        (root.x.is_finite() && root.y.is_finite() && root.z.is_finite()).then_some(NetVec3::new(
            root.x,
            root.y + 0.90,
            root.z,
        ))
    }
}

unsafe fn read_main_camera_rotation() -> NetQuat {
    unsafe {
        METHOD_CAMERA_GET_MAIN_BUZZ
            .invoke_static(&mut [])
            .ok()
            .filter(|&c| is_unity_object_alive(c))
            .and_then(|c| Component::transform(c))
            .and_then(|tf| Transform::rotation(tf))
            .map(NetQuat::from)
            .unwrap_or(NetQuat::IDENTITY)
    }
}

/// Select cute floating zap text & font size scaled by shock power (`#583`).
#[inline]
pub fn select_zap_text_and_font_size(power: f32) -> (&'static str, f32) {
    let p = if power.is_finite() { power } else { 0.5 };
    if p >= 0.65 {
        ("ZAP!!", 1.55)
    } else {
        ("zap!", 1.30)
    }
}

/// Spawn a cute floating `"bzz.."` / `"buzz.."` / `"bzzzz~"` 3D `TextMeshPro` particle rising
/// from `character`'s center (hips/pelvis, NOT head, `#577`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn spawn_buzz_fx_for_character(
    character: *mut Il2CppObject,
    is_local: bool,
    intensity: f32,
) -> bool {
    let (text, font_size) = select_buzz_text_and_font_size(intensity);
    unsafe {
        spawn_floating_fx_for_character(
            character,
            is_local,
            text,
            font_size,
            (BUZZ_FX_COLOR_R, BUZZ_FX_COLOR_G, BUZZ_FX_COLOR_B),
        )
    }
}

/// Spawn a crisp electric-cyan floating `"zap!"` / `"ZAP!!"` 3D `TextMeshPro` particle from
/// `character`'s center whenever a worn `ItemZapper` fires (`#583`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn spawn_zap_fx_for_character(
    character: *mut Il2CppObject,
    is_local: bool,
    power: f32,
) -> bool {
    let (text, font_size) = select_zap_text_and_font_size(power);
    unsafe {
        spawn_floating_fx_for_character(
            character,
            is_local,
            text,
            font_size,
            (ZAP_FX_COLOR_R, ZAP_FX_COLOR_G, ZAP_FX_COLOR_B),
        )
    }
}

unsafe fn spawn_floating_fx_for_character(
    character: *mut Il2CppObject,
    is_local: bool,
    text: &str,
    mut font_size: f32,
    rgb: (f32, f32, f32),
) -> bool {
    unsafe {
        let Some(api) = Il2CppApi::get() else {
            return false;
        };
        let Some(origin) = resolve_character_center_world_pos(character, is_local) else {
            return false;
        };

        let Ok(go_cls) = resolve_class(types::unity_engine::GAME_OBJECT) else {
            return false;
        };
        let Ok(tmp_cls) = resolve_class(TYPE_TMPRO_TEXT_MESH_PRO) else {
            return false;
        };
        let tmp_type = (api.il2cpp_class_get_type)(tmp_cls);
        if tmp_type.is_null() {
            return false;
        }
        let tmp_type_obj = (api.il2cpp_type_get_object)(tmp_type);
        if tmp_type_obj.is_null() {
            return false;
        }

        let go = (api.il2cpp_object_new)(go_cls);
        if go.is_null() {
            return false;
        }
        let Ok(name_il) = create_il2cpp_string("MpBuzzFx") else {
            return false;
        };
        if METHOD_GO_CTOR_BUZZ
            .invoke_managed_instance(go, &mut il2cpp_args![name_il])
            .is_err()
            || !is_unity_object_alive(go)
        {
            return false;
        }
        let _ = METHOD_OBJECT_DONT_DESTROY_ON_LOAD.invoke_static(&mut il2cpp_args![go]);

        let Some(tmp) = METHOD_GO_ADD_COMPONENT_BUZZ
            .invoke_instance(go, &mut il2cpp_args![tmp_type_obj])
            .ok()
            .filter(|&p| is_unity_object_alive(p))
        else {
            let _ = METHOD_OBJECT_DESTROY.invoke_static(&mut il2cpp_args![go]);
            return false;
        };

        if let Ok(text_il) = create_il2cpp_string(text) {
            let _ = METHOD_TMP_SET_TEXT.invoke_instance(tmp, &mut il2cpp_args![text_il]);
        }
        let mut color = TmpColor {
            r: rgb.0,
            g: rgb.1,
            b: rgb.2,
            a: 0.0,
        };
        let mut color_arg: [*mut c_void; 1] = [&mut color as *mut TmpColor as *mut c_void];
        let _ = METHOD_TMP_SET_COLOR.invoke_instance(tmp, &mut color_arg);
        let _ = METHOD_TMP_SET_FONT_SIZE.call1(tmp, &mut font_size);
        let mut style = TMP_FONT_STYLE_ITALIC;
        let _ = METHOD_TMP_SET_FONT_STYLE.call1(tmp, &mut style);
        let mut align = TMP_ALIGNMENT_CENTER;
        let _ = METHOD_TMP_SET_ALIGNMENT.call1(tmp, &mut align);
        let mut wrap: u8 = 0;
        let _ = METHOD_TMP_SET_WORD_WRAPPING.call1(tmp, &mut wrap);
        let mut sort_order: i32 = 50;
        let _ = METHOD_TMP_SET_SORTING_ORDER.call1(tmp, &mut sort_order);

        let seq = BUZZ_SPAWN_SEQ.fetch_add(1, Ordering::Relaxed);
        let jitter_x = alternating_buzz_jitter_x(seq);
        let sway_sign = if jitter_x >= 0.0 { 1.0 } else { -1.0 };

        let cam_rot = read_main_camera_rotation();
        let cam_right = rotate_vec_by_quat(cam_rot, NetVec3::new(1.0, 0.0, 0.0));
        if let Some(tf) = Component::transform(tmp) {
            let start_pos = NetVec3::new(
                origin.x + cam_right.x * jitter_x,
                origin.y,
                origin.z + cam_right.z * jitter_x,
            );
            let _ = Transform::set_position(tf, start_pos.into());
            let _ = Transform::set_rotation(tf, cam_rot.into());
        }

        let (Ok(go_handle), Ok(tmp_handle)) = (GcHandle::new(go, false), GcHandle::new(tmp, false))
        else {
            let _ = METHOD_OBJECT_DESTROY.invoke_static(&mut il2cpp_args![go]);
            return false;
        };

        let evicted = {
            let mut list = active_buzz_fx().lock().unwrap_or_else(|e| e.into_inner());
            let old = if list.len() >= MAX_ACTIVE_BUZZ_FX {
                Some(list.remove(0))
            } else {
                None
            };
            list.push(ActiveBuzzFx {
                go: go_handle,
                tmp: tmp_handle,
                origin,
                jitter_x,
                sway_sign,
                elapsed_secs: 0.0,
                lifetime_secs: BUZZ_FX_LIFETIME_SECS,
            });
            old
        };
        if let Some(old) = evicted {
            destroy_buzz_fx(old);
        }
        true
    }
}

/// Advance all active floating `"buzz.."` particles once per Unity frame, billboard-facing the
/// main camera, and cleanly `Object::Destroy` finished particles (`#577`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn tick_buzz_fx(dt_secs: f32) {
    unsafe {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        let dt = dt_secs.clamp(0.0, 0.1);
        let has_any = !active_buzz_fx()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        if !has_any {
            return;
        }

        let cam_rot = read_main_camera_rotation();
        let cam_right = rotate_vec_by_quat(cam_rot, NetVec3::new(1.0, 0.0, 0.0));

        let mut finished: Vec<ActiveBuzzFx> = Vec::new();
        {
            let mut list = active_buzz_fx().lock().unwrap_or_else(|e| e.into_inner());
            let mut idx = 0;
            while idx < list.len() {
                let fx = &mut list[idx];
                fx.elapsed_secs += dt;
                let tmp = fx.tmp.target();
                let go = fx.go.target();
                let Some(sample) =
                    compute_buzz_fx_sample(fx.elapsed_secs, fx.lifetime_secs, fx.sway_sign)
                else {
                    finished.push(list.remove(idx));
                    continue;
                };
                if !is_unity_object_alive(go) || !is_unity_object_alive(tmp) {
                    finished.push(list.remove(idx));
                    continue;
                }
                if let Some(tf) = Component::transform(tmp) {
                    let horiz = fx.jitter_x + sample.sway_x;
                    let pos = NetVec3::new(
                        fx.origin.x + cam_right.x * horiz,
                        fx.origin.y + sample.rise_y,
                        fx.origin.z + cam_right.z * horiz,
                    );
                    let _ = Transform::set_position(tf, pos.into());
                    let _ = Transform::set_rotation(tf, cam_rot.into());
                }
                let mut alpha = sample.alpha;
                let _ = METHOD_TMP_SET_ALPHA.call1(tmp, &mut alpha);
                idx += 1;
            }
        }
        for fx in finished {
            destroy_buzz_fx(fx);
        }
    }
}

/// Destroy all active floating `"buzz.."` `GameObject`s (call on disconnect or full scene reload).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn clear_all_buzz_fx() {
    unsafe {
        let removed: Vec<ActiveBuzzFx> = {
            let mut list = active_buzz_fx().lock().unwrap_or_else(|e| e.into_inner());
            core::mem::take(&mut *list)
        };
        if Il2CppApi::get().is_some() {
            for fx in removed {
                destroy_buzz_fx(fx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn buzz_fx_text_tiers_ease_out_rise_sway_alpha_and_verified_constants() {
        assert_eq!(OFFSET_RAGDOLL_CONTROLLER_TF_HIP, 0x40);
        assert_eq!(TYPE_TMPRO_TEXT_MESH_PRO.typedef_index, 12747);
        assert_eq!(TYPE_TMPRO_TMP_TEXT.typedef_index, 12886);
        assert_eq!(RVA_TMP_TEXT_SET_TEXT, 0x2A64E70);
        assert_eq!(RVA_TMP_TEXT_SET_COLOR, 0x2A63C00);
        assert_eq!(RVA_TMP_TEXT_SET_ALPHA, 0x2A63A60);
        assert_eq!(RVA_TMP_TEXT_SET_FONT_SIZE, 0x2A64210);
        assert_eq!(TMP_ALIGNMENT_CENTER, 514);
        assert_eq!(TMP_FONT_STYLE_ITALIC, 2);

        // Text & font-size tiers scale gently with intensity.
        let (t_low, s_low) = select_buzz_text_and_font_size(1.0);
        let (t_mid, s_mid) = select_buzz_text_and_font_size(2.5);
        let (t_high, s_high) = select_buzz_text_and_font_size(4.5);
        assert_eq!(t_low, "bzz..");
        assert_eq!(t_mid, "buzz..");
        assert_eq!(t_high, "bzzzz~");
        assert!(s_low < s_mid && s_mid < s_high);

        // Alternating horizontal jitter prevents overlap.
        assert!((alternating_buzz_jitter_x(0) - BUZZ_FX_JITTER_X_M).abs() < 1e-6);
        assert!((alternating_buzz_jitter_x(1) + BUZZ_FX_JITTER_X_M).abs() < 1e-6);

        // Fade-in (0..0.15), full alpha hold (0.15..0.35), fade-out (0.35..1.0), expire at 2.0s.
        let s0 = compute_buzz_fx_sample(0.0, BUZZ_FX_LIFETIME_SECS, 1.0).unwrap();
        assert!(s0.rise_y.abs() < 1e-6 && s0.alpha.abs() < 1e-6);

        let s_in = compute_buzz_fx_sample(0.15, BUZZ_FX_LIFETIME_SECS, 1.0).unwrap();
        assert!((s_in.alpha - 0.5).abs() < 1e-4);

        let s_hold = compute_buzz_fx_sample(0.5, BUZZ_FX_LIFETIME_SECS, 1.0).unwrap();
        assert!((s_hold.alpha - 1.0).abs() < 1e-5);
        assert!(s_hold.rise_y > 0.20 && s_hold.rise_y < BUZZ_FX_RISE_M);
        assert!(s_hold.sway_x.abs() <= BUZZ_FX_SWAY_AMPLITUDE_M + 1e-5);

        // Ease-out: second half rises less than first half.
        let s_mid_t = compute_buzz_fx_sample(1.0, BUZZ_FX_LIFETIME_SECS, 1.0).unwrap();
        assert!((s_mid_t.rise_y - BUZZ_FX_RISE_M * 0.75).abs() < 1e-5);

        let s_out = compute_buzz_fx_sample(1.8, BUZZ_FX_LIFETIME_SECS, -1.0).unwrap();
        assert!(s_out.alpha > 0.0 && s_out.alpha < 0.25);

        assert!(compute_buzz_fx_sample(2.0, BUZZ_FX_LIFETIME_SECS, 1.0).is_none());
        assert!(compute_buzz_fx_sample(2.5, BUZZ_FX_LIFETIME_SECS, 1.0).is_none());
    }
}
