//! Custom ActionWheel peer interaction injection (`"Push"` / `"Help Up"`) on cloned remote
//! avatars and target-side execution (`apply_peer_push`, `apply_peer_help_up`).
//!
//! Safety invariants:
//! - Every Unity/IL2CPP call executes on the Unity main thread via `il2cpp_runtime_invoke`.
//! - Custom `OperationTemplate`s are instantiated via `Object::Instantiate(Object)` (`0x2B24F20`)
//!   from a live prototype so nested `PhaseData`/`AnimatorData`/`IKData` sub-objects remain valid.
//! - Target-side `apply_peer_help_up` enforces all 5 hard physical constraints (alive ragdoll,
//!   conscious, `IsControlModeAllowed(0)`, not forced ragdoll by tethers, not sitting) before
//!   forcing `Character::SwitchToAnimatedMode(local_char, true)` (`0x75E760`).

use crate::avatar::OFFSET_CHARACTER_HAS_RAGDOLL;
use crate::avatar::clone_guards::OFFSET_LIST_SIZE;
use crate::avatar::clone_traits::allocate_empty_string_array;
use crate::avatar::crop_hit::{LABEL_MP_STRIKE_CROP, MP_CMD_STRIKE_CROP, PRIORITY_MP_STRIKE_CROP};
use crate::avatar::devices::{
    LABEL_MP_INJECT_APHRODISIAC, LABEL_MP_INJECT_SEDATIVE, LABEL_MP_INJECT_STIMULANT,
    LABEL_MP_PAIR_REMOTE, MP_CMD_INJECT_APHRODISIAC, MP_CMD_INJECT_SEDATIVE,
    MP_CMD_INJECT_STIMULANT, MP_CMD_PAIR_REMOTE, PRIORITY_MP_INJECT_APHRODISIAC,
    PRIORITY_MP_INJECT_SEDATIVE, PRIORITY_MP_INJECT_STIMULANT, PRIORITY_MP_PAIR_REMOTE,
};
pub use crate::avatar::equip_submenu::MP_CMD_EQUIP_HELD_OPT;
use crate::avatar::equip_submenu::init_equip_submenu_pool;
use crate::avatar::hair::clone_unity_object;
use crate::avatar::leash::{
    LABEL_MP_LEASH, LABEL_MP_TAKE_LEASH, LABEL_MP_TIE_LEASH_HERE, LABEL_MP_UNLEASH,
    LABEL_MP_YANK_LEASH, MP_CMD_LEASH, MP_CMD_TAKE_LEASH, MP_CMD_TIE_LEASH_HERE, MP_CMD_UNLEASH,
    MP_CMD_YANK_LEASH, PRIORITY_MP_LEASH, PRIORITY_MP_TAKE_LEASH, PRIORITY_MP_TIE_LEASH_HERE,
    PRIORITY_MP_UNLEASH, PRIORITY_MP_YANK_LEASH,
};
use crate::avatar::puppet::{
    OFFSET_PUPPET_MASTER_MODE, PUPPET_MASTER_MODE_ACTIVE, read_character_puppet_master,
    read_character_ragdoll,
};
use crate::avatar::vitals::RVA_CHARACTER_IS_CONSCIOUS;
use crate::plugin::{log_info_host, log_warn_host};
use crate::protocol::NetVec3;
use core::ffi::c_void;
use core::mem::size_of;
use fots_modloader_il2cpp::{
    Il2CppApi, Il2CppArrayHeader, Il2CppObject, Il2CppString as RawIl2CppString, Vector3,
};
use fots_modloader_sdk::generated::{TypeMeta, offsets, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, Il2CppArray, Il2CppList, invoke_dynamic_instance, read_field,
    read_il2cpp_string, read_string_field, resolve_class, write_ref_field, write_value_field,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{Resources, create_il2cpp_string, is_unity_object_alive};
use std::sync::Mutex;
use std::time::Instant;

/// Lowercase command identifiers matched in `CanExecuteOperation` / `ExecuteOperation`.
pub const CMD_MP_EQUIP_HELD: &str = "mp_equip_held";
pub const CMD_MP_CARRY_PUTDOWN: &str = "mp_carry_putdown";
pub const CMD_MP_HELP_UP: &str = "mp_help_up";
pub const CMD_MP_OPEN_INV: &str = "mp_open_inv";
pub const CMD_MP_CARRY_SHOULDER: &str = "mp_carry_shoulder";
pub const CMD_MP_CARRY_FRONT: &str = "mp_carry_front";
pub const CMD_MP_PUSH: &str = "mp_push";

/// Native ActionWheel labels displayed when hovering a remote peer.
pub const LABEL_MP_EQUIP_HELD: &str = "Put on";
pub const LABEL_MP_CARRY_PUTDOWN: &str = "Put Down";
pub const LABEL_MP_HELP_UP: &str = "Help Up";
pub const LABEL_MP_OPEN_INV: &str = "Open";
pub const LABEL_MP_CARRY_SHOULDER: &str = "Carry (Shoulder)";
pub const LABEL_MP_CARRY_FRONT: &str = "Carry (Front)";
pub const LABEL_MP_PUSH: &str = "Push";

/// ActionWheel operation priorities (`OperationTemplate.priority +0x30`):
/// `Put on (20) > Put Down (15) > Help Up (10) > Open (5) > Carry (Shoulder) (4) > Carry (Front) (3) > Push (-10)`.
pub const PRIORITY_MP_EQUIP_HELD: i32 = 20;
pub const PRIORITY_MP_CARRY_PUTDOWN: i32 = 15;
pub const PRIORITY_MP_HELP_UP: i32 = 10;
pub const PRIORITY_MP_OPEN_INV: i32 = 5;
pub const PRIORITY_MP_CARRY_SHOULDER: i32 = 4;
pub const PRIORITY_MP_CARRY_FRONT: i32 = 3;
pub const PRIORITY_MP_PUSH: i32 = -10;

/// Interaction range (meters), LOS sphere radius around clickables, and push physics tuning
/// (calibrated for `#281`: gentle tumble without chair-clipping snapshot loops, plus 1.5s
/// cooldown so `SetControlModeCoro` never overlaps `SwitchToAnimatedMode`).
pub const PEER_ACTION_RANGE_M: f32 = 2.2;
pub const PEER_DETECT_DIST_FROM_CENTER_M: f32 = 0.45;
pub const DEFAULT_PUSH_IMPULSE: f32 = 75.0;
pub const MIN_PUSH_IMPULSE: f32 = 35.0;
pub const MAX_PUSH_IMPULSE: f32 = 220.0;
pub const DEFAULT_PUSH_UPWARD_LIFT: f32 = 0.15;
pub const PEER_ACTION_COOLDOWN_SECS: f64 = 1.5;
pub const PENDING_PUSH_TTL_TICKS: u8 = 15;

/// `Proto.OperationTemplate` metadata (`dump.cs` TypeDefIndex 2451).
pub const TYPE_OPERATION_TEMPLATE: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "OperationTemplate",
    typedef_index: 2451,
};

