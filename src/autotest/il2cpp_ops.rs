//! Main-thread Unity/IL2CPP helpers used exclusively by `FOTS_AUTOTEST=1`.

use super::parse_spawner_catalog_count;
use crate::avatar::{
    OFFSET_TRAIT_FROZEN, OFFSET_TRAIT_VALUE, is_unity_object_alive,
    read_character_override_arms_weight, verify_and_activate_clone_clickables,
};
use crate::controller::MultiplayerController;
use crate::game_sync::methods::CachedMethod;
use crate::game_sync::methods_items::{
    CachedRvaMethod, METHOD_GAME_MANAGER_INSTANTIATE_ITEM, METHOD_ITEM_LOCK_LOCK,
    METHOD_ITEM_RESTRAINT_SET_SECURITY, METHOD_ITEM_SET_OWNER, build_managed_string_array,
    lookup_actor_by_guid,
};
use crate::game_sync::{
    METHOD_GAME_OBJECT_GET_COMPONENT, cleanup_detached_character_attachments,
    count_visible_worn_items, ensure_character_blend_shapes_ready, get_component_game_object,
    get_component_transform, get_transform_position, read_local_character, read_persistent_guid,
    read_unity_object_name,
};
use crate::profile::default_profile_path;
use crate::protocol::{NetQuat, NetVec3, PersistentGuid};
use core::ffi::c_void;
use fots_modloader_il2cpp::Il2CppObject;
use fots_modloader_sdk::generated::{TypeMeta, offsets, rvas, types};
use fots_modloader_sdk::il2cpp::{
    Il2CppArray, Il2CppList, Il2CppString, Il2CppType, read_field, write_value_field,
};
use fots_modloader_sdk::unity::GameManager;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

const TYPE_UNITY_SCREEN: TypeMeta = TypeMeta {
    assembly: "UnityEngine.CoreModule.dll",
    namespace: "UnityEngine",
    name: "Screen",
    typedef_index: 0,
};

const TYPE_UNITY_APPLICATION: TypeMeta = TypeMeta {
    assembly: "UnityEngine.CoreModule.dll",
    namespace: "UnityEngine",
    name: "Application",
    typedef_index: 0,
};

static METHOD_SCREEN_SET_RESOLUTION: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_SCREEN,
    b"SetResolution\0",
    3,
    rvas::unity_engine::screen::SET_RESOLUTION_A3.rva,
    "UnityEngine.Screen::SetResolution(int,int,bool)",
);

static METHOD_APPLICATION_QUIT: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_APPLICATION,
    b"Quit\0",
    1,
    rvas::unity_engine::application::QUIT_A1.rva,
    "UnityEngine.Application::Quit(int)",
);

static METHOD_CHARACTER_SET_CONTROL_MODE: CachedMethod = CachedMethod::new(
    types::proto::CHARACTER,
    b"SetControlMode\0",
    3,
    "Proto.Character::SetControlMode",
);

static METHOD_CHARACTER_SWITCH_TO_ANIMATED: CachedMethod = CachedMethod::new(
    types::proto::CHARACTER,
    b"SwitchToAnimatedMode\0",
    1,
    "Proto.Character::SwitchToAnimatedMode",
);

static METHOD_CHARACTER_START_BODY_EXPRESSION: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"StartBodyExpression\0",
    8,
    rvas::proto::character::START_BODY_EXPRESSION_A9.rva,
    "Proto.Character::StartBodyExpression(Type,string,int,float,float,float,float,bool)",
);

static METHOD_BEHAVIOUR_IS_ACTIVE_AND_ENABLED: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::BEHAVIOUR,
    b"get_isActiveAndEnabled\0",
    0,
    rvas::unity_engine::behaviour::GET_IS_ACTIVE_AND_ENABLED.rva,
    "UnityEngine.Behaviour::get_isActiveAndEnabled",
);

static METHOD_OPERABLE_HAS_OPERATIONS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::OPERABLE,
    b"HasOperations\0",
    0,
    rvas::proto::operable::HAS_OPERATIONS.rva,
    "Proto.Operable::HasOperations()",
);

static METHOD_CHARACTER_DETECT_OPERABLES: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"DetectOperables\0",
    0,
    rvas::proto::character::DETECT_OPERABLES.rva,
    "Proto.Character::DetectOperables()",
);

/// Verified non-ICF RVA for `Proto.Character::PlaySingleAnimation(AnimatorLayerSuffix, string, float, float, float)`.
const RVA_CHARACTER_PLAY_SINGLE_ANIMATION_5: usize = 0x745E50;

static METHOD_CHARACTER_PLAY_SINGLE_ANIMATION: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"PlaySingleAnimation\0",
    5,
    RVA_CHARACTER_PLAY_SINGLE_ANIMATION_5,
    "Proto.Character::PlaySingleAnimation(AnimatorLayerSuffix,string,float,float,float)",
);

static METHOD_ANIMATOR_GET_BONE_TRANSFORM: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"GetBoneTransform\0",
    1,
    0x2AD8BF0,
    "UnityEngine.Animator::GetBoneTransform(HumanBodyBones)",
);

