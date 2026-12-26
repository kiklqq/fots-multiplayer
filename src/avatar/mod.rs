//! Visible, animated remote player avatars backed by independent cloned dummy `Proto.Character`
//! instances (never hijacking or modifying ship NPCs in `GameManager::characters`).
//!
//! Safety invariants:
//! - Every IL2CPP method invocation and managed pointer read/write executes on the Unity main thread.
//! - Every Unity/Proto call uses `il2cpp_runtime_invoke` so managed C++ exceptions never abort Rust.
//! - Every managed Unity object pointer is checked for both null and native destruction (`m_CachedPtr != 0`).
//! - Cloning `localChar` is wrapped in [`LocalCharCloneGuard`] so all clone-hazard fields,
//!   `GuidComponent`s, and `Grove.Brain` slots restore immediately after `Object::Instantiate`.
//! - Every cloned dummy tracks its `cloneRootGo` in [`RemoteAvatarSlot`] and destroys it cleanly via
//!   `UnityEngine.Object::Destroy` on unbind, scene reload, or disconnect.

pub mod action_anim;
pub mod carry;
pub mod carry_math;
pub mod clone;
pub mod clone_guards;
pub mod clone_traits;
pub mod crop_hit;
pub mod devices;
pub mod equip_submenu;
pub mod expressions;
pub mod hair;
pub mod head_look;
pub mod leash;
pub mod nicknames;
pub mod peer_actions;
pub mod pose;
pub mod puppet;
pub mod ragdoll_pose;
pub mod reactions;
pub mod sit_pose;
pub mod skin;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_anim;
pub mod vitals;

