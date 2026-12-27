//! Toggleable `MinHook` / `fots-loader` `HookApi` gameplay detours for doors, elevators,
//! avatar protection, and multiplayer nickname overrides.

use crate::avatar::{NicknameOverrides, is_driving_remote_animator, is_protected_avatar_ptr};
use crate::game_sync::doors_elevators::{
    DOOR_MOVEMENT_NONE, OFFSET_DOOR_MOVEMENT, get_elevator_position, read_door_flags,
};
use crate::game_sync::{LocalGameEvent, read_persistent_guid};
use crate::protocol::{DoorAction, ElevatorAction, NetVec3};
use crate::suppress::{SuppressCategory, is_suppressed};
use core::ffi::c_void;
use crossbeam_channel::{Receiver, Sender};
use fots_modloader_il2cpp::{Il2CppObject, Il2CppString as RawIl2CppString, MethodInfo};
use fots_modloader_sdk::generated::{MethodRva, offsets, rvas};
use fots_modloader_sdk::il2cpp::read_field;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static LOCAL_EVENTS: OnceLock<(Sender<LocalGameEvent>, Receiver<LocalGameEvent>)> = OnceLock::new();

/// Gate controlling whether local gameplay hook detours record outbound `LocalGameEvent`s.
/// Default `false` so scene-load / `LoadGame` restore calls (`Door::LoadFrom`, `Elevator::LoadFrom`)
/// never emit synthetic RPCs to peers.
static OUTBOUND_SYNC_ENABLED: AtomicBool = AtomicBool::new(false);

/// Lockless atomic gate active while in an online Multiplayer session in-world
/// (`mode != Offline && is_playing && !loading_scenes`). Locks `Time.timeScale == 1.0` and
/// disables `PlayerManager::SetFastForward` (`#246`).
static MP_TIME_LOCK_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Verified non-ICF RVA for `Proto.PlayerManager::SetFastForward(bool value, bool force)` (`#245`).
pub const RVA_PLAYER_MANAGER_SET_FAST_FORWARD: MethodRva = MethodRva {
    rva: 0x85A520,
    arity: 3,
    icf_shared: false,
};

/// Verified non-ICF RVA for `Proto.Door::Engage(bool engage, bool force) -> bool` (`#369`).
pub const RVA_DOOR_ENGAGE: MethodRva = MethodRva {
    rva: 0x7BCC20,
    arity: 3,
    icf_shared: false,
};

/// Map a pure latch-only `Proto.Door::Engage(engage, force)` transition (when
/// `movement == DOOR_MOVEMENT_NONE`) to a replicated `(DoorAction, open)` pair (`#369`).
///
/// Returns `None` while the door is already opening or closing (`StartOpen`/`StartClose`
/// call `Engage(false, force)` internally while `movement != DOOR_MOVEMENT_NONE`).
#[inline]
pub fn door_engage_action_for_movement(engage: bool, movement: i32) -> Option<(DoorAction, bool)> {
    if movement != DOOR_MOVEMENT_NONE {
        return None;
    }
    if engage {
        Some((
            DoorAction::Close {
                factor: 1.0,
                force: false,
            },
            false,
        ))
    } else {
        Some((
            DoorAction::Open {
                factor: 1.0,
                force: false,
            },
            true,
        ))
    }
}

#[cfg(test)]
pub(crate) fn outbound_sync_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Enable or disable recording of outbound gameplay hook events (doors/elevators).
#[inline]
pub fn set_outbound_sync_enabled(enabled: bool) {
    OUTBOUND_SYNC_ENABLED.store(enabled, Ordering::Release);
}

/// Return whether local gameplay hook detours are currently allowed to emit outbound events.
#[inline]
pub fn is_outbound_sync_enabled() -> bool {
    OUTBOUND_SYNC_ENABLED.load(Ordering::Acquire)
}

/// Enable or disable the Multiplayer time-scale & fast-forward lock (`#246`).
#[inline]
pub fn set_mp_time_lock_active(active: bool) {
    MP_TIME_LOCK_ACTIVE.store(active, Ordering::Release);
}