/// `Proto.OperationComboEntry` metadata (`dump.cs` TypeDefIndex 2453).
pub const TYPE_OPERATION_COMBO_ENTRY: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "OperationComboEntry",
    typedef_index: 2453,
};

/// `Proto.OperatorAbility` metadata (`dump.cs` TypeDefIndex 2459).
pub const TYPE_OPERATOR_ABILITY: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "OperatorAbility",
    typedef_index: 2459,
};

/// `Proto.Tag` metadata (`dump.cs` TypeDefIndex 2756).
pub const TYPE_TAG: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "Tag",
    typedef_index: 2756,
};

/// `Proto.ConditionGroup` metadata (`dump.cs` TypeDefIndex 2859).
pub const TYPE_CONDITION_GROUP: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "ConditionGroup",
    typedef_index: 2859,
};

/// `Proto.RagdollController` metadata (`dump.cs` TypeDefIndex 2551).
pub const TYPE_RAGDOLL_CONTROLLER: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "RagdollController",
    typedef_index: 2551,
};

/// Verified `Proto.Operable` field offsets (`dump.cs` TypeDefIndex 2439).
pub const OFFSET_OPERABLE_DEFAULT_RANGE: usize = 0x358;
pub const OFFSET_OPERABLE_SQR_RANGE: usize = 0x35C;
pub const OFFSET_OPERABLE_DETECT_DIST_FROM_CENTER: usize = 0x364;
pub const OFFSET_OPERABLE_OPERATIONS: usize = 0x368;
pub const OFFSET_OPERABLE_OPERATIONS_ORIG: usize = 0x370;
pub const OFFSET_OPERABLE_CACHED_COMMANDS: usize = 0x3A0;

/// Verified `Proto.Character::CacheCommands()` (`Slot 126`) & `Proto.Item::Handles(Operation)` (`Slot 127`).
pub const RVA_CHARACTER_CACHE_COMMANDS: usize = 0x723AD0;
pub const RVA_ITEM_HANDLES: usize = 0x7E8030;

/// Verified `Proto.OperationTemplate` field offsets (`dump.cs` TypeDefIndex 2451).
pub const OFFSET_OP_TMPL_LABEL: usize = 0x18;
pub const OFFSET_OP_TMPL_COMMENT: usize = 0x20;
pub const OFFSET_OP_TMPL_PRIORITY: usize = 0x30;
pub const OFFSET_OP_TMPL_PREFERRED_INDEX: usize = 0x34;
pub const OFFSET_OP_TMPL_RANGE: usize = 0x38;
pub const OFFSET_OP_TMPL_BEST_OPERATOR_ONLY: usize = 0x3C;
pub const OFFSET_OP_TMPL_ALLOW_EQUIVALENTS: usize = 0x3D;
pub const OFFSET_OP_TMPL_DISPLAYED_ON_SCREEN: usize = 0x3E;
pub const OFFSET_OP_TMPL_SHOW_OPERATOR_NAME: usize = 0x3F;
pub const OFFSET_OP_TMPL_IS_DEBUG: usize = 0x40;
pub const OFFSET_OP_TMPL_COMBO: usize = 0x48;
pub const OFFSET_OP_TMPL_CHILDREN: usize = 0x50;
pub const OFFSET_OP_TMPL_COMPLEX: usize = 0x58;
pub const OFFSET_OP_TMPL_COMMAND: usize = 0x60;
pub const OFFSET_OP_TMPL_PARAM: usize = 0x68;
pub const OFFSET_OP_TMPL_DATA_INITIATING: usize = 0x78;
pub const OFFSET_OP_TMPL_DATA_EXECUTING: usize = 0x80;
pub const OFFSET_OP_TMPL_DATA_TERMINATING: usize = 0x88;
pub const OFFSET_OP_TMPL_MOBILE: usize = 0xA4;
pub const OFFSET_OP_TMPL_CONTAINED: usize = 0xA5;
pub const OFFSET_OP_TMPL_WORN: usize = 0xA6;
pub const OFFSET_OP_TMPL_HELD: usize = 0xA7;
pub const OFFSET_OP_TMPL_TAGS_REQUIREMENTS: usize = 0xA8;
pub const OFFSET_OP_TMPL_ABILITY_REQUIREMENTS: usize = 0xB0;
/// Inline `Proto.ConditionSet` value struct (`op: i32` at `+0xB8`, `groups: ConditionGroup[]` at `+0xC0`).
pub const OFFSET_OP_TMPL_CONDITIONS_OP: usize = 0xB8;
pub const OFFSET_OP_TMPL_CONDITIONS_GROUPS: usize = 0xC0;

/// Verified `Proto.Util.TagRequirements` (`TypeDefIndex 3055`) `Tag[]` field offsets.
pub const OFFSET_TAG_REQ_ALL_REQUIRED: usize = 0x10;
pub const OFFSET_TAG_REQ_ONE_REQUIRED: usize = 0x18;
pub const OFFSET_TAG_REQ_ALL_FORBIDDEN: usize = 0x20;
pub const OFFSET_TAG_REQ_ONE_FORBIDDEN: usize = 0x28;