static METHOD_RAGDOLL_CONTROLLER_SET_USING_ARMS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::RAGDOLL_CONTROLLER,
    b"SetUsingArms\0",
    1,
    rvas::proto::ragdoll_controller::SET_USING_ARMS.rva,
    "Proto.RagdollController::SetUsingArms(bool)",
);

static METHOD_ANIMATOR_GET_LAYER_INDEX: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"GetLayerIndex\0",
    1,
    0x2AD9270,
    "UnityEngine.Animator::GetLayerIndex(string)",
);

static METHOD_ANIMATOR_SET_LAYER_WEIGHT: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::ANIMATOR,
    b"SetLayerWeight\0",
    2,
    0x2ADA0E0,
    "UnityEngine.Animator::SetLayerWeight(int,float)",
);

/// Drive or release standing `Shift` limb control (`Proto.RagdollController::SetUsingArms` +
/// arm aim parameters + `"OverrideArms"` Animator layer weight) on `local_char` during Stage 4.
pub(super) unsafe fn drive_shift_arms_state(character: *mut Il2CppObject, active: bool) -> bool {
    unsafe {
        if !is_unity_object_alive(character) {
            return false;
        }
        let rc: *mut Il2CppObject = read_field(
            character,
            offsets::proto::character::instance::RAGDOLL_CONTROLLER,
        );
        let mut called = false;
        if is_unity_object_alive(rc) {
            let mut flag: u8 = u8::from(active);
            let mut params: [*mut c_void; 1] = [(&mut flag as *mut u8).cast::<c_void>()];
            called = METHOD_RAGDOLL_CONTROLLER_SET_USING_ARMS
                .invoke_instance(rc, &mut params)
                .is_ok();
        }
        if active {
            write_value_field(
                character,
                offsets::proto::character::instance::ARMS_ALTERNATE,
                0.5f32,
            );
            write_value_field(
                character,
                offsets::proto::character::instance::ARMS_HORIZONTAL,
                0.75f32,
            );
            write_value_field(
                character,
                offsets::proto::character::instance::ARMS_VERTICAL,
                0.65f32,
            );
            write_value_field(
                character,
                offsets::proto::character::instance::GUARD_HEIGHT,
                0.8f32,
            );
        } else {
            write_value_field(
                character,
                offsets::proto::character::instance::ARMS_ALTERNATE,
                0.0f32,
            );
            write_value_field(
                character,
                offsets::proto::character::instance::ARMS_HORIZONTAL,
                0.0f32,
            );
            write_value_field(
                character,
                offsets::proto::character::instance::ARMS_VERTICAL,
                0.0f32,
            );
            write_value_field(
                character,
                offsets::proto::character::instance::GUARD_HEIGHT,
                0.0f32,
            );
        }
        let anim: *mut Il2CppObject =
            read_field(character, offsets::proto::character::instance::ANIMATOR);
        if is_unity_object_alive(anim) {
            let mut layer_idx: i32 = if is_unity_object_alive(rc) {
                let arr_ptr: *mut Il2CppObject = read_field(rc, 0x4A0);
                Il2CppArray::<i32>::from_raw(arr_ptr)
                    .and_then(|arr| arr.as_slice().get(3).copied())
                    .filter(|&i| i >= 0)
                    .unwrap_or(-1)
            } else {
                -1
            };
            if layer_idx < 0 {
                for candidate in ["BodyOverrideArms", "OverrideArms", "ArmsOverride", "Arms"] {
                    if let Ok(layer_name) = Il2CppString::new(candidate) {
                        let mut idx_params: [*mut c_void; 1] = [layer_name.as_ptr() as *mut c_void];
                        if let Ok(boxed_idx) =
                            METHOD_ANIMATOR_GET_LAYER_INDEX.invoke_instance(anim, &mut idx_params)
                            && !boxed_idx.is_null()
                        {
                            let found: i32 = *((boxed_idx as *const u8)
                                .add(core::mem::size_of::<Il2CppObject>())
                                as *const i32);
                            if found >= 0 {
                                layer_idx = found;
                                break;
                            }
                        }
                    }
                }
            }
            if layer_idx >= 0 {
                let mut weight: f32 = if active { 1.0 } else { 0.0 };
                let mut w_params: [*mut c_void; 2] = [
                    (&mut layer_idx as *mut i32).cast::<c_void>(),
                    (&mut weight as *mut f32).cast::<c_void>(),
                ];
                let _ = METHOD_ANIMATOR_SET_LAYER_WEIGHT.invoke_instance(anim, &mut w_params);
            }
        }
        called
    }
}

/// Read live `"OverrideArms"` Animator layer weight (0..=1) on any `Proto.Character`.
pub(super) unsafe fn read_override_arms_weight(character: *mut Il2CppObject) -> f32 {
    unsafe { read_character_override_arms_weight(character) }
}

