//! Main-thread Unity/IL2CPP bridge via `fots-sdk`.
//!
//! Safety invariant: every function invoking IL2CPP methods or dereferencing managed pointers
//! must execute strictly on the Unity main thread after `il2cpp_init`.

pub(crate) mod doors_elevators;
pub(crate) mod gravity;
pub(crate) mod hook_registry;
pub(crate) mod hooks;
pub(crate) mod hooks_anim;
pub(crate) mod hooks_items;
pub(crate) mod hooks_reactions;
pub(crate) mod il2cpp_ops;
pub mod items;
pub(crate) mod items_prefab;
pub(crate) mod methods;
pub(crate) mod methods_items;
pub(crate) mod peer_ops_state;
pub mod pending_entities;
pub(crate) mod sit_melee;
pub mod starter_clothes;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_items;
pub mod tethers;

pub use doors_elevators::{
    DOOR_MOVEMENT_CLOSING, DOOR_MOVEMENT_NONE, DOOR_MOVEMENT_OPENING, DOOR_OPEN_AJAR,
    DOOR_OPEN_CLOSED, DOOR_OPEN_FULL, DOOR_OUTBOUND_DEDUP_SECS, DOOR_REMOTE_REBOUND_SUPPRESS_SECS,
    DOOR_REMOTE_SAME_ECHO_SECS, DoorActionKind, DoorSyncGuard, OFFSET_DOOR_ENGAGED,
    OFFSET_DOOR_MOVEMENT, should_skip_redundant_door_action,
};
pub use gravity::{
    DEFAULT_GRAVITY_CHANGE_SPEED, GRAVITY_COLLAPSED_ZERO_MAX_LEN, GRAVITY_NONZERO_MIN_LEN,
    GRAVITY_PRESET_EARTH, GRAVITY_PRESET_SHIP, GRAVITY_PRESET_ZERO, GRAVITY_SYNC_DELTA_EPS,
    GravityState, LOAD_SCENE_MODE_ADDITIVE, OFFSET_ACTOR_SCENE_INDEPENDENT,
    OFFSET_GAME_MANAGER_GRAVITY_MANAGER, OFFSET_GAME_MANAGER_LOADING_GAME,
    OFFSET_GAME_MANAGER_LOADING_SCENES, OFFSET_GRAVITY_MANAGER_CHANGE_SPEED,
    OFFSET_GRAVITY_MANAGER_GRAVITY, OFFSET_GRAVITY_MANAGER_TARGET_GRAVITY,
    RVA_GRAVITY_MANAGER_REQUEST_SET_GRAVITY, apply_gravity_request, gravity_changed_significantly,
    is_additive_deck_stream, is_game_manager_loading_game, next_in_playable_world,
    parse_gravity_preset, read_gravity_state, should_restore_collapsed_gravity,
};
pub use hook_registry::GameplayHooks;
pub use hooks::{
    RVA_DOOR_ENGAGE, RVA_PLAYER_MANAGER_SET_FAST_FORWARD, clamp_mp_time_scale,
    door_engage_action_for_movement, drain_local_events, filter_mp_fast_forward,
    is_mp_time_lock_active, is_outbound_sync_enabled, set_mp_time_lock_active,
    set_outbound_sync_enabled, should_clamp_mp_time_scale,
};
pub use hooks_items::clear_security_throttle_cache;
pub use hooks_reactions::{
    BODY_EXPRESSION_TYPE_VISEME, RVA_CHAR_EXEC_BREATHING, SPEECH_TYPE_THOUGHT, VOCAL_COOLDOWN_MS,
    VocalCooldownLimiter, clear_vocal_cooldown_cache,
};
pub use il2cpp_ops::{
    HEAD_LOOK_CAM_FORWARD_MIN_DOT, OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR,
    OFFSET_CHARACTER_IS_TELEPORTING, OFFSET_EHA_HEAD_COMPONENT, apply_character_appearance,
    find_objects_of_type_all, get_component_game_object, get_component_transform,
    get_rigidbody_velocity, get_time_scale, get_transform_forward, get_transform_parent,
    get_transform_position, get_transform_rotation, go_to_main_menu,
    is_local_character_teleporting, load_client_game_from_disk, read_il2cpp_object_class_name,
    read_local_character, read_local_player_pose, read_local_speech_clarity, read_persistent_guid,
    read_unity_object_name, save_host_session_to_disk, select_local_head_look_dir,
    set_character_template, set_game_object_active, set_time_scale, set_transform_position,
    set_transform_rotation, teleport_local_player,
};
pub use items::{
    ApplyEntityResult, DecodeTargetError, LOOSE_ITEM_DROP_DIST_UP, LiveSpawnState,
    LoosePhysicsSample, OFFSET_ATTACHMENT_FORMS, OFFSET_ITEM_ATTACHMENT,
    OFFSET_ITEM_LOCK_OBJECTS_WHEN_LOCKED, OFFSET_ITEM_LOCK_OBJECTS_WHEN_UNLOCKED,
    canonical_item_key, cleanup_detached_character_attachments, decode_target_ref,
    encode_target_ref, ensure_character_blend_shapes_ready, hide_orphaned_locked_forms,
    inspect_character_arm_override_state, instantiate_item_by_prefab, normalize_prefab_name,
    prefab_names_match, read_canonical_prefab_name, resolve_live_drop_pose,
    resolve_live_spawn_state, sample_loose_item_physics, should_hide_orphaned_lock_go,
    stabilize_loose_item_rigidbody,
};
pub use methods::{
    ARGS_ACTOR_GET_NAME, ARGS_ANIMATOR_SET_APPLY_ROOT_MOTION, ARGS_ANIMATOR_SET_FLOAT_ID,
    ARGS_BEHAVIOUR_SET_ENABLED, ARGS_BLEND_SHAPES_RESET_ALL,
    ARGS_CHARACTER_DEACTIVATE_CARRIER_HANDLES, ARGS_CHARACTER_MODEL_APPLY_MORPHS,
    ARGS_CHARACTER_MODEL_APPLY_SKIN, ARGS_CHARACTER_MODEL_SET_MATERIAL_ROUGHNESS,
    ARGS_CHARACTER_MODEL_SET_MATERIAL_TINT, ARGS_CHARACTER_MODEL_SET_TEMPLATE,
    ARGS_CHARACTER_SET_ACTIVE, ARGS_CHARACTER_TELEPORT, ARGS_CHARACTER_TEMPLATE_INIT,
    ARGS_CHARACTER_UPDATE_ANIMATOR, ARGS_DOOR_LOCK, ARGS_DOOR_START_CLOSE, ARGS_DOOR_START_OPEN,
    ARGS_DOOR_UNLOCK, ARGS_ELEVATOR_CALL, ARGS_ELEVATOR_START_MOVING,
    ARGS_GAME_MANAGER_GO_TO_MAIN_MENU, ARGS_GAME_MANAGER_LOAD_GAME, ARGS_GAME_OBJECT_GET_COMPONENT,
    ARGS_GAME_OBJECT_GET_COMPONENT_IN_CHILDREN, ARGS_ITEM_DO_DESTROY, ARGS_ITEM_KIT_UNPACK,
    ARGS_ITEM_REMOVE_ITEM, ARGS_OBJECT_DESTROY, ARGS_OBJECT_DONT_DESTROY_ON_LOAD,
    ARGS_OBJECT_INSTANTIATE_POS_ROT, ARGS_OBJECT_INSTANTIATE_SINGLE,
    ARGS_RENDERER_GET_SHARED_MATERIALS, ARGS_RENDERER_SET_SHARED_MATERIALS,
    ARGS_RIGIDBODY_GET_VELOCITY, ARGS_RIGIDBODY_SET_IS_KINEMATIC, ARGS_SESSION_SAVE_TO_DISK,
    TYPE_SYSTEM_STRING, TYPE_UNITY_MATERIAL,
};
pub use methods_items::{
    ARGS_GAME_MANAGER_GET_ACTOR, ARGS_GAME_MANAGER_INSTANTIATE_ITEM,
    ARGS_GAME_MANAGER_INSTANTIATE_ITEM_GO, ARGS_GAME_MANAGER_INSTANTIATE_PERSISTENT,
    ARGS_ITEM_COPY, ARGS_ITEM_DROP_AT, ARGS_ITEM_LOCK_LOCK, ARGS_ITEM_RESTRAINT_SET_SECURITY,
    ARGS_ITEM_SET_OWNER, ARGS_ITEM_SET_QUANTITY, ARGS_OPERABLE_GET_SHORT_NAME,
    ARGS_PERSISTENT_DO_DESTROY, ARGS_PERSISTENT_GET_PREFAB_NAME, ARGS_PERSISTENT_SET_GUID,
    ARGS_RIGIDBODY_GET_ANGULAR_VELOCITY, ARGS_RIGIDBODY_IS_SLEEPING, ARGS_RIGIDBODY_MOVE_POSITION,
    ARGS_RIGIDBODY_MOVE_ROTATION, ARGS_RIGIDBODY_SET_ANGULAR_VELOCITY,
    ARGS_RIGIDBODY_SET_COLLISION_DETECTION_MODE, ARGS_RIGIDBODY_SET_VELOCITY, ARGS_RIGIDBODY_SLEEP,
    ARGS_TETHER_APPLY, ARGS_TETHER_CLEAR, ARGS_TETHER_SET_TETHER_DATA,
    COLLISION_DETECTION_MODE_CONTINUOUS, RVA_ITEM_DROP_AT,
    RVA_RIGIDBODY_SET_COLLISION_DETECTION_MODE, game_object_scene_handle, generate_runtime_guid,
    lookup_actor_by_guid, stamp_canonical_guid,
};
pub use pending_entities::{
    MAX_ACTIONS_PER_ENTITY, MAX_ACTIONS_PER_PEER, MAX_PENDING_ENTITIES, PENDING_ENTITY_TTL_SECS,
    PENDING_PEER_TTL_SECS, PendingEntityAction, PendingEntityQueue, REQUEST_STATE_COOLDOWN_SECS,
};
pub use sit_melee::{
    OFFSET_ITEM_EXTENSION_ADDITIONAL_OPS, OFFSET_ITEM_EXTENSION_ITEM, OFFSET_OPERATION_OPERABLE,
    OFFSET_OPERATION_STATE, RVA_ITEM_MELEE_WEAPON_ANIMATE, RVA_OPERABLE_CAN_EXECUTE,
    RVA_OPERATION_EXECUTE, TYPE_PROTO_ITEM_MELEE_WEAPON, can_strike_remote_peer_with_melee,
    read_held_melee_item_name, sit_state_changed, trigger_held_melee_strike_anim,
};
pub use starter_clothes::{
    DEFAULT_STARTER_OUTFIT, FALLBACK_REPO_STARTER_OUTFIT, count_visible_worn_items,
    equip_local_starter_clothes, starter_outfit_for_preset,
};