/// Verified `Proto.PhaseData` field offsets (`dump.cs` TypeDefIndex 2450).
pub const OFFSET_PHASE_DATA_DURATION: usize = 0x10;
pub const OFFSET_PHASE_DATA_FREE: usize = 0x14;

/// Verified `Proto.Character.sittingOn` (`Sittable`) field offset (`dump.cs`).
pub const OFFSET_CHARACTER_SITTING_ON: usize = 0xCF0;

/// Verified non-ICF (`icf=1`) RVAs for target-side Push & Help Up execution (`#183` / `#281`).
pub const RVA_CHARACTER_ACTIVATE_PUPPET: usize = 0x71F680;
pub const RVA_CHARACTER_SWITCH_TO_RAGDOLL_MODE: usize = 0x75E8B0;
pub const RVA_CHARACTER_SWITCH_TO_ANIMATED_MODE: usize = 0x75E760;
pub const RVA_CHARACTER_IS_CONTROL_MODE_ALLOWED: usize = 0x7384F0;
pub const RVA_CHARACTER_IS_FORCED_RAGDOLL_BY_TETHERS: usize = 0x7387F0;
pub const RVA_RAGDOLL_CONTROLLER_KILL_VELOCITY: usize = 0x8A96F0;
pub const RVA_RAGDOLL_CONTROLLER_SET_UPRIGHT: usize = 0x8AEF30;
pub const RVA_RAGDOLL_CONTROLLER_ADD_FORCE: usize = 0x89A900;

static METHOD_CHARACTER_ACTIVATE_PUPPET: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"ActivatePuppet\0",
    2,
    RVA_CHARACTER_ACTIVATE_PUPPET,
    "Proto.Character::ActivatePuppet",
);
static METHOD_CHARACTER_SWITCH_TO_RAGDOLL_MODE: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"SwitchToRagdollMode\0",
    2,
    RVA_CHARACTER_SWITCH_TO_RAGDOLL_MODE,
    "Proto.Character::SwitchToRagdollMode",
);
static METHOD_CHARACTER_SWITCH_TO_ANIMATED_MODE: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"SwitchToAnimatedMode\0",
    1,
    RVA_CHARACTER_SWITCH_TO_ANIMATED_MODE,
    "Proto.Character::SwitchToAnimatedMode",
);
static METHOD_CHARACTER_IS_CONSCIOUS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"IsConscious\0",
    1,
    RVA_CHARACTER_IS_CONSCIOUS,
    "Proto.Character::IsConscious",
);
static METHOD_CHARACTER_IS_CONTROL_MODE_ALLOWED: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"IsControlModeAllowed\0",
    1,
    RVA_CHARACTER_IS_CONTROL_MODE_ALLOWED,
    "Proto.Character::IsControlModeAllowed",
);
static METHOD_CHARACTER_IS_FORCED_RAGDOLL_BY_TETHERS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"IsForcedRagdollByTethers\0",
    0,
    RVA_CHARACTER_IS_FORCED_RAGDOLL_BY_TETHERS,
    "Proto.Character::IsForcedRagdollByTethers",
);
static METHOD_RAGDOLL_CONTROLLER_KILL_VELOCITY: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_RAGDOLL_CONTROLLER,
    b"KillVelocity\0",
    0,
    RVA_RAGDOLL_CONTROLLER_KILL_VELOCITY,
    "Proto.RagdollController::KillVelocity",
);
static METHOD_RAGDOLL_CONTROLLER_SET_UPRIGHT: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_RAGDOLL_CONTROLLER,
    b"SetUpright\0",
    2,
    RVA_RAGDOLL_CONTROLLER_SET_UPRIGHT,
    "Proto.RagdollController::SetUpright",
);
static METHOD_RAGDOLL_CONTROLLER_ADD_FORCE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_RAGDOLL_CONTROLLER,
    b"AddForce\0",
    3,
    RVA_RAGDOLL_CONTROLLER_ADD_FORCE,
    "Proto.RagdollController::AddForce",
);

/// Deferred ragdoll shove queued by [`apply_peer_push`] while `SetControlModeCoro` yields 1 frame
/// to activate `PuppetMaster` (`#281`). Delivered on the first tick where `controlMode == 1`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PendingPushImpulse {
    pub target_char_ptr: usize,
    pub dir: NetVec3,
    pub force: f32,
    pub ttl_ticks: u8,
}

#[derive(Debug, Default)]
struct PeerPhysicsActionState {
    pending_push: Option<PendingPushImpulse>,
    last_action_at: Option<Instant>,
}

impl PeerPhysicsActionState {
    fn check_and_record_cooldown(&mut self, now: Instant) -> bool {
        if let Some(prev) = self.last_action_at
            && now.saturating_duration_since(prev).as_secs_f64() < PEER_ACTION_COOLDOWN_SECS
        {
            return false;
        }
        self.last_action_at = Some(now);
        true
    }
}

static PEER_PHYSICS_STATE: Mutex<PeerPhysicsActionState> = Mutex::new(PeerPhysicsActionState {
    pending_push: None,
    last_action_at: None,
});

/// Pure-Rust step helper for [`PendingPushImpulse`] lifecycle (unit-testable offline).
/// Returns `Some((dir, force))` when `current_char_ptr` matches and `control_mode == 1`, clearing
/// the pending slot; decrements TTL otherwise and expires when `ttl_ticks == 0`.
pub fn step_pending_push_slot(
    slot: &mut Option<PendingPushImpulse>,
    current_char_ptr: usize,
    control_mode: i32,
) -> Option<(NetVec3, f32)> {
    let p = (*slot)?;
    if current_char_ptr == 0 || p.target_char_ptr != current_char_ptr {
        *slot = None;
        return None;
    }
    if control_mode == 1 {
        *slot = None;
        return Some((p.dir, p.force));
    }
    if p.ttl_ticks <= 1 {
        *slot = None;
    } else if let Some(inner) = slot.as_mut() {
        inner.ttl_ticks -= 1;
    }
    None
}