/// Read a single `Proto.Trait.value (+0x20)` from a `CharacterModel` trait field offset.
pub(super) unsafe fn read_trait_val(
    model: *mut Il2CppObject,
    trait_field_off: usize,
) -> Option<f32> {
    unsafe {
        if !is_unity_object_alive(model) {
            return None;
        }
        let tr: *mut Il2CppObject = read_field(model, trait_field_off);
        if tr.is_null() {
            return None;
        }
        let v: f32 = read_field(tr, OFFSET_TRAIT_VALUE);
        v.is_finite().then_some(v)
    }
}

/// Write a `Proto.Trait.value (+0x20)` and `frozen (+0x28)` on `character.model` for Stage 5 testing.
pub(super) unsafe fn set_character_trait_value(
    character: *mut Il2CppObject,
    trait_field_off: usize,
    value: f32,
    frozen: bool,
) -> bool {
    unsafe {
        if !is_unity_object_alive(character) {
            return false;
        }
        let model: *mut Il2CppObject =
            read_field(character, offsets::proto::character::instance::MODEL);
        if !is_unity_object_alive(model) {
            return false;
        }
        let tr: *mut Il2CppObject = read_field(model, trait_field_off);
        if tr.is_null() {
            return false;
        }
        write_value_field(tr, OFFSET_TRAIT_VALUE, value.clamp(0.0, 1.0));
        write_value_field(tr, OFFSET_TRAIT_FROZEN, u8::from(frozen));
        true
    }
}

/// Read `character.model.<trait_field_off>.value (+0x20)`.
pub(super) unsafe fn read_character_trait_value(
    character: *mut Il2CppObject,
    trait_field_off: usize,
) -> f32 {
    unsafe {
        if !is_unity_object_alive(character) {
            return -1.0;
        }
        let model: *mut Il2CppObject =
            read_field(character, offsets::proto::character::instance::MODEL);
        read_trait_val(model, trait_field_off).unwrap_or(-1.0)
    }
}

/// Read world-space Y coordinate of `character`'s root `Transform`.
pub(super) unsafe fn read_character_world_y(character: *mut Il2CppObject) -> Option<f32> {
    unsafe {
        if !is_unity_object_alive(character) {
            return None;
        }
        let tf = get_component_transform(character)?;
        let pos = get_transform_position(tf)?;
        pos.y.is_finite().then_some(pos.y)
    }
}

/// Read world-space Y coordinate of `character`'s humanoid `Hips (0)` bone `Transform`.
pub(super) unsafe fn read_character_hips_world_y(character: *mut Il2CppObject) -> Option<f32> {
    unsafe {
        if !is_unity_object_alive(character) {
            return None;
        }
        let anim: *mut Il2CppObject =
            read_field(character, offsets::proto::character::instance::ANIMATOR);
        if !is_unity_object_alive(anim) {
            return None;
        }
        let mut hips_id: i32 = 0; // HumanBodyBones.Hips
        let mut params: [*mut c_void; 1] = [(&mut hips_id as *mut i32).cast::<c_void>()];
        let hips_tf = METHOD_ANIMATOR_GET_BONE_TRANSFORM
            .invoke_instance(anim, &mut params)
            .ok()?;
        if !is_unity_object_alive(hips_tf) {
            return None;
        }
        let pos = get_transform_position(hips_tf)?;
        pos.y.is_finite().then_some(pos.y)
    }
}

/// Read `character.model.template` Unity object name (for verifying live `SaveProfile` swaps).
pub(super) unsafe fn read_character_template_name(character: *mut Il2CppObject) -> Option<String> {
    unsafe {
        if !is_unity_object_alive(character) {
            return None;
        }
        let model: *mut Il2CppObject =
            read_field(character, offsets::proto::character::instance::MODEL);
        if !is_unity_object_alive(model) {
            return None;
        }
        let tmpl: *mut Il2CppObject =
            read_field(model, offsets::proto::character_model::instance::TEMPLATE);
        if !is_unity_object_alive(tmpl) {
            return None;
        }
        read_unity_object_name(tmpl)
    }
}

/// Inspect `clone_char`'s native `Operable` interaction ops (`operations (+0x368)` length and
/// `Operable::HasOperations()` `0x87AC50`) and test whether `local_char` detects `clone_char`
/// via `Character::DetectOperables()` (`0x727EB0`) into `operableOfInterest (+0xAF8)`.
pub(super) unsafe fn inspect_peer_interaction_readiness(
    local_char: Option<*mut Il2CppObject>,
    remote_char: Option<*mut Il2CppObject>,
) -> (usize, bool, bool) {
    unsafe {
        let Some(rc) = remote_char.filter(|&c| is_unity_object_alive(c)) else {
            return (0, false, false);
        };
        let ops_arr_ptr: *mut Il2CppObject =
            read_field(rc, offsets::proto::operable::instance::OPERATIONS);
        let ops_count = Il2CppArray::<*mut Il2CppObject>::from_raw(ops_arr_ptr)
            .map(|arr| arr.len())
            .unwrap_or(0);
        let has_ops = METHOD_OPERABLE_HAS_OPERATIONS
            .call0_unbox::<u8>(rc)
            .unwrap_or(0)
            != 0;
        let detected = if let Some(lc) = local_char.filter(|&c| is_unity_object_alive(c)) {
            let cur: *mut Il2CppObject = read_field(
                lc,
                offsets::proto::character::instance::OPERABLE_OF_INTEREST,
            );
            if cur == rc {
                true
            } else {
                let _ = METHOD_CHARACTER_DETECT_OPERABLES.invoke_instance(lc, &mut []);
                let after: *mut Il2CppObject = read_field(
                    lc,
                    offsets::proto::character::instance::OPERABLE_OF_INTEREST,
                );
                after == rc
            }
        } else {
            false
        };
        (ops_count, has_ops, detected)
    }
}

