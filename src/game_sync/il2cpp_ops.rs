//! Main-thread Unity/Proto runtime operations built over `game_sync::methods`.

use crate::avatar::{is_unity_object_alive, read_character_override_arms_weight};
use crate::game_sync::methods::{
    METHOD_CAMERA_GET_MAIN, METHOD_CHARACTER_GET_SPEECH_CLARITY,
    METHOD_CHARACTER_MODEL_SET_MATERIAL_ROUGHNESS, METHOD_CHARACTER_MODEL_SET_MATERIAL_TINT,
    METHOD_CHARACTER_MODEL_SET_TEMPLATE, METHOD_EHA_GET_HEAD_DIRECTION,
    METHOD_GAME_MANAGER_GO_TO_MAIN_MENU, METHOD_GAME_MANAGER_LOAD_GAME,
    METHOD_RIGIDBODY_GET_VELOCITY, METHOD_SESSION_SAVE_TO_DISK,
};
use crate::game_sync::{LocalPlayerPose, RawColor};
use crate::protocol::{
    CharacterAppearance, NetQuat, NetVec3, PersistentGuid, quantize_signed_f32, quantize_unit_f32,
};
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject, MethodInfo, Vector3};
use fots_modloader_sdk::generated::{offsets, rvas};
use fots_modloader_sdk::il2cpp::{Il2CppString, read_field, unbox_value};
use fots_modloader_sdk::unity::GameManager;
use std::path::Path;

pub use fots_modloader_sdk::unity::{
    get_component_game_object, get_component_transform, get_transform_forward,
    get_transform_parent, get_transform_position, get_transform_rotation,
    read_il2cpp_object_class_name, read_local_character, read_unity_object_name,
    resources_find_objects_of_type_all_raw as find_objects_of_type_all, set_game_object_active,
    set_transform_position, set_transform_rotation,
};

/// Read `UnityEngine.Time.get_timeScale()` (`0x2B310F0`).
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn get_time_scale() -> Option<f32> {
    unsafe {
        let api = Il2CppApi::get()?;
        type FnGetTimeScale = unsafe extern "C" fn(*const MethodInfo) -> f32;
        let func: FnGetTimeScale =
            core::mem::transmute(api.rva_ptr(rvas::unity_engine::time::GET_TIME_SCALE.rva));
        Some(func(core::ptr::null()))
    }
}

/// Call `UnityEngine.Time.set_timeScale(float)` (`0x2B312A0`).
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn set_time_scale(scale: f32) -> Result<(), String> {
    unsafe {
        let api = Il2CppApi::get().ok_or_else(|| "Il2CppApi not initialized".to_string())?;
        type FnSetTimeScale = unsafe extern "C" fn(f32, *const MethodInfo);
        let func: FnSetTimeScale =
            core::mem::transmute(api.rva_ptr(rvas::unity_engine::time::SET_TIME_SCALE.rva));
        func(scale, core::ptr::null());
        Ok(())
    }
}

/// Read `UnityEngine.Rigidbody::get_velocity()` (`0x2B9E600`) via `il2cpp_runtime_invoke`
/// (unboxing the returned `Vector3` value object).
///
/// # Safety
/// Must be called on the Unity main thread with a live `UnityEngine.Rigidbody`.
pub unsafe fn get_rigidbody_velocity(rigidbody: *mut Il2CppObject) -> Option<Vector3> {
    unsafe {
        if !is_unity_object_alive(rigidbody) {
            return None;
        }
        let boxed = METHOD_RIGIDBODY_GET_VELOCITY
            .invoke_instance(rigidbody, &mut [])
            .ok()?;
        unbox_value::<Vector3>(boxed)
    }
}

/// Read `Proto.Persistent.get_Guid()` (`0x8942A0`) via `fots_modloader_sdk::unity::read_persistent_guid`.
///
/// # Safety
/// Must be called on the Unity main thread with a valid `Proto.Persistent` pointer.
pub unsafe fn read_persistent_guid(persistent: *mut Il2CppObject) -> Option<PersistentGuid> {
    unsafe { fots_modloader_sdk::unity::read_persistent_guid(persistent).map(PersistentGuid) }
}