/// Returns `true` when Multiplayer time-scale lock (`1.0f`, no slow-mo/fast-forward/pause) is active.
#[inline]
pub fn is_mp_time_lock_active() -> bool {
    MP_TIME_LOCK_ACTIVE.load(Ordering::Acquire)
}

/// Clamp `requested` `Time.timeScale` to `1.0f` whenever [`is_mp_time_lock_active`] is true.
#[inline]
pub fn clamp_mp_time_scale(requested: f32) -> f32 {
    if is_mp_time_lock_active() {
        1.0
    } else {
        requested
    }
}

/// Force `PlayerManager::SetFastForward` `value` to `0` whenever [`is_mp_time_lock_active`] is true.
#[inline]
pub fn filter_mp_fast_forward(requested: u8) -> u8 {
    if is_mp_time_lock_active() {
        0
    } else {
        requested
    }
}

fn local_event_channel() -> &'static (Sender<LocalGameEvent>, Receiver<LocalGameEvent>) {
    LOCAL_EVENTS.get_or_init(crossbeam_channel::unbounded)
}

pub(crate) fn push_local_event(ev: LocalGameEvent) {
    let _ = local_event_channel().0.send(ev);
}

/// Drain locally hooked door/elevator events captured since the last main-thread tick.
pub fn drain_local_events() -> Vec<LocalGameEvent> {
    let (_, rx) = local_event_channel();
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        out.push(ev);
    }
    out
}

static ORIG_DOOR_UNLOCK: AtomicUsize = AtomicUsize::new(0);
static ORIG_DOOR_LOCK: AtomicUsize = AtomicUsize::new(0);
static ORIG_DOOR_START_OPEN: AtomicUsize = AtomicUsize::new(0);
static ORIG_DOOR_START_CLOSE: AtomicUsize = AtomicUsize::new(0);
static ORIG_DOOR_ENGAGE: AtomicUsize = AtomicUsize::new(0);
static ORIG_ELEVATOR_CALL: AtomicUsize = AtomicUsize::new(0);
static ORIG_ELEVATOR_START_MOVING: AtomicUsize = AtomicUsize::new(0);
static ORIG_ELEVATOR_UI_BUTTON: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHARACTER_SET_ACTIVE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHARACTER_UPDATE_ANIMATOR: AtomicUsize = AtomicUsize::new(0);
static ORIG_OPERABLE_GET_SHORT_NAME: AtomicUsize = AtomicUsize::new(0);
static ORIG_ACTOR_GET_DISPLAY_NAME: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHARACTER_START: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHARACTER_UPDATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHARACTER_EXECUTE_FIXED_UPDATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHARACTER_LATE_UPDATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHARACTER_ON_ENABLE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHARACTER_REFRESH_PUPPET_ACTIVITY: AtomicUsize = AtomicUsize::new(0);
static ORIG_TIME_SET_TIME_SCALE: AtomicUsize = AtomicUsize::new(0);
static ORIG_PLAYER_MANAGER_SET_FAST_FORWARD: AtomicUsize = AtomicUsize::new(0);
static ORIG_ACTION_MANAGER_GET_STANDING_MOVEMENT: AtomicUsize = AtomicUsize::new(0);

// Use `extern "C-unwind"` for detours and trampolines so managed C++ SEH exceptions thrown
// inside IL2CPP unwind transparently to `il2cpp_runtime_invoke`'s catch handler instead of aborting.
type FnDoorLockToggle = unsafe extern "C-unwind" fn(*mut Il2CppObject, bool, *const MethodInfo);
type FnDoorMove =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, f32, bool, *const MethodInfo) -> bool;
type FnDoorEngage =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, bool, bool, *const MethodInfo) -> bool;
type FnElevatorCall = unsafe extern "C-unwind" fn(*mut Il2CppObject, i32, u8, *const MethodInfo);
type FnElevatorStartMoving = unsafe extern "C-unwind" fn(*mut Il2CppObject, *const MethodInfo);
type FnElevatorUiButton =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, *mut RawIl2CppString, *const MethodInfo);
type FnCharacterSetActive = unsafe extern "C-unwind" fn(*mut Il2CppObject, bool, *const MethodInfo);
type FnTimeSetTimeScale = unsafe extern "C-unwind" fn(f32, *const MethodInfo);
type FnPlayerManagerSetFastForward =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, u8, u8, *const MethodInfo);
type FnCharacterUpdateAnimator =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, f32, u8, *const MethodInfo);
type FnGetStringProp =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, *const MethodInfo) -> *mut RawIl2CppString;
type FnCharacterLifecycle0 = unsafe extern "C-unwind" fn(*mut Il2CppObject, *const MethodInfo);
type FnCharacterExecuteFixedUpdate =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, u8, *const MethodInfo);
type FnCharacterRefreshPuppetActivity =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, u8, f32, *const MethodInfo);
type FnActionManagerGetStandingMovement =
    unsafe extern "C-unwind" fn(
        *mut fots_modloader_il2cpp::Vector3,
        *mut Il2CppObject,
        *const MethodInfo,
    ) -> *mut fots_modloader_il2cpp::Vector3;