pub(crate) use methods::{
    METHOD_ACTOR_GET_NAME, METHOD_ANIMATOR_SET_APPLY_ROOT_MOTION, METHOD_ANIMATOR_SET_FLOAT_ID,
    METHOD_BLEND_SHAPES_RESET_ALL, METHOD_CHARACTER_DEACTIVATE_CARRIER_HANDLES,
    METHOD_CHARACTER_MODEL_APPLY_MORPHS, METHOD_CHARACTER_MODEL_APPLY_SKIN,
    METHOD_CHARACTER_SET_ACTIVE, METHOD_CHARACTER_TELEPORT, METHOD_CHARACTER_TEMPLATE_INIT,
    METHOD_CHARACTER_UPDATE_ANIMATOR, METHOD_GAME_OBJECT_GET_COMPONENT, METHOD_ITEM_DO_DESTROY,
    METHOD_ITEM_KIT_UNPACK, METHOD_ITEM_REMOVE_ITEM, METHOD_OBJECT_DESTROY,
    METHOD_OBJECT_DONT_DESTROY_ON_LOAD, METHOD_OBJECT_INSTANTIATE_POS_ROT,
    METHOD_OBJECT_INSTANTIATE_SINGLE, METHOD_RENDERER_GET_SHARED_MATERIALS,
    METHOD_RENDERER_SET_SHARED_MATERIALS, METHOD_RIGIDBODY_SET_IS_KINEMATIC,
};