/// `Proto.Character.eyeAndHeadAnimator` (`dump.cs` L70392).
pub const OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR: usize = 0x880;
/// `RealisticEyeMovements.EyeAndHeadAnimator.headComponent` (`#241`).
pub const OFFSET_EHA_HEAD_COMPONENT: usize = 0x120;

/// Minimum dot product between `Camera.main.transform.forward` and `character.transform.forward`
/// for preferring the smooth camera forward vector over `EyeAndHeadAnimator::GetHeadDirection()`
/// (`#305` §1: avoids `useHeadJitter`/breathing wobble and zeroed FPV pitch while falling back
/// cleanly when the player orbits the 3rd-person camera in front of their own face).
pub const HEAD_LOOK_CAM_FORWARD_MIN_DOT: f32 = -0.2;

#[inline]
fn normalize_valid_dir(dir: Option<NetVec3>) -> Option<NetVec3> {
    dir.filter(|d| d.x.is_finite() && d.y.is_finite() && d.z.is_finite() && d.length_sq() > 1e-6)
        .map(NetVec3::normalized)
}

/// Select the smoothest authoritative local head-look direction (`#305` §1):
/// 1. Prefer `cam_fwd` whenever `dot(cam_fwd, char_fwd) >= -0.2` (full pitch in both 1st & 3rd
///    person, zero `useHeadJitter` noise).
/// 2. Fall back to `eha_head_dir` when orbiting in front of the local character's face.
/// 3. Final fallback: `char_fwd` (or `+Z`).
pub fn select_local_head_look_dir(
    cam_fwd: Option<NetVec3>,
    eha_head_dir: Option<NetVec3>,
    char_fwd: Option<NetVec3>,
) -> NetVec3 {
    let body_fwd = normalize_valid_dir(char_fwd).unwrap_or(NetVec3::new(0.0, 0.0, 1.0));
    if let Some(cam) = normalize_valid_dir(cam_fwd) {
        let dot = cam.x * body_fwd.x + cam.y * body_fwd.y + cam.z * body_fwd.z;
        if dot >= HEAD_LOOK_CAM_FORWARD_MIN_DOT {
            return cam;
        }
    }
    if let Some(eha) = normalize_valid_dir(eha_head_dir) {
        return eha;
    }
    body_fwd
}

/// Sample the local character's true 3D head/camera look direction (yaw + vertical pitch, `#305` §1):
/// prefers `Camera.main.transform.forward` (`0x2AE6510`) whenever `dot(cam_fwd, char_fwd) >= -0.2`,
/// falling back to `EyeAndHeadAnimator::GetHeadDirection()` (`0xA09530`) when orbiting in front
/// of the local character, and finally `character.transform.forward`.
unsafe fn read_local_head_look_dir(ch: *mut Il2CppObject, ch_tf: *mut Il2CppObject) -> NetVec3 {
    unsafe {
        let char_fwd = get_transform_forward(ch_tf).map(NetVec3::from);
        let cam_fwd = METHOD_CAMERA_GET_MAIN
            .invoke_static(&mut [])
            .ok()
            .filter(|&cam| is_unity_object_alive(cam))
            .and_then(|cam| get_component_transform(cam))
            .and_then(|cam_tf| get_transform_forward(cam_tf))
            .map(NetVec3::from);

        // Fast path: if camera forward is aligned with the character, skip EHA invoke completely.
        if let (Some(cam), Some(body)) =
            (normalize_valid_dir(cam_fwd), normalize_valid_dir(char_fwd))
        {
            let dot = cam.x * body.x + cam.y * body.y + cam.z * body.z;
            if dot >= HEAD_LOOK_CAM_FORWARD_MIN_DOT {
                return cam;
            }
        }

        let mut eha_dir = None;
        let eha: *mut Il2CppObject = read_field(ch, OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR);
        if is_unity_object_alive(eha) {
            let head_comp: usize = read_field(eha, OFFSET_EHA_HEAD_COMPONENT);
            if head_comp != 0
                && let Ok(boxed) = METHOD_EHA_GET_HEAD_DIRECTION.invoke_instance(eha, &mut [])
                && !boxed.is_null()
            {
                let v_ptr = (boxed as *const u8).add(core::mem::size_of::<Il2CppObject>())
                    as *const Vector3;
                eha_dir = Some(NetVec3::from(core::ptr::read_unaligned(v_ptr)));
            }
        }

        select_local_head_look_dir(cam_fwd, eha_dir, char_fwd)
    }
}