/// Normalize an incoming push direction and ensure a gentle upward lift so a ragdoll shove
/// reliably clears ground friction and topples the peer cleanly backward.
pub fn compute_push_vector_with_lift(dir: NetVec3) -> NetVec3 {
    let valid = dir.x.is_finite() && dir.y.is_finite() && dir.z.is_finite();
    let len_sq = if valid {
        dir.x * dir.x + dir.y * dir.y + dir.z * dir.z
    } else {
        0.0
    };
    let mut base = if len_sq > 1e-6 {
        let inv = 1.0 / len_sq.sqrt();
        NetVec3::new(dir.x * inv, dir.y * inv, dir.z * inv)
    } else {
        NetVec3::new(0.0, 0.0, 1.0)
    };
    if base.y < DEFAULT_PUSH_UPWARD_LIFT {
        base.y = DEFAULT_PUSH_UPWARD_LIFT;
    }
    let final_len = (base.x * base.x + base.y * base.y + base.z * base.z).sqrt();
    if final_len > 1e-6 {
        NetVec3::new(base.x / final_len, base.y / final_len, base.z / final_len)
    } else {
        NetVec3::new(0.0, DEFAULT_PUSH_UPWARD_LIFT, 1.0)
    }
}

unsafe fn allocate_empty_array(meta: TypeMeta) -> Option<*mut Il2CppObject> {
    unsafe {
        let api = Il2CppApi::get()?;
        let cls = resolve_class(meta).ok()?;
        let arr = (api.il2cpp_array_new)(cls, 0);
        (!arr.is_null()).then_some(arr)
    }
}

pub(crate) unsafe fn configure_cloned_operation_template(
    tmpl: *mut Il2CppObject,
    label: &str,
    command: &str,
    priority: i32,
) -> Result<(), String> {
    unsafe {
        let label_str = create_il2cpp_string(label)?;
        let empty_str = create_il2cpp_string("")?;
        let cmd_str = create_il2cpp_string(command)?;

        write_ref_field(tmpl, OFFSET_OP_TMPL_LABEL, label_str as *mut Il2CppObject)?;
        write_ref_field(tmpl, OFFSET_OP_TMPL_COMMENT, empty_str as *mut Il2CppObject)?;
        write_value_field::<i32>(tmpl, OFFSET_OP_TMPL_PRIORITY, priority);
        write_value_field::<i32>(tmpl, OFFSET_OP_TMPL_PREFERRED_INDEX, -1);
        write_value_field::<f32>(tmpl, OFFSET_OP_TMPL_RANGE, PEER_ACTION_RANGE_M);
        write_value_field::<u8>(tmpl, OFFSET_OP_TMPL_BEST_OPERATOR_ONLY, 1);
        write_value_field::<u8>(tmpl, OFFSET_OP_TMPL_ALLOW_EQUIVALENTS, 0);
        write_value_field::<u8>(tmpl, OFFSET_OP_TMPL_DISPLAYED_ON_SCREEN, 1);
        write_value_field::<u8>(tmpl, OFFSET_OP_TMPL_SHOW_OPERATOR_NAME, 0);
        write_value_field::<u8>(tmpl, OFFSET_OP_TMPL_IS_DEBUG, 0);

        // NEVER write null to `combo (+0x48)` or `children (+0x50)`: `OperationTemplate::UnpackCombo`
        // and `UnpackAllOperations` dereference `combo.Length` / `children.Count` without null checks!
        let empty_combo = allocate_empty_array(TYPE_OPERATION_COMBO_ENTRY)
            .ok_or_else(|| "failed to allocate empty OperationComboEntry[]".to_string())?;
        write_ref_field(tmpl, OFFSET_OP_TMPL_COMBO, empty_combo)?;

        let children_list: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_CHILDREN);
        if !children_list.is_null() {
            write_value_field::<i32>(children_list, OFFSET_LIST_SIZE, 0);
        }

        write_value_field::<u8>(tmpl, OFFSET_OP_TMPL_COMPLEX, 0);
        write_ref_field(tmpl, OFFSET_OP_TMPL_COMMAND, cmd_str as *mut Il2CppObject)?;
        let empty_param = allocate_empty_string_array();
        if !empty_param.is_null() {
            write_ref_field(tmpl, OFFSET_OP_TMPL_PARAM, empty_param)?;
        }

        for phase_off in [
            OFFSET_OP_TMPL_DATA_INITIATING,
            OFFSET_OP_TMPL_DATA_EXECUTING,
            OFFSET_OP_TMPL_DATA_TERMINATING,
        ] {
            let phase: *mut Il2CppObject = read_field(tmpl, phase_off);
            if !phase.is_null() {
                write_value_field::<f32>(phase, OFFSET_PHASE_DATA_DURATION, 0.0);
                write_value_field::<u8>(phase, OFFSET_PHASE_DATA_FREE, 1);
            }
        }

        write_value_field::<u8>(tmpl, OFFSET_OP_TMPL_MOBILE, 1);
        write_value_field::<u8>(tmpl, OFFSET_OP_TMPL_CONTAINED, 0);
        write_value_field::<u8>(tmpl, OFFSET_OP_TMPL_WORN, 0);
        write_value_field::<u8>(tmpl, OFFSET_OP_TMPL_HELD, 0);

        // Clear TagRequirements arrays in-place (preserving non-null TagRequirements object).
        let tag_req: *mut Il2CppObject = read_field(tmpl, OFFSET_OP_TMPL_TAGS_REQUIREMENTS);
        if !tag_req.is_null()
            && let Some(empty_tags) = allocate_empty_array(TYPE_TAG)
        {
            for off in [
                OFFSET_TAG_REQ_ALL_REQUIRED,
                OFFSET_TAG_REQ_ONE_REQUIRED,
                OFFSET_TAG_REQ_ALL_FORBIDDEN,
                OFFSET_TAG_REQ_ONE_FORBIDDEN,
            ] {
                let _ = write_ref_field(tag_req, off, empty_tags);
            }
        }

        if let Some(empty_abilities) = allocate_empty_array(TYPE_OPERATOR_ABILITY) {
            write_ref_field(tmpl, OFFSET_OP_TMPL_ABILITY_REQUIREMENTS, empty_abilities)?;
        }

        // Inline `ConditionSet` struct at `+0xB8`: `op: i32 (+0xB8)` + `groups: ConditionGroup[] (+0xC0)`.
        write_value_field::<i32>(tmpl, OFFSET_OP_TMPL_CONDITIONS_OP, 0);
        if let Some(empty_groups) = allocate_empty_array(TYPE_CONDITION_GROUP) {
            write_ref_field(tmpl, OFFSET_OP_TMPL_CONDITIONS_GROUPS, empty_groups)?;
        }
        Ok(())
    }
}