use crate::avatar::RemoteAvatarRegistry;
use crate::interpolation::InterpolatedPose;
use crate::protocol::{
    CharacterAnimEventData, CharacterAppearance, CharacterSpeechData, CharacterVocalEvent,
    DoorAction, ElevatorAction, ExpressionAction, InjectorMode, NetQuat, NetVec3, PeerActionKind,
    PersistentGuid, PlayerRagdollPoseData,
};
use crate::suppress::PendingDestroySet;
use core::mem::{align_of, size_of};
use fots_modloader_il2cpp::Il2CppObject;
use fots_modloader_sdk::generated::{TypeMeta, types};
use fots_modloader_sdk::il2cpp::{GcHandle, Il2CppClassRef};
use std::collections::HashMap;

/// Raw 16-byte `System.Guid` value struct matching IL2CPP MSVC x64 by-value ABI.
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub struct RawGuid {
    pub bytes: [u8; 16],
}

/// Raw 16-byte `UnityEngine.Color` value struct matching IL2CPP MSVC x64 by-value ABI.
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Default)]
pub struct RawColor {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

const _: () = {
    assert!(size_of::<RawGuid>() == 16);
    assert!(align_of::<RawGuid>() == 1);
    assert!(size_of::<RawColor>() == 16);
    assert!(align_of::<RawColor>() == 4);
};

/// `Il2CppClassRef` marker for `Proto.Door`.
pub struct ProtoDoor;
impl Il2CppClassRef for ProtoDoor {
    const META: TypeMeta = types::proto::DOOR;
}

/// `Il2CppClassRef` marker for `Proto.Elevator`.
pub struct ProtoElevator;
impl Il2CppClassRef for ProtoElevator {
    const META: TypeMeta = types::proto::ELEVATOR;
}

/// `Il2CppClassRef` marker for `Proto.ElevatorUI`.
pub struct ProtoElevatorUi;
impl Il2CppClassRef for ProtoElevatorUi {
    const META: TypeMeta = types::proto::ELEVATOR_UI;
}

/// `Il2CppClassRef` marker for `Proto.CharacterModel`.
pub struct ProtoCharacterModel;
impl Il2CppClassRef for ProtoCharacterModel {
    const META: TypeMeta = types::proto::CHARACTER_MODEL;
}

/// `Il2CppClassRef` marker for `Proto.CharacterTemplate`.
pub struct ProtoCharacterTemplate;
impl Il2CppClassRef for ProtoCharacterTemplate {
    const META: TypeMeta = types::proto::CHARACTER_TEMPLATE;
}

/// Local player movement and animator snapshot read on the Unity main thread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalPlayerPose {
    pub pos: NetVec3,
    pub rot: NetQuat,
    pub vel: NetVec3,
    pub look_dir: NetVec3,
    pub stance: u8,
    pub anim_input: NetVec3,
    pub anim_horiz_mag: f32,
    pub is_grounded: bool,
    pub control_mode: u8,
    pub arms_alternate: i8,
    pub arms_horizontal: i8,
    pub arms_vertical: i8,
    pub guard_height: u8,
    pub override_arms_weight: u8,
}