pub use action_anim::{
    format_action_state_path, ActionAnimPhase, ActionAnimStepOutput, ActionLayerSlot,
    ActionLayerTrack, PendingActionCmd, RemoteActionAnimPlayer, MAX_ACTION_HOLD_SECS,
    RVA_ANIMATOR_GET_LAYER_INDEX, RVA_ANIMATOR_PLAY_STATE_LAYER, RVA_ANIMATOR_SET_BOOL_STRING,
    RVA_ANIMATOR_SET_INTEGER_STRING,
};
pub use carry::{
    apply_local_carrier_attachment, apply_root_relative_handle_pose, carried_data_key,
    carrier_attachment_template_name, carrier_data_key, compute_carry_body_targets,
    compute_clamped_angular_velocity, compute_clamped_carry_dv, compute_handle_aligned_rb_target,
    compute_root_relative_handle_pose, has_active_carrier_attachment,
    remove_local_carrier_attachment, resolve_character_carry_anchor, set_remote_carrier_attachment,
    stop_local_carried_physics, tick_local_carried_physics, CarrySpringParams, RelativeHandlePose,
    CARRIED_KEY_CHEST, CARRIED_KEY_HIP, CARRIER_KEY_FRONT, CARRIER_KEY_SHOULDER,
    CARRY_ANGULAR_GAIN, CARRY_GRAVITY_COMP_MPS2, CARRY_MAX_ACCEL_MPS2, CARRY_MAX_ANGULAR_VEL_RAD_S,
    CARRY_MAX_DV_PER_FRAME, CARRY_SECONDARY_DAMPING, CARRY_SECONDARY_STIFFNESS,
    CARRY_SPRING_DAMPING, CARRY_SPRING_STIFFNESS, CARRY_TELEPORT_SNAP_DIST_M,
    OFFSET_ACTOR_CARRY_DATA, OFFSET_CARRY_DATA_HANDLE, OFFSET_CARRY_DATA_OFFSET_ON_PUTDOWN,
    OFFSET_CHARACTER_CARRIERS_DATA, OFFSET_CHARACTER_CARRIER_ATTACHMENT,
    OFFSET_RAGDOLL_CONTROLLER_RB_ABDOMEN_UPPER, OFFSET_RAGDOLL_CONTROLLER_RB_HIP,
    OFFSET_REPOSITORY_ATTACHMENT_TEMPLATES, RVA_ATTACHMENT_CTOR, RVA_ITEM_ADD_SINGLE_ATTACHMENT,
    RVA_ITEM_REMOVE_SINGLE_ATTACHMENT, RVA_RIGIDBODY_ADD_FORCE_MODE, RVA_RIGIDBODY_GET_POSITION,
    RVA_RIGIDBODY_GET_ROTATION, RVA_RIGIDBODY_GET_VELOCITY, RVA_RIGIDBODY_SET_ANGULAR_VELOCITY,
    TMPL_CARRYING_DOUBLE, TMPL_CARRYING_SHOULDER, TYPE_ATTACHMENT, TYPE_ATTACHMENT_TEMPLATE,
};
pub use clone::{
    destroy_cloned_root_go, find_lowest_common_ancestor, is_stray_leash_handle_name,
    mark_clone_contents_scene_independent, mark_item_scene_independent,
    mark_item_scene_independent_raw, neutralize_brain_slots, neutralize_guid_component,
    reset_cloned_model_traits_to_rested, restore_brain_slots, restore_guid_component,
    set_trait_rested_and_frozen, should_strip_cloned_dummy_item,
    verify_and_activate_clone_clickables, LocalCharCloneGuard, SavedBrainSlots, SavedGuidComponent,
    CHARACTER_ANIMATOR_LAYER_OFFSETS, CHARACTER_CONTROL_MODE_ANIMATED,
    CHARACTER_MODEL_RESTED_TRAITS, OFFSET_BLEND_SHAPES_CHARACTER, OFFSET_BLEND_SHAPES_SMR_BODY,
    OFFSET_BLEND_SHAPES_WRAPPERS, OFFSET_BRAIN_SLOTS, OFFSET_CHARACTER_BASE_ANIMATOR_LAYER_INDEX,
    OFFSET_CHARACTER_CACHED_CROUCH_SPEED_MULTIPLIERS,
    OFFSET_CHARACTER_CACHED_PRONE_SPEED_MULTIPLIERS,
    OFFSET_CHARACTER_CACHED_STANDING_SPEED_MULTIPLIERS, OFFSET_CHARACTER_CLICKABLES,
    OFFSET_CHARACTER_HAS_MODEL, OFFSET_CHARACTER_HAS_PUPPET, OFFSET_CHARACTER_HAS_RAGDOLL,
    OFFSET_CHARACTER_INITIALIZED, OFFSET_CHARACTER_MODEL_ALLOW_CHANGING_SKIN_MATERIALS,
    OFFSET_CHARACTER_RAGDOLL_ANIMATOR_LAYER_INDEX, OFFSET_GUID_COMPONENT_GUID,
    OFFSET_GUID_COMPONENT_SERIALIZED_GUID, OFFSET_LIST_SIZE, OFFSET_REFERENCE_CHARACTER_CHAR,
    OFFSET_TRAIT_FROZEN, OFFSET_TRAIT_PREVIOUS_VALUE, OFFSET_TRAIT_VALUE,
    RVA_BEHAVIOR_DISABLE_BEHAVIOR, RVA_BLEND_SHAPES_REBUILD, RVA_BRAIN_SET_UPDATE_MODE,
    RVA_BRAIN_SHUTDOWN, RVA_CHARACTER_CACHE_ANIMATED_HIP,
    RVA_CHARACTER_RECALCULATE_CACHED_SPEED_MULTIPLIERS, RVA_CHARACTER_SET_DEFAULT_AOC,
    RVA_GAME_OBJECT_GET_COMPONENTS_INTERNAL, RVA_TRANSFORM_SET_PARENT, TYPE_GROVE_BRAIN,
    TYPE_GUID_COMPONENT, TYPE_MAGICA_MESH_CLOTH, TYPE_REFERENCE_CHARACTER,
};
pub use crop_hit::{
    apply_local_melee_hit_reaction, compute_post_melee_hit_comfort, find_held_melee_weapon,
    trigger_local_melee_weapon_animate, LABEL_MP_STRIKE_CROP, MP_CMD_STRIKE_CROP,
    OFFSET_REPOSITORY_SPANK_SOUND, PRIORITY_MP_STRIKE_CROP, RVA_ITEM_MELEE_WEAPON_ANIMATE,
    TYPE_ITEM_MELEE_WEAPON,
};
pub use devices::{
    apply_local_injector_effect, apply_local_shock_command, apply_local_vibe_command,
    clamp_vibe_pattern_index, clear_local_injector_effects, find_held_bio_injector,
    find_held_remote_controller, is_bio_injector_prefab, is_remote_controller_prefab,
    tick_local_injector_effects, ActiveInjectorEffects, InjectorTickOutput,
    MP_CMD_INJECT_APHRODISIAC, MP_CMD_INJECT_SEDATIVE, MP_CMD_INJECT_STIMULANT, MP_CMD_PAIR_REMOTE,
};
pub use equip_submenu::{
    filter_and_dedup_wear_options, format_equip_submenu_root_label,
    refresh_equip_held_submenu_for_clone, WearOptionSpec, EQUIP_SUBMENU_POOL_SIZE,
    MP_CMD_EQUIP_HELD_OPT, OFFSET_OP_TMPL_ICON,
};
pub use expressions::{
    resolve_expression_descriptor, ExpressionPhase, ExpressionSlot, ExpressionStepOutput,
    ExpressionTrack, RemoteExpressionPlayer, ResolvedExpressionDesc,
    OFFSET_EXPR_DESC_EXEC_DURATION, OFFSET_EXPR_DESC_FADE_IN, OFFSET_EXPR_DESC_FADE_OUT,
    OFFSET_EXPR_DESC_ID, OFFSET_EXPR_DESC_MAX_WEIGHT_UNDER_VISEME, OFFSET_LAYER_BODY_FULL,
    OFFSET_LAYER_FACIAL_FULL, OFFSET_LAYER_FACIAL_PARTIAL, OFFSET_LAYER_HEAD, OFFSET_LAYER_VISEME,
    RVA_ANIMATOR_SET_INTEGER_ID, RVA_ANIMATOR_SET_LAYER_WEIGHT,
    RVA_CHARACTER_GET_BODY_EXPRESSION_DESCRIPTOR, TYPE_BODY_FULL, TYPE_FACIAL_FULL,
    TYPE_FACIAL_PARTIAL, TYPE_HEAD, TYPE_VISEME,
};
pub use fots_modloader_sdk::unity::{is_unity_object_alive, read_world_ready_flags};
pub use hair::is_hair_or_face_attachment_name;
pub use head_look::{
    apply_clone_head_look_late_update, clamp_look_dir_to_body_fov, compute_head_look_target,
    compute_neck_and_head_delta_quats, extract_clamped_local_yaw_pitch,
    head_look_eye_height_for_stance, quat_from_axis_angle, quat_mul, read_character_head_look_dir,
    resolve_head_angle_limit, RemoteHeadLookState, ANIMATOR_UPDATE_MODE_NORMAL,
    EHA_LOOK_TARGET_SPECIFIC_THING, EHA_UPDATE_TYPE_EXTERNAL, EHA_UPDATE_TYPE_LATE_UPDATE,
    EYE_HEIGHT_CROUCHING_M, EYE_HEIGHT_PRONE_M, EYE_HEIGHT_STANDING_M,
    HEAD_ANIMATION_TYPE_SMOOTH_DAMPING, HEAD_LOOK_EMA_RATE_HZ, HEAD_LOOK_HEAD_SHARE,
    HEAD_LOOK_MAX_PITCH_DEG, HEAD_LOOK_MAX_YAW_DEG, HEAD_LOOK_NECK_SHARE,
    HEAD_LOOK_TARGET_DISTANCE_M, HEAD_LOOK_TRACK_TARGET_SPEED, OFFSET_CHARACTER_CAN_LOOK_AROUND,
    OFFSET_CHARACTER_CAN_LOOK_IDLY, OFFSET_CHARACTER_CONVERSATION_LOOK_TARGET,
    OFFSET_CHARACTER_CURRENT_LOOK_TARGET, OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR,
    OFFSET_CHARACTER_IK_COMPONENTS, OFFSET_CHARACTER_LOOK_AT_OVERRIDE,
    OFFSET_CHARACTER_LOOK_TARGET_CONTROLLER, OFFSET_CHARACTER_MAX_HEAD_PITCH_DOWN,
    OFFSET_CHARACTER_MAX_HEAD_PITCH_UP, OFFSET_CHARACTER_MAX_HEAD_YAW,
    OFFSET_EHA_CREATED_TARGET_XFORMS, OFFSET_EHA_CURRENT_EYE_TARGET_POI,
    OFFSET_EHA_CURRENT_HEAD_TARGET_POI, OFFSET_EHA_EYELIDS_WEIGHT, OFFSET_EHA_EYES_WEIGHT,
    OFFSET_EHA_HEAD_COMPONENT, OFFSET_EHA_HEAD_TRACK_TARGET_SPEED, OFFSET_EHA_HEAD_WEIGHT,
    OFFSET_EHA_IS_INITIALIZED, OFFSET_EHA_LOOK_TARGET, OFFSET_EHA_MAIN_WEIGHT,
    OFFSET_EHA_MAX_HEAD_PITCH_DOWN, OFFSET_EHA_MAX_HEAD_PITCH_UP, OFFSET_EHA_MAX_HEAD_YAW,
    OFFSET_EHA_ON_CANNOT_GET_TARGET_INTO_VIEW, OFFSET_EHA_ON_TARGET_DESTROYED,
    OFFSET_EHA_UPDATE_TYPE, OFFSET_EHA_USE_HEAD_JITTER, OFFSET_HEAD_COMPONENT_ANIMATION_TYPE,
    OFFSET_POSTURE_CORRECTER_ACTIVE, OFFSET_POSTURE_CORRECTER_PUPPET_MASTER,
    RVA_ANIMATOR_GET_UPDATE_MODE, RVA_ANIMATOR_SET_UPDATE_MODE, RVA_EHA_GET_HEAD_DIRECTION,
    RVA_EHA_GET_OWN_EYE_CENTER, RVA_EHA_LOOK_AT_SPECIFIC_THING_VEC3, RVA_EHA_UPDATE1,
    RVA_EHA_UPDATE2, TYPE_EYE_AND_HEAD_ANIMATOR, TYPE_IK_EXECUTION_ORDER,
};
pub use leash::{
    character_has_worn_collar, clear_all_visual_leashes, compute_leash_catenary_points,
    compute_standing_leash_step, ensure_world_operable_tie_leash_op, is_collar_item_name,
    resolve_leash_anchor_world_pos, sync_visual_leashes, tick_local_leashed_physics,
    trigger_local_leash_yank, LeashTickResult, MP_CMD_LEASH, MP_CMD_TAKE_LEASH,
    MP_CMD_TIE_LEASH_HERE, MP_CMD_UNLEASH, MP_CMD_YANK_LEASH,
};
pub use nicknames::NicknameOverrides;
pub use peer_actions::{
    apply_peer_help_up, apply_peer_push, can_peer_be_helped_up, compute_push_vector_with_lift,
    step_pending_push_slot, tick_pending_peer_push, PendingPushImpulse, CMD_MP_CARRY_FRONT,
    CMD_MP_CARRY_PUTDOWN, CMD_MP_CARRY_SHOULDER, CMD_MP_EQUIP_HELD, CMD_MP_HELP_UP,
    CMD_MP_OPEN_INV, CMD_MP_PUSH, DEFAULT_PUSH_IMPULSE, DEFAULT_PUSH_UPWARD_LIFT,
    LABEL_MP_CARRY_FRONT, LABEL_MP_CARRY_PUTDOWN, LABEL_MP_CARRY_SHOULDER, LABEL_MP_EQUIP_HELD,
    LABEL_MP_HELP_UP, LABEL_MP_OPEN_INV, LABEL_MP_PUSH, MAX_PUSH_IMPULSE, MIN_PUSH_IMPULSE,
    OFFSET_CHARACTER_SITTING_ON, OFFSET_OPERABLE_CACHED_COMMANDS, OFFSET_OPERABLE_DEFAULT_RANGE,
    OFFSET_OPERABLE_DETECT_DIST_FROM_CENTER, OFFSET_OPERABLE_OPERATIONS,
    OFFSET_OPERABLE_OPERATIONS_ORIG, OFFSET_OPERABLE_SQR_RANGE,
    OFFSET_OP_TMPL_ABILITY_REQUIREMENTS, OFFSET_OP_TMPL_ALLOW_EQUIVALENTS,
    OFFSET_OP_TMPL_BEST_OPERATOR_ONLY, OFFSET_OP_TMPL_CHILDREN, OFFSET_OP_TMPL_COMBO,
    OFFSET_OP_TMPL_COMMAND, OFFSET_OP_TMPL_COMMENT, OFFSET_OP_TMPL_COMPLEX,
    OFFSET_OP_TMPL_CONDITIONS_GROUPS, OFFSET_OP_TMPL_CONDITIONS_OP, OFFSET_OP_TMPL_CONTAINED,
    OFFSET_OP_TMPL_DATA_EXECUTING, OFFSET_OP_TMPL_DATA_INITIATING, OFFSET_OP_TMPL_DATA_TERMINATING,
    OFFSET_OP_TMPL_DISPLAYED_ON_SCREEN, OFFSET_OP_TMPL_HELD, OFFSET_OP_TMPL_IS_DEBUG,
    OFFSET_OP_TMPL_LABEL, OFFSET_OP_TMPL_MOBILE, OFFSET_OP_TMPL_PARAM,
    OFFSET_OP_TMPL_PREFERRED_INDEX, OFFSET_OP_TMPL_PRIORITY, OFFSET_OP_TMPL_RANGE,
    OFFSET_OP_TMPL_SHOW_OPERATOR_NAME, OFFSET_OP_TMPL_TAGS_REQUIREMENTS, OFFSET_OP_TMPL_WORN,
    OFFSET_PHASE_DATA_DURATION, OFFSET_PHASE_DATA_FREE, OFFSET_TAG_REQ_ALL_FORBIDDEN,
    OFFSET_TAG_REQ_ALL_REQUIRED, OFFSET_TAG_REQ_ONE_FORBIDDEN, OFFSET_TAG_REQ_ONE_REQUIRED,
    PEER_ACTION_COOLDOWN_SECS, PEER_ACTION_RANGE_M, PEER_DETECT_DIST_FROM_CENTER_M,
    PENDING_PUSH_TTL_TICKS, PRIORITY_MP_CARRY_FRONT, PRIORITY_MP_CARRY_PUTDOWN,
    PRIORITY_MP_CARRY_SHOULDER, PRIORITY_MP_EQUIP_HELD, PRIORITY_MP_HELP_UP, PRIORITY_MP_OPEN_INV,
    PRIORITY_MP_PUSH, RVA_CHARACTER_ACTIVATE_PUPPET, RVA_CHARACTER_CACHE_COMMANDS,
    RVA_CHARACTER_IS_CONTROL_MODE_ALLOWED, RVA_CHARACTER_IS_FORCED_RAGDOLL_BY_TETHERS,
    RVA_CHARACTER_SWITCH_TO_ANIMATED_MODE, RVA_CHARACTER_SWITCH_TO_RAGDOLL_MODE, RVA_ITEM_HANDLES,
    RVA_RAGDOLL_CONTROLLER_ADD_FORCE, RVA_RAGDOLL_CONTROLLER_KILL_VELOCITY,
    RVA_RAGDOLL_CONTROLLER_SET_UPRIGHT, TYPE_CONDITION_GROUP, TYPE_OPERATION_COMBO_ENTRY,
    TYPE_OPERATION_TEMPLATE, TYPE_OPERATOR_ABILITY, TYPE_RAGDOLL_CONTROLLER, TYPE_TAG,
};
pub use pose::{
    call_character_set_active, call_character_teleport, clickable_target_chest_y,
    compute_local_animator_input, compute_right_offset_spawn, is_driving_remote_animator,
    quat_yaw_radians, read_character_override_arms_weight, rotate_vec_by_quat,
    sanitize_ragdoll_clone_pos, wrap_angle_pi, ClickableAnchorState, DrivingRemoteAnimatorGuard,
    LocalAnimatorInput, RemoteAnimatorSmoother, SmoothedAnimatorState, ANIM_EMA_RATE_HZ,
    BODY_OVERRIDE_ZONE_ARMS, CLICKABLE_CHEST_Y_CROUCHING, CLICKABLE_CHEST_Y_PRONE,
    CLICKABLE_CHEST_Y_STANDING, CLICKABLE_RAGDOLL_DEADBAND_M, CLICKABLE_RAGDOLL_HIPS_Y_OFFSET,
    CLICKABLE_SMOOTH_RATE_HZ, OFFSET_CHARACTER_ARMS_ALTERNATE, OFFSET_CHARACTER_ARMS_HORIZONTAL,
    OFFSET_CHARACTER_ARMS_VERTICAL, OFFSET_CHARACTER_GUARD_HEIGHT,
    OFFSET_RAGDOLL_CONTROLLER_BODY_OVERRIDE_INDEXES, OFFSET_RAGDOLL_CONTROLLER_IS_USING_ARMS,
    PACKET_LOSS_IDLE_TIMEOUT_SECS, PUPPET_TELEPORT_SNAP_DIST_M, RVA_ANIMATOR_GET_LAYER_WEIGHT,
};
pub use puppet::{
    is_puppet_master_safe_to_enable, puppet_master_mode_for_control_mode,
    read_puppet_master_safety_state, PuppetMasterSafetyState, OFFSET_CHARACTER_CAPSULE,
    OFFSET_MUSCLE_JOINT, OFFSET_MUSCLE_TARGET, OFFSET_PUPPET_MASTER_AWAKE_FAILED,
    OFFSET_PUPPET_MASTER_BEHAVIORS, OFFSET_PUPPET_MASTER_INITIATED, OFFSET_PUPPET_MASTER_MODE,
    OFFSET_PUPPET_MASTER_MUSCLES, OFFSET_PUPPET_MASTER_TARGET_ROOT, PUPPET_MASTER_MODE_ACTIVE,
    PUPPET_MASTER_MODE_KINEMATIC, RVA_COLLIDER_SET_ENABLED, RVA_PUPPET_MASTER_FIX_MUSCLE_POSITIONS,
    RVA_PUPPET_MASTER_INITIATE, RVA_PUPPET_MASTER_TELEPORT,
};
pub use ragdoll_pose::{
    resolve_ragdoll_hips_pos, sample_local_ragdoll_pose, slerp_unit_quat, HumanoidBoneCache,
    RemoteRagdollPoseState, BONE_CHEST, BONE_HEAD, BONE_HIPS, BONE_LEFT_FOOT, BONE_LEFT_HAND,
    BONE_LEFT_LOWER_ARM, BONE_LEFT_LOWER_LEG, BONE_LEFT_UPPER_ARM, BONE_LEFT_UPPER_LEG, BONE_NECK,
    BONE_RIGHT_FOOT, BONE_RIGHT_HAND, BONE_RIGHT_LOWER_ARM, BONE_RIGHT_LOWER_LEG,
    BONE_RIGHT_UPPER_ARM, BONE_RIGHT_UPPER_LEG, BONE_SPINE, OFFSET_CHARACTER_AIM_IK_PRIMARY,
    OFFSET_CHARACTER_AIM_IK_SECONDARY, OFFSET_CHARACTER_FULL_BODY_BIPED_IK,
    OFFSET_CHARACTER_GROUNDER, OFFSET_CHARACTER_LOOK_AT_IK, OFFSET_RAGDOLL_CONTROLLER_HIP,
    RAGDOLL_CHILD_BONES, RVA_ANIMATOR_GET_BONE_TRANSFORM, RVA_TRANSFORM_GET_LOCAL_ROTATION,
    RVA_TRANSFORM_SET_LOCAL_ROTATION,
};
pub use reactions::{
    are_character_voices_muted, compute_floating_subtitle_readability,
    format_remote_subtitle_for_peer, format_remote_subtitle_text, play_local_speech_bubble,
    play_remote_speech_on_clone, play_remote_vocal_on_clone, refresh_clone_audio_muffling,
    set_character_voices_muted, should_block_remote_speech_for_voice_mute,
    sync_character_voice_audio_mute, PendingVocalQueue, MP_TEXT_BUBBLE_MIN_READABILITY,
    OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION, OFFSET_ACTOR_SUBTITLE,
    OFFSET_CHARACTER_AUDIO_SOURCE_BODY, OFFSET_CHARACTER_AUDIO_SOURCE_BREATHING,
    OFFSET_GAME_MANAGER_DEFAULT_UI_MANAGER, OFFSET_GAME_MANAGER_SUBTITLES_ACTIVE,
    OFFSET_REPOSITORY_BREATHING_SOUNDS, OFFSET_REPOSITORY_HIT_COMMENT_SOUNDS,
    OFFSET_REPOSITORY_HIT_SOUNDS, OFFSET_SOUND_TEMPLATE_CLIPS, OFFSET_VOICE_FILE_CLIP,
    RVA_ACTOR_GET_AUDIO_SOURCE_CONVERSATION, RVA_ACTOR_GET_VOICE, RVA_AUDIO_SOURCE_PLAY,
    RVA_AUDIO_SOURCE_SET_CLIP, RVA_AUDIO_SOURCE_SET_MUTE, RVA_AUDIO_SOURCE_SET_PITCH,
    RVA_AUDIO_SOURCE_SET_SPATIAL_BLEND, RVA_AUDIO_SOURCE_SET_VOLUME, RVA_AUDIO_SOURCE_STOP,
    RVA_CHARACTER_GET_HEAD, RVA_CHARACTER_GET_OUTERMOST_BREATHING_TAG,
    RVA_CHARACTER_GET_RACE_FACTION, RVA_CHARACTER_GET_RACE_TAG,
    RVA_CHARACTER_GET_SUBTITLE_READABILITY, RVA_CHARACTER_RECALCULATE_AUDIO_MIXER_GROUPS,
    RVA_CHARACTER_RECALCULATE_OUTERMOST_BREATHING, RVA_GAME_MANAGER_GET_DIALOGUE_NODE,
    RVA_GAME_MANAGER_GET_UI, RVA_NODE_CREATE_VOICE_FILE, RVA_REPOSITORY_GET_VOICE_FOLDERS,
    RVA_REPOSITORY_GET_VOICE_PITCH, RVA_UI_MANAGER_DISPLAY_SUBTITLE,
    RVA_UTIL_GET_DETECTABLE_SOUND_MATCHING,
};
pub use sit_pose::{
    compute_sit_layer_step, read_local_character_sit_state, RemoteSitPoseState, SitLayerStep,
    OFFSET_SITTABLE_CONFIG_MIRROR, OFFSET_SITTABLE_CONFIG_SPEED, OFFSET_SITTABLE_CONFIG_TEMPLATE,
    OFFSET_SITTABLE_SPEED_FACTOR, OFFSET_SITTABLE_VARIATIONS, OFFSET_SIT_TEMPLATE_SITTING_ID,
    RVA_ANIMATOR_SET_BOOL_ID, RVA_ANIMATOR_SET_TRIGGER_ID, RVA_SITTABLE_GET_CURRENT_CONFIG,
    RVA_SITTABLE_GET_CURRENT_TEMPLATE, TYPE_PROTO_SITTABLE,
};
pub use skin::{
    is_cloned_template_name, is_compatible_template_sex, pad_skin_materials_len, strip_clone_suffix,
};
pub use vitals::{
    apply_remote_splats, apply_remote_vitals_to_clone, apply_vitals_to_clone_model,
    normalize_character_attitude, read_local_character_splats, read_local_character_vitals,
    RemoteVitalsState, StatusBubbleKind, OFFSET_CHARACTER_ATTITUDE,
    OFFSET_CHARACTER_MODEL_AFTERGLOW, OFFSET_CHARACTER_MODEL_BALANCE,
    OFFSET_CHARACTER_MODEL_COMFORT, OFFSET_CHARACTER_MODEL_CONTENTMENT,
    OFFSET_CHARACTER_MODEL_DESIRE, OFFSET_CHARACTER_MODEL_EXCITATION, OFFSET_CHARACTER_MODEL_FOCUS,
    OFFSET_CHARACTER_MODEL_HEALTH, OFFSET_CHARACTER_MODEL_MOTIVATION, OFFSET_CHARACTER_MODEL_OIL,
    OFFSET_CHARACTER_MODEL_ORGASM, OFFSET_CHARACTER_MODEL_PLEASURE, OFFSET_CHARACTER_MODEL_SPLATS,
    OFFSET_CHARACTER_MODEL_STAMINA, OFFSET_CHARACTER_MODEL_SWEAT,
    OFFSET_CHARACTER_MODEL_TEMPERATURE, OFFSET_CHARACTER_MODEL_TEMPLATE_SET,
    OFFSET_CHARACTER_MODEL_WETNESS, OFFSET_CHARACTER_MODEL_WILLPOWER, OFFSET_EMOTION_VALUE,
    RVA_CHARACTER_IS_BLINDFOLDED, RVA_CHARACTER_IS_BOUND_ARMS, RVA_CHARACTER_IS_BOUND_LEGS,
    RVA_CHARACTER_IS_CONSCIOUS, RVA_CHARACTER_IS_GAGGED, RVA_CHARACTER_IS_HOPPING,
    RVA_CHARACTER_IS_IN_PAIN, RVA_CHARACTER_IS_SUBMISSIVE, RVA_CHARACTER_MODEL_DESERIALIZE_SPLATS,
    RVA_CHARACTER_MODEL_REMOVE_ALL_SPLATS, RVA_CHARACTER_MODEL_SERIALIZE_SPLATS,
    RVA_CHARACTER_SET_ATTITUDE, RVA_CHARACTER_SET_EYE_AND_HEAD_ANIMATOR_WEIGHT,
    RVA_CHARACTER_SET_HOP, RVA_CHARACTER_SET_SUB, RVA_CHARACTER_UPDATE_NIPPLES,
    RVA_CHARACTER_UPDATE_SKIN_SHINE, RVA_CHARACTER_UPDATE_SPLATS,
    RVA_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT, RVA_ITEM_UPDATE_BODY_OVERRIDE_REFERENCES,
    RVA_RAGDOLL_SET_UPRIGHT, RVA_RAGDOLL_UPDATE_MUSCLE_VALUES, STATUS_BUBBLE_COOLDOWN_SECS,
    STATUS_BUBBLE_DURATION_SECS, STATUS_EXHAUSTED_ENTER, STATUS_EXHAUSTED_REARM,
    STATUS_SHIVERING_ENTER, STATUS_SHIVERING_REARM,
};

