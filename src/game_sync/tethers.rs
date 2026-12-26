//! Phase 2 authoritative `Proto.Tether` receiver application (`Apply`, `Clear`, `SetTetherData`).
//!
//! Obi ropes regenerate locally inside `Proto.Tether::Apply` -> `SpawnRopes` (`0x8F6B00`).

use crate::game_sync::SceneSyncBridge;
use crate::game_sync::hooks_items::{OFFSET_MOVING_FLOAT_CURRENT, OFFSET_MOVING_FLOAT_TARGET};
use crate::game_sync::il2cpp_ops::read_local_character;
use crate::game_sync::items::{ApplyEntityResult, DecodeTargetError, decode_target_ref};
use crate::game_sync::methods_items::{
    METHOD_TETHER_APPLY, METHOD_TETHER_CLEAR, METHOD_TETHER_SET_TETHER_DATA, lookup_actor_by_guid,
};
use crate::protocol::TetherSyncData;
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject};
use fots_modloader_sdk::generated::offsets;
use fots_modloader_sdk::il2cpp::{Il2CppString, write_ref_field, write_value_field};

unsafe fn write_moving_float(tether: *mut Il2CppObject, base_off: usize, value: f32) {
    unsafe {
        if value.is_finite() {
            write_value_field::<f32>(tether, base_off + OFFSET_MOVING_FLOAT_TARGET, value);
            write_value_field::<f32>(tether, base_off + OFFSET_MOVING_FLOAT_CURRENT, value);
        }
    }
}

impl SceneSyncBridge {
    /// Apply an authoritative `Proto.Tether` state (`Apply`, `Clear`, `SetTetherData`, endpoints,
    /// and spring/damper/min/max `MovingFloat` factors) strictly via `il2cpp_runtime_invoke`
    /// under `SuppressCategory::Items`.
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn apply_tether_sync(
        &mut self,
        data: &TetherSyncData,
        local_peer_id: u32,
    ) -> ApplyEntityResult {
        unsafe {
            if Il2CppApi::get().is_none() || data.tether_guid.is_empty() {
                return ApplyEntityResult::Failed;
            }
            let Some(tether) = lookup_actor_by_guid(data.tether_guid) else {
                return ApplyEntityResult::MissingEntity(data.tether_guid);
            };

            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            if !data.active {
                return if METHOD_TETHER_CLEAR.invoke_instance(tether, &mut []).is_ok() {
                    ApplyEntityResult::Applied
                } else {
                    ApplyEntityResult::Failed
                };
            }

            let local_char = read_local_character();
            let source_ptr =
                match decode_target_ref(data.source, local_char, local_peer_id, self.avatars()) {
                    Ok(ptr) => ptr,
                    Err(DecodeTargetError::MissingEntity(missing)) => {
                        return ApplyEntityResult::MissingEntity(missing);
                    }
                    Err(DecodeTargetError::MissingPeerAvatar(pid)) => {
                        return ApplyEntityResult::MissingPeerAvatar(pid);
                    }
                };
            let target_ptr =
                match decode_target_ref(data.target, local_char, local_peer_id, self.avatars()) {
                    Ok(ptr) => ptr,
                    Err(DecodeTargetError::MissingEntity(missing)) => {
                        return ApplyEntityResult::MissingEntity(missing);
                    }
                    Err(DecodeTargetError::MissingPeerAvatar(pid)) => {
                        return ApplyEntityResult::MissingPeerAvatar(pid);
                    }
                };

            // Invoke SetTetherData BEFORE writing SOURCE/TARGET/FORCE_RAGDOLL and factors because
            // Tether::SetTetherData internally calls Clear() and overwrites forceRagdoll (+0x360).
            if !data.tether_data_name.trim().is_empty()
                && let Ok(preset) = Il2CppString::new(&data.tether_data_name)
            {
                let mut preset_params: [*mut c_void; 1] = [preset.as_ptr() as *mut c_void];
                let _ = METHOD_TETHER_SET_TETHER_DATA.invoke_instance(tether, &mut preset_params);
            }

            let _ = write_ref_field(tether, offsets::proto::tether::instance::SOURCE, source_ptr);
            let _ = write_ref_field(tether, offsets::proto::tether::instance::TARGET, target_ptr);
            write_value_field::<u8>(
                tether,
                offsets::proto::tether::instance::FORCE_RAGDOLL,
                u8::from(data.force_ragdoll),
            );
            write_moving_float(
                tether,
                offsets::proto::tether::instance::SPRING_FACTOR,
                data.spring_factor,
            );
            write_moving_float(
                tether,
                offsets::proto::tether::instance::DAMPER_FACTOR,
                data.damper_factor,
            );
            write_moving_float(
                tether,
                offsets::proto::tether::instance::MIN_DISTANCE_FACTOR,
                data.min_distance_factor,
            );
            write_moving_float(
                tether,
                offsets::proto::tether::instance::MAX_DISTANCE_FACTOR,
                data.max_distance_factor,
            );

            let mut immediate: u8 = u8::from(data.immediate);
            let mut apply_params: [*mut c_void; 1] = [(&mut immediate as *mut u8).cast::<c_void>()];
            if METHOD_TETHER_APPLY
                .invoke_instance(tether, &mut apply_params)
                .is_ok()
            {
                ApplyEntityResult::Applied
            } else {
                ApplyEntityResult::Failed
            }
        }
    }
}