/// Local gameplay interaction captured by `MinHook` detours on the Unity main thread.
#[derive(Debug, Clone)]
pub enum LocalGameEvent {
    DoorAction {
        door_guid: PersistentGuid,
        action: DoorAction,
        locked: bool,
        open: bool,
    },
    ElevatorAction {
        elevator_guid: PersistentGuid,
        action: ElevatorAction,
        target_floor_index: i32,
        cabin_pos: NetVec3,
    },
    EntitySpawned {
        guid: PersistentGuid,
        prefab: String,
        is_item: bool,
        pos: NetVec3,
        rot: NetQuat,
        quantity: Option<i32>,
        obj_ptr: usize,
    },
    EntityDespawned {
        guid: PersistentGuid,
    },
    ItemOwnerChanged {
        item_guid: PersistentGuid,
        old_owner_ptr: usize,
        target_ptr: usize,
        target_guid: Option<PersistentGuid>,
        params: Vec<String>,
        level: i32,
        sort_type: i32,
        drop_pos: Option<NetVec3>,
        drop_rot: Option<NetQuat>,
        replaced_by_guid: Option<PersistentGuid>,
        replaced_prefab: Option<String>,
        active_obj_ptr: usize,
    },
    ItemLockChanged {
        item_guid: PersistentGuid,
        locked: bool,
        with_sound: bool,
    },
    ItemSecurityChanged {
        item_guid: PersistentGuid,
        security: f32,
        sequence_index: i32,
    },
    ItemQuantityChanged {
        item_guid: PersistentGuid,
        quantity: i32,
    },
    TetherChanged {
        tether_guid: PersistentGuid,
        active: bool,
        immediate: bool,
        source_ptr: usize,
        source_guid: Option<PersistentGuid>,
        target_ptr: usize,
        target_guid: Option<PersistentGuid>,
        tether_data_name: String,
        force_ragdoll: bool,
        spring_factor: f32,
        damper_factor: f32,
        min_distance_factor: f32,
        max_distance_factor: f32,
    },
    LooseItemGrabbed {
        item_guid: PersistentGuid,
    },
    BodyExpressionChanged(ExpressionAction),
    CharacterVocal(CharacterVocalEvent),
    CharacterSpeech(CharacterSpeechData),
    CharacterAnim(CharacterAnimEventData),
    RagdollPoseSampled(PlayerRagdollPoseData),
    PeerActionRequested {
        target_char_ptr: usize,
        action: PeerActionKind,
    },
    PeerInventoryOpened {
        target_char_ptr: usize,
    },
    RemotePaired {
        target_char_ptr: usize,
    },
    InjectPeer {
        target_char_ptr: usize,
        mode: InjectorMode,
    },
    TieHeldLeashAt {
        target_peer_id: u32,
        pos: NetVec3,
    },
    CarryPutdownRequested,
}

