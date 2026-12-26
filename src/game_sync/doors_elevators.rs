//! Scene indexing and authoritative `Proto.Door` / `Proto.Elevator` application via
//! `il2cpp_runtime_invoke`.

use crate::avatar::is_unity_object_alive;
use crate::game_sync::il2cpp_ops::{
    get_component_transform, get_transform_position, read_persistent_guid,
};
use crate::game_sync::methods::{
    METHOD_DOOR_LOCK, METHOD_DOOR_START_CLOSE, METHOD_DOOR_START_OPEN, METHOD_DOOR_UNLOCK,
    METHOD_ELEVATOR_CALL, METHOD_ELEVATOR_START_MOVING,
};
use crate::game_sync::{ProtoDoor, ProtoElevator, SceneSyncBridge};
use crate::protocol::{DoorAction, ElevatorAction, NetVec3, PersistentGuid};
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject, MethodInfo, Vector3};
use fots_modloader_sdk::generated::{offsets, rvas};
use fots_modloader_sdk::il2cpp::invoke::invoke_dynamic_instance;
use fots_modloader_sdk::il2cpp::{read_field, GcHandle};
use fots_modloader_sdk::log::{log_info, log_warn};
use fots_modloader_sdk::unity::Object;

/// Read `(locked, open)` booleans directly from `Proto.Door` (`+0x3B3`, `+0x3AC`).
pub(crate) unsafe fn read_door_flags(door: *mut Il2CppObject) -> (bool, bool) {
    let locked_raw: u8 = read_field(door, offsets::proto::door::instance::LOCKED);
    let open_raw: u8 = read_field(door, offsets::proto::door::instance::OPEN);
    (locked_raw != 0, open_raw != 0)
}

/// Read `Proto.Elevator.GetPosition()` (`0x7C3380`), falling back to component transform position.
pub(crate) unsafe fn get_elevator_position(elevator: *mut Il2CppObject) -> Option<NetVec3> {
    if elevator.is_null() {
        return None;
    }
    if let Some(api) = Il2CppApi::get() {
        type FnGetElevPos = unsafe extern "C" fn(*mut Il2CppObject, *const MethodInfo) -> Vector3;
        let func: FnGetElevPos =
            core::mem::transmute(api.rva_ptr(rvas::proto::elevator::GET_POSITION_A1.rva));
        return Some(func(elevator, core::ptr::null()).into());
    }
    let tf = get_component_transform(elevator)?;
    get_transform_position(tf).map(Into::into)
}

impl SceneSyncBridge {
    /// Scan active scene `Proto.Door` and `Proto.Elevator` objects and cache them by `PersistentGuid`.
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn refresh_scene_objects(&mut self) {
        self.doors.clear();
        self.elevators.clear();

        if Il2CppApi::get().is_none() {
            return;
        }

        if let Ok(door_arr) = Object::find_objects_of_type::<ProtoDoor>(true) {
            for &ptr in door_arr.as_slice() {
                if ptr.is_null() {
                    continue;
                }
                if let Some(guid) = read_persistent_guid(ptr) {
                    if let Ok(handle) = GcHandle::new(ptr, false) {
                        self.doors.insert(guid, handle);
                    }
                }
            }
        }

        if let Ok(elev_arr) = Object::find_objects_of_type::<ProtoElevator>(true) {
            for &ptr in elev_arr.as_slice() {
                if ptr.is_null() {
                    continue;
                }
                if let Some(guid) = read_persistent_guid(ptr) {
                    if let Ok(handle) = GcHandle::new(ptr, false) {
                        self.elevators.insert(guid, handle);
                    }
                }
            }
        }

        log_info(
            "mp-sync",
            format!(
                "indexed {} doors and {} elevators in active scene",
                self.doors.len(),
                self.elevators.len()
            ),
        );
    }