/// Returns `true` when `character`'s `Operable` MonoBehaviour is active & enabled (`isActiveAndEnabled`)
/// and `Operable.available (+0x308) != 0` so `Character::DetectOperables` detects it on hover.
pub(super) unsafe fn is_character_operable_enabled(character: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(character) {
            return false;
        }
        let active_enabled = METHOD_BEHAVIOUR_IS_ACTIVE_AND_ENABLED
            .call0_unbox::<u8>(character)
            .unwrap_or(0)
            != 0;
        let available =
            read_field::<u8>(character, offsets::proto::operable::instance::AVAILABLE) != 0;
        active_enabled && available
    }
}

/// Trigger `Proto.Character::StartBodyExpression` on `character` (firing the real Phase B hook).
pub(super) unsafe fn trigger_body_expression(
    character: *mut Il2CppObject,
    expr_type: i32,
    name: &str,
) -> bool {
    unsafe {
        if !is_unity_object_alive(character) {
            return false;
        }
        let Ok(managed_name) = Il2CppString::new(name) else {
            return false;
        };
        let mut ty = expr_type;
        let mut priority: i32 = 50;
        let mut weight: f32 = 1.0;
        let mut fade_in: f32 = 0.1;
        let mut duration: f32 = 3.0;
        let mut fade_out: f32 = 0.2;
        let mut unscaled: u8 = 0;
        let mut params: [*mut c_void; 8] = [
            (&mut ty as *mut i32).cast::<c_void>(),
            managed_name.as_ptr() as *mut c_void,
            (&mut priority as *mut i32).cast::<c_void>(),
            (&mut weight as *mut f32).cast::<c_void>(),
            (&mut fade_in as *mut f32).cast::<c_void>(),
            (&mut duration as *mut f32).cast::<c_void>(),
            (&mut fade_out as *mut f32).cast::<c_void>(),
            (&mut unscaled as *mut u8).cast::<c_void>(),
        ];
        METHOD_CHARACTER_START_BODY_EXPRESSION
            .invoke_instance(character, &mut params)
            .is_ok()
    }
}

/// Trigger `Proto.Character::PlaySingleAnimation` on `character` (firing `PlayAnimationCoro` hook).
pub(super) unsafe fn trigger_single_animation(
    character: *mut Il2CppObject,
    layer_suffix: i32,
    state_name: &str,
) -> bool {
    unsafe {
        if !is_unity_object_alive(character) {
            return false;
        }
        let Ok(managed_state) = Il2CppString::new(state_name) else {
            return false;
        };
        let mut suffix = layer_suffix;
        let mut weight: f32 = 1.0;
        let mut ease_in: f32 = 0.1;
        let mut ease_out: f32 = 0.2;
        let mut params: [*mut c_void; 5] = [
            (&mut suffix as *mut i32).cast::<c_void>(),
            managed_state.as_ptr() as *mut c_void,
            (&mut weight as *mut f32).cast::<c_void>(),
            (&mut ease_in as *mut f32).cast::<c_void>(),
            (&mut ease_out as *mut f32).cast::<c_void>(),
        ];
        METHOD_CHARACTER_PLAY_SINGLE_ANIMATION
            .invoke_instance(character, &mut params)
            .is_ok()
    }
}

pub(super) unsafe fn read_character_vitals_json(character: *mut Il2CppObject) -> Value {
    unsafe {
        if !is_unity_object_alive(character) {
            return Value::Null;
        }
        let model: *mut Il2CppObject =
            read_field(character, offsets::proto::character::instance::MODEL);
        if !is_unity_object_alive(model) {
            return Value::Null;
        }
        use offsets::proto::character_model::instance as cm;
        json!({
            "health": read_trait_val(model, cm::HEALTH).unwrap_or(-1.0),
            "willpower": read_trait_val(model, cm::WILLPOWER).unwrap_or(-1.0),
            "comfort": read_trait_val(model, cm::COMFORT).unwrap_or(-1.0),
            "stamina": read_trait_val(model, cm::STAMINA).unwrap_or(-1.0),
            "focus": read_trait_val(model, cm::FOCUS).unwrap_or(-1.0),
            "desire": read_trait_val(model, cm::DESIRE).unwrap_or(-1.0),
            "pleasure": read_trait_val(model, cm::PLEASURE).unwrap_or(-1.0),
            "orgasm": read_trait_val(model, cm::ORGASM).unwrap_or(-1.0),
            "afterglow": read_trait_val(model, cm::AFTERGLOW).unwrap_or(-1.0),
            "temperature": read_trait_val(model, cm::TEMPERATURE).unwrap_or(-1.0),
            "balance": read_trait_val(model, cm::BALANCE).unwrap_or(-1.0),
        })
    }
}