unsafe fn record_door_toggle(this: *mut Il2CppObject, action: DoorAction) {
    unsafe {
        if OUTBOUND_SYNC_ENABLED.load(Ordering::Acquire)
            && !is_suppressed(SuppressCategory::Doors)
            && !this.is_null()
            && let Some(door_guid) = read_persistent_guid(this)
        {
            let (locked, open) = read_door_flags(this);
            let _ = local_event_channel().0.send(LocalGameEvent::DoorAction {
                door_guid,
                action,
                locked,
                open,
            });
        }
    }
}

pub(crate) unsafe fn record_door_unlock(this: *mut Il2CppObject, with_sound: bool) {
    unsafe {
        record_door_toggle(this, DoorAction::Unlock { with_sound });
    }
}

pub(crate) unsafe fn record_door_lock(this: *mut Il2CppObject, with_sound: bool) {
    unsafe {
        record_door_toggle(this, DoorAction::Lock { with_sound });
    }
}

pub(crate) unsafe fn record_elevator_call(this: *mut Il2CppObject, floor_index: i32, force: u8) {
    unsafe {
        // Ignore `force != 0` calls (used by save/scene restore `Elevator::LoadFrom`).
        if force == 0
            && OUTBOUND_SYNC_ENABLED.load(Ordering::Acquire)
            && !is_suppressed(SuppressCategory::Elevators)
            && !this.is_null()
            && let Some(elevator_guid) = read_persistent_guid(this)
        {
            let cabin_pos = get_elevator_position(this).unwrap_or(NetVec3::ZERO);
            let _ = local_event_channel()
                .0
                .send(LocalGameEvent::ElevatorAction {
                    elevator_guid,
                    action: ElevatorAction::Call {
                        floor_index,
                        force: false,
                    },
                    target_floor_index: floor_index,
                    cabin_pos,
                });
        }
    }
}

pub(crate) unsafe fn record_elevator_start_moving(this: *mut Il2CppObject) {
    unsafe {
        if OUTBOUND_SYNC_ENABLED.load(Ordering::Acquire)
            && !is_suppressed(SuppressCategory::Elevators)
            && !this.is_null()
            && let Some(elevator_guid) = read_persistent_guid(this)
        {
            let cabin_pos = get_elevator_position(this).unwrap_or(NetVec3::ZERO);
            let cur_floor: i32 = read_field(
                this,
                offsets::proto::elevator::instance::CURRENT_FLOOR_INDEX,
            );
            let _ = local_event_channel()
                .0
                .send(LocalGameEvent::ElevatorAction {
                    elevator_guid,
                    action: ElevatorAction::StartMoving,
                    target_floor_index: cur_floor,
                    cabin_pos,
                });
        }
    }
}

unsafe extern "C-unwind" fn detour_door_unlock(
    this: *mut Il2CppObject,
    with_sound: bool,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_DOOR_UNLOCK.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnDoorLockToggle = core::mem::transmute(orig_addr);
            orig(this, with_sound, method);
        }
        record_door_unlock(this, with_sound);
    }
}