/// Sample the local player's `Proto.Character` world pose on the Unity main thread.
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn read_local_player_pose(
    prev_pos: Option<NetVec3>,
    dt_secs: f32,
) -> Option<LocalPlayerPose> {
    unsafe {
        let ch = read_local_character()?;
        let tf = get_component_transform(ch)?;
        let control_mode_raw: i32 =
            read_field(ch, offsets::proto::character::instance::CONTROL_MODE);
        let control_mode = control_mode_raw.clamp(0, u8::MAX as i32) as u8;
        let mut pos: NetVec3 = get_transform_position(tf)?.into();
        // In RagdollAlive/RagdollDead (`control_mode != 0`), `PositionAndRotateAnimatedSkeleton`
        // moves `character.transform.position` up to `ragdollController.hip (+0x40)` (~0.95m above
        // floor). Transmit true lowest-foot world Y so animated-fallback remote clones stay grounded.
        if control_mode != 0 {
            let rc: *mut Il2CppObject =
                read_field(ch, offsets::proto::character::instance::RAGDOLL_CONTROLLER);
            if is_unity_object_alive(rc) {
                let foot_l: *mut Il2CppObject =
                    read_field(rc, offsets::proto::ragdoll_controller::instance::FOOT_LEFT);
                let foot_r: *mut Il2CppObject =
                    read_field(rc, offsets::proto::ragdoll_controller::instance::FOOT_RIGHT);
                let fl_y = get_transform_position(foot_l)
                    .map(|v| v.y)
                    .filter(|y| y.is_finite());
                let fr_y = get_transform_position(foot_r)
                    .map(|v| v.y)
                    .filter(|y| y.is_finite());
                match (fl_y, fr_y) {
                    (Some(a), Some(b)) => pos.y = a.min(b),
                    (Some(a), None) | (None, Some(a)) => pos.y = a,
                    (None, None) => {
                        let hip: *mut Il2CppObject =
                            read_field(rc, offsets::proto::ragdoll_controller::instance::HIP);
                        if let Some(h) = get_transform_position(hip).filter(|v| v.y.is_finite()) {
                            pos.y = h.y - 0.90;
                        }
                    }
                }
            }
        }
        let rot: NetQuat = get_transform_rotation(tf)?.into();
        let look_dir: NetVec3 = read_local_head_look_dir(ch, tf);
        let fd_vel = if let Some(prev) = prev_pos {
            if dt_secs > 1e-4 {
                NetVec3::new(
                    (pos.x - prev.x) / dt_secs,
                    (pos.y - prev.y) / dt_secs,
                    (pos.z - prev.z) / dt_secs,
                )
            } else {
                NetVec3::ZERO
            }
        } else {
            NetVec3::ZERO
        };
        let rb: *mut Il2CppObject = read_field(ch, offsets::proto::character::instance::RIGIDBODY);
        let vel = get_rigidbody_velocity(rb)
            .map(NetVec3::from)
            .filter(|v| v.x.is_finite() && v.y.is_finite() && v.z.is_finite())
            .unwrap_or(fd_vel);

        let stance_raw: i32 = read_field(ch, offsets::proto::character::instance::STANCE);
        let stance = stance_raw.clamp(0, u8::MAX as i32) as u8;

        let anim_in_raw: Vector3 =
            read_field(ch, offsets::proto::character::instance::CHARACTER_INPUT);
        let anim_input = if anim_in_raw.x.is_finite()
            && anim_in_raw.y.is_finite()
            && anim_in_raw.z.is_finite()
        {
            NetVec3::from(anim_in_raw)
        } else {
            NetVec3::ZERO
        };
        let anim_horiz_raw: f32 = read_field(
            ch,
            offsets::proto::character::instance::HORIZONTAL_MAGNITUDE,
        );
        let anim_horiz_mag = if anim_horiz_raw.is_finite() {
            anim_horiz_raw.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let is_grounded: bool =
            read_field::<u8>(ch, offsets::proto::character::instance::IS_GROUNDED) != 0;
        let arms_alt_raw: f32 = read_field(ch, offsets::proto::character::instance::ARMS_ALTERNATE);
        let arms_horiz_raw: f32 =
            read_field(ch, offsets::proto::character::instance::ARMS_HORIZONTAL);
        let arms_vert_raw: f32 = read_field(ch, offsets::proto::character::instance::ARMS_VERTICAL);
        let guard_h_raw: f32 = read_field(ch, offsets::proto::character::instance::GUARD_HEIGHT);
        let override_arms_raw: f32 = read_character_override_arms_weight(ch);

        Some(LocalPlayerPose {
            pos,
            rot: rot.normalized(),
            vel,
            look_dir: look_dir.normalized(),
            stance,
            anim_input,
            anim_horiz_mag,
            is_grounded,
            control_mode,
            arms_alternate: quantize_signed_f32(arms_alt_raw),
            arms_horizontal: quantize_signed_f32(arms_horiz_raw),
            arms_vertical: quantize_signed_f32(arms_vert_raw),
            guard_height: quantize_unit_f32(guard_h_raw),
            override_arms_weight: quantize_unit_f32(override_arms_raw),
        })
    }
}

/// Teleport the local player's `Proto.Character` to `(pos, rot)` via `Character::Teleport`
/// (`il2cpp_runtime_invoke`).
///
/// # Safety
/// Must be called on the Unity main thread.
/// `Proto.Character.isTeleporting` field offset (`public bool isTeleporting; // 0xD80`).
pub const OFFSET_CHARACTER_IS_TELEPORTING: usize = 0xD80;

/// Read `Proto.Character::GetSpeechClarity()` (`0x734D00`) on `localChar` (`0.0..=1.0`).
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn read_local_speech_clarity() -> Option<f32> {
    unsafe {
        let ch = read_local_character()?;
        if !is_unity_object_alive(ch) {
            return None;
        }
        let boxed = METHOD_CHARACTER_GET_SPEECH_CLARITY
            .invoke_instance(ch, &mut [])
            .ok()?;
        let clarity = unbox_value::<f32>(boxed)?;
        clarity.is_finite().then(|| clarity.clamp(0.0, 1.0))
    }
}

/// Returns `true` when the local player's `Proto.Character` has an in-flight async
/// `Character::Teleport` (`isTeleporting != 0`), meaning its live `Transform` may still be at
/// the pre-teleport holding-pen position until `TeleportFinish()` runs.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn is_local_character_teleporting() -> bool {
    unsafe {
        read_local_character()
            .filter(|&ch| is_unity_object_alive(ch))
            .is_some_and(|ch| read_field::<u8>(ch, OFFSET_CHARACTER_IS_TELEPORTING) != 0)
    }
}