unsafe fn get_item_component(item: *mut Il2CppObject, meta: TypeMeta) -> Option<*mut Il2CppObject> {
    unsafe {
        let go = get_component_game_object(item)?;
        let ty = Il2CppType::of_meta(meta).ok()?;
        let mut params: [*mut c_void; 1] = [ty as *mut c_void];
        let comp = METHOD_GAME_OBJECT_GET_COMPONENT
            .invoke_instance(go, &mut params)
            .ok()?;
        is_unity_object_alive(comp).then_some(comp)
    }
}

/// Inspect worn restraint items on `character`, returning `(count, any_locked, max_security)`.
pub(super) unsafe fn inspect_worn_restraints(character: *mut Il2CppObject) -> (usize, bool, f32) {
    unsafe {
        if !is_unity_object_alive(character) {
            return (0, false, 0.0);
        }
        let contents_ptr: *mut Il2CppObject =
            read_field(character, offsets::proto::item::instance::CONTENTS);
        let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) else {
            return (0, false, 0.0);
        };
        let mut count = 0usize;
        let mut any_locked = false;
        let mut max_sec = 0.0f32;
        for &item in list.as_slice() {
            if !is_unity_object_alive(item) {
                continue;
            }
            let Some(restraint) = get_item_component(item, types::proto::ITEM_RESTRAINT) else {
                continue;
            };
            count += 1;
            let sec: f32 = read_field(
                restraint,
                offsets::proto::item_restraint::instance::SECURITY,
            );
            if sec.is_finite() && sec > max_sec {
                max_sec = sec;
            }
            if let Some(lock_comp) = get_item_component(item, types::proto::ITEM_LOCK)
                && read_field::<u8>(lock_comp, offsets::proto::item_lock::instance::LOCKED) != 0
            {
                any_locked = true;
            }
        }
        (count, any_locked, max_sec)
    }
}

unsafe fn find_first_worn_restraint(character: *mut Il2CppObject) -> Option<*mut Il2CppObject> {
    unsafe {
        if !is_unity_object_alive(character) {
            return None;
        }
        let contents_ptr: *mut Il2CppObject =
            read_field(character, offsets::proto::item::instance::CONTENTS);
        let list = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr)?;
        list.as_slice().iter().copied().find(|&item| {
            is_unity_object_alive(item)
                && get_item_component(item, types::proto::ITEM_RESTRAINT).is_some()
        })
    }
}

pub(super) fn read_spawner_catalog_count_from_disk() -> usize {
    let mut candidates = Vec::new();
    if let Ok(prof) = default_profile_path()
        && let Some(data_dir) = prof.parent().and_then(Path::parent)
    {
        candidates.push(data_dir.join("spawner").join("catalog.json"));
    }
    candidates.push(PathBuf::from("Mods/data/spawner/catalog.json"));
    for path in candidates {
        if let Ok(txt) = fs::read_to_string(&path)
            && let Some(cnt) = parse_spawner_catalog_count(&txt)
        {
            return cnt;
        }
    }
    0
}

pub(super) fn host_events_contains_stage(path: &Path, stage: &str) -> bool {
    fs::read_to_string(path)
        .ok()
        .is_some_and(|txt| txt.contains(&format!("\"stage\":\"{stage}\"")))
}

/// Compute a clean side-by-side open-floor framing pose inside the room next to Host (stepping
/// `-0.35m` in Z away from the desk/chairs at `+Z`) so both Host's and Client's views show both
/// clothed characters standing cleanly on the floor without colliding with furniture.
pub(super) fn compute_client_framing_pose(host_pos: NetVec3) -> (NetVec3, NetQuat) {
    let target_pos = NetVec3::new(host_pos.x + 0.90, host_pos.y, host_pos.z - 0.35);
    let dx = host_pos.x - target_pos.x;
    let dz = host_pos.z - target_pos.z;
    let yaw = dx.atan2(dz);
    let half = yaw * 0.5;
    let target_rot = NetQuat::new(0.0, half.sin(), 0.0, half.cos()).normalized();
    (target_pos, target_rot)
}

pub(super) unsafe fn set_window_resolution(w: i32, h: i32) {
    unsafe {
        let mut width = w;
        let mut height = h;
        let mut fullscreen: u8 = 0;
        let mut params: [*mut c_void; 3] = [
            (&mut width as *mut i32).cast::<c_void>(),
            (&mut height as *mut i32).cast::<c_void>(),
            (&mut fullscreen as *mut u8).cast::<c_void>(),
        ];
        let _ = METHOD_SCREEN_SET_RESOLUTION.invoke_static(&mut params);
    }
}