/// Main-thread registry of tracked scene `Proto.Door`, `Proto.Elevator`, cloned dummy remote peer
/// `Proto.Character` avatars (`RemoteAvatarRegistry`), deferred destruction tracking, and bounded
/// out-of-order Phase 2 entity queue (`PendingEntityQueue`).
#[derive(Default)]
pub struct SceneSyncBridge {
    pub(crate) doors: HashMap<PersistentGuid, GcHandle<Il2CppObject>>,
    pub(crate) elevators: HashMap<PersistentGuid, GcHandle<Il2CppObject>>,
    avatars: RemoteAvatarRegistry,
    pending_destroys: PendingDestroySet,
    pending_entities: PendingEntityQueue,
}

impl SceneSyncBridge {
    pub fn new() -> Self {
        Self::default()
    }

    /// Access the pending deferred-destroy GUID tracker.
    #[inline]
    pub fn pending_destroys_mut(&mut self) -> &mut PendingDestroySet {
        &mut self.pending_destroys
    }

    /// Read-only access to the bounded out-of-order Phase 2 entity queue.
    #[inline]
    pub fn pending_entities(&self) -> &PendingEntityQueue {
        &self.pending_entities
    }

    /// Mutable access to the bounded out-of-order Phase 2 entity queue.
    #[inline]
    pub fn pending_entities_mut(&mut self) -> &mut PendingEntityQueue {
        &mut self.pending_entities
    }

    /// Access the remote player `Proto.Character` avatar registry.
    #[inline]
    pub fn avatars(&self) -> &RemoteAvatarRegistry {
        &self.avatars
    }

    /// Mutable access to the remote player `Proto.Character` avatar registry.
    #[inline]
    pub fn avatars_mut(&mut self) -> &mut RemoteAvatarRegistry {
        &mut self.avatars
    }

    /// Drop all `GcHandle`s, destroy cloned remote dummy avatars, and clear pending destroy marks.
    pub fn clear(&mut self) {
        self.doors.clear();
        self.elevators.clear();
        self.avatars.clear();
        self.pending_destroys.clear();
        self.pending_entities.clear();
    }

    /// Spawn an independent cloned dummy `Proto.Character` avatar for `peer_id`, apply its
    /// skin/preset template, and register its in-game multiplayer `nickname` override.
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn bind_remote_avatar(
        &mut self,
        peer_id: u32,
        preferred_preset: &str,
        appearance: &CharacterAppearance,
        nickname: &str,
        initial_pos: NetVec3,
        initial_rot: NetQuat,
    ) -> Result<String, String> {
        unsafe {
            self.avatars.bind_peer_avatar(
                peer_id,
                preferred_preset,
                appearance,
                nickname,
                initial_pos,
                initial_rot,
            )
        }
    }

    /// Refresh the in-game nickname override for an already-bound remote peer's `Proto.Character`.
    pub fn update_remote_nickname(&self, peer_id: u32, nickname: &str) {
        self.avatars.update_peer_nickname(peer_id, nickname);
    }

    /// Destroy the cloned dummy avatar, release GC handles, and clear nickname override for `peer_id`.
    pub fn unbind_remote_proxy(&mut self, peer_id: u32) {
        self.avatars.unbind_peer(peer_id);
    }

    /// Returns `true` if `peer_id` currently has a bound avatar in the active scene.
    #[inline]
    pub fn has_remote_proxy(&self, peer_id: u32) -> bool {
        self.avatars.has_avatar(peer_id)
    }

    /// Bound character preset name for `peer_id`, if any.
    #[inline]
    pub fn bound_avatar_name(&self, peer_id: u32) -> Option<String> {
        self.avatars.bound_preset_name(peer_id).map(str::to_string)
    }

    /// Apply an interpolated remote pose + `UpdateAnimator` to `peer_id`'s cloned dummy avatar.
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn apply_remote_pose(
        &mut self,
        peer_id: u32,
        pose: &InterpolatedPose,
        dt_secs: f32,
        force_teleport: bool,
    ) -> bool {
        unsafe {
            self.avatars
                .update_peer_avatar(peer_id, pose, dt_secs, force_teleport)
        }
    }

    /// Apply a live skin/preset + tint appearance update to `peer_id`'s cloned dummy avatar.
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn apply_remote_appearance(
        &mut self,
        peer_id: u32,
        appearance: &CharacterAppearance,
    ) -> bool {
        unsafe { self.avatars.apply_peer_appearance(peer_id, appearance) }
    }
}