/// Teleport the local player's `Proto.Character` via `Proto.Character::Teleport`.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn teleport_local_player(pos: NetVec3, rot: NetQuat) -> Result<(), String> {
    unsafe {
        let ch = read_local_character()
            .ok_or_else(|| "local Proto.Character not available".to_string())?;
        crate::avatar::call_character_teleport(ch, pos, rot)
    }
}

/// Save the Host's live `Proto.Session` to `full_path` via `Proto.Session::SaveToDisk` (`0x8C4120`),
/// invoked strictly through `il2cpp_runtime_invoke`.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn save_host_session_to_disk(full_path: &Path) -> Result<(), String> {
    unsafe {
        let _api = Il2CppApi::get().ok_or_else(|| "Il2CppApi not initialized".to_string())?;
        let (is_playing, loading_scenes) = crate::avatar::read_world_ready_flags()
            .ok_or_else(|| "GameManager instance is null".to_string())?;
        if !is_playing {
            return Err("host is not currently in-world (isPlaying == 0)".to_string());
        }
        if loading_scenes {
            return Err("host is currently loading scenes (loadingScenes != 0)".to_string());
        }
        if is_local_character_teleporting() {
            return Err(
                "host local character is still teleporting (isTeleporting != 0)".to_string(),
            );
        }
        let gm =
            GameManager::instance()?.ok_or_else(|| "GameManager instance is null".to_string())?;
        let session: *mut Il2CppObject =
            read_field(gm.as_ptr(), offsets::proto::game_manager::instance::SESSION);
        if !is_unity_object_alive(session) {
            return Err("GameManager.session is null or destroyed".to_string());
        }
        if let Some(parent) = full_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let path_str = full_path.to_string_lossy();
        let il2cpp_path = Il2CppString::new(&path_str)?;
        let mut autosave: u8 = 0;
        let mut params: [*mut c_void; 2] = [
            il2cpp_path.as_ptr() as *mut c_void,
            (&mut autosave as *mut u8).cast::<c_void>(),
        ];
        let boxed = METHOD_SESSION_SAVE_TO_DISK.invoke_instance(session, &mut params)?;
        let ok = !boxed.is_null()
            && *((boxed as *const u8).add(core::mem::size_of::<Il2CppObject>())) != 0;
        if ok {
            Ok(())
        } else {
            Err(format!("Session::SaveToDisk returned false for {path_str}"))
        }
    }
}

