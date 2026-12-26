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
use fots_modloader_sdk::il2cpp::{GcHandle, read_field};
use fots_modloader_sdk::log::{log_info, log_warn};
use fots_modloader_sdk::unity::Object;
use std::collections::HashMap;

/// Verified `Proto.Door.movement (+0x3A8)` (`Door.Movement`) enum values (`dump.cs`).
pub const OFFSET_DOOR_MOVEMENT: usize = 0x3A8;
pub const OFFSET_DOOR_ENGAGED: usize = 0x3B2;
pub const DOOR_MOVEMENT_NONE: i32 = 0;
pub const DOOR_MOVEMENT_CLOSING: i32 = 1;
pub const DOOR_MOVEMENT_OPENING: i32 = 2;

/// Verified `Proto.Door.open (+0x3AC)` enum values (`0 = closed`, `1 = ajar`, `2 = open`).
pub const DOOR_OPEN_CLOSED: i32 = 0;
pub const DOOR_OPEN_AJAR: i32 = 1;
pub const DOOR_OPEN_FULL: i32 = 2;

/// Minimum interval (seconds) between duplicate outbound actions of the same kind for one door
/// (stops `DoorPivoting::CheckPosition`/`FixedUpdate` from spamming 50 Hz `Close` loops, `#363`).
pub const DOOR_OUTBOUND_DEDUP_SECS: f64 = 0.35;
/// Echo-suppression window (seconds) for same-kind local callbacks after applying a remote door action.
pub const DOOR_REMOTE_SAME_ECHO_SECS: f64 = 0.65;
/// Rebound-suppression window (seconds) for immediate opposite `Open<->Close` physics bounce echoes.
pub const DOOR_REMOTE_REBOUND_SUPPRESS_SECS: f64 = 0.25;

/// Coarse door command kind used for per-door echo suppression & outbound deduplication (`#363`).
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DoorActionKind {
    Open,
    Close,
    Lock,
    Unlock,
}

impl DoorActionKind {
    #[inline]
    pub fn from_action(action: &DoorAction) -> Self {
        match action {
            DoorAction::Open { .. } => Self::Open,
            DoorAction::Close { .. } => Self::Close,
            DoorAction::Lock { .. } => Self::Lock,
            DoorAction::Unlock { .. } => Self::Unlock,
        }
    }

    #[inline]
    pub fn is_opposite_move(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Open, Self::Close) | (Self::Close, Self::Open)
        )
    }
}

/// Per-door anti-oscillation guard preventing 50 Hz Host↔Client `DoorPivoting` ping-pong storms
/// caused by asynchronous `FixedUpdate`/`CheckPosition`/`autoCloseIn` callbacks (`#363`/`#365`).
#[derive(Debug, Default)]
pub struct DoorSyncGuard {
    last_outbound: HashMap<PersistentGuid, (DoorActionKind, f64)>,
    last_remote: HashMap<PersistentGuid, (DoorActionKind, f64)>,
}

impl DoorSyncGuard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.last_outbound.clear();
        self.last_remote.clear();
    }

    /// Record that a remote authoritative `ApplyDoorState` was applied for `guid` at `now_secs`.
    pub fn record_remote_applied(
        &mut self,
        guid: PersistentGuid,
        action: &DoorAction,
        now_secs: f64,
    ) {
        if guid.is_empty() {
            return;
        }
        self.last_remote
            .insert(guid, (DoorActionKind::from_action(action), now_secs));
    }

    /// Returns `true` if a locally captured `DoorAction` should be broadcast, suppressing
    /// asynchronous remote echoes and rapid same-kind duplicates (`DoorPivoting` motor spam).
    pub fn allow_local_outbound(
        &mut self,
        guid: PersistentGuid,
        action: &DoorAction,
        now_secs: f64,
    ) -> bool {
        if guid.is_empty() {
            return false;
        }
        let kind = DoorActionKind::from_action(action);
        if let Some(&(remote_kind, remote_t)) = self.last_remote.get(&guid) {
            let elapsed = now_secs - remote_t;
            if elapsed >= 0.0 {
                if remote_kind == kind && elapsed < DOOR_REMOTE_SAME_ECHO_SECS {
                    return false;
                }
                if kind.is_opposite_move(remote_kind) && elapsed < DOOR_REMOTE_REBOUND_SUPPRESS_SECS
                {
                    return false;
                }
            }
        }
        if let Some(&(prev_kind, prev_t)) = self.last_outbound.get(&guid) {
            let elapsed = now_secs - prev_t;
            if prev_kind == kind && (0.0..DOOR_OUTBOUND_DEDUP_SECS).contains(&elapsed) {
                return false;
            }
        }
        self.last_outbound.insert(guid, (kind, now_secs));
        true
    }
}

/// Returns `true` if applying `action` would be redundant given the door's live
/// `(cur_movement, cur_open, cur_locked)` state, preventing `DoorPivoting::StartClose`/`StartOpen`
/// from re-kicking an already moving or settled hinge motor (`#363`/`#365`).
#[inline]
pub fn should_skip_redundant_door_action(
    action: &DoorAction,
    cur_movement: i32,
    cur_open: i32,
    cur_locked: bool,
) -> bool {
    match action {
        DoorAction::Open { .. } => {
            cur_movement == DOOR_MOVEMENT_OPENING || cur_open == DOOR_OPEN_FULL
        }
        DoorAction::Close { .. } => {
            cur_movement == DOOR_MOVEMENT_CLOSING || cur_open == DOOR_OPEN_CLOSED
        }
        DoorAction::Lock { .. } => cur_locked,
        DoorAction::Unlock { .. } => !cur_locked,
    }
}