const CUSTOM_PEER_OP_SPECS: [(&str, &str, i32); 17] = [
    (
        LABEL_MP_EQUIP_HELD,
        CMD_MP_EQUIP_HELD,
        PRIORITY_MP_EQUIP_HELD,
    ),
    (LABEL_MP_UNLEASH, MP_CMD_UNLEASH, PRIORITY_MP_UNLEASH),
    (
        LABEL_MP_STRIKE_CROP,
        MP_CMD_STRIKE_CROP,
        PRIORITY_MP_STRIKE_CROP,
    ),
    (
        LABEL_MP_PAIR_REMOTE,
        MP_CMD_PAIR_REMOTE,
        PRIORITY_MP_PAIR_REMOTE,
    ),
    (
        LABEL_MP_INJECT_SEDATIVE,
        MP_CMD_INJECT_SEDATIVE,
        PRIORITY_MP_INJECT_SEDATIVE,
    ),
    (
        LABEL_MP_INJECT_STIMULANT,
        MP_CMD_INJECT_STIMULANT,
        PRIORITY_MP_INJECT_STIMULANT,
    ),
    (
        LABEL_MP_INJECT_APHRODISIAC,
        MP_CMD_INJECT_APHRODISIAC,
        PRIORITY_MP_INJECT_APHRODISIAC,
    ),
    (
        LABEL_MP_CARRY_PUTDOWN,
        CMD_MP_CARRY_PUTDOWN,
        PRIORITY_MP_CARRY_PUTDOWN,
    ),
    (
        LABEL_MP_TAKE_LEASH,
        MP_CMD_TAKE_LEASH,
        PRIORITY_MP_TAKE_LEASH,
    ),
    (
        LABEL_MP_TIE_LEASH_HERE,
        MP_CMD_TIE_LEASH_HERE,
        PRIORITY_MP_TIE_LEASH_HERE,
    ),
    (LABEL_MP_LEASH, MP_CMD_LEASH, PRIORITY_MP_LEASH),
    (
        LABEL_MP_YANK_LEASH,
        MP_CMD_YANK_LEASH,
        PRIORITY_MP_YANK_LEASH,
    ),
    (LABEL_MP_HELP_UP, CMD_MP_HELP_UP, PRIORITY_MP_HELP_UP),
    (LABEL_MP_OPEN_INV, CMD_MP_OPEN_INV, PRIORITY_MP_OPEN_INV),
    (
        LABEL_MP_CARRY_SHOULDER,
        CMD_MP_CARRY_SHOULDER,
        PRIORITY_MP_CARRY_SHOULDER,
    ),
    (
        LABEL_MP_CARRY_FRONT,
        CMD_MP_CARRY_FRONT,
        PRIORITY_MP_CARRY_FRONT,
    ),
    (LABEL_MP_PUSH, CMD_MP_PUSH, PRIORITY_MP_PUSH),
];

const CUSTOM_PEER_CACHED_COMMANDS: [&str; 18] = [
    CMD_MP_EQUIP_HELD,
    MP_CMD_EQUIP_HELD_OPT,
    MP_CMD_UNLEASH,
    MP_CMD_STRIKE_CROP,
    MP_CMD_PAIR_REMOTE,
    MP_CMD_INJECT_SEDATIVE,
    MP_CMD_INJECT_STIMULANT,
    MP_CMD_INJECT_APHRODISIAC,
    CMD_MP_CARRY_PUTDOWN,
    MP_CMD_TAKE_LEASH,
    MP_CMD_TIE_LEASH_HERE,
    MP_CMD_LEASH,
    MP_CMD_YANK_LEASH,
    CMD_MP_HELP_UP,
    CMD_MP_OPEN_INV,
    CMD_MP_CARRY_SHOULDER,
    CMD_MP_CARRY_FRONT,
    CMD_MP_PUSH,
];