unsafe extern "C-unwind" fn detour_door_lock(
    this: *mut Il2CppObject,
    with_sound: bool,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_DOOR_LOCK.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnDoorLockToggle = core::mem::transmute(orig_addr);
            orig(this, with_sound, method);
        }
        record_door_lock(this, with_sound);
    }
}

unsafe extern "C-unwind" fn detour_door_start_open(
    this: *mut Il2CppObject,
    factor: f32,
    force: bool,
    method: *const MethodInfo,
) -> bool {
    unsafe {
        let orig_addr = ORIG_DOOR_START_OPEN.load(Ordering::Acquire);
        let result = if orig_addr != 0 {
            let orig: FnDoorMove = core::mem::transmute(orig_addr);
            orig(this, factor, force, method)
        } else {
            false
        };
        if result
            && OUTBOUND_SYNC_ENABLED.load(Ordering::Acquire)
            && !is_suppressed(SuppressCategory::Doors)
            && !this.is_null()
            && let Some(door_guid) = read_persistent_guid(this)
        {
            let (locked, _) = read_door_flags(this);
            let _ = local_event_channel().0.send(LocalGameEvent::DoorAction {
                door_guid,
                action: DoorAction::Open { factor, force },
                locked,
                open: true,
            });
        }
        result
    }
}

unsafe extern "C-unwind" fn detour_door_start_close(
    this: *mut Il2CppObject,
    factor: f32,
    force: bool,
    method: *const MethodInfo,
) -> bool {
    unsafe {
        let orig_addr = ORIG_DOOR_START_CLOSE.load(Ordering::Acquire);
        let result = if orig_addr != 0 {
            let orig: FnDoorMove = core::mem::transmute(orig_addr);
            orig(this, factor, force, method)
        } else {
            false
        };
        if result
            && OUTBOUND_SYNC_ENABLED.load(Ordering::Acquire)
            && !is_suppressed(SuppressCategory::Doors)
            && !this.is_null()
            && let Some(door_guid) = read_persistent_guid(this)
        {
            let (locked, _) = read_door_flags(this);
            let _ = local_event_channel().0.send(LocalGameEvent::DoorAction {
                door_guid,
                action: DoorAction::Close { factor, force },
                locked,
                open: false,
            });
        }
        result
    }
}

unsafe extern "C-unwind" fn detour_door_engage(
    this: *mut Il2CppObject,
    engage: bool,
    force: bool,
    method: *const MethodInfo,
) -> bool {
    unsafe {
        let orig_addr = ORIG_DOOR_ENGAGE.load(Ordering::Acquire);
        let result = if orig_addr != 0 {
            let orig: FnDoorEngage = core::mem::transmute(orig_addr);
            orig(this, engage, force, method)
        } else {
            false
        };
        if result
            && OUTBOUND_SYNC_ENABLED.load(Ordering::Acquire)
            && !is_suppressed(SuppressCategory::Doors)
            && !this.is_null()
        {
            let movement: i32 = read_field(this, OFFSET_DOOR_MOVEMENT);
            if let Some((action, open)) = door_engage_action_for_movement(engage, movement)
                && let Some(door_guid) = read_persistent_guid(this)
            {
                let (locked, _) = read_door_flags(this);
                let _ = local_event_channel().0.send(LocalGameEvent::DoorAction {
                    door_guid,
                    action,
                    locked,
                    open,
                });
            }
        }
        result
    }
}

unsafe extern "C-unwind" fn detour_elevator_call(
    this: *mut Il2CppObject,
    floor_index: i32,
    force: u8,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_ELEVATOR_CALL.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnElevatorCall = core::mem::transmute(orig_addr);
            orig(this, floor_index, force, method);
        }
        record_elevator_call(this, floor_index, force);
    }
}

unsafe extern "C-unwind" fn detour_elevator_start_moving(
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_ELEVATOR_START_MOVING.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnElevatorStartMoving = core::mem::transmute(orig_addr);
            orig(this, method);
        }
        record_elevator_start_moving(this);
    }
}

