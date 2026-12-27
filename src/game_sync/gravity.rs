//! Host-authoritative `Proto.GravityManager` sync, 0G additive deck-load protection, and
//! additive elevator stream vs full `LoadGame` detection (`#400`/`#401`).
//!
//! Safety invariants:
//! - Never hooks ICF-shared `0x8522E0` (`SetTargetGravity`/`RequestSetTargetGravity`) or
//!   `0x5A2BF0` (`RequestSetGravitySpeed`).
//! - Invokes ONLY verified non-ICF `Proto.GravityManager::RequestSetGravity(Vector3)` (`0x852290`)
//!   on the Unity main thread via `il2cpp_runtime_invoke`.

use crate::avatar::cloth_physics::{
    ensure_local_hair_cloth_stabilized_once, is_gravity_regime_transition,
    stabilize_all_hair_cloth_on_gravity_change,
};
use crate::avatar::is_unity_object_alive;
use crate::protocol::NetVec3;
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject, Vector3};
use fots_modloader_sdk::generated::TypeMeta;
use fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod;
use fots_modloader_sdk::il2cpp::{read_field, write_value_field};
use fots_modloader_sdk::unity::{GameManager, read_local_character};
use std::sync::Mutex;

static LAST_OBSERVED_GRAVITY_VEC: Mutex<Option<NetVec3>> = Mutex::new(None);

/// Verified `Proto.GameManager.gravityManager` field offset (`dump.cs`, `#400`).
pub const OFFSET_GAME_MANAGER_GRAVITY_MANAGER: usize = 0x3F0;
/// Verified `Proto.GameManager.loadingScenes` field offset (`dump.cs`, `#400`).
pub const OFFSET_GAME_MANAGER_LOADING_SCENES: usize = 0x488;
/// Verified `Proto.GameManager.loadingGame` field offset (`dump.cs`, `#400`).
pub const OFFSET_GAME_MANAGER_LOADING_GAME: usize = 0x489;
/// Verified `Proto.Actor.sceneIndependent` field offset (`dump.cs`, `#400`).
pub const OFFSET_ACTOR_SCENE_INDEPENDENT: usize = 0xC9;

/// Verified `Proto.GravityManager` field offsets (`dump.cs`, `TypeDefIndex: 2328`, `#400`).
pub const OFFSET_GRAVITY_MANAGER_GRAVITY: usize = 0xA8;
pub const OFFSET_GRAVITY_MANAGER_TARGET_GRAVITY: usize = 0xB4;
pub const OFFSET_GRAVITY_MANAGER_CHANGE_SPEED: usize = 0xC0;

/// Verified non-ICF RVA for `Proto.GravityManager::RequestSetGravity(Vector3)` (`dump.cs`, `#400`).
/// Updates `gravity`, `targetGravity`, `Physics.gravity`, `ObiSolver`, `MagicaPhysicsManager`,
/// `Character`, `RagdollController`, and `Tether` in one atomic call.
pub const RVA_GRAVITY_MANAGER_REQUEST_SET_GRAVITY: usize = 0x852290;

/// Verified gravity presets (`#428` §4 / `#431` §1): 0G, Lagune ship thrust (`-5.04`), Earth (`-9.81`).
pub const GRAVITY_PRESET_ZERO: NetVec3 = NetVec3::new(0.0, 0.0, 0.0);
pub const GRAVITY_PRESET_SHIP: NetVec3 = NetVec3::new(0.0, -5.04, 0.0);
pub const GRAVITY_PRESET_EARTH: NetVec3 = NetVec3::new(0.0, -9.81, 0.0);
pub const DEFAULT_GRAVITY_CHANGE_SPEED: f32 = 2.0;

/// Parse a `/gravity <preset>` chat argument into `(display_label, gravity_vector)` (`#431` §1).
pub fn parse_gravity_preset(arg: &str) -> Option<(&'static str, NetVec3)> {
    match arg.trim().to_ascii_lowercase().as_str() {
        "off" | "0" | "0g" | "zero" | "none" => Some(("0G", GRAVITY_PRESET_ZERO)),
        "ship" | "normal" | "default" | "lagune" | "0.51g" | "0.5g" => {
            Some(("Ship (0.51G)", GRAVITY_PRESET_SHIP))
        }
        "earth" | "1g" | "full" | "heavy" => Some(("Earth (1G)", GRAVITY_PRESET_EARTH)),
        _ => None,
    }
}

/// `UnityEngine.SceneManagement.LoadSceneMode.Additive = 1`.
pub const LOAD_SCENE_MODE_ADDITIVE: i32 = 1;

/// Minimum delta in gravity vector / change speed that triggers a Host `GravitySync` broadcast.
pub const GRAVITY_SYNC_DELTA_EPS: f32 = 0.01;
/// Gravity magnitude below which post-elevator gravity is considered collapsed to 0G (`#400`).
pub const GRAVITY_COLLAPSED_ZERO_MAX_LEN: f32 = 0.05;
/// Pre-elevator gravity magnitude required to consider pre-load gravity non-zero (`#400`).
pub const GRAVITY_NONZERO_MIN_LEN: f32 = 0.10;