/// Load a Host snapshot `.sav` on the Client via `Proto.GameManager::LoadGame` (`0x840310`),
/// invoked strictly through `il2cpp_runtime_invoke`.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn load_client_game_from_disk(full_path: &Path) -> Result<(), String> {
    unsafe {
        let _api = Il2CppApi::get().ok_or_else(|| "Il2CppApi not initialized".to_string())?;
        let gm =
            GameManager::instance()?.ok_or_else(|| "GameManager instance is null".to_string())?;
        let gm_ptr = gm.as_ptr();
        if !is_unity_object_alive(gm_ptr) {
            return Err("GameManager instance is destroyed".to_string());
        }
        let is_playing: u8 = read_field(gm_ptr, offsets::proto::game_manager::instance::IS_PLAYING);
        let loading_scenes: u8 = read_field(
            gm_ptr,
            offsets::proto::game_manager::instance::LOADING_SCENES,
        );
        if loading_scenes != 0 {
            return Err("cannot invoke LoadGame while loadingScenes != 0".to_string());
        }
        if !full_path.is_file() {
            return Err(format!("snapshot file missing: {}", full_path.display()));
        }
        let path_str = full_path.to_string_lossy();
        let il2cpp_path = Il2CppString::new(&path_str)?;

        crate::plugin::log_to_host(
            fots_modloader_sdk::HOST_LOG_INFO,
            &format!(
                "invoking GameManager::LoadGame(gm=0x{:X}, isPlaying={}, path={})",
                gm_ptr as usize, is_playing, path_str
            ),
        );

        let mut params: [*mut c_void; 1] = [il2cpp_path.as_ptr() as *mut c_void];
        let _ = METHOD_GAME_MANAGER_LOAD_GAME.invoke_instance(gm_ptr, &mut params)?;
        Ok(())
    }
}

/// Return the Client cleanly to Main Menu via `Proto.GameManager::GoToMainMenu` (`0x83D3E0`),
/// invoked strictly through `il2cpp_runtime_invoke`.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn go_to_main_menu() -> Result<(), String> {
    unsafe {
        crate::game_sync::set_outbound_sync_enabled(false);
        let _api = Il2CppApi::get().ok_or_else(|| "Il2CppApi not initialized".to_string())?;
        let gm =
            GameManager::instance()?.ok_or_else(|| "GameManager instance is null".to_string())?;
        let gm_ptr = gm.as_ptr();
        if !is_unity_object_alive(gm_ptr) {
            return Err("GameManager instance is destroyed".to_string());
        }
        let loading_scenes: u8 = read_field(
            gm_ptr,
            offsets::proto::game_manager::instance::LOADING_SCENES,
        );
        if loading_scenes != 0 {
            return Err("cannot invoke GoToMainMenu while loadingScenes != 0".to_string());
        }

        crate::plugin::log_to_host(
            fots_modloader_sdk::HOST_LOG_INFO,
            &format!(
                "invoking GameManager::GoToMainMenu(gm=0x{:X})",
                gm_ptr as usize
            ),
        );

        let _ = METHOD_GAME_MANAGER_GO_TO_MAIN_MENU.invoke_instance(gm_ptr, &mut [])?;
        Ok(())
    }
}