pub(super) unsafe fn invoke_application_quit() {
    unsafe {
        let mut code: i32 = 0;
        let mut params: [*mut c_void; 1] = [(&mut code as *mut i32).cast::<c_void>()];
        let _ = METHOD_APPLICATION_QUIT.invoke_static(&mut params);
    }
}

pub(super) unsafe fn set_character_control_mode(character: *mut Il2CppObject, mode_val: i32) {
    unsafe {
        let mut mode = mode_val;
        let mut force: u8 = 1;
        let mut kill_vel: u8 = 0;
        let mut params: [*mut c_void; 3] = [
            (&mut mode as *mut i32).cast::<c_void>(),
            (&mut force as *mut u8).cast::<c_void>(),
            (&mut kill_vel as *mut u8).cast::<c_void>(),
        ];
        let _ = METHOD_CHARACTER_SET_CONTROL_MODE.invoke_instance(character, &mut params);
    }
}

pub(super) unsafe fn switch_character_to_animated(character: *mut Il2CppObject) {
    unsafe {
        let mut force: u8 = 1;
        let mut params: [*mut c_void; 1] = [(&mut force as *mut u8).cast::<c_void>()];
        let _ = METHOD_CHARACTER_SWITCH_TO_ANIMATED.invoke_instance(character, &mut params);
    }
}

impl MultiplayerController {
    /// Pre-pose hook (no-op unless `FOTS_AUTOTEST=1` Host Stage 4 `Shift` arms check is active).
    /// Re-asserts `SetUsingArms(true)` + `BodyOverrideZone::Arms` weight BEFORE Step 6's
    /// `read_local_player_pose` so `Character::MoveByPlayer` cannot zero it before sampling.
    pub(crate) fn pre_pose_autotest_tick(&mut self, il2cpp_ready: bool) {
        if !il2cpp_ready
            || !self
                .autotest
                .as_ref()
                .is_some_and(|d| d.is_stage4_host_shift_arms_active())
        {
            return;
        }
        if let Some(lc) = unsafe { read_local_character() } {
            unsafe {
                let _ = drive_shift_arms_state(lc, true);
            }
        }
    }

    pub(super) unsafe fn collect_stage1_metrics(&self, remote_pid: u32) -> (Value, bool) {
        unsafe {
            let local_char = read_local_character().filter(|&c| is_unity_object_alive(c));
            let remote_char = self
                .scene_bridge
                .avatars()
                .bound_raw_ptr(remote_pid)
                .filter(|&c| is_unity_object_alive(c));

            let local_aoc: *mut Il2CppObject = local_char
                .map(|c| read_field(c, offsets::proto::character::instance::AOC))
                .unwrap_or(core::ptr::null_mut());
            let remote_aoc: *mut Il2CppObject = remote_char
                .map(|c| read_field(c, offsets::proto::character::instance::AOC))
                .unwrap_or(core::ptr::null_mut());

            let local_aoc_alive = is_unity_object_alive(local_aoc);
            let remote_clone_alive = remote_char.is_some();
            let remote_aoc_distinct = is_unity_object_alive(remote_aoc)
                && (local_aoc.is_null() || remote_aoc != local_aoc);

            let (local_stamina, local_pleasure) = if let Some(lc) = local_char {
                let model: *mut Il2CppObject =
                    read_field(lc, offsets::proto::character::instance::MODEL);
                use offsets::proto::character_model::instance as cm;
                (
                    read_trait_val(model, cm::STAMINA).unwrap_or(-1.0),
                    read_trait_val(model, cm::PLEASURE).unwrap_or(-1.0),
                )
            } else {
                (-1.0, -1.0)
            };
            let (remote_stamina, remote_pleasure, remote_orgasm) = if let Some(rc) = remote_char {
                let model: *mut Il2CppObject =
                    read_field(rc, offsets::proto::character::instance::MODEL);
                use offsets::proto::character_model::instance as cm;
                (
                    read_trait_val(model, cm::STAMINA).unwrap_or(-1.0),
                    read_trait_val(model, cm::PLEASURE).unwrap_or(-1.0),
                    read_trait_val(model, cm::ORGASM).unwrap_or(-1.0),
                )
            } else {
                (-1.0, -1.0, -1.0)
            };

            let local_worn_count = local_char.map_or(0, |c| count_visible_worn_items(c));
            let (local_restraint_count, _, _) =
                local_char.map_or((0, false, 0.0), |c| inspect_worn_restraints(c));
            let remote_worn_count = remote_char.map_or(0, |c| count_visible_worn_items(c));

            let local_pos = local_char
                .and_then(|c| get_component_transform(c))
                .and_then(|tf| get_transform_position(tf))
                .map(NetVec3::from)
                .unwrap_or(NetVec3::ZERO);
            let remote_pos = remote_char
                .and_then(|c| get_component_transform(c))
                .and_then(|tf| get_transform_position(tf))
                .map(NetVec3::from)
                .unwrap_or(NetVec3::ZERO);
            let peer_distance_m = ((local_pos.x - remote_pos.x).powi(2)
                + (local_pos.y - remote_pos.y).powi(2)
                + (local_pos.z - remote_pos.z).powi(2))
            .sqrt();

            let remote_operable_enabled =
                remote_char.is_some_and(|rc| is_character_operable_enabled(rc));
            let clickables_valid = remote_char.is_some_and(|rc| {
                let lc = local_char.unwrap_or(core::ptr::null_mut());
                verify_and_activate_clone_clickables(rc, lc).1
            });
            let (peer_interaction_ops_count, peer_has_operations, peer_detected_operable) =
                inspect_peer_interaction_readiness(local_char, remote_char);
            let local_preset = self.profile.preset.trim().to_string();
            let remote_preset = self
                .peers
                .get(&remote_pid)
                .map(|p| p.info.preset.trim().to_string())
                .unwrap_or_default();
            let presets_distinct = !local_preset.is_empty()
                && !remote_preset.is_empty()
                && !local_preset.eq_ignore_ascii_case(&remote_preset);
            let local_template_name = local_char
                .and_then(|c| read_character_template_name(c))
                .unwrap_or_default();
            let remote_template_name = remote_char
                .and_then(|c| read_character_template_name(c))
                .unwrap_or_default();

            let clothes_ready = remote_worn_count >= 1 && local_worn_count >= 1 && presets_distinct;
            let metrics = json!({
                "local_aoc_alive": local_aoc_alive,
                "remote_clone_alive": remote_clone_alive,
                "remote_aoc_distinct": remote_aoc_distinct,
                "remote_operable_enabled": remote_operable_enabled,
                "clickables_valid": clickables_valid,
                "peer_interaction_ops_count": peer_interaction_ops_count,
                "peer_has_operations": peer_has_operations,
                "peer_detected_operable": peer_detected_operable,
                "local_preset": local_preset,
                "remote_preset": remote_preset,
                "presets_distinct": presets_distinct,
                "local_template_name": local_template_name,
                "remote_template_name": remote_template_name,
                "local_stamina": local_stamina,
                "local_pleasure": local_pleasure,
                "remote_clone_stamina": remote_stamina,
                "remote_clone_pleasure": remote_pleasure,
                "remote_clone_orgasm": remote_orgasm,
                "local_worn_count": local_worn_count,
                "local_restraint_count": local_restraint_count,
                "remote_worn_count": remote_worn_count,
                "local_pos": [local_pos.x, local_pos.y, local_pos.z],
                "remote_pos": [remote_pos.x, remote_pos.y, remote_pos.z],
                "peer_distance_m": peer_distance_m,
            });
            (metrics, clothes_ready)
        }
    }