unsafe extern "C-unwind" fn detour_elevator_ui_button(
    this: *mut Il2CppObject,
    message_ptr: *mut RawIl2CppString,
    method: *const MethodInfo,
) {
    unsafe {
        // ElevatorUI::OnButtonPressed already invokes Elevator::Call(new_floor), which
        // detour_elevator_call captures authoritatively. Do not emit a redundant UiButtonPressed
        // with the pre-move currentFloorIndex (which would bounce Clients back to the old floor).
        let orig_addr = ORIG_ELEVATOR_UI_BUTTON.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnElevatorUiButton = core::mem::transmute(orig_addr);
            orig(this, message_ptr, method);
        }
    }
}

unsafe extern "C-unwind" fn detour_character_set_active(
    this: *mut Il2CppObject,
    val: bool,
    method: *const MethodInfo,
) {
    unsafe {
        if !val && is_protected_avatar_ptr(this) {
            return;
        }
        let orig_addr = ORIG_CHARACTER_SET_ACTIVE.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharacterSetActive = core::mem::transmute(orig_addr);
            orig(this, val, method);
        }
    }
}

unsafe extern "C-unwind" fn detour_character_update_animator(
    this: *mut Il2CppObject,
    delta_time: f32,
    immediate: u8,
    method: *const MethodInfo,
) {
    unsafe {
        if is_protected_avatar_ptr(this) && !is_driving_remote_animator() {
            return;
        }
        let orig_addr = ORIG_CHARACTER_UPDATE_ANIMATOR.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharacterUpdateAnimator = core::mem::transmute(orig_addr);
            orig(this, delta_time, immediate, method);
        }
    }
}

unsafe extern "C-unwind" fn detour_operable_get_short_name(
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) -> *mut RawIl2CppString {
    unsafe {
        if let Some(override_str) = NicknameOverrides::get_il2cpp_str(this as usize) {
            return override_str;
        }
        let orig_addr = ORIG_OPERABLE_GET_SHORT_NAME.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnGetStringProp = core::mem::transmute(orig_addr);
            orig(this, method)
        } else {
            core::ptr::null_mut()
        }
    }
}

unsafe extern "C-unwind" fn detour_actor_get_display_name(
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) -> *mut RawIl2CppString {
    unsafe {
        if let Some(override_str) = NicknameOverrides::get_il2cpp_str(this as usize) {
            return override_str;
        }
        let orig_addr = ORIG_ACTOR_GET_DISPLAY_NAME.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnGetStringProp = core::mem::transmute(orig_addr);
            orig(this, method)
        } else {
            core::ptr::null_mut()
        }
    }
}

unsafe extern "C-unwind" fn detour_character_start(
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) {
    unsafe {
        if is_protected_avatar_ptr(this) {
            return;
        }
        let orig_addr = ORIG_CHARACTER_START.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharacterLifecycle0 = core::mem::transmute(orig_addr);
            orig(this, method);
        }
    }
}

unsafe extern "C-unwind" fn detour_character_update(
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) {
    unsafe {
        if is_protected_avatar_ptr(this) {
            return;
        }
        let orig_addr = ORIG_CHARACTER_UPDATE.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharacterLifecycle0 = core::mem::transmute(orig_addr);
            orig(this, method);
        }
    }
}

unsafe extern "C-unwind" fn detour_character_execute_fixed_update(
    this: *mut Il2CppObject,
    executed_by_item: u8,
    method: *const MethodInfo,
) {
    unsafe {
        if is_protected_avatar_ptr(this) {
            return;
        }
        let orig_addr = ORIG_CHARACTER_EXECUTE_FIXED_UPDATE.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharacterExecuteFixedUpdate = core::mem::transmute(orig_addr);
            orig(this, executed_by_item, method);
        }
    }
}

unsafe extern "C-unwind" fn detour_character_late_update(
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) {
    unsafe {
        if is_protected_avatar_ptr(this) {
            crate::avatar::apply_clone_head_look_late_update(this);
            return;
        }
        let orig_addr = ORIG_CHARACTER_LATE_UPDATE.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharacterLifecycle0 = core::mem::transmute(orig_addr);
            orig(this, method);
        }
        crate::avatar::tick_visual_leashes_late_update(this);
    }
}