use clone::{
    clone_local_character_dummy, configure_cloned_dummy, rebuild_cloned_blend_shapes,
    suppress_stray_root_items,
};
use pose::drive_dummy_pose;
use puppet::enforce_cloned_puppet_master_safety;
use skin::apply_dummy_skin_and_appearance;

use crate::game_sync::METHOD_ACTOR_GET_NAME;
use crate::interpolation::InterpolatedPose;
use crate::plugin::log_info_host;
use crate::profile::{is_compatible_human_preset_name, merge_available_presets};
use crate::protocol::{
    CharacterAnimEventData, CharacterAppearance, CharacterSitState, CharacterSpeechData,
    CharacterVitalsData, CharacterVocalEvent, ExpressionAction, NetQuat, NetVec3,
    PlayerRagdollPoseData,
};
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject, Il2CppString as RawIl2CppString};
use fots_modloader_sdk::generated::offsets;
#[cfg(test)]
use fots_modloader_sdk::generated::rvas;
use fots_modloader_sdk::il2cpp::{
    read_field, read_il2cpp_string, read_string_field, GcHandle, Il2CppList,
};
use fots_modloader_sdk::unity::{
    read_il2cpp_object_class_name, read_local_character, Behaviour, GameManager,
};
use std::collections::{HashMap, HashSet};
use std::sync::{OnceLock, RwLock};