pub const TYPE_PROTO_GRAVITY_MANAGER: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "GravityManager",
    typedef_index: 2328,
};

static METHOD_GRAVITY_MANAGER_REQUEST_SET_GRAVITY: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_PROTO_GRAVITY_MANAGER,
    b"RequestSetGravity\0",
    1,
    RVA_GRAVITY_MANAGER_REQUEST_SET_GRAVITY,
    "Proto.GravityManager::RequestSetGravity(Vector3)",
);

/// Snapshot of live `Proto.GravityManager` state (`#400`/`#401`).
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct GravityState {
    pub gravity: NetVec3,
    pub target_gravity: NetVec3,
    pub change_speed: f32,
}

impl GravityState {
    #[inline]
    pub fn is_finite(self) -> bool {
        self.gravity.x.is_finite()
            && self.gravity.y.is_finite()
            && self.gravity.z.is_finite()
            && self.target_gravity.x.is_finite()
            && self.target_gravity.y.is_finite()
            && self.target_gravity.z.is_finite()
            && self.change_speed.is_finite()
    }
}

/// Compute the updated `in_playable_world` flag for the current frame (`#438` BUG A / `#439`):
/// preserves `prev == true` while an in-world additive elevator deck stream sets
/// `loadingScenes == true` with `loadingGame == false` and a still-alive `localChar`, so
/// `is_additive_deck_stream` NEVER falsely resets to a full reload mid-elevator!
#[inline]
pub fn next_in_playable_world(
    prev: bool,
    is_playing: bool,
    loading_scenes: bool,
    loading_game: bool,
    local_char_alive: bool,
) -> bool {
    if !loading_scenes || loading_game || !local_char_alive {
        is_playing && !loading_scenes && local_char_alive
    } else {
        prev
    }
}

/// Returns `true` iff `on_scene_loaded(scene_handle, mode)` represents an in-world additive
/// elevator/deck stream (NOT a full `LoadGame` or Main Menu transition) (`#400`/`#401`).
///
/// Requires ALL 4 verified guards:
/// 1. `mode == 1` (`LoadSceneMode.Additive`)
/// 2. `in_playable_world && !awaiting_snapshot_load_finish`
/// 3. `GameManager.loadingGame (+0x489) == 0`
/// 4. `localChar` is still alive and identical to `prev_local_char_ptr` (non-zero).
#[inline]
pub fn is_additive_deck_stream(
    mode: i32,
    in_playable_world: bool,
    awaiting_snapshot_load_finish: bool,
    loading_game: bool,
    prev_local_char_ptr: usize,
    cur_local_char_ptr: usize,
) -> bool {
    mode == LOAD_SCENE_MODE_ADDITIVE
        && in_playable_world
        && !awaiting_snapshot_load_finish
        && !loading_game
        && prev_local_char_ptr != 0
        && cur_local_char_ptr == prev_local_char_ptr
}

/// Returns `true` when `cur` differs from `prev` by more than [`GRAVITY_SYNC_DELTA_EPS`] (`0.01`).
#[inline]
pub fn gravity_changed_significantly(prev: Option<GravityState>, cur: GravityState) -> bool {
    if !cur.is_finite() {
        return false;
    }
    let Some(p) = prev else {
        return true;
    };
    let g_dx = cur.gravity.x - p.gravity.x;
    let g_dy = cur.gravity.y - p.gravity.y;
    let g_dz = cur.gravity.z - p.gravity.z;
    let t_dx = cur.target_gravity.x - p.target_gravity.x;
    let t_dy = cur.target_gravity.y - p.target_gravity.y;
    let t_dz = cur.target_gravity.z - p.target_gravity.z;
    let g_dist = (g_dx * g_dx + g_dy * g_dy + g_dz * g_dz).sqrt();
    let t_dist = (t_dx * t_dx + t_dy * t_dy + t_dz * t_dz).sqrt();
    let s_diff = (cur.change_speed - p.change_speed).abs();
    g_dist > GRAVITY_SYNC_DELTA_EPS
        || t_dist > GRAVITY_SYNC_DELTA_EPS
        || s_diff > GRAVITY_SYNC_DELTA_EPS
}

/// If `pre_load` had non-zero gravity (`len > 0.1`) and `post_load` collapsed to `~0` (`len < 0.05`)
/// right after an additive deck `LoadScenesCoro` transition, return `Some(pre_load.gravity)` to
/// restore via `GravityManager::RequestSetGravity` (`#400`/`#401`).
#[inline]
pub fn should_restore_collapsed_gravity(
    pre_load: Option<GravityState>,
    post_load: GravityState,
) -> Option<NetVec3> {
    let pre = pre_load?;
    if !pre.is_finite() || !post_load.is_finite() {
        return None;
    }
    if pre.gravity.length() > GRAVITY_NONZERO_MIN_LEN
        && post_load.gravity.length() < GRAVITY_COLLAPSED_ZERO_MAX_LEN
    {
        Some(pre.gravity)
    } else {
        None
    }
}