/// Register all custom peer commands (including `mp_equip_held_opt` for native submenu children) in
/// `clone_char.cachedCommands (+0x3A0)` (`List<string>`) so `Operable::FindWhoHandles` (`0x8795C0`)
/// -> `Item::Handles` (`0x7E8030`) returns `true` before `Operation::CanOperate` dispatches to
/// `Character::CanExecuteOperation` (`0x725490`).
unsafe fn ensure_custom_commands_cached(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return 0;
        }
        let local_cmds: *mut Il2CppObject = if is_unity_object_alive(local_char) {
            read_field(local_char, OFFSET_OPERABLE_CACHED_COMMANDS)
        } else {
            core::ptr::null_mut()
        };
        let mut cmds_list: *mut Il2CppObject =
            read_field(clone_char, OFFSET_OPERABLE_CACHED_COMMANDS);
        if cmds_list.is_null() || (!local_cmds.is_null() && cmds_list == local_cmds) {
            let _ = invoke_dynamic_instance(
                clone_char,
                b"CacheCommands\0",
                0,
                &mut [],
                "Character::CacheCommands",
            );
            cmds_list = read_field(clone_char, OFFSET_OPERABLE_CACHED_COMMANDS);
        }
        if cmds_list.is_null() || (!local_cmds.is_null() && cmds_list == local_cmds) {
            log_warn_host(
                "mp-avatar",
                "ensure_custom_commands_cached: clone_char.cachedCommands (+0x3A0) unavailable or aliased",
            );
            return 0;
        }

        let mut present = [false; CUSTOM_PEER_CACHED_COMMANDS.len()];
        if let Some(list) = Il2CppList::<*mut RawIl2CppString>::from_raw(cmds_list) {
            for &raw in list.as_slice() {
                if let Some(s) = read_il2cpp_string(raw) {
                    for (i, &cmd) in CUSTOM_PEER_CACHED_COMMANDS.iter().enumerate() {
                        if s.eq_ignore_ascii_case(cmd) {
                            present[i] = true;
                        }
                    }
                }
            }
        }

        let mut added = 0usize;
        for (i, &cmd) in CUSTOM_PEER_CACHED_COMMANDS.iter().enumerate() {
            if present[i] {
                continue;
            }
            if let Ok(cmd_str) = create_il2cpp_string(cmd)
                && invoke_dynamic_instance(
                    cmds_list,
                    b"Add\0",
                    1,
                    &mut il2cpp_args![cmd_str],
                    "List<string>::Add",
                )
                .is_ok()
            {
                added += 1;
            }
        }
        added
    }
}

/// Inject the 4 custom ActionWheel peer `OperationTemplate`s (`Put on`, `Help Up`, `Open`, `Push`)
/// onto `clone_char.operations (+0x368)` with `bestOperatorOnly = 1` & `allowEquivalents = 0`
/// (preserving all vanilla entries, registering all 4 commands in `cachedCommands (+0x3A0)`, and
/// updating `operationsOrig`, `defaultRange`, `sqrRange`, and `detectDistanceFromCenter`).
///
/// # Safety
/// Must be called on the Unity main thread with a live cloned remote `Proto.Character`.
pub(crate) unsafe fn inject_custom_peer_operations(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    unsafe {
        if !is_unity_object_alive(clone_char) {
            return 0;
        }

        let cur_detect: f32 = read_field(clone_char, OFFSET_OPERABLE_DETECT_DIST_FROM_CENTER);
        let next_detect = if cur_detect.is_finite() {
            cur_detect.max(PEER_DETECT_DIST_FROM_CENTER_M)
        } else {
            PEER_DETECT_DIST_FROM_CENTER_M
        };
        write_value_field::<f32>(
            clone_char,
            OFFSET_OPERABLE_DETECT_DIST_FROM_CENTER,
            next_detect,
        );

        let cmds_added = ensure_custom_commands_cached(clone_char, local_char);

        let ops_ptr: *mut Il2CppObject = read_field(clone_char, OFFSET_OPERABLE_OPERATIONS);
        let existing_arr = Il2CppArray::<*mut Il2CppObject>::from_raw(ops_ptr);
        let existing_slice: &[*mut Il2CppObject] = match &existing_arr {
            Some(a) => a.as_slice(),
            None => &[],
        };

        let mut present = [false; CUSTOM_PEER_OP_SPECS.len()];
        let mut prototype: *mut Il2CppObject = core::ptr::null_mut();
        for &op in existing_slice {
            if !is_unity_object_alive(op) {
                continue;
            }
            if prototype.is_null() {
                prototype = op;
            }
            if let Some(cmd) = read_string_field(op, OFFSET_OP_TMPL_COMMAND) {
                for (i, &(_, spec_cmd, _)) in CUSTOM_PEER_OP_SPECS.iter().enumerate() {
                    if cmd.eq_ignore_ascii_case(spec_cmd) {
                        present[i] = true;
                    }
                }
            }
        }

        if present.iter().all(|&p| p) {
            return 0;
        }

        if prototype.is_null()
            && let Ok(all_ops) = Resources::find_objects_of_type_all(TYPE_OPERATION_TEMPLATE)
        {
            prototype = all_ops
                .into_iter()
                .find(|&p| is_unity_object_alive(p))
                .unwrap_or(core::ptr::null_mut());
        }
        if prototype.is_null() {
            log_warn_host(
                "mp-avatar",
                "inject_custom_peer_operations: no live OperationTemplate prototype found",
            );
            return 0;
        }

        let mut to_add: Vec<*mut Il2CppObject> = Vec::with_capacity(CUSTOM_PEER_OP_SPECS.len());
        let mut equip_root_tmpl: *mut Il2CppObject = core::ptr::null_mut();
        for (i, &(label, cmd, priority)) in CUSTOM_PEER_OP_SPECS.iter().enumerate() {
            if present[i] {
                continue;
            }
            match clone_unity_object(prototype) {
                Ok(tmpl) => {
                    if let Err(err) =
                        configure_cloned_operation_template(tmpl, label, cmd, priority)
                    {
                        log_warn_host(
                            "mp-avatar",
                            format!("configure {label} template failed: {err}"),
                        );
                    } else {
                        if cmd == CMD_MP_EQUIP_HELD {
                            equip_root_tmpl = tmpl;
                        }
                        to_add.push(tmpl);
                    }
                }
                Err(err) => {
                    log_warn_host("mp-avatar", format!("clone {label} template failed: {err}"));
                }
            }
        }
        if !equip_root_tmpl.is_null() {
            let _ = init_equip_submenu_pool(clone_char, equip_root_tmpl, prototype);
        }

        if to_add.is_empty() {
            return 0;
        }

        let Some(api) = Il2CppApi::get() else {
            return 0;
        };
        let Ok(op_cls) = resolve_class(TYPE_OPERATION_TEMPLATE) else {
            return 0;
        };
        let new_len = existing_slice.len() + to_add.len();
        let new_arr = (api.il2cpp_array_new)(op_cls, new_len);
        if new_arr.is_null() {
            return 0;
        }

        let data_base =
            (new_arr as *mut u8).add(size_of::<Il2CppArrayHeader>()) as *mut *mut c_void;
        for (idx, &op) in existing_slice.iter().enumerate() {
            (api.il2cpp_gc_wbarrier_set_field)(new_arr, data_base.add(idx), op as *mut c_void);
        }
        for (i, &op) in to_add.iter().enumerate() {
            (api.il2cpp_gc_wbarrier_set_field)(
                new_arr,
                data_base.add(existing_slice.len() + i),
                op as *mut c_void,
            );
        }

        let _ = write_ref_field(clone_char, OFFSET_OPERABLE_OPERATIONS, new_arr);
        let _ = write_ref_field(clone_char, OFFSET_OPERABLE_OPERATIONS_ORIG, new_arr);

        let cur_range: f32 = read_field(clone_char, OFFSET_OPERABLE_DEFAULT_RANGE);
        let next_range = if cur_range.is_finite() {
            cur_range.max(PEER_ACTION_RANGE_M)
        } else {
            PEER_ACTION_RANGE_M
        };
        write_value_field::<f32>(clone_char, OFFSET_OPERABLE_DEFAULT_RANGE, next_range);
        write_value_field::<f32>(
            clone_char,
            OFFSET_OPERABLE_SQR_RANGE,
            next_range * next_range,
        );

        log_info_host(
            "mp-avatar",
            format!(
                "injected {} custom ActionWheel peer ops (Put on/Put Down/Help Up/Open/Carry/Push) onto clone=0x{:X} (total ops={}, cached_cmds_added={cmds_added}, range={next_range:.2}m, detect_r={next_detect:.2}m)",
                to_add.len(),
                clone_char as usize,
                new_len
            ),
        );
        to_add.len()
    }
}