    /// Stage 3a step 1 (Host): instantiate `"handcuffs"` via `GameManager::InstantiateItem(string)`
    /// (firing real MP spawn hook) and store into Host's left hand (`["lhand"]`).
    pub(super) unsafe fn autotest_host_spawn_and_store_cuffs(
        &self,
    ) -> (bool, Option<PersistentGuid>) {
        unsafe {
            let Ok(Some(gm)) = GameManager::instance() else {
                return (false, None);
            };
            let gm_ptr = gm.as_ptr();
            let Some(local_char) = read_local_character().filter(|&c| is_unity_object_alive(c))
            else {
                return (false, None);
            };
            let Ok(prefab_str) = Il2CppString::new("handcuffs") else {
                return (false, None);
            };
            let mut p: [*mut c_void; 1] = [prefab_str.as_ptr() as *mut c_void];
            let Ok(cuffs) = METHOD_GAME_MANAGER_INSTANTIATE_ITEM.invoke_instance(gm_ptr, &mut p)
            else {
                return (false, None);
            };
            if !is_unity_object_alive(cuffs) {
                return (false, None);
            }
            let store_params = vec!["lhand".to_string()];
            let str_arr =
                build_managed_string_array(&store_params).unwrap_or(core::ptr::null_mut());
            let mut level: i32 = 0;
            let mut sort_type: i32 = 0;
            let mut own_params: [*mut c_void; 4] = [
                local_char as *mut c_void,
                str_arr as *mut c_void,
                (&mut level as *mut i32).cast::<c_void>(),
                (&mut sort_type as *mut i32).cast::<c_void>(),
            ];
            let returned = METHOD_ITEM_SET_OWNER
                .invoke_instance(cuffs, &mut own_params)
                .ok()
                .filter(|&o| is_unity_object_alive(o))
                .unwrap_or(cuffs);
            let contained_in: *mut Il2CppObject =
                read_field(returned, offsets::proto::item::instance::CONTAINED_IN);
            let stored_ok = contained_in == local_char;
            let guid = read_persistent_guid(returned);
            (stored_ok, guid)
        }
    }