static BOUND_AVATAR_PTRS: OnceLock<RwLock<HashSet<usize>>> = OnceLock::new();
static BOUND_AVATAR_PEERS: OnceLock<RwLock<HashMap<usize, u32>>> = OnceLock::new();
static BOUND_AVATAR_ANIMATOR_PTRS: OnceLock<RwLock<HashSet<usize>>> = OnceLock::new();

fn protected_ptrs() -> &'static RwLock<HashSet<usize>> {
    BOUND_AVATAR_PTRS.get_or_init(|| RwLock::new(HashSet::new()))
}

fn bound_avatar_peers() -> &'static RwLock<HashMap<usize, u32>> {
    BOUND_AVATAR_PEERS.get_or_init(|| RwLock::new(HashMap::new()))
}

fn protected_animator_ptrs() -> &'static RwLock<HashSet<usize>> {
    BOUND_AVATAR_ANIMATOR_PTRS.get_or_init(|| RwLock::new(HashSet::new()))
}

/// Thread-safe O(1) lookup returning the remote `PeerId` bound to `character`, or `None` if
/// `character` is null, `localChar`, or a ship NPC.
#[inline]
pub fn peer_id_for_avatar_ptr(character: *mut Il2CppObject) -> Option<u32> {
    if character.is_null() {
        return None;
    }
    bound_avatar_peers()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(character as usize))
        .copied()
}