/// Apply `CharacterAppearance` skin tint & roughness to a `Proto.Character`'s `CharacterModel`
/// via `il2cpp_runtime_invoke`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character` pointer.
pub unsafe fn apply_character_appearance(
    character: *mut Il2CppObject,
    appearance: &CharacterAppearance,
) -> Result<(), String> {
    unsafe {
        if !is_unity_object_alive(character) {
            return Err(
                "apply_character_appearance called on null/destroyed character".to_string(),
            );
        }
        let _guard = SuppressGuard::enter(SuppressCategory::Appearance);
        let model: *mut Il2CppObject =
            read_field(character, offsets::proto::character::instance::MODEL);
        if !is_unity_object_alive(model) {
            return Err("Proto.Character.model is null/destroyed".to_string());
        }

        let mut color = RawColor {
            r: appearance.skin_tint[0],
            g: appearance.skin_tint[1],
            b: appearance.skin_tint[2],
            a: appearance.skin_tint[3],
        };
        let mut roughness = appearance.roughness.clamp(0.0, 1.0);

        let skin_slot_offsets = [
            offsets::proto::character_model::instance::INDEX_MAT_SKIN_BODY,
            offsets::proto::character_model::instance::INDEX_MAT_SKIN_FACE,
            offsets::proto::character_model::instance::INDEX_MAT_SKIN_HEAD,
            offsets::proto::character_model::instance::INDEX_MAT_SKIN_ARMS,
            offsets::proto::character_model::instance::INDEX_MAT_SKIN_LEGS,
        ];
        for slot_off in skin_slot_offsets {
            let mut mat_index: i32 = read_field(model, slot_off);
            if mat_index >= 0 {
                let mut tint_params: [*mut c_void; 2] = [
                    (&mut mat_index as *mut i32).cast::<c_void>(),
                    (&mut color as *mut RawColor).cast::<c_void>(),
                ];
                let _ = METHOD_CHARACTER_MODEL_SET_MATERIAL_TINT
                    .invoke_instance(model, &mut tint_params);

                let mut rough_params: [*mut c_void; 2] = [
                    (&mut mat_index as *mut i32).cast::<c_void>(),
                    (&mut roughness as *mut f32).cast::<c_void>(),
                ];
                let _ = METHOD_CHARACTER_MODEL_SET_MATERIAL_ROUGHNESS
                    .invoke_instance(model, &mut rough_params);
            }
        }

        Ok(())
    }
}

/// Invoke `Proto.CharacterModel.SetCharacterTemplate` (`0x77AB80`) via `il2cpp_runtime_invoke`.
///
/// # Safety
/// Must be called on the Unity main thread with live `CharacterModel` and `CharacterTemplate` pointers.
pub unsafe fn set_character_template(
    character_model: *mut Il2CppObject,
    template_asset: *mut Il2CppObject,
    keep_existing_attachments: bool,
    attach_initial_attachments: bool,
) -> Result<(), String> {
    unsafe {
        if !is_unity_object_alive(character_model) || !is_unity_object_alive(template_asset) {
            return Err("set_character_template requires live model and template".to_string());
        }
        let _guard = SuppressGuard::enter(SuppressCategory::Appearance);
        let mut keep: u8 = u8::from(keep_existing_attachments);
        let mut attach: u8 = u8::from(attach_initial_attachments);
        let mut params: [*mut c_void; 3] = [
            template_asset as *mut c_void,
            (&mut keep as *mut u8).cast::<c_void>(),
            (&mut attach as *mut u8).cast::<c_void>(),
        ];
        let _ =
            METHOD_CHARACTER_MODEL_SET_TEMPLATE.invoke_instance(character_model, &mut params)?;
        Ok(())
    }
}