    /// Stage 3a step 2 (Host): attach `cuffs_guid` onto Client's remote avatar (`PeerBody(2)`),
    /// returning the active (possibly `replaceOnOwnerChange`-swapped) item GUID.
    pub(super) unsafe fn autotest_host_attach_cuffs_to_client(
        &self,
        cuffs_guid: PersistentGuid,
    ) -> Option<PersistentGuid> {
        unsafe {
            let cuffs = lookup_actor_by_guid(cuffs_guid)?;
            let remote_peer2 = self
                .scene_bridge
                .avatars()
                .bound_raw_ptr(2)
                .filter(|&c| is_unity_object_alive(c))?;
            ensure_character_blend_shapes_ready(remote_peer2);
            for slot_params in [
                vec!["body".to_string(), "back".to_string()],
                vec!["body".to_string(), "front".to_string()],
            ] {
                let str_arr =
                    build_managed_string_array(&slot_params).unwrap_or(core::ptr::null_mut());
                let mut level: i32 = 3;
                let mut sort_type: i32 = 0;
                let mut params: [*mut c_void; 4] = [
                    remote_peer2 as *mut c_void,
                    str_arr as *mut c_void,
                    (&mut level as *mut i32).cast::<c_void>(),
                    (&mut sort_type as *mut i32).cast::<c_void>(),
                ];
                let returned = METHOD_ITEM_SET_OWNER
                    .invoke_instance(cuffs, &mut params)
                    .ok()
                    .filter(|&o| is_unity_object_alive(o))
                    .unwrap_or(cuffs);
                let owner: *mut Il2CppObject =
                    read_field(returned, offsets::proto::item::instance::CONTAINED_IN);
                if owner == remote_peer2 {
                    return read_persistent_guid(returned).or(Some(cuffs_guid));
                }
            }
            find_first_worn_restraint(remote_peer2)
                .and_then(|item| read_persistent_guid(item))
                .or(Some(cuffs_guid))
        }
    }

    /// Stage 3a step 3 (Host): lock + set security on `cuffs_guid` (firing `ItemLockSync` +
    /// `ItemSecuritySync` hooks).
    pub(super) unsafe fn autotest_host_lock_and_secure_cuffs(&self, cuffs_guid: PersistentGuid) {
        unsafe {
            let cuffs = lookup_actor_by_guid(cuffs_guid).or_else(|| {
                self.scene_bridge
                    .avatars()
                    .bound_raw_ptr(2)
                    .and_then(|c| find_first_worn_restraint(c))
            });
            let Some(cuffs) = cuffs else {
                return;
            };
            if let Some(lock_comp) = get_item_component(cuffs, types::proto::ITEM_LOCK) {
                let mut locked: u8 = 1;
                let mut sound: u8 = 0;
                let mut params: [*mut c_void; 2] = [
                    (&mut locked as *mut u8).cast::<c_void>(),
                    (&mut sound as *mut u8).cast::<c_void>(),
                ];
                let _ = METHOD_ITEM_LOCK_LOCK.invoke_instance(lock_comp, &mut params);
            }
            if let Some(restraint) = get_item_component(cuffs, types::proto::ITEM_RESTRAINT) {
                let mut sec: f32 = 55.0;
                let mut params: [*mut c_void; 1] = [(&mut sec as *mut f32).cast::<c_void>()];
                let _ = METHOD_ITEM_RESTRAINT_SET_SECURITY.invoke_instance(restraint, &mut params);
            }
        }
    }

    /// Stage 3b (Host): unlock & detach `cuffs_guid` from Client's remote avatar.
    pub(super) unsafe fn autotest_host_unlock_and_remove_cuffs(
        &self,
        cuffs_guid: Option<PersistentGuid>,
    ) {
        unsafe {
            let cuffs = cuffs_guid
                .and_then(|g| lookup_actor_by_guid(g))
                .or_else(|| {
                    self.scene_bridge
                        .avatars()
                        .bound_raw_ptr(2)
                        .and_then(|c| find_first_worn_restraint(c))
                });
            let Some(cuffs) = cuffs else {
                return;
            };
            if let Some(lock_comp) = get_item_component(cuffs, types::proto::ITEM_LOCK) {
                let mut locked: u8 = 0;
                let mut sound: u8 = 0;
                let mut params: [*mut c_void; 2] = [
                    (&mut locked as *mut u8).cast::<c_void>(),
                    (&mut sound as *mut u8).cast::<c_void>(),
                ];
                let _ = METHOD_ITEM_LOCK_LOCK.invoke_instance(lock_comp, &mut params);
            }
            let old_owner: *mut Il2CppObject =
                read_field(cuffs, offsets::proto::item::instance::CONTAINED_IN);
            ensure_character_blend_shapes_ready(old_owner);
            let empty = build_managed_string_array(&[]).unwrap_or(core::ptr::null_mut());
            let mut level: i32 = 0;
            let mut sort_type: i32 = 0;
            let mut params: [*mut c_void; 4] = [
                core::ptr::null_mut(),
                empty as *mut c_void,
                (&mut level as *mut i32).cast::<c_void>(),
                (&mut sort_type as *mut i32).cast::<c_void>(),
            ];
            let returned = METHOD_ITEM_SET_OWNER
                .invoke_instance(cuffs, &mut params)
                .unwrap_or(core::ptr::null_mut());
            if is_unity_object_alive(old_owner) {
                let _ = cleanup_detached_character_attachments(old_owner, cuffs, returned);
            }
        }
    }
}