/// Read `Proto.GameManager.loadingGame (+0x489)` on the Unity main thread (`#400`/`#401`).
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn is_game_manager_loading_game() -> bool {
    unsafe {
        if Il2CppApi::get().is_none() {
            return false;
        }
        let Ok(Some(gm)) = GameManager::instance() else {
            return false;
        };
        let gm_ptr = gm.as_ptr();
        if !is_unity_object_alive(gm_ptr) {
            return false;
        }
        read_field::<u8>(gm_ptr, OFFSET_GAME_MANAGER_LOADING_GAME) != 0
    }
}

unsafe fn get_gravity_manager_ptr() -> Option<*mut Il2CppObject> {
    unsafe {
        let _api = Il2CppApi::get()?;
        let gm = GameManager::instance().ok()??;
        let gm_ptr = gm.as_ptr();
        if !is_unity_object_alive(gm_ptr) {
            return None;
        }
        let grav_mgr: *mut Il2CppObject = read_field(gm_ptr, OFFSET_GAME_MANAGER_GRAVITY_MANAGER);
        if is_unity_object_alive(grav_mgr) {
            Some(grav_mgr)
        } else {
            None
        }
    }
}

/// Read live `(gravity, targetGravity, gravityChangeSpeed)` from `GameManager.gravityManager (+0x3F0)`.
///
/// Also ensures `local_char`'s hair `MagicaBoneCloth` components are stabilized once upon entering
/// the playable world and triggers a soft hair `ResetCloth(TeleportMode.Reset, -1.0)` if gravity
/// transitions between `0G` and `non-0G` (`#626`/`#627`).
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn read_gravity_state() -> Option<GravityState> {
    unsafe {
        if let Some(local_char) = read_local_character() {
            ensure_local_hair_cloth_stabilized_once(local_char);
        }
        let grav_mgr = get_gravity_manager_ptr()?;
        let g_raw: Vector3 = read_field(grav_mgr, OFFSET_GRAVITY_MANAGER_GRAVITY);
        let t_raw: Vector3 = read_field(grav_mgr, OFFSET_GRAVITY_MANAGER_TARGET_GRAVITY);
        let change_speed: f32 = read_field(grav_mgr, OFFSET_GRAVITY_MANAGER_CHANGE_SPEED);
        let state = GravityState {
            gravity: NetVec3::from(g_raw),
            target_gravity: NetVec3::from(t_raw),
            change_speed,
        };
        if !state.is_finite() {
            return None;
        }
        let prev = {
            let mut guard = LAST_OBSERVED_GRAVITY_VEC
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.replace(state.gravity)
        };
        if is_gravity_regime_transition(prev, state.gravity) {
            let _ = stabilize_all_hair_cloth_on_gravity_change();
        }
        Some(state)
    }
}

/// Apply authoritative gravity via non-ICF `Proto.GravityManager::RequestSetGravity(Vector3)`
/// (`0x852290`), updating `gravity`, `targetGravity`, `Physics.gravity`, and all physics subsystems.
///
/// Stabilizes and soft-resets hair `MagicaBoneCloth`s on `local_char` + remote clones whenever
/// gravity transitions between `0G` and `non-0G` (`#626`/`#627`).
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init`.
pub unsafe fn apply_gravity_request(gravity: NetVec3, change_speed: Option<f32>) -> bool {
    unsafe {
        if !gravity.x.is_finite() || !gravity.y.is_finite() || !gravity.z.is_finite() {
            return false;
        }
        let Some(grav_mgr) = get_gravity_manager_ptr() else {
            return false;
        };
        let prev_gravity = {
            let g_raw: Vector3 = read_field(grav_mgr, OFFSET_GRAVITY_MANAGER_GRAVITY);
            let g = NetVec3::from(g_raw);
            (g.x.is_finite() && g.y.is_finite() && g.z.is_finite()).then_some(g)
        };
        if let Some(spd) = change_speed
            && spd.is_finite()
            && spd >= 0.0
        {
            write_value_field::<f32>(grav_mgr, OFFSET_GRAVITY_MANAGER_CHANGE_SPEED, spd);
        }
        let mut vec: Vector3 = gravity.into();
        let mut params: [*mut c_void; 1] = [(&mut vec as *mut Vector3).cast::<c_void>()];
        let ok = METHOD_GRAVITY_MANAGER_REQUEST_SET_GRAVITY
            .invoke_instance(grav_mgr, &mut params)
            .is_ok();
        if ok {
            let tracked_prev = {
                let mut guard = LAST_OBSERVED_GRAVITY_VEC
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.replace(gravity).or(prev_gravity)
            };
            if is_gravity_regime_transition(tracked_prev, gravity) {
                let _ = stabilize_all_hair_cloth_on_gravity_change();
            }
        }
        ok
    }
}