pub(crate) fn register_avatar_peer_id(ptr: usize, peer_id: u32) {
    if ptr != 0 {
        bound_avatar_peers()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ptr, peer_id);
    }
}

pub(crate) fn unregister_avatar_peer_id(ptr: usize) {
    if ptr != 0 {
        bound_avatar_peers()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ptr);
    }
}

/// Returns `true` if `character` is currently bound to a remote multiplayer peer and must not be
/// deactivated or driven by local lifecycle scripts.
#[inline]
pub fn is_protected_avatar_ptr(character: *mut Il2CppObject) -> bool {
    if character.is_null() {
        return false;
    }
    protected_ptrs()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&(character as usize))
}

/// Returns `true` if `animator` belongs to a bound cloned remote peer avatar (O(1) lookup used by
/// `StateMachineBehaviour` side-effect guard hooks).
#[inline]
pub fn is_protected_avatar_animator_ptr(animator: *mut Il2CppObject) -> bool {
    if animator.is_null() {
        return false;
    }
    protected_animator_ptrs()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&(animator as usize))
}

/// Alias for [`is_protected_avatar_animator_ptr`].
#[inline]
pub fn is_protected_animator_ptr(animator: *mut Il2CppObject) -> bool {
    is_protected_avatar_animator_ptr(animator)
}

pub(crate) fn register_protected_ptr(ptr: usize) {
    if ptr != 0 {
        protected_ptrs()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ptr);
    }
}

pub(crate) fn unregister_protected_ptr(ptr: usize) {
    if ptr != 0 {
        protected_ptrs()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ptr);
    }
}

pub(crate) fn register_protected_animator_ptr(ptr: usize) {
    if ptr != 0 {
        protected_animator_ptrs()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ptr);
    }
}

pub(crate) fn unregister_protected_animator_ptr(ptr: usize) {
    if ptr != 0 {
        protected_animator_ptrs()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ptr);
    }
}

/// Read `Proto.Actor.get_Name()` (`0x6D4760`) via `il2cpp_runtime_invoke`, falling back to
/// `Actor.name (+0x98)`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Actor` / `Proto.Character`.
pub unsafe fn read_actor_name(actor: *mut Il2CppObject) -> Option<String> {
    if !is_unity_object_alive(actor) {
        return None;
    }
    if Il2CppApi::get().is_some() {
        if let Ok(raw_obj) = METHOD_ACTOR_GET_NAME.invoke_instance(actor, &mut []) {
            if let Some(rust) = read_il2cpp_string(raw_obj as *mut RawIl2CppString) {
                if !rust.trim().is_empty() {
                    return Some(rust);
                }
            }
        }
    }
    read_string_field(actor, offsets::proto::actor::instance::NAME)
}

/// Enumerate compatible human character preset names from `GameManager::characters (+0x390)`
/// (read-only, matching `localChar.model.template.sex` and excluding `CharacterRobot` / male
/// templates) merged with defaults.
///
/// # Safety
/// Must be called on the Unity main thread when `Il2CppApi` is initialized; safe offline.
pub unsafe fn enumerate_available_character_names() -> Vec<String> {
    let mut discovered = Vec::new();
    if Il2CppApi::get().is_some() {
        let expected_sex = read_local_character()
            .and_then(|c| {
                let m: *mut Il2CppObject =
                    read_field(c, offsets::proto::character::instance::MODEL);
                is_unity_object_alive(m).then(|| {
                    let t: *mut Il2CppObject =
                        read_field(m, offsets::proto::character_model::instance::TEMPLATE);
                    is_unity_object_alive(t).then(|| {
                        read_field::<i32>(t, offsets::proto::character_template::instance::SEX)
                    })
                })
            })
            .flatten()
            .filter(|&s| s >= 0);

        if let Ok(Some(gm)) = GameManager::instance() {
            let gm_ptr = gm.as_ptr();
            if is_unity_object_alive(gm_ptr) {
                let list_ptr: *mut Il2CppObject =
                    read_field(gm_ptr, offsets::proto::game_manager::instance::CHARACTERS);
                if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) {
                    for &ch in list.as_slice() {
                        if !is_unity_object_alive(ch) {
                            continue;
                        }
                        if read_il2cpp_object_class_name(ch)
                            .is_some_and(|cls| cls.to_ascii_lowercase().contains("robot"))
                        {
                            continue;
                        }
                        let model: *mut Il2CppObject =
                            read_field(ch, offsets::proto::character::instance::MODEL);
                        if is_unity_object_alive(model) {
                            let tmpl: *mut Il2CppObject = read_field(
                                model,
                                offsets::proto::character_model::instance::TEMPLATE,
                            );
                            if is_unity_object_alive(tmpl) {
                                let sex: i32 = read_field(
                                    tmpl,
                                    offsets::proto::character_template::instance::SEX,
                                );
                                if !is_compatible_template_sex(sex, expected_sex) {
                                    continue;
                                }
                            }
                        }
                        if let Some(name) = read_actor_name(ch) {
                            if is_compatible_human_preset_name(&name) {
                                discovered.push(name);
                            }
                        }
                    }
                }
            }
        }
    }
    merge_available_presets(&discovered)
}

/// Apply a compatible character preset (face, morphs, 18-material-safe skin, hair/face items,
/// and optional tint/roughness) directly onto `target_char` (e.g. a joining Client's local avatar).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn apply_character_preset_and_appearance(
    target_char: *mut Il2CppObject,
    preferred_preset: &str,
    appearance: &CharacterAppearance,
) -> Result<String, String> {
    apply_dummy_skin_and_appearance(target_char, preferred_preset, appearance)
}

/// Cleanup callback signature used to destroy a cloned dummy's root `GameObject`.
pub type DestroyRootFn = unsafe fn(*mut Il2CppObject);