    /// Apply an authoritative replicated door action on the Unity main thread under
    /// `SuppressCategory::Doors`, using runtime-class virtual dispatch (`invoke_dynamic_instance`)
    /// so `DoorPivoting::StartOpen` / `DoorAnimated::StartOpen` overrides actually run (`#305` §3).
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn apply_door_action(
        &mut self,
        guid: PersistentGuid,
        action: &DoorAction,
        authoritative_locked: bool,
    ) -> bool {
        if Il2CppApi::get().is_none() {
            return false;
        }
        if !self.doors.contains_key(&guid) {
            self.refresh_scene_objects();
        }
        let Some(handle) = self.doors.get(&guid) else {
            log_warn("mp-sync", format!("door {guid} not found in active scene"));
            return false;
        };
        let door = handle.target();
        if !is_unity_object_alive(door) {
            log_warn(
                "mp-sync",
                format!("door {guid} is null/destroyed; skipping {action:?}"),
            );
            return false;
        }

        let _guard = SuppressGuard::enter(SuppressCategory::Doors);
        // If the remote action says the door is unlocked (`!authoritative_locked`) while our local
        // door instance is still locked, unlock it virtually before opening/closing (`#305` §3).
        if matches!(action, DoorAction::Open { .. } | DoorAction::Close { .. })
            && !authoritative_locked
        {
            let (cur_locked, _) = read_door_flags(door);
            if cur_locked {
                let mut silent: u8 = 0;
                let mut u_params: [*mut c_void; 1] = [(&mut silent as *mut u8).cast::<c_void>()];
                let _ =
                    invoke_dynamic_instance(door, b"Unlock\0", 1, &mut u_params, "Door::Unlock")
                        .or_else(|_| METHOD_DOOR_UNLOCK.invoke_instance(door, &mut u_params));
            }
        }

        let res = match *action {
            DoorAction::Unlock { with_sound } => {
                let mut ws: u8 = u8::from(with_sound);
                let mut params: [*mut c_void; 1] = [(&mut ws as *mut u8).cast::<c_void>()];
                invoke_dynamic_instance(door, b"Unlock\0", 1, &mut params, "Door::Unlock")
                    .or_else(|_| METHOD_DOOR_UNLOCK.invoke_instance(door, &mut params))
            }
            DoorAction::Lock { with_sound } => {
                let mut ws: u8 = u8::from(with_sound);
                let mut params: [*mut c_void; 1] = [(&mut ws as *mut u8).cast::<c_void>()];
                invoke_dynamic_instance(door, b"Lock\0", 1, &mut params, "Door::Lock")
                    .or_else(|_| METHOD_DOOR_LOCK.invoke_instance(door, &mut params))
            }
            DoorAction::Open { factor, force: _ } => {
                let mut f: f32 = factor;
                // Always pass force=true on remote Open so DoorPivoting::Engage never drops a latched door.
                let mut fr: u8 = 1;
                let mut params: [*mut c_void; 2] = [
                    (&mut f as *mut f32).cast::<c_void>(),
                    (&mut fr as *mut u8).cast::<c_void>(),
                ];
                invoke_dynamic_instance(door, b"StartOpen\0", 2, &mut params, "Door::StartOpen")
                    .or_else(|_| METHOD_DOOR_START_OPEN.invoke_instance(door, &mut params))
            }
            DoorAction::Close { factor, force: _ } => {
                let mut f: f32 = factor;
                // Always pass force=true on remote Close so latched/pivoting doors close reliably.
                let mut fr: u8 = 1;
                let mut params: [*mut c_void; 2] = [
                    (&mut f as *mut f32).cast::<c_void>(),
                    (&mut fr as *mut u8).cast::<c_void>(),
                ];
                invoke_dynamic_instance(door, b"StartClose\0", 2, &mut params, "Door::StartClose")
                    .or_else(|_| METHOD_DOOR_START_CLOSE.invoke_instance(door, &mut params))
            }
        };
        if let Err(ref err) = res {
            log_warn(
                "mp-sync",
                format!("apply_door_action({guid}, {action:?}) failed: {err}"),
            );
        }
        res.is_ok()
    }

    /// Apply an authoritative replicated elevator transition under `SuppressCategory::Elevators`,
    /// invoking `Proto.Elevator::*` strictly via `il2cpp_runtime_invoke`.
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn apply_elevator_action(
        &mut self,
        guid: PersistentGuid,
        action: &ElevatorAction,
        _target_floor_index: i32,
    ) -> bool {
        if Il2CppApi::get().is_none() {
            return false;
        }
        if !self.elevators.contains_key(&guid) {
            self.refresh_scene_objects();
        }
        let Some(handle) = self.elevators.get(&guid) else {
            log_warn(
                "mp-sync",
                format!("elevator {guid} not found in active scene"),
            );
            return false;
        };
        let elev = handle.target();
        if !is_unity_object_alive(elev) {
            log_warn(
                "mp-sync",
                format!("elevator {guid} is null/destroyed; skipping {action:?}"),
            );
            return false;
        }

        let _guard = SuppressGuard::enter(SuppressCategory::Elevators);
        let res = match *action {
            ElevatorAction::Call { floor_index, force } => {
                let mut fi: i32 = floor_index;
                let mut fr: u8 = u8::from(force);
                let mut params: [*mut c_void; 2] = [
                    (&mut fi as *mut i32).cast::<c_void>(),
                    (&mut fr as *mut u8).cast::<c_void>(),
                ];
                METHOD_ELEVATOR_CALL.invoke_instance(elev, &mut params)
            }
            ElevatorAction::StartMoving => {
                METHOD_ELEVATOR_START_MOVING.invoke_instance(elev, &mut [])
            }
            ElevatorAction::UiButtonPressed { .. } => {
                // Elevator::Call is the single authoritative floor call; never invoke Call
                // again from UiButtonPressed.
                return true;
            }
        };
        res.is_ok()
    }
}