unsafe fn deliver_ragdoll_shove_now(
    local_char: *mut Il2CppObject,
    push_dir: NetVec3,
    mut force: f32,
) -> bool {
    unsafe {
        let rc = read_character_ragdoll(local_char);
        if rc.is_null() {
            return false;
        }
        let mut upright: u8 = 0;
        let mut force_event: u8 = 0;
        let _ = METHOD_RAGDOLL_CONTROLLER_SET_UPRIGHT.call2(rc, &mut upright, &mut force_event);

        let mut dir_v: Vector3 = push_dir.into();
        let mut force_mode_impulse: i32 = 1; // UnityEngine.ForceMode.Impulse
        let _ = METHOD_RAGDOLL_CONTROLLER_ADD_FORCE.invoke_instance(
            rc,
            &mut il2cpp_args![&mut dir_v, &mut force, &mut force_mode_impulse],
        );
        true
    }
}

/// Knock `local_char` into ragdoll mode and queue a deferred shove along `dir` (applied once
/// `SetControlModeCoro` finishes switching `local_char.controlMode (+0x4D0) == 1` on the next
/// frame via [`tick_pending_peer_push`]), guarded by a `1.5s` cooldown (`#281`).
///
/// # Safety
/// Must be called on the Unity main thread with a live local `Proto.Character`.
pub unsafe fn apply_peer_push(local_char: *mut Il2CppObject, dir: NetVec3, impulse: f32) -> bool {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return false;
        }
        {
            let mut st = PEER_PHYSICS_STATE.lock().unwrap_or_else(|e| e.into_inner());
            if !st.check_and_record_cooldown(Instant::now()) {
                log_info_host(
                    "mp-avatar",
                    format!(
                        "ignored incoming peer Push on localChar=0x{:X}: 1.5s physics cooldown active",
                        local_char as usize
                    ),
                );
                return false;
            }
        }

        let push_dir = compute_push_vector_with_lift(dir);
        let force = if impulse.is_finite() && impulse > 0.0 {
            impulse.clamp(MIN_PUSH_IMPULSE, MAX_PUSH_IMPULSE)
        } else {
            DEFAULT_PUSH_IMPULSE
        };

        let mut force_ragdoll: u8 = 1;
        let mut kill_vel: u8 = 0;
        if let Err(err) = METHOD_CHARACTER_SWITCH_TO_RAGDOLL_MODE.call2(
            local_char,
            &mut force_ragdoll,
            &mut kill_vel,
        ) {
            log_warn_host(
                "mp-avatar",
                format!("apply_peer_push: SwitchToRagdollMode failed: {err}"),
            );
            return false;
        }

        let cur_mode: i32 = read_field(
            local_char,
            offsets::proto::character::instance::CONTROL_MODE,
        );
        if cur_mode == 1 {
            let _ = deliver_ragdoll_shove_now(local_char, push_dir, force);
        } else {
            let mut st = PEER_PHYSICS_STATE.lock().unwrap_or_else(|e| e.into_inner());
            st.pending_push = Some(PendingPushImpulse {
                target_char_ptr: local_char as usize,
                dir: push_dir,
                force,
                ttl_ticks: PENDING_PUSH_TTL_TICKS,
            });
        }

        log_info_host(
            "mp-avatar",
            format!(
                "applied incoming peer Push on localChar=0x{:X}: dir=({:.2},{:.2},{:.2}), impulse={force:.1}, deferred={}",
                local_char as usize,
                push_dir.x,
                push_dir.y,
                push_dir.z,
                cur_mode != 1
            ),
        );
        true
    }
}

/// Tick any deferred [`PendingPushImpulse`] once per Unity main-thread frame (`#281`), firing
/// `SetUpright(false, false)` + `AddForce(dir, force, Impulse)` only once `SetControlModeCoro`
/// finishes setting `local_char.controlMode (+0x4D0) == 1`.
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn tick_pending_peer_push(local_char: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(local_char) {
            let mut st = PEER_PHYSICS_STATE.lock().unwrap_or_else(|e| e.into_inner());
            st.pending_push = None;
            return false;
        }
        let cur_mode: i32 = read_field(
            local_char,
            offsets::proto::character::instance::CONTROL_MODE,
        );
        let ready = {
            let mut st = PEER_PHYSICS_STATE.lock().unwrap_or_else(|e| e.into_inner());
            step_pending_push_slot(&mut st.pending_push, local_char as usize, cur_mode)
        };
        if let Some((dir, force)) = ready {
            return deliver_ragdoll_shove_now(local_char, dir, force);
        }
        false
    }
}