/// Metadata and GC pins for a remote peer's independent cloned dummy avatar.
pub struct RemoteAvatarSlot {
    pub char_gc_handle: Option<GcHandle<Il2CppObject>>,
    pub root_go_gc_handle: Option<GcHandle<Il2CppObject>>,
    pub char_raw_ptr: usize,
    pub root_go_raw_ptr: usize,
    pub preset_name: String,
    pub last_pos: NetVec3,
    pub last_yaw: Option<f32>,
    pub last_control_mode: Option<u8>,
    pub smoother: RemoteAnimatorSmoother,
}

impl RemoteAvatarSlot {
    /// Resolve the live `Proto.Character*` pointer (via GC handle if rooted, else raw pointer).
    #[inline]
    pub fn char_ptr(&self) -> *mut Il2CppObject {
        if let Some(h) = &self.char_gc_handle {
            let target = unsafe { h.target() };
            if !target.is_null() {
                return target;
            }
        }
        self.char_raw_ptr as *mut Il2CppObject
    }

    /// Resolve the live root `GameObject*` pointer (via GC handle if rooted, else raw pointer).
    #[inline]
    pub fn root_go_ptr(&self) -> *mut Il2CppObject {
        if let Some(h) = &self.root_go_gc_handle {
            let target = unsafe { h.target() };
            if !target.is_null() {
                return target;
            }
        }
        self.root_go_raw_ptr as *mut Il2CppObject
    }
}

/// Per-peer runtime state for Phases A/B/C and ragdoll floor tracking, kept alongside
/// [`RemoteAvatarSlot`] inside [`RemoteAvatarRegistry`] so `RemoteAvatarSlot` stays backward-compatible.
#[derive(Default)]
struct RemotePeerRuntimeState {
    animator_raw_ptr: usize,
    last_animated_y: Option<f32>,
    vitals: RemoteVitalsState,
    expressions: RemoteExpressionPlayer,
    pending_vocals: PendingVocalQueue,
    ragdoll_pose: RemoteRagdollPoseState,
    action_anim: RemoteActionAnimPlayer,
    clickable_anchor: ClickableAnchorState,
    head_look: RemoteHeadLookState,
    sit_pose: RemoteSitPoseState,
}

/// Registry mapping connected remote `peer_id` -> independent cloned dummy [`RemoteAvatarSlot`].
pub struct RemoteAvatarRegistry {
    bound: HashMap<u32, RemoteAvatarSlot>,
    runtime: HashMap<u32, RemotePeerRuntimeState>,
    destroy_root: DestroyRootFn,
}