unsafe extern "C-unwind" fn detour_character_on_enable(
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) {
    unsafe {
        if is_protected_avatar_ptr(this) {
            return;
        }
        let orig_addr = ORIG_CHARACTER_ON_ENABLE.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharacterLifecycle0 = core::mem::transmute(orig_addr);
            orig(this, method);
        }
    }
}

unsafe extern "C-unwind" fn detour_character_refresh_puppet_activity(
    this: *mut Il2CppObject,
    force: u8,
    delay: f32,
    method: *const MethodInfo,
) {
    unsafe {
        if is_protected_avatar_ptr(this) {
            return;
        }
        let orig_addr = ORIG_CHARACTER_REFRESH_PUPPET_ACTIVITY.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharacterRefreshPuppetActivity = core::mem::transmute(orig_addr);
            orig(this, force, delay, method);
        }
    }
}

/// Returns `true` iff `Time::set_timeScale` should clamp to `1.0` in Multiplayer (`#438` BUG B):
/// checks BOTH the lock flag AND live `read_world_ready_flags() == Some((true, false))` so a
/// same-frame `LoadScenesCoro` transition (`loadingScenes == 1`) is NEVER clamped to `1.0`.
#[inline]
pub fn should_clamp_mp_time_scale(
    lock_active: bool,
    world_ready_flags: Option<(bool, bool)>,
) -> bool {
    lock_active && world_ready_flags == Some((true, false))
}

unsafe extern "C-unwind" fn detour_time_set_time_scale(value: f32, method: *const MethodInfo) {
    unsafe {
        let orig_addr = ORIG_TIME_SET_TIME_SCALE.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnTimeSetTimeScale = core::mem::transmute(orig_addr);
            let final_value = if should_clamp_mp_time_scale(
                is_mp_time_lock_active(),
                crate::avatar::read_world_ready_flags(),
            ) {
                clamp_mp_time_scale(value)
            } else {
                value
            };
            orig(final_value, method);
        }
    }
}

unsafe extern "C-unwind" fn detour_player_manager_set_fast_forward(
    this: *mut Il2CppObject,
    value: u8,
    force: u8,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_PLAYER_MANAGER_SET_FAST_FORWARD.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnPlayerManagerSetFastForward = core::mem::transmute(orig_addr);
            orig(this, filter_mp_fast_forward(value), force, method);
        }
    }
}

/// Windows x64 `sret` detour on `Proto.ActionManager::GetStandingMovement()` (`0x82B300`, `#540`):
/// injects camera-relative standing leash pull directly into the native movement input vector so
/// walking / crouch-walking / bound-leg hopping animations and wall/door collision work natively.
unsafe extern "C-unwind" fn detour_action_manager_get_standing_movement(
    sret: *mut fots_modloader_il2cpp::Vector3,
    this: *mut Il2CppObject,
    method: *const MethodInfo,
) -> *mut fots_modloader_il2cpp::Vector3 {
    unsafe {
        let orig_addr = ORIG_ACTION_MANAGER_GET_STANDING_MOVEMENT.load(Ordering::Acquire);
        let ret = if orig_addr != 0 {
            let orig: FnActionManagerGetStandingMovement = core::mem::transmute(orig_addr);
            orig(sret, this, method)
        } else {
            if !sret.is_null() {
                *sret = fots_modloader_il2cpp::Vector3 {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                };
            }
            sret
        };
        if is_outbound_sync_enabled() && !ret.is_null() {
            *ret = crate::avatar::modify_standing_movement_for_leash(*ret);
        }
        ret
    }
}

pub(crate) type GameplayHookTarget = (&'static str, MethodRva, *mut c_void, &'static AtomicUsize);