/// Evaluate all hard physical constraints required to stand `local_char` back up from ragdoll
/// via a peer's `"Help Up"` action (`#183` §4C + `#281` PuppetMaster Active guard):
/// 1. `controlMode (+0x4D0) == 1` (`RagdollAlive`) and `hasRagdoll (+0xEB9) != 0`
/// 2. When `puppetMaster` is alive, `puppetMaster.mode (+0x40) == 0` (`Active`, not mid-coroutine)
/// 3. `Character::IsConscious(local_char, true) == true`
/// 4. `Character::IsControlModeAllowed(local_char, 0) == true` (blocks hogties / forced-ragdoll restraints)
/// 5. `Character::IsForcedRagdollByTethers(local_char) == false` (blocks tight floor/wall tethers)
/// 6. `sittingOn (+0xCF0) == null`
///
/// # Safety
/// Must be called on the Unity main thread with a live local `Proto.Character`.
pub unsafe fn can_peer_be_helped_up(local_char: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return false;
        }
        let control_mode: i32 = read_field(
            local_char,
            offsets::proto::character::instance::CONTROL_MODE,
        );
        let has_ragdoll: u8 = read_field(local_char, OFFSET_CHARACTER_HAS_RAGDOLL);
        if control_mode != 1 || has_ragdoll == 0 {
            return false;
        }
        let pm = read_character_puppet_master(local_char);
        if is_unity_object_alive(pm) {
            let pm_mode: i32 = read_field(pm, OFFSET_PUPPET_MASTER_MODE);
            if pm_mode != PUPPET_MASTER_MODE_ACTIVE {
                return false;
            }
        }

        let sitting_on: *mut Il2CppObject = read_field(local_char, OFFSET_CHARACTER_SITTING_ON);
        if is_unity_object_alive(sitting_on) {
            return false;
        }

        let mut need_alive: u8 = 1;
        let conscious = METHOD_CHARACTER_IS_CONSCIOUS
            .call1(local_char, &mut need_alive)
            .ok()
            .filter(|p| !p.is_null())
            .is_some_and(|boxed| read_field::<u8>(boxed, size_of::<Il2CppObject>()) != 0);
        if !conscious {
            return false;
        }

        let mut animated_mode: i32 = 0;
        let allowed = METHOD_CHARACTER_IS_CONTROL_MODE_ALLOWED
            .call1(local_char, &mut animated_mode)
            .ok()
            .filter(|p| !p.is_null())
            .is_some_and(|boxed| read_field::<u8>(boxed, size_of::<Il2CppObject>()) != 0);
        if !allowed {
            return false;
        }

        let forced_tether = METHOD_CHARACTER_IS_FORCED_RAGDOLL_BY_TETHERS
            .call0(local_char)
            .ok()
            .filter(|p| !p.is_null())
            .is_some_and(|boxed| read_field::<u8>(boxed, size_of::<Il2CppObject>()) != 0);
        !forced_tether
    }
}

/// Stand `local_char` back up from ragdoll cleanly (`#183` / `#281`):
/// - Enforces all hard physical constraints + `1.5s` cooldown against overlapping `Push`.
/// - Invokes `RagdollController::KillVelocity(rc)` (`0x8A96F0`) before `SwitchToAnimatedMode(true)`.
/// - Invokes `Character::ActivatePuppet(local_char, false, true)` (`0x71F680`) if `controlMode == 0`
///   so `PuppetMaster` returns cleanly to animated mode and never stays detached on the floor.
///
/// # Safety
/// Must be called on the Unity main thread with a live local `Proto.Character`.
pub unsafe fn apply_peer_help_up(local_char: *mut Il2CppObject) -> bool {
    unsafe {
        if !can_peer_be_helped_up(local_char) {
            log_info_host(
                "mp-avatar",
                format!(
                    "refused incoming peer Help Up on localChar=0x{:X}: hard physical constraint active",
                    local_char as usize
                ),
            );
            return false;
        }

        {
            let mut st = PEER_PHYSICS_STATE.lock().unwrap_or_else(|e| e.into_inner());
            if !st.check_and_record_cooldown(Instant::now()) {
                log_info_host(
                    "mp-avatar",
                    format!(
                        "ignored incoming peer Help Up on localChar=0x{:X}: 1.5s physics cooldown active",
                        local_char as usize
                    ),
                );
                return false;
            }
            st.pending_push = None;
        }

        let rc = read_character_ragdoll(local_char);
        if !rc.is_null() {
            let _ = METHOD_RAGDOLL_CONTROLLER_KILL_VELOCITY.call0(rc);
        }

        let mut force: u8 = 1;
        match METHOD_CHARACTER_SWITCH_TO_ANIMATED_MODE.call1(local_char, &mut force) {
            Ok(_) => {
                let after_mode: i32 = read_field(
                    local_char,
                    offsets::proto::character::instance::CONTROL_MODE,
                );
                if after_mode == 0 {
                    let mut activate: u8 = 0;
                    let mut force_deactivate: u8 = 1;
                    let _ = METHOD_CHARACTER_ACTIVATE_PUPPET.call2(
                        local_char,
                        &mut activate,
                        &mut force_deactivate,
                    );
                }
                log_info_host(
                    "mp-avatar",
                    format!(
                        "applied incoming peer Help Up on localChar=0x{:X} -> KillVelocity + SwitchToAnimatedMode(true) + ActivatePuppet(false, true) (after_mode={after_mode})",
                        local_char as usize
                    ),
                );
                true
            }
            Err(err) => {
                log_warn_host(
                    "mp-avatar",
                    format!("apply_peer_help_up: SwitchToAnimatedMode failed: {err}"),
                );
                false
            }
        }
    }
}