impl Default for RemoteAvatarRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteAvatarRegistry {
    pub fn new() -> Self {
        Self {
            bound: HashMap::new(),
            runtime: HashMap::new(),
            destroy_root: destroy_cloned_root_go,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_destroy_fn(destroy_root: DestroyRootFn) -> Self {
        Self {
            bound: HashMap::new(),
            runtime: HashMap::new(),
            destroy_root,
        }
    }

    #[cfg(test)]
    pub(crate) fn insert_test_slot(&mut self, peer_id: u32, slot: RemoteAvatarSlot) {
        register_protected_ptr(slot.char_raw_ptr);
        self.runtime
            .insert(peer_id, RemotePeerRuntimeState::default());
        self.bound.insert(peer_id, slot);
    }

    #[inline]
    pub fn has_avatar(&self, peer_id: u32) -> bool {
        self.bound.contains_key(&peer_id)
    }

    #[inline]
    pub fn bound_preset_name(&self, peer_id: u32) -> Option<&str> {
        self.bound.get(&peer_id).map(|b| b.preset_name.as_str())
    }

    #[inline]
    pub fn bound_raw_ptr(&self, peer_id: u32) -> Option<*mut Il2CppObject> {
        self.bound.get(&peer_id).map(RemoteAvatarSlot::char_ptr)
    }

    /// Resolve the remote `peer_id` whose cloned dummy avatar matches `ptr`, if any.
    #[inline]
    pub fn peer_for_ptr(&self, ptr: *mut Il2CppObject) -> Option<u32> {
        if ptr.is_null() {
            return None;
        }
        let target = ptr as usize;
        self.bound.iter().find_map(|(&peer_id, slot)| {
            (slot.char_raw_ptr == target || slot.char_ptr() as usize == target).then_some(peer_id)
        })
    }

    /// Clone `localChar` safely to create an independent dummy `Proto.Character` avatar for
    /// `peer_id`, apply its chosen preset/skin via `CharacterModel`, and register its nickname.
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn bind_peer_avatar(
        &mut self,
        peer_id: u32,
        preferred_preset: &str,
        appearance: &CharacterAppearance,
        nickname: &str,
        initial_pos: NetVec3,
        initial_rot: NetQuat,
    ) -> Result<String, String> {
        if let Some(existing) = self.bound.get(&peer_id) {
            let ptr = existing.char_ptr();
            if is_unity_object_alive(ptr) {
                NicknameOverrides::global().set(existing.char_raw_ptr, nickname);
                return Ok(existing.preset_name.clone());
            }
            self.unbind_peer(peer_id);
        }

        let Some((is_playing, loading_scenes)) = read_world_ready_flags() else {
            return Err("GameManager not ready".to_string());
        };
        if !is_playing || loading_scenes {
            return Err("world not ready for avatar binding".to_string());
        }

        let local_char = read_local_character()
            .ok_or_else(|| "local Proto.Character not ready for cloning".to_string())?;
        skin::ensure_pristine_local_base_captured(local_char);
        carry::cache_vanilla_carrier_handle_offsets_from_local(local_char);

        let (clone_root_go, clone_char) =
            clone_local_character_dummy(local_char, initial_pos, initial_rot)?;

        // Register protection IMMEDIATELY after Object::Instantiate (before any frame tick or
        // Behaviour::set_enabled(true)) so the 6 non-ICF clone lifecycle hooks block Start/Update/
        // ExecuteFixedUpdate/LateUpdate/OnEnable/RefreshPuppetActivity from the very first tick.
        let char_raw_ptr = clone_char as usize;
        let clone_anim_ptr: usize = {
            let local_anim: *mut Il2CppObject =
                read_field(local_char, offsets::proto::character::instance::ANIMATOR);
            let anim: *mut Il2CppObject =
                read_field(clone_char, offsets::proto::character::instance::ANIMATOR);
            if is_unity_object_alive(anim) && anim != local_anim {
                anim as usize
            } else {
                0
            }
        };
        register_protected_ptr(char_raw_ptr);
        register_avatar_peer_id(char_raw_ptr, peer_id);
        register_protected_animator_ptr(clone_anim_ptr);

        if let Err(err) = configure_cloned_dummy(
            local_char,
            clone_root_go,
            clone_char,
            initial_pos,
            initial_rot,
        ) {
            unregister_protected_ptr(char_raw_ptr);
            unregister_avatar_peer_id(char_raw_ptr);
            unregister_protected_animator_ptr(clone_anim_ptr);
            (self.destroy_root)(clone_root_go);
            return Err(err);
        }

        let applied_name =
            apply_dummy_skin_and_appearance(clone_char, preferred_preset, appearance)
                .unwrap_or_else(|_| preferred_preset.trim().to_string());

        // Re-assert native Operable enablement, clickables, stray root item cleanup (`#341`),
        // PuppetMaster safety, audio muffling, and non-empty BlendShapes wrappers after hair swap.
        let _ = Behaviour::set_enabled(clone_char, true);
        let _ = verify_and_activate_clone_clickables(clone_char, local_char);
        let _ = suppress_stray_root_items(clone_root_go, clone_char, local_char);
        enforce_cloned_puppet_master_safety(local_char, clone_char);
        rebuild_cloned_blend_shapes(clone_char, local_char);
        refresh_clone_audio_muffling(clone_char);
        if are_character_voices_muted() {
            let _ = sync_character_voice_audio_mute(clone_char, true);
        }

        let char_handle = match GcHandle::new(clone_char, false) {
            Ok(h) => h,
            Err(err) => {
                unregister_protected_ptr(char_raw_ptr);
                unregister_avatar_peer_id(char_raw_ptr);
                unregister_protected_animator_ptr(clone_anim_ptr);
                (self.destroy_root)(clone_root_go);
                return Err(err);
            }
        };
        let root_go_handle = match GcHandle::new(clone_root_go, false) {
            Ok(h) => h,
            Err(err) => {
                drop(char_handle);
                unregister_protected_ptr(char_raw_ptr);
                unregister_avatar_peer_id(char_raw_ptr);
                unregister_protected_animator_ptr(clone_anim_ptr);
                (self.destroy_root)(clone_root_go);
                return Err(err);
            }
        };

        let root_go_raw_ptr = clone_root_go as usize;
        NicknameOverrides::global().set(char_raw_ptr, nickname);

        let initial_yaw = quat_yaw_radians(initial_rot);
        self.runtime.insert(
            peer_id,
            RemotePeerRuntimeState {
                animator_raw_ptr: clone_anim_ptr,
                last_animated_y: Some(initial_pos.y),
                ..RemotePeerRuntimeState::default()
            },
        );
        self.bound.insert(
            peer_id,
            RemoteAvatarSlot {
                char_gc_handle: Some(char_handle),
                root_go_gc_handle: Some(root_go_handle),
                char_raw_ptr,
                root_go_raw_ptr,
                preset_name: applied_name.clone(),
                last_pos: initial_pos,
                last_yaw: Some(initial_yaw),
                last_control_mode: Some(0),
                smoother: RemoteAnimatorSmoother::new(),
            },
        );

        log_info_host(
            "mp-avatar",
            format!(
                "cloned dummy avatar for peer #{peer_id} -> '{applied_name}' (requested '{preferred_preset}', nick='{nickname}', char=0x{char_raw_ptr:X}, rootGo=0x{root_go_raw_ptr:X})"
            ),
        );
        Ok(applied_name)
    }

    /// Swap skin/preset and tint live on an already-bound cloned dummy avatar without destroying
    /// or re-cloning it.
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn apply_peer_appearance(
        &mut self,
        peer_id: u32,
        appearance: &CharacterAppearance,
    ) -> bool {
        let Some(slot) = self.bound.get_mut(&peer_id) else {
            return false;
        };
        let ptr = slot.char_ptr();
        if !is_unity_object_alive(ptr) {
            return false;
        }
        let requested = if appearance.template_name.trim().is_empty() {
            slot.preset_name.clone()
        } else {
            appearance.template_name.trim().to_string()
        };
        match apply_dummy_skin_and_appearance(ptr, &requested, appearance) {
            Ok(applied) => {
                let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
                let _ = clone::ensure_cloned_speed_multipliers(ptr, false);
                enforce_cloned_puppet_master_safety(local_char, ptr);
                rebuild_cloned_blend_shapes(ptr, local_char);
                slot.preset_name = applied;
                true
            }
            Err(_) => false,
        }
    }

    /// Refresh the in-game nickname override for an already-bound remote peer's `Proto.Character`.
    pub fn update_peer_nickname(&self, peer_id: u32, nickname: &str) {
        if let Some(slot) = self.bound.get(&peer_id) {
            NicknameOverrides::global().set(slot.char_raw_ptr, nickname);
        }
    }

    /// Apply a received Phase A [`CharacterVitalsData`] packet onto `peer_id`'s cloned dummy avatar.
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn apply_peer_vitals(&mut self, peer_id: u32, vitals: &CharacterVitalsData) -> bool {
        let Some(slot) = self.bound.get(&peer_id) else {
            return false;
        };
        let ptr = slot.char_ptr();
        if !is_unity_object_alive(ptr) {
            return false;
        }
        let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
        let rt = self.runtime.entry(peer_id).or_default();
        vitals::apply_remote_vitals_with_state(
            ptr,
            local_char,
            vitals,
            &mut rt.vitals,
            &mut rt.expressions,
        );
        true
    }

    /// Apply a received Phase B [`ExpressionAction`] onto `peer_id`'s cloned dummy avatar.
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn apply_peer_expression(
        &mut self,
        peer_id: u32,
        action: &ExpressionAction,
    ) -> bool {
        let Some(slot) = self.bound.get(&peer_id) else {
            return false;
        };
        let ptr = slot.char_ptr();
        if !is_unity_object_alive(ptr) {
            return false;
        }
        let rt = self.runtime.entry(peer_id).or_default();
        rt.expressions.apply_action(ptr, action)
    }

    /// Apply a received Phase B skin splats snapshot onto `peer_id`'s cloned dummy avatar.
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn apply_peer_splats(&mut self, peer_id: u32, serialized_splats: &str) -> bool {
        let Some(slot) = self.bound.get(&peer_id) else {
            return false;
        };
        let ptr = slot.char_ptr();
        if !is_unity_object_alive(ptr) {
            return false;
        }
        let ok = apply_remote_splats(ptr, serialized_splats);
        if ok {
            let rt = self.runtime.entry(peer_id).or_default();
            rt.vitals.has_splats = !serialized_splats.trim().is_empty();
            rt.vitals.splats_tick_secs = 0.0;
        }
        ok
    }

    /// Replay a received Phase C vocalization/impact SFX on `peer_id`'s cloned dummy avatar
    /// (queuing delayed `DamageComment` events on the peer's Rust timer queue).
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn play_peer_vocal(&mut self, peer_id: u32, event: &CharacterVocalEvent) -> bool {
        let Some(slot) = self.bound.get(&peer_id) else {
            return false;
        };
        let ptr = slot.char_ptr();
        if !is_unity_object_alive(ptr) {
            return false;
        }
        if let CharacterVocalEvent::DamageComment { delay, .. } = event {
            if delay.is_finite() && *delay > 1e-3 {
                let rt = self.runtime.entry(peer_id).or_default();
                rt.pending_vocals.push(*delay, event.clone());
                return true;
            }
        }
        let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
        play_remote_vocal_on_clone(ptr, local_char, event)
    }

    /// Replay a received Phase C spoken/emoted line (3D audio + floating subtitle) on `peer_id`'s
    /// cloned dummy avatar.
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn play_peer_speech(
        &mut self,
        peer_id: u32,
        speaker_name: &str,
        speech: &CharacterSpeechData,
    ) -> bool {
        let Some(slot) = self.bound.get(&peer_id) else {
            return false;
        };
        let ptr = slot.char_ptr();
        if !is_unity_object_alive(ptr) {
            return false;
        }
        let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
        // `#352`: omit `[speaker_name] ` when it matches this peer's own display name.
        let peer_display = NicknameOverrides::global().override_text_for(slot.char_raw_ptr);
        let effective_speaker = if peer_display
            .as_deref()
            .map(str::trim)
            .is_some_and(|p| !p.is_empty() && p.eq_ignore_ascii_case(speaker_name.trim()))
        {
            ""
        } else {
            speaker_name
        };
        let played = play_remote_speech_on_clone(ptr, local_char, effective_speaker, speech);
        if played && !speech.text.trim().is_empty() {
            let rt = self.runtime.entry(peer_id).or_default();
            rt.vitals.note_speech_bubble_active(speech.duration);
        }
        played
    }

    /// Store the latest 16-bone ragdoll/limb pose packet for `peer_id` (applied smoothly in
    /// `update_peer_avatar` while `control_mode != 0`).
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn apply_peer_ragdoll_pose(
        &mut self,
        peer_id: u32,
        pose: &PlayerRagdollPoseData,
    ) -> bool {
        let Some(slot) = self.bound.get(&peer_id) else {
            return false;
        };
        let ptr = slot.char_ptr();
        if !is_unity_object_alive(ptr) {
            return false;
        }
        let rt = self.runtime.entry(peer_id).or_default();
        rt.ragdoll_pose.target_pose = Some(*pose);
        rt.ragdoll_pose.received_count = rt.ragdoll_pose.received_count.saturating_add(1);
        true
    }

    /// Returns `true` if at least one `PlayerRagdollPose` packet has been applied for `peer_id`.
    #[inline]
    pub fn has_received_ragdoll_pose(&self, peer_id: u32) -> bool {
        self.runtime
            .get(&peer_id)
            .is_some_and(|rt| rt.ragdoll_pose.received_count > 0)
    }

    /// Enqueue a received `CharacterAnimEventData` (operation or one-shot action animation) onto
    /// `peer_id`'s cloned dummy avatar (`RemoteActionAnimPlayer`).
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn apply_peer_anim_event(
        &mut self,
        peer_id: u32,
        event: &CharacterAnimEventData,
    ) -> bool {
        let Some(slot) = self.bound.get(&peer_id) else {
            return false;
        };
        let ptr = slot.char_ptr();
        if !is_unity_object_alive(ptr) {
            return false;
        }
        let rt = self.runtime.entry(peer_id).or_default();
        rt.action_anim.apply_event(event)
    }

    /// Returns `true` if at least one `CharacterAnimEventData` has been applied for `peer_id`.
    #[inline]
    pub fn has_received_anim_event(&self, peer_id: u32) -> bool {
        self.runtime
            .get(&peer_id)
            .is_some_and(|rt| rt.action_anim.received_count > 0)
    }

    /// Store or clear the replicated bed/chair `"Sit"` Animator layer state for `peer_id` (`#430`).
    #[inline]
    pub fn set_peer_sit_state(&mut self, peer_id: u32, sit: Option<CharacterSitState>) {
        self.runtime.entry(peer_id).or_default().sit_pose.target = sit;
    }

    /// Override `peer_id`'s ragdoll `Hips` world anchor with a live carrier handle position
    /// (`Some(anchor)`) to eliminate RTT lag while carried, or `None` to restore normal smoothing.
    #[inline]
    pub fn set_peer_carry_anchor_override(&mut self, peer_id: u32, anchor: Option<NetVec3>) {
        if let Some(rt) = self.runtime.get_mut(&peer_id) {
            rt.ragdoll_pose.carry_anchor_override = anchor;
        }
    }

    /// Returns `true` if `peer_id`'s latest synced vitals report `character_status::BOUND_ARMS`
    /// (`Proto.Character::IsBoundArms()` `0x7381F0`, `#299` / `#305`).
    #[inline]
    pub fn is_peer_arms_bound(&self, peer_id: u32) -> bool {
        self.runtime.get(&peer_id).is_some_and(|rt| {
            rt.vitals.latest.is_some_and(|v| {
                (v.status_flags & crate::protocol::character_status::BOUND_ARMS) != 0
            })
        })
    }

    /// Update a cloned dummy remote peer's `Transform` and drive `Character::UpdateAnimator`.
    ///
    /// Returns `false` if the peer has no bound live avatar (caller may attempt binding).
    ///
    /// # Safety
    /// Must be called on the Unity main thread after `il2cpp_init`.
    pub unsafe fn update_peer_avatar(
        &mut self,
        peer_id: u32,
        pose: &InterpolatedPose,
        dt_secs: f32,
        force_teleport: bool,
    ) -> bool {
        let Some(slot) = self.bound.get_mut(&peer_id) else {
            return false;
        };
        let ptr = slot.char_ptr();
        if !is_unity_object_alive(ptr) {
            self.unbind_peer(peer_id);
            return false;
        }

        let rt = self.runtime.entry(peer_id).or_default();
        let (yaw, effective_pos) = drive_dummy_pose(
            ptr,
            pose,
            slot.last_pos,
            slot.last_yaw,
            &mut slot.last_control_mode,
            &mut rt.last_animated_y,
            &mut slot.smoother,
            &mut rt.vitals,
            &mut rt.expressions,
            &mut rt.pending_vocals,
            &mut rt.ragdoll_pose,
            &mut rt.action_anim,
            &mut rt.clickable_anchor,
            &mut rt.head_look,
            &mut rt.sit_pose,
            dt_secs,
            force_teleport,
        );
        slot.last_pos = effective_pos;
        slot.last_yaw = Some(yaw);
        true
    }

    /// Belt-and-suspenders protection for additive elevator deck streams (`#400`/`#402`):
    /// re-stamps `Actor.sceneIndependent (+0xC9) = 1` on every live remote clone and all of its
    /// worn/contained items so additive deck unloads never destroy clothes, restraints, or hair.
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn preserve_avatars_for_additive_deck_stream(&self) -> usize {
        let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
        let mut marked = 0usize;
        for slot in self.bound.values() {
            let ptr = slot.char_ptr();
            if is_unity_object_alive(ptr) && ptr != local_char {
                let _ = mark_item_scene_independent_raw(ptr);
                marked += mark_clone_contents_scene_independent(ptr, local_char);
            }
        }
        marked
    }

    /// Mute or unmute voice/breathing `AudioSource`s on all currently bound remote clones (`#414`).
    ///
    /// # Safety
    /// Must be called on the Unity main thread.
    pub unsafe fn sync_all_avatars_voice_mute(&self, muted: bool) -> usize {
        let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
        let mut updated = 0usize;
        for slot in self.bound.values() {
            let ptr = slot.char_ptr();
            if is_unity_object_alive(ptr) && ptr != local_char {
                updated += sync_character_voice_audio_mute(ptr, muted);
            }
        }
        updated
    }

    /// Unbind `peer_id`, unregistering protection & nickname override, destroying `cloneRootGo`
    /// via `UnityEngine.Object::Destroy`, and freeing both `GcHandle`s.
    pub fn unbind_peer(&mut self, peer_id: u32) {
        if let Some(rt) = self.runtime.remove(&peer_id) {
            unregister_protected_animator_ptr(rt.animator_raw_ptr);
        }
        if let Some(slot) = self.bound.remove(&peer_id) {
            self.cleanup_slot(slot);
        }
    }

    /// Destroy all cloned dummy avatars and clear protection & nickname overrides.
    pub fn clear(&mut self) {
        leash::clear_world_tie_leash_cache();
        for (_, rt) in self.runtime.drain() {
            unregister_protected_animator_ptr(rt.animator_raw_ptr);
        }
        let slots: Vec<RemoteAvatarSlot> = self.bound.drain().map(|(_, s)| s).collect();
        for slot in slots {
            self.cleanup_slot(slot);
        }
    }

    fn cleanup_slot(&self, slot: RemoteAvatarSlot) {
        unregister_protected_ptr(slot.char_raw_ptr);
        unregister_avatar_peer_id(slot.char_raw_ptr);
        carry::forget_carrier_attachment_ptr(slot.char_raw_ptr);
        equip_submenu::forget_equip_submenu_pool(slot.char_raw_ptr);
        head_look::forget_head_look_target(slot.char_raw_ptr);
        pose::forget_update_animator_diag_ptr(slot.char_raw_ptr);
        NicknameOverrides::global().remove(slot.char_raw_ptr);
        if Il2CppApi::get().is_some() {
            let char_ptr = slot.char_ptr();
            unsafe {
                if is_unity_object_alive(char_ptr) {
                    let sub: *mut Il2CppObject = read_field(char_ptr, OFFSET_ACTOR_SUBTITLE);
                    if let Some(sub_go) = fots_modloader_sdk::unity::Component::game_object(sub) {
                        let _ = fots_modloader_sdk::unity::GameObject::set_active(sub_go, false);
                    }
                }
            }
        }
        let root_go = slot.root_go_ptr();
        if !root_go.is_null() {
            unsafe {
                (self.destroy_root)(root_go);
            }
        }
        drop(slot.char_gc_handle);
        drop(slot.root_go_gc_handle);
    }
}

impl Drop for RemoteAvatarRegistry {
    fn drop(&mut self) {
        self.clear();
    }
}