pub(crate) fn gameplay_hook_targets() -> [GameplayHookTarget; 21] {
    [
        (
            "Door::Unlock",
            rvas::proto::door::UNLOCK,
            detour_door_unlock as *mut c_void,
            &ORIG_DOOR_UNLOCK,
        ),
        (
            "Door::Lock",
            rvas::proto::door::LOCK,
            detour_door_lock as *mut c_void,
            &ORIG_DOOR_LOCK,
        ),
        (
            "Door::StartOpen",
            rvas::proto::door::START_OPEN,
            detour_door_start_open as *mut c_void,
            &ORIG_DOOR_START_OPEN,
        ),
        (
            "Door::StartClose",
            rvas::proto::door::START_CLOSE,
            detour_door_start_close as *mut c_void,
            &ORIG_DOOR_START_CLOSE,
        ),
        (
            "Door::Engage",
            RVA_DOOR_ENGAGE,
            detour_door_engage as *mut c_void,
            &ORIG_DOOR_ENGAGE,
        ),
        (
            "Elevator::Call",
            rvas::proto::elevator::CALL,
            detour_elevator_call as *mut c_void,
            &ORIG_ELEVATOR_CALL,
        ),
        (
            "Elevator::StartMoving",
            rvas::proto::elevator::START_MOVING,
            detour_elevator_start_moving as *mut c_void,
            &ORIG_ELEVATOR_START_MOVING,
        ),
        (
            "ElevatorUI::OnButtonPressed",
            rvas::proto::elevator_ui::ON_BUTTON_PRESSED,
            detour_elevator_ui_button as *mut c_void,
            &ORIG_ELEVATOR_UI_BUTTON,
        ),
        (
            "Character::SetActive",
            rvas::proto::character::SET_ACTIVE,
            detour_character_set_active as *mut c_void,
            &ORIG_CHARACTER_SET_ACTIVE,
        ),
        (
            "Character::UpdateAnimator",
            rvas::proto::character::UPDATE_ANIMATOR,
            detour_character_update_animator as *mut c_void,
            &ORIG_CHARACTER_UPDATE_ANIMATOR,
        ),
        (
            "Operable::get_ShortName",
            rvas::proto::operable::GET_SHORT_NAME,
            detour_operable_get_short_name as *mut c_void,
            &ORIG_OPERABLE_GET_SHORT_NAME,
        ),
        (
            "Actor::get_DisplayName",
            rvas::proto::actor::GET_DISPLAY_NAME_A1,
            detour_actor_get_display_name as *mut c_void,
            &ORIG_ACTOR_GET_DISPLAY_NAME,
        ),
        (
            "Character::Start",
            rvas::proto::character::START,
            detour_character_start as *mut c_void,
            &ORIG_CHARACTER_START,
        ),
        (
            "Character::Update",
            rvas::proto::character::UPDATE,
            detour_character_update as *mut c_void,
            &ORIG_CHARACTER_UPDATE,
        ),
        (
            "Character::ExecuteFixedUpdate",
            rvas::proto::character::EXECUTE_FIXED_UPDATE,
            detour_character_execute_fixed_update as *mut c_void,
            &ORIG_CHARACTER_EXECUTE_FIXED_UPDATE,
        ),
        (
            "Character::LateUpdate",
            rvas::proto::character::LATE_UPDATE,
            detour_character_late_update as *mut c_void,
            &ORIG_CHARACTER_LATE_UPDATE,
        ),
        (
            "Character::OnEnable",
            rvas::proto::character::ON_ENABLE,
            detour_character_on_enable as *mut c_void,
            &ORIG_CHARACTER_ON_ENABLE,
        ),
        (
            "Character::RefreshPuppetActivity",
            rvas::proto::character::REFRESH_PUPPET_ACTIVITY,
            detour_character_refresh_puppet_activity as *mut c_void,
            &ORIG_CHARACTER_REFRESH_PUPPET_ACTIVITY,
        ),
        (
            "Time::set_timeScale",
            rvas::unity_engine::time::SET_TIME_SCALE,
            detour_time_set_time_scale as *mut c_void,
            &ORIG_TIME_SET_TIME_SCALE,
        ),
        (
            "PlayerManager::SetFastForward",
            RVA_PLAYER_MANAGER_SET_FAST_FORWARD,
            detour_player_manager_set_fast_forward as *mut c_void,
            &ORIG_PLAYER_MANAGER_SET_FAST_FORWARD,
        ),
        (
            "ActionManager::GetStandingMovement",
            rvas::proto::action_manager::GET_STANDING_MOVEMENT,
            detour_action_manager_get_standing_movement as *mut c_void,
            &ORIG_ACTION_MANAGER_GET_STANDING_MOVEMENT,
        ),
    ]
}