/// Read `(locked, open)` booleans directly from `Proto.Door` (`+0x3B3`, `+0x3AC`).
pub(crate) unsafe fn read_door_flags(door: *mut Il2CppObject) -> (bool, bool) {
    unsafe {
        let locked_raw: u8 = read_field(door, offsets::proto::door::instance::LOCKED);
        let open_raw: i32 = read_field(door, offsets::proto::door::instance::OPEN);
        (locked_raw != 0, open_raw != DOOR_OPEN_CLOSED)
    }
}

/// Read `(movement, open_state, engaged, locked)` directly from `Proto.Door`.
unsafe fn read_door_live_state(door: *mut Il2CppObject) -> (i32, i32, bool, bool) {
    unsafe {
        let movement: i32 = read_field(door, OFFSET_DOOR_MOVEMENT);
        let open_state: i32 = read_field(door, offsets::proto::door::instance::OPEN);
        let engaged: u8 = read_field(door, OFFSET_DOOR_ENGAGED);
        let locked: u8 = read_field(door, offsets::proto::door::instance::LOCKED);
        (movement, open_state, engaged != 0, locked != 0)
    }
}

/// Read `Proto.Elevator.GetPosition()` (`0x7C3380`), falling back to component transform position.
pub(crate) unsafe fn get_elevator_position(elevator: *mut Il2CppObject) -> Option<NetVec3> {
    unsafe {
        if elevator.is_null() {
            return None;
        }
        if let Some(api) = Il2CppApi::get() {
            type FnGetElevPos =
                unsafe extern "C" fn(*mut Il2CppObject, *const MethodInfo) -> Vector3;
            let func: FnGetElevPos =
                core::mem::transmute(api.rva_ptr(rvas::proto::elevator::GET_POSITION_A1.rva));
            return Some(func(elevator, core::ptr::null()).into());
        }
        let tf = get_component_transform(elevator)?;
        get_transform_position(tf).map(Into::into)
    }
}

impl SceneSyncBridge {
    /// Scan active scene `Proto.Door` and `Proto.Elevator` objects and cache them by `PersistentGuid`.
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn refresh_scene_objects(&mut self) {
        unsafe {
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
                    if let Some(guid) = read_persistent_guid(ptr)
                        && let Ok(handle) = GcHandle::new(ptr, false)
                    {
                        self.doors.insert(guid, handle);
                    }
                }
            }

            if let Ok(elev_arr) = Object::find_objects_of_type::<ProtoElevator>(true) {
                for &ptr in elev_arr.as_slice() {
                    if ptr.is_null() {
                        continue;
                    }
                    if let Some(guid) = read_persistent_guid(ptr)
                        && let Ok(handle) = GcHandle::new(ptr, false)
                    {
                        self.elevators.insert(guid, handle);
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
        unsafe {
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
            let (cur_movement, cur_open, cur_engaged, cur_locked) = read_door_live_state(door);

            // If the remote action says the door is unlocked (`!authoritative_locked`) while our local
            // door instance is still locked, unlock it virtually before opening/closing (`#305` §3).
            if matches!(action, DoorAction::Open { .. } | DoorAction::Close { .. })
                && !authoritative_locked
                && cur_locked
            {
                let mut silent: u8 = 0;
                let mut u_params: [*mut c_void; 1] = [(&mut silent as *mut u8).cast::<c_void>()];
                let _ =
                    invoke_dynamic_instance(door, b"Unlock\0", 1, &mut u_params, "Door::Unlock")
                        .or_else(|_| METHOD_DOOR_UNLOCK.invoke_instance(door, &mut u_params));
            }

            // Skip redundant Open/Close/Lock/Unlock when the door is already moving toward or settled
            // in the target state (prevents `DoorPivoting` motor re-kicks & oscillation, `#363`).
            if should_skip_redundant_door_action(action, cur_movement, cur_open, cur_locked) {
                return true;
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
                DoorAction::Open { factor, force } => {
                    let mut f: f32 = factor;
                    // Force-disengage latched (`cur_engaged`) cabin doors like `1503`, while avoiding
                    // redundant forced slams on already-disengaged physical hatches.
                    let mut fr: u8 = u8::from(force || cur_engaged);
                    let mut params: [*mut c_void; 2] = [
                        (&mut f as *mut f32).cast::<c_void>(),
                        (&mut fr as *mut u8).cast::<c_void>(),
                    ];
                    invoke_dynamic_instance(door, b"StartOpen\0", 2, &mut params, "Door::StartOpen")
                        .or_else(|_| METHOD_DOOR_START_OPEN.invoke_instance(door, &mut params))
                }
                DoorAction::Close { factor, force } => {
                    let mut f: f32 = factor;
                    let mut fr: u8 = u8::from(force || cur_engaged);
                    let mut params: [*mut c_void; 2] = [
                        (&mut f as *mut f32).cast::<c_void>(),
                        (&mut fr as *mut u8).cast::<c_void>(),
                    ];
                    invoke_dynamic_instance(
                        door,
                        b"StartClose\0",
                        2,
                        &mut params,
                        "Door::StartClose",
                    )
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
        unsafe {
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
}
