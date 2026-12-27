use super::hook_registry::all_gameplay_hook_targets;
use super::hooks_items::phase2_hook_targets;
use super::methods::CachedMethod;
use super::methods_items::{
    ARGS_GAME_MANAGER_INSTANTIATE_PREFAB, CachedRvaMethod, METHOD_GAME_MANAGER_GET_ACTOR,
    METHOD_GAME_MANAGER_INSTANTIATE_ITEM, METHOD_GAME_MANAGER_INSTANTIATE_ITEM_GO,
    METHOD_GAME_MANAGER_INSTANTIATE_PERSISTENT, METHOD_GAME_MANAGER_INSTANTIATE_PREFAB,
    METHOD_ITEM_COPY, METHOD_ITEM_LOCK_LOCK, METHOD_ITEM_RESTRAINT_SET_SECURITY,
    METHOD_ITEM_SET_OWNER, METHOD_ITEM_SET_QUANTITY, METHOD_PERSISTENT_DO_DESTROY,
    METHOD_PERSISTENT_SET_GUID, METHOD_RIGIDBODY_GET_ANGULAR_VELOCITY,
    METHOD_RIGIDBODY_IS_SLEEPING, METHOD_RIGIDBODY_MOVE_POSITION, METHOD_RIGIDBODY_MOVE_ROTATION,
    METHOD_RIGIDBODY_SET_ANGULAR_VELOCITY, METHOD_RIGIDBODY_SET_VELOCITY, METHOD_RIGIDBODY_SLEEP,
    METHOD_TETHER_APPLY, METHOD_TETHER_CLEAR, METHOD_TETHER_SET_TETHER_DATA,
};
use super::*;
use crate::avatar::{RemoteAnimatorSmoother, RemoteAvatarRegistry, RemoteAvatarSlot};
use crate::protocol::{
    ItemLockSyncData, ItemOwnerSyncData, ItemQuantitySyncData, ItemSecuritySyncData,
    LooseItemTransformData, NetQuat, NetVec3, PersistentGuid, TargetRef,
};
use fots_modloader_sdk::generated::{MethodRva, offsets, rvas};

#[test]
#[allow(clippy::assertions_on_constants)]
fn phase2_rvas_and_offsets_are_non_icf_and_verified() {
    // All Phase 2 hook RVAs verified icf_shared == false
    assert_eq!(rvas::proto::item::SET_OWNER.rva, 0x7F16F0);
    assert!(!rvas::proto::item::SET_OWNER.icf_shared);
    assert_eq!(rvas::proto::item::SET_QUANTITY.rva, 0x7F3380);
    assert!(!rvas::proto::item::SET_QUANTITY.icf_shared);
    assert_eq!(rvas::proto::item::GRAB_ITEM.rva, 0x7E79C0);
    assert!(!rvas::proto::item::GRAB_ITEM.icf_shared);
    assert_eq!(rvas::proto::item_lock::LOCK.rva, 0x815280);
    assert!(!rvas::proto::item_lock::LOCK.icf_shared);
    assert_eq!(rvas::proto::item_restraint::SET_SECURITY.rva, 0x81FB90);
    assert!(!rvas::proto::item_restraint::SET_SECURITY.icf_shared);
    assert_eq!(rvas::proto::tether::APPLY.rva, 0x8F27C0);
    assert!(!rvas::proto::tether::APPLY.icf_shared);
    assert_eq!(rvas::proto::tether::CLEAR.rva, 0x8F3F70);
    assert!(!rvas::proto::tether::CLEAR.icf_shared);
    assert_eq!(rvas::proto::tether::SET_TETHER_DATA_A2_2.rva, 0x8F6A30);
    assert!(!rvas::proto::tether::SET_TETHER_DATA_A2_2.icf_shared);
    assert_eq!(rvas::proto::persistent::DO_DESTROY.rva, 0x891F80);
    assert!(!rvas::proto::persistent::DO_DESTROY.icf_shared);
    assert_eq!(rvas::proto::persistent::SET_GUID_A2_2.rva, 0x893FA0);
    assert!(!rvas::proto::persistent::SET_GUID_A2_2.icf_shared);
    assert_eq!(rvas::proto::game_manager::GET_ACTOR_A2.rva, 0x836E70);
    assert!(!rvas::proto::game_manager::GET_ACTOR_A2.icf_shared);
    assert_eq!(rvas::proto::game_manager::INSTANTIATE_ITEM_A2.rva, 0x83DF20);
    assert!(!rvas::proto::game_manager::INSTANTIATE_ITEM_A2.icf_shared);
    assert_eq!(
        rvas::proto::game_manager::INSTANTIATE_ITEM_A2_2.rva,
        0x83DF70
    );
    assert!(!rvas::proto::game_manager::INSTANTIATE_ITEM_A2_2.icf_shared);
    assert_eq!(rvas::proto::item::COPY.rva, 0x7E0FD0);
    assert!(!rvas::proto::item::COPY.icf_shared);
    assert_eq!(
        rvas::proto::game_manager::INSTANTIATE_PERSISTENT.rva,
        0x83E020
    );
    assert!(!rvas::proto::game_manager::INSTANTIATE_PERSISTENT.icf_shared);

    // Character::SetOwner is icf_shared: true and MUST NOT be hooked
    assert!(rvas::proto::character::SET_OWNER.icf_shared);

    // Key Phase 2 field offsets
    assert_eq!(offsets::proto::persistent::instance::PREFAB_NAME, 0x20);
    assert_eq!(offsets::proto::persistent::instance::CACHED_GUID, 0x60);
    assert_eq!(offsets::proto::actor::instance::MARKED_FOR_DESTROY, 0x148);
    assert_eq!(offsets::proto::item::instance::QUANTITY, 0x3B8);
    assert_eq!(offsets::proto::item::instance::ALLOW_EMPTY, 0x3C0);
    assert_eq!(
        offsets::proto::item::instance::REPLACE_ON_OWNER_CHANGE,
        0x3E8
    );
    assert_eq!(offsets::proto::item::instance::CONTAINED_IN, 0x420);
    assert_eq!(offsets::proto::item_extension::instance::ITEM, 0x30);
    assert_eq!(offsets::proto::item_lock::instance::LOCKED, 0x40);
    assert_eq!(offsets::proto::item_restraint::instance::SECURITY, 0x70);
    assert_eq!(
        offsets::proto::item_restraint::instance::CURRENT_SEQUENCE_INDEX,
        0x80
    );
    assert_eq!(
        offsets::proto::tether::instance::CURRENT_TETHER_DATA_NAME,
        0x318
    );
    assert_eq!(offsets::proto::tether::instance::SOURCE, 0x350);
    assert_eq!(offsets::proto::tether::instance::TARGET, 0x358);
    assert_eq!(offsets::proto::tether::instance::FORCE_RAGDOLL, 0x360);
    assert_eq!(offsets::proto::tether::instance::IS_TETHER_ACTIVE, 0x361);
    assert_eq!(offsets::proto::tether::instance::SPRING_FACTOR, 0x370);
    assert_eq!(offsets::proto::tether::instance::DAMPER_FACTOR, 0x380);
    assert_eq!(offsets::proto::tether::instance::MIN_DISTANCE_FACTOR, 0x390);
    assert_eq!(offsets::proto::tether::instance::MAX_DISTANCE_FACTOR, 0x3A0);

    // Every installed hook target across Phase 1 + Phase 2 must have icf_shared == false
    let p2 = phase2_hook_targets();
    assert_eq!(p2.len(), 13);
    assert!(p2.iter().all(|(_, rva, _, _)| !rva.icf_shared));
    let all = all_gameplay_hook_targets();
    assert_eq!(all.len(), 53);
    assert_eq!(
        rvas::proto::action_manager::GET_STANDING_MOVEMENT.rva,
        0x82B300
    );
    assert!(!rvas::proto::action_manager::GET_STANDING_MOVEMENT.icf_shared);
    assert!(all.iter().all(|(_, rva, _, _)| !rva.icf_shared));
    assert_eq!(crate::game_sync::RVA_OPERABLE_CAN_EXECUTE.rva, 0x878EF0);
    assert!(!crate::game_sync::RVA_OPERABLE_CAN_EXECUTE.icf_shared);
    assert_eq!(crate::game_sync::RVA_OPERATION_EXECUTE.rva, 0x886830);
    assert!(!crate::game_sync::RVA_OPERATION_EXECUTE.icf_shared);
    assert_eq!(RVA_DOOR_ENGAGE.rva, 0x7BCC20);
    assert_eq!(RVA_DOOR_ENGAGE.arity, 3);
    assert!(!RVA_DOOR_ENGAGE.icf_shared);
    assert_eq!(RVA_ITEM_DROP_AT, 0x7E16C0);
    assert_eq!(ARGS_ITEM_DROP_AT, 3);
    assert_eq!(rvas::proto::persistent::GET_PREFAB_NAME.rva, 0x8945C0);

    // Action/one-shot animation hooks, clone guards, PeerAction, CarryPutdown & submenu hooks (#128/#147/#184/#297/#386)
    let anim_hooks = super::hooks_anim::action_anim_hook_targets();
    assert_eq!(anim_hooks.len(), 12);
    assert!(anim_hooks.iter().all(|(_, rva, _, _)| !rva.icf_shared));
    assert_eq!(
        super::hooks_anim::RVA_CHAR_CALCULATE_LIST_OF_OPERATIONS.rva,
        0x724D40
    );
    assert_eq!(
        super::hooks_anim::RVA_CHAR_CALCULATE_LIST_OF_OPERATIONS.arity,
        4
    );
    assert!(!super::hooks_anim::RVA_CHAR_CALCULATE_LIST_OF_OPERATIONS.icf_shared);
    assert_eq!(
        super::hooks_anim::RVA_ACTION_MANAGER_CARRY_PUTDOWN.rva,
        0x8293E0
    );
    assert!(!super::hooks_anim::RVA_ACTION_MANAGER_CARRY_PUTDOWN.icf_shared);
    assert_eq!(rvas::proto::character::CAN_EXECUTE_OPERATION.rva, 0x725490);
    assert_eq!(rvas::proto::character::EXECUTE_OPERATION.rva, 0x72BD20);
    assert_eq!(rvas::proto::operation::GET_COMMAND.rva, 0x887310);
    assert_eq!(
        super::hooks_anim::RVA_PUPPET_MASTER_ON_LATE_UPDATE.rva,
        0x613E50
    );
    assert_eq!(rvas::proto::operation::PLAY_ANIMATION.rva, 0x888690);
    assert_eq!(
        rvas::proto::operation::GET_ANIMATION_STATE_NAME.rva,
        0x887190
    );
    assert_eq!(rvas::proto::character::PLAY_ANIMATION_CORO.rva, 0x745350);
    assert_eq!(rvas::proto::character::GET_CLIP.rva, 0x72F740);
    assert_eq!(rvas::proto::character::ANIM_EVENT.rva, 0x720EA0);
    assert_eq!(
        rvas::proto::on_anim_state_modify_character::ON_STATE_ENTER.rva,
        0x90B2B0
    );
    assert_eq!(
        rvas::proto::on_anim_state_modify_character::ON_STATE_EXIT.rva,
        0x90B390
    );
    assert_eq!(
        rvas::proto::on_anim_state_enter_set_root_motion::ON_STATE_ENTER.rva,
        0x90B000
    );
    assert_eq!(
        rvas::proto::on_anim_state_exit_enable_collisions::ON_STATE_EXIT.rva,
        0x90B0F0
    );
    assert_eq!(super::hooks_anim::secs_to_ms_clamped(0.25), 250);
    assert_eq!(super::hooks_anim::secs_to_ms_clamped(-1.0), 0);
    assert_eq!(super::hooks_anim::encode_oneshot_layer_prefix("Hit"), 1);
    assert_eq!(
        super::hooks_anim::encode_oneshot_layer_prefix("Operation"),
        2
    );
    assert_eq!(super::hooks_anim::encode_oneshot_layer_prefix("Single"), 0);
    assert_eq!(super::hooks_anim::RVA_MONO_START_COROUTINE, 0x2B239F0);
    assert_eq!(super::hooks_anim::PEER_ACTION_ANIM_PUSH, "OpenDoor");
    assert_eq!(super::hooks_anim::PEER_ACTION_ANIM_HELP_UP, "Pickup");
    assert_eq!(super::hooks_anim::PEER_ACTION_ANIM_EQUIP, "Equip");
    assert_eq!(super::hooks_anim::OFFSET_CHARACTER_OP_LEFT_HAND, 0xA60);
    assert_eq!(super::hooks_anim::OFFSET_CHARACTER_OP_RIGHT_HAND, 0xA68);
    assert_eq!(super::hooks_anim::OFFSET_ITEM_ATTACHMENT_TEMPLATES, 0x3F8);
    assert_eq!(
        super::hooks_anim::RVA_CHARACTER_GET_ITEMS_ON_OPERATOR,
        0x733120
    );
    assert_eq!(
        super::hooks_anim::RVA_CHARACTER_SET_CURRENT_CONTAINER,
        0x7586D0
    );
    assert!(super::hooks_anim::is_non_wear_param("left_hand"));
    assert!(super::hooks_anim::is_non_wear_param("store"));
    assert!(!super::hooks_anim::is_non_wear_param("body"));
    assert!(!super::hooks_anim::is_non_wear_param("mouth"));

    // Phase B & C reaction hook RVAs (all verified non-ICF) + RagdollController/Conversation offsets
    let reactions = super::hooks_reactions::reaction_hook_targets();
    assert_eq!(reactions.len(), 5);
    assert!(reactions.iter().all(|(_, rva, _, _)| !rva.icf_shared));
    assert_eq!(RVA_SOUND_TEMPLATE_PLAY_CORE.rva, 0x7A28E0);
    assert_eq!(RVA_SOUND_TEMPLATE_PLAY_CORE.arity, 8);
    assert!(!RVA_SOUND_TEMPLATE_PLAY_CORE.icf_shared);
    assert_eq!(
        super::hooks_reactions::RVA_CHAR_EXEC_BREATHING.rva,
        0x72A7A0
    );
    assert!(!super::hooks_reactions::RVA_CHAR_EXEC_BREATHING.icf_shared);
    assert_eq!(OFFSET_ITEM_ATTACHMENT, 0x440);
    assert_eq!(OFFSET_ATTACHMENT_FORMS, 0x38);
    assert_eq!(OFFSET_ITEM_LOCK_OBJECTS_WHEN_LOCKED, 0x60);
    assert_eq!(OFFSET_ITEM_LOCK_OBJECTS_WHEN_UNLOCKED, 0x68);
    assert!(should_hide_orphaned_lock_go(0x100, 0x200, 0x200, &[0x300]));
    assert!(!should_hide_orphaned_lock_go(0x300, 0x200, 0x200, &[0x300]));
    assert!(!should_hide_orphaned_lock_go(0x100, 0x999, 0x200, &[0x300]));
    assert_eq!(rvas::proto::game_manager::SUBTITLE.rva, 0x847630);
    assert_eq!(rvas::proto::character::PLAY_DAMAGE_COMMENT.rva, 0x745430);
    assert_eq!(rvas::proto::character::PLAY_DAMAGE_SOUND.rva, 0x745890);
    assert_eq!(
        rvas::proto::character::START_BODY_EXPRESSION_A9.rva,
        0x75BE90
    );
    assert_eq!(
        rvas::proto::character::STOP_BODY_EXPRESSION_A3.rva,
        0x75DFD0
    );
    assert_eq!(rvas::proto_dialogue::node::GET_FULL_NAME.rva, 0x988BE0);
    assert_eq!(offsets::proto::conversation::instance::NODE, 0x58);
    assert_eq!(
        offsets::proto::character::instance::RAGDOLL_CONTROLLER,
        0x838
    );
    assert_eq!(offsets::proto::ragdoll_controller::instance::HIP, 0x40);
    assert_eq!(
        offsets::proto::ragdoll_controller::instance::FOOT_LEFT,
        0x70
    );
    assert_eq!(
        offsets::proto::ragdoll_controller::instance::FOOT_RIGHT,
        0x88
    );

    // Verify CachedMethod / CachedRvaMethod parameter counts match SDK arities
    let instance_methods: &[(&CachedMethod, MethodRva, i32)] = &[
        (
            &METHOD_ITEM_SET_OWNER,
            rvas::proto::item::SET_OWNER,
            ARGS_ITEM_SET_OWNER,
        ),
        (
            &METHOD_ITEM_SET_QUANTITY,
            rvas::proto::item::SET_QUANTITY,
            ARGS_ITEM_SET_QUANTITY,
        ),
        (
            &METHOD_ITEM_LOCK_LOCK,
            rvas::proto::item_lock::LOCK,
            ARGS_ITEM_LOCK_LOCK,
        ),
        (
            &METHOD_TETHER_APPLY,
            rvas::proto::tether::APPLY,
            ARGS_TETHER_APPLY,
        ),
        (
            &METHOD_TETHER_CLEAR,
            rvas::proto::tether::CLEAR,
            ARGS_TETHER_CLEAR,
        ),
        (
            &METHOD_PERSISTENT_DO_DESTROY,
            rvas::proto::persistent::DO_DESTROY,
            ARGS_PERSISTENT_DO_DESTROY,
        ),
        (
            &METHOD_RIGIDBODY_IS_SLEEPING,
            rvas::unity_engine::rigidbody::IS_SLEEPING,
            ARGS_RIGIDBODY_IS_SLEEPING,
        ),
        (
            &METHOD_RIGIDBODY_SLEEP,
            rvas::unity_engine::rigidbody::SLEEP,
            ARGS_RIGIDBODY_SLEEP,
        ),
        (
            &METHOD_RIGIDBODY_SET_VELOCITY,
            rvas::unity_engine::rigidbody::SET_VELOCITY,
            ARGS_RIGIDBODY_SET_VELOCITY,
        ),
        (
            &METHOD_RIGIDBODY_GET_ANGULAR_VELOCITY,
            rvas::unity_engine::rigidbody::GET_ANGULAR_VELOCITY,
            ARGS_RIGIDBODY_GET_ANGULAR_VELOCITY,
        ),
        (
            &METHOD_RIGIDBODY_SET_ANGULAR_VELOCITY,
            rvas::unity_engine::rigidbody::SET_ANGULAR_VELOCITY,
            ARGS_RIGIDBODY_SET_ANGULAR_VELOCITY,
        ),
        (
            &METHOD_RIGIDBODY_MOVE_POSITION,
            rvas::unity_engine::rigidbody::MOVE_POSITION,
            ARGS_RIGIDBODY_MOVE_POSITION,
        ),
        (
            &METHOD_RIGIDBODY_MOVE_ROTATION,
            rvas::unity_engine::rigidbody::MOVE_ROTATION,
            ARGS_RIGIDBODY_MOVE_ROTATION,
        ),
    ];
    for &(m, rva, expected) in instance_methods {
        assert_eq!(expected, (rva.arity as i32) - 1, "{}", m.label);
        assert_eq!(m.args_count, expected, "{}", m.label);
    }

    let rva_methods: &[(&CachedRvaMethod, MethodRva, i32)] = &[
        (
            &METHOD_ITEM_RESTRAINT_SET_SECURITY,
            rvas::proto::item_restraint::SET_SECURITY,
            ARGS_ITEM_RESTRAINT_SET_SECURITY,
        ),
        (
            &METHOD_TETHER_SET_TETHER_DATA,
            rvas::proto::tether::SET_TETHER_DATA_A2_2,
            ARGS_TETHER_SET_TETHER_DATA,
        ),
        (
            &METHOD_PERSISTENT_SET_GUID,
            rvas::proto::persistent::SET_GUID_A2_2,
            ARGS_PERSISTENT_SET_GUID,
        ),
        (
            &METHOD_GAME_MANAGER_GET_ACTOR,
            rvas::proto::game_manager::GET_ACTOR_A2,
            ARGS_GAME_MANAGER_GET_ACTOR,
        ),
        (
            &METHOD_GAME_MANAGER_INSTANTIATE_ITEM,
            rvas::proto::game_manager::INSTANTIATE_ITEM_A2,
            ARGS_GAME_MANAGER_INSTANTIATE_ITEM,
        ),
        (
            &METHOD_GAME_MANAGER_INSTANTIATE_ITEM_GO,
            rvas::proto::game_manager::INSTANTIATE_ITEM_A2_2,
            ARGS_GAME_MANAGER_INSTANTIATE_ITEM_GO,
        ),
        (
            &METHOD_GAME_MANAGER_INSTANTIATE_PERSISTENT,
            rvas::proto::game_manager::INSTANTIATE_PERSISTENT,
            ARGS_GAME_MANAGER_INSTANTIATE_PERSISTENT,
        ),
        (
            &METHOD_GAME_MANAGER_INSTANTIATE_PREFAB,
            rvas::proto::game_manager::INSTANTIATE_PREFAB,
            ARGS_GAME_MANAGER_INSTANTIATE_PREFAB,
        ),
        (&METHOD_ITEM_COPY, rvas::proto::item::COPY, ARGS_ITEM_COPY),
    ];
    for &(m, rva, expected) in rva_methods {
        assert_eq!(expected, (rva.arity as i32) - 1, "{}", m.label);
        assert_eq!(m.args_count, expected, "{}", m.label);
        assert_eq!(m.expected_rva, rva.rva, "{}", m.label);
    }
    assert_eq!(
        METHOD_GAME_MANAGER_INSTANTIATE_PREFAB.expected_rva,
        0x83E070
    );
    assert!(!rvas::proto::game_manager::INSTANTIATE_PREFAB.icf_shared);
    assert_eq!(
        crate::game_sync::methods::METHOD_RIGIDBODY_SET_IS_KINEMATIC.args_count,
        1
    );
    assert_eq!(
        METHOD_ITEM_RESTRAINT_SET_SECURITY.method_name,
        b"set_Security\0"
    );
    assert_eq!(METHOD_ITEM_RESTRAINT_SET_SECURITY.expected_rva, 0x81FB90);
    assert_eq!(offsets::proto::item::instance::DESTROY_WHEN_UNWORN, 0x3E0);
    assert_eq!(crate::game_sync::OFFSET_CHARACTER_IS_TELEPORTING, 0xD80);
    assert_eq!(
        crate::game_sync::items::OFFSET_ITEM_CONTAINED_ATTACHMENTS,
        0x448
    );
    assert_eq!(
        crate::game_sync::items::OFFSET_ITEM_BODY_OVERRIDE_ATTACHMENTS,
        0x450
    );
    assert_eq!(crate::game_sync::items::OFFSET_ATTACHMENT_ACTIVE, 0x10);
    assert_eq!(crate::game_sync::items::OFFSET_ATTACHMENT_ITEM, 0x18);
    assert_eq!(crate::game_sync::items::OFFSET_CHARACTER_STANCE, 0x660);
    assert_eq!(
        crate::game_sync::items::OFFSET_CHARACTER_CURRENT_RESTRAINT,
        0x670
    );
    assert_eq!(crate::game_sync::items::BODY_OVERRIDE_ZONE_ARMS, 3);
    assert_eq!(
        crate::game_sync::methods_items::METHOD_ITEM_REMOVE_ATTACHMENT_AT.expected_rva,
        0x7EF4C0
    );
    assert_eq!(
        crate::game_sync::methods_items::METHOD_ITEM_UPDATE_BODY_OVERRIDE_REFS.expected_rva,
        0x7F5590
    );
    assert_eq!(
        crate::game_sync::methods_items::METHOD_ITEM_RESET_BODY_OVERRIDE_LAYERS_WEIGHTS
            .expected_rva,
        0x7F0820
    );
    assert_eq!(
        crate::game_sync::methods_items::METHOD_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT.expected_rva,
        0x7F5380
    );
    assert_eq!(
        crate::game_sync::methods_items::METHOD_ITEM_RECALCULATE_IK_TARGETS.expected_rva,
        0x7EBEE0
    );
    assert_eq!(
        crate::game_sync::methods_items::METHOD_ITEM_RESET_PHYSIC_CONSTRAINTS.expected_rva,
        0x7F0C00
    );
    assert_eq!(
        crate::game_sync::methods_items::METHOD_ITEM_RECALCULATE_PHYSIC_CONSTRAINTS.expected_rva,
        0x7EC4B0
    );
    assert_eq!(
        crate::game_sync::methods_items::METHOD_ITEM_RESET_POSTURES.expected_rva,
        0x7F0D20
    );
    assert!(!rvas::proto::item::RESET_POSTURES.icf_shared);
    assert_eq!(
        crate::game_sync::methods_items::METHOD_ITEM_RECALCULATE_POSTURES.expected_rva,
        0x7EC640
    );
    assert!(!rvas::proto::item::RECALCULATE_POSTURES.icf_shared);
    // Active item-less virtual attachments (Attitude/Sub/Hop/Carrier) MUST NOT be purged (#530/#531).
    use crate::game_sync::items::should_purge_character_attachment;
    assert!(!should_purge_character_attachment(
        true, true, false, false, false
    ));
    assert!(should_purge_character_attachment(
        false, true, false, false, false
    ));
    assert!(!should_purge_character_attachment(
        true, false, true, false, false
    ));
    assert!(should_purge_character_attachment(
        true, false, false, false, false
    ));
    assert!(should_purge_character_attachment(
        true, false, true, true, false
    ));
    assert!(should_purge_character_attachment(
        true, false, true, false, true
    ));
    assert_eq!(
        crate::game_sync::methods_items::METHOD_CHARACTER_SET_CURRENT_RESTRAINT.expected_rva,
        0x7589A0
    );
    assert_eq!(
        crate::game_sync::items::OFFSET_CHARACTER_BLEND_SHAPES_CONTROLLER,
        0x840
    );
    assert_eq!(crate::game_sync::items::OFFSET_BLEND_SHAPES_WRAPPERS, 0x38);
    assert_eq!(crate::game_sync::items::OFFSET_BLEND_SHAPES_SMR_BODY, 0x50);
    assert_eq!(crate::game_sync::items::OFFSET_CHARACTER_MODEL_BODY, 0x28);
    assert_eq!(
        crate::game_sync::methods_items::METHOD_BLEND_SHAPES_REBUILD.expected_rva,
        0x717D30
    );
}

unsafe fn noop_destroy(_: *mut Il2CppObject) {}

#[test]
fn target_ref_encodes_none_local_peer_remote_dummy_and_world_guid() {
    let mut reg = RemoteAvatarRegistry::with_destroy_fn(noop_destroy);
    let local_ptr = 0x1000_0010usize as *mut Il2CppObject;
    let peer2_ptr = 0x2000_0020usize;
    let locker_ptr = 0x3000_0030usize;
    let locker_guid = PersistentGuid([0xAB; 16]);

    reg.insert_test_slot(
        2,
        RemoteAvatarSlot {
            char_gc_handle: None,
            root_go_gc_handle: None,
            char_raw_ptr: peer2_ptr,
            root_go_raw_ptr: 0x2000_0090,
            preset_name: "Isabelle".to_string(),
            last_pos: NetVec3::ZERO,
            last_yaw: None,
            last_control_mode: Some(0),
            smoother: RemoteAnimatorSmoother::new(),
        },
    );

    assert_eq!(
        encode_target_ref(0, None, Some(local_ptr), 1, &reg),
        TargetRef::None
    );
    assert_eq!(
        encode_target_ref(
            local_ptr as usize,
            Some(locker_guid),
            Some(local_ptr),
            1,
            &reg
        ),
        TargetRef::PeerBody(1)
    );
    assert_eq!(
        encode_target_ref(peer2_ptr, Some(locker_guid), Some(local_ptr), 1, &reg),
        TargetRef::PeerBody(2)
    );
    assert_eq!(
        encode_target_ref(locker_ptr, Some(locker_guid), Some(local_ptr), 1, &reg),
        TargetRef::WorldGuid(locker_guid)
    );
    assert_eq!(
        encode_target_ref(locker_ptr, None, Some(local_ptr), 1, &reg),
        TargetRef::None
    );
}

#[test]
fn pending_entity_queue_replays_in_causal_order_dedups_requests_and_enforces_ttl() {
    let mut q = PendingEntityQueue::new();
    let item = PersistentGuid([0x44; 16]);
    let old_item = PersistentGuid([0x55; 16]);

    // Enqueue out of order: Security BEFORE Owner BEFORE Quantity
    assert!(q.enqueue(
        item,
        PendingEntityAction::Security(ItemSecuritySyncData {
            item_guid: item,
            security: 35.0,
            sequence_index: 2,
            initiator_peer_id: 2,
        }),
        10.0,
    ));
    // Within 2s cooldown -> should NOT re-send RequestEntityState
    assert!(!q.enqueue(
        item,
        PendingEntityAction::Owner(ItemOwnerSyncData {
            item_guid: item,
            target: TargetRef::PeerBody(2),
            params: vec!["wear".to_string()],
            level: 1,
            sort_type: 0,
            drop_pos: None,
            drop_rot: None,
            replaced_by_guid: None,
            replaced_prefab: None,
            initiator_peer_id: 2,
        }),
        10.5,
    ));
    // After 2s cooldown -> requests again; also coalesces latest Security
    assert!(q.enqueue(
        item,
        PendingEntityAction::Security(ItemSecuritySyncData {
            item_guid: item,
            security: 12.0,
            sequence_index: 4,
            initiator_peer_id: 2,
        }),
        12.5,
    ));
    assert!(!q.enqueue(
        item,
        PendingEntityAction::Quantity(ItemQuantitySyncData {
            item_guid: item,
            quantity: 3,
            initiator_peer_id: 2,
        }),
        12.6,
    ));
    assert!(!q.enqueue(
        item,
        PendingEntityAction::Lock(ItemLockSyncData {
            item_guid: item,
            locked: true,
            with_sound: false,
            initiator_peer_id: 2,
        }),
        12.7,
    ));

    // Replay order MUST be: Quantity -> Owner -> Lock -> Security (with coalesced security == 12.0)
    let replayed = q.take_for_guid(item);
    assert_eq!(replayed.len(), 4);
    assert!(matches!(replayed[0], PendingEntityAction::Quantity(_)));
    assert!(matches!(replayed[1], PendingEntityAction::Owner(_)));
    assert!(matches!(replayed[2], PendingEntityAction::Lock(_)));
    assert!(matches!(
        replayed[3],
        PendingEntityAction::Security(ref s) if (s.security - 12.0).abs() < 1e-4 && s.sequence_index == 4
    ));
    assert!(q.is_empty());

    // TTL expiration test (15s TTL)
    assert!(q.enqueue(
        old_item,
        PendingEntityAction::LooseTransform(LooseItemTransformData {
            item_guid: old_item,
            seq: 1,
            pos: NetVec3::ZERO,
            rot: NetQuat::IDENTITY,
            vel: NetVec3::ZERO,
            ang_vel: NetVec3::ZERO,
            settled: true,
            owner_peer_id: 1,
        }),
        20.0,
    ));
    assert_eq!(q.evict_expired(34.9), 0);
    assert_eq!(q.len(), 1);
    assert_eq!(q.evict_expired(35.0), 1);
    assert!(q.is_empty());
}

#[test]
fn peer_body_pending_queue_queues_missing_avatar_and_replays_on_bind() {
    use fots_modloader_sdk::il2cpp::write_value_field;

    #[repr(align(8))]
    struct FakeUnityObj([u8; 0x80]);

    let mut remote_buf = FakeUnityObj([0u8; 0x80]);
    let remote_ptr = remote_buf.0.as_mut_ptr() as *mut Il2CppObject;
    unsafe {
        // Non-zero m_CachedPtr (+0x10) so is_unity_object_alive(remote_ptr) == true.
        write_value_field::<usize>(
            remote_ptr,
            offsets::unity_engine::object::instance::M_CACHED_PTR,
            0xDEAD_BEEF,
        );
    }

    let mut reg = RemoteAvatarRegistry::with_destroy_fn(noop_destroy);
    let mut q = PendingEntityQueue::new();
    let item_guid = PersistentGuid([0x71; 16]);
    let tether_guid = PersistentGuid([0x72; 16]);

    // Before peer #2's avatar is bound, decode_target_ref reports MissingPeerAvatar(2).
    let before = unsafe { decode_target_ref(TargetRef::PeerBody(2), None, 1, &reg) };
    assert_eq!(before, Err(DecodeTargetError::MissingPeerAvatar(2)));

    // Enqueue Tether before Owner for unbound peer #2.
    q.enqueue_for_peer(
        2,
        PendingEntityAction::Tether(crate::protocol::TetherSyncData {
            tether_guid,
            active: true,
            immediate: false,
            source: TargetRef::PeerBody(2),
            target: TargetRef::WorldGuid(PersistentGuid([0x73; 16])),
            tether_data_name: "ShortLeash".to_string(),
            force_ragdoll: false,
            spring_factor: 1.0,
            damper_factor: 0.5,
            min_distance_factor: 0.2,
            max_distance_factor: 1.5,
            initiator_peer_id: 1,
        }),
        5.0,
    );
    q.enqueue_for_peer(
        2,
        PendingEntityAction::Owner(ItemOwnerSyncData {
            item_guid,
            target: TargetRef::PeerBody(2),
            params: vec!["wear".to_string()],
            level: 0,
            sort_type: 0,
            drop_pos: None,
            drop_rot: None,
            replaced_by_guid: None,
            replaced_prefab: None,
            initiator_peer_id: 1,
        }),
        5.1,
    );
    assert_eq!(q.peer_action_count(2), 2);
    assert!(!q.is_empty());

    // Bind peer #2's avatar; decode_target_ref now resolves to remote_ptr and replay runs in
    // causal order (Owner before Tether).
    reg.insert_test_slot(
        2,
        RemoteAvatarSlot {
            char_gc_handle: None,
            root_go_gc_handle: None,
            char_raw_ptr: remote_ptr as usize,
            root_go_raw_ptr: 0x3000_0000,
            preset_name: "Isabelle".to_string(),
            last_pos: NetVec3::ZERO,
            last_yaw: None,
            last_control_mode: Some(0),
            smoother: RemoteAnimatorSmoother::new(),
        },
    );
    let after = unsafe { decode_target_ref(TargetRef::PeerBody(2), None, 1, &reg) };
    assert_eq!(after, Ok(remote_ptr));

    let replayed = q.take_for_peer(2);
    assert_eq!(replayed.len(), 2);
    assert!(matches!(replayed[0], PendingEntityAction::Owner(_)));
    assert!(matches!(replayed[1], PendingEntityAction::Tether(_)));
    assert!(q.is_empty());
}

#[test]
fn starter_outfit_selection_provides_clean_clothes_without_restraints() {
    let restraint_keywords = [
        "cuff",
        "collar",
        "gag",
        "rope",
        "tape",
        "blindfold",
        "chain",
        "leash",
        "hood",
        "legiron",
    ];
    for preset in [
        "Sandy", "Virginia", "Isabelle", "Laura", "Mina", "Gail", "Jenny", "Kate", "Monica",
        "Natalie", "Unknown", "",
    ] {
        let outfit = starter_outfit_for_preset(preset);
        assert!(!outfit.is_empty(), "preset '{preset}' must have clothes");
        for &(prefab, params) in outfit {
            assert!(!prefab.is_empty());
            assert!(!params.is_empty());
            let lower = prefab.to_ascii_lowercase();
            assert!(
                !restraint_keywords.iter().any(|kw| lower.contains(kw)),
                "starter outfit for '{preset}' must never include restraint '{prefab}'"
            );
        }
    }
    assert_eq!(starter_outfit_for_preset("Sandy"), DEFAULT_STARTER_OUTFIT);
    assert_eq!(starter_outfit_for_preset("unknown"), DEFAULT_STARTER_OUTFIT);
    assert_eq!(FALLBACK_REPO_STARTER_OUTFIT[0].0, "camisole");
}

#[test]
fn pending_peer_bucket_holds_full_wardrobe_and_survives_load_game_duration() {
    let mut q = PendingEntityQueue::new();
    // Enqueue 24 actions for Host (PeerBody(1)) — more than MAX_ACTIONS_PER_ENTITY (16)!
    for idx in 0u8..8 {
        let g = PersistentGuid([0xA0 + idx; 16]);
        q.enqueue_for_peer(
            1,
            PendingEntityAction::Security(ItemSecuritySyncData {
                item_guid: g,
                security: 50.0 + idx as f32,
                sequence_index: 0,
                initiator_peer_id: 0,
            }),
            10.0,
        );
        q.enqueue_for_peer(
            1,
            PendingEntityAction::Lock(ItemLockSyncData {
                item_guid: g,
                locked: true,
                with_sound: false,
                initiator_peer_id: 0,
            }),
            10.0,
        );
        q.enqueue_for_peer(
            1,
            PendingEntityAction::Owner(ItemOwnerSyncData {
                item_guid: g,
                target: TargetRef::PeerBody(1),
                params: vec!["body".to_string()],
                level: 0,
                sort_type: 0,
                drop_pos: None,
                drop_rot: None,
                replaced_by_guid: None,
                replaced_prefab: None,
                initiator_peer_id: 0,
            }),
            10.0,
        );
    }
    assert_eq!(q.peer_action_count(1), 24);
    // Survives a 35-second LoadGame (well past 15s entity TTL, within 90s peer TTL).
    assert_eq!(q.evict_expired(45.0), 0);
    assert_eq!(q.peer_action_count(1), 24);

    let replayed = q.take_for_peer(1);
    assert_eq!(replayed.len(), 24);
    // Causal order guaranteed: all 8 Owners first, then 8 Locks, then 8 Securities.
    assert!(
        replayed[..8]
            .iter()
            .all(|a| matches!(a, PendingEntityAction::Owner(_)))
    );
    assert!(
        replayed[8..16]
            .iter()
            .all(|a| matches!(a, PendingEntityAction::Lock(_)))
    );
    assert!(
        replayed[16..]
            .iter()
            .all(|a| matches!(a, PendingEntityAction::Security(_)))
    );
}

#[test]
fn vocal_cooldown_limiter_enforces_60ms_per_type_rate_limit() {
    use std::time::{Duration, Instant};

    let mut limiter = VocalCooldownLimiter::new();
    let cd = Duration::from_millis(TEMPLATE_SOUND_COOLDOWN_MS);
    let t0 = Instant::now();

    assert!(limiter.allow_at("7:BreathPleasureHigh", t0, cd));
    assert!(!limiter.allow_at("7:BreathPleasureHigh", t0 + Duration::from_millis(30), cd));
    assert!(!limiter.allow_at("7:BreathPleasureHigh", t0 + Duration::from_millis(59), cd));
    assert!(limiter.allow_at("6:SpankSound", t0 + Duration::from_millis(30), cd));
    assert!(limiter.allow_at("7:BreathPleasureHigh", t0 + Duration::from_millis(60), cd));
    limiter.clear();
    assert!(limiter.allow_at("7:BreathPleasureHigh", t0 + Duration::from_millis(61), cd));
}

#[test]
fn prefab_name_normalization_and_matching_resolve_clone_and_snake_case_spawner_items() {
    assert_eq!(normalize_prefab_name("BodyHarness(Clone)"), "BodyHarness");
    assert_eq!(
        normalize_prefab_name("  BodyHarness (Clone)(Clone)  "),
        "BodyHarness"
    );
    assert_eq!(normalize_prefab_name("ballgag"), "ballgag");

    assert_eq!(canonical_item_key("body_harness"), "bodyharness");
    assert_eq!(canonical_item_key("BodyHarness(Clone)"), "bodyharness");
    assert_eq!(canonical_item_key("Body harness"), "bodyharness");

    assert_eq!(
        prefab_names_match("BodyHarness", "BodyHarness(Clone)"),
        Some(100)
    );
    assert_eq!(
        prefab_names_match("body_harness", "BodyHarness(Clone)"),
        Some(60)
    );
    assert_eq!(prefab_names_match("BodyHarness", "body_harness"), Some(60));
    assert_eq!(prefab_names_match("Body harness", "body_harness"), Some(60));
    assert_eq!(prefab_names_match("Ballgag", "body_harness"), None);
    assert_eq!(prefab_names_match("", "body_harness"), None);
}

#[test]
fn mp_time_lock_clamps_time_scale_and_blocks_fast_forward_only_when_active() {
    let _lock = super::hooks::outbound_sync_test_lock();
    set_mp_time_lock_active(false);
    assert!(!is_mp_time_lock_active());
    assert!((clamp_mp_time_scale(0.0) - 0.0).abs() < 1e-6);
    assert!((clamp_mp_time_scale(4.0) - 4.0).abs() < 1e-6);
    assert_eq!(filter_mp_fast_forward(1), 1);

    set_mp_time_lock_active(true);
    assert!(is_mp_time_lock_active());
    assert!((clamp_mp_time_scale(0.0) - 1.0).abs() < 1e-6);
    assert!((clamp_mp_time_scale(0.25) - 1.0).abs() < 1e-6);
    assert!((clamp_mp_time_scale(4.0) - 1.0).abs() < 1e-6);
    assert_eq!(filter_mp_fast_forward(1), 0);
    assert_eq!(filter_mp_fast_forward(0), 0);

    set_mp_time_lock_active(false);
}

#[test]
fn select_local_head_look_dir_prefers_camera_forward_unless_orbiting_front() {
    let char_fwd = NetVec3::new(0.0, 0.0, 1.0);
    let eha_dir = NetVec3::new(0.1, 0.0, 0.995).normalized();
    // Forward + pitched up camera: dot > -0.2 -> prefer camera forward with full vertical pitch.
    let cam_up = NetVec3::new(0.0, 0.6, 0.8).normalized();
    assert_eq!(
        select_local_head_look_dir(Some(cam_up), Some(eha_dir), Some(char_fwd)),
        cam_up
    );
    // Orbiting camera looking back at local player's face (dot = -0.95 < -0.2) -> fall back to EHA.
    let cam_orbit_front = NetVec3::new(0.0, 0.0, -1.0);
    assert_eq!(
        select_local_head_look_dir(Some(cam_orbit_front), Some(eha_dir), Some(char_fwd)),
        eha_dir
    );
    // Missing camera & EHA -> fall back to char_fwd.
    assert_eq!(
        select_local_head_look_dir(None, None, Some(char_fwd)),
        char_fwd
    );
}

#[test]
fn mp_open_inv_is_strictly_gated_on_target_bound_arms() {
    use super::hooks_anim::{
        can_open_remote_peer_inventory, clear_all_peer_bound_arms, is_peer_hands_bound,
        set_peer_bound_arms,
    };

    let _lock = super::hooks::outbound_sync_test_lock();
    clear_all_peer_bound_arms();
    assert!(!is_peer_hands_bound(2));
    // Standing unbound target rejected; local ragdolled rejected; invalid peer rejected.
    assert!(!can_open_remote_peer_inventory(0, 0, 2, false));
    assert!(!can_open_remote_peer_inventory(1, 0, 2, true));
    assert!(!can_open_remote_peer_inventory(1, 1, 2, false));
    assert!(!can_open_remote_peer_inventory(0, 0, 0, true));
    // Target with bound arms (standing) OR in ragdoll (even unbound!) is eligible (#388).
    assert!(can_open_remote_peer_inventory(0, 0, 2, true));
    assert!(can_open_remote_peer_inventory(0, 1, 2, false));
    assert!(can_open_remote_peer_inventory(0, 2, 2, false));

    set_peer_bound_arms(2, true);
    assert!(is_peer_hands_bound(2));
    assert!(can_open_remote_peer_inventory(
        0,
        0,
        2,
        is_peer_hands_bound(2)
    ));
    set_peer_bound_arms(2, false);
    assert!(!is_peer_hands_bound(2));
    clear_all_peer_bound_arms();
}

#[test]
fn mp_carry_is_strictly_gated_to_ragdolled_targets() {
    use super::hooks_anim::can_start_carry_remote_peer;

    // Standing target (controlMode == 0) is rejected.
    assert!(!can_start_carry_remote_peer(0, 0, 0, 0, 2, false));
    // Conscious ragdoll (1) and unconscious/dead ragdoll (2) are both eligible when neither peer is busy.
    assert!(can_start_carry_remote_peer(0, 1, 0, 0, 2, false));
    assert!(can_start_carry_remote_peer(0, 2, 0, 0, 2, false));
    // Local ragdolled, already carrying, already carried, target busy, or invalid peer ID rejected.
    assert!(!can_start_carry_remote_peer(1, 1, 0, 0, 2, false));
    assert!(!can_start_carry_remote_peer(0, 1, 3, 0, 2, false));
    assert!(!can_start_carry_remote_peer(0, 1, 0, 3, 2, false));
    assert!(!can_start_carry_remote_peer(0, 1, 0, 0, 2, true));
    assert!(!can_start_carry_remote_peer(0, 1, 0, 0, 0, false));
}

#[test]
fn door_sync_guard_blocks_ping_pong_echoes_and_skips_redundant_moves() {
    use crate::protocol::DoorAction;

    let guid = PersistentGuid([0x75; 16]);
    let close = DoorAction::Close {
        factor: 1.0,
        force: false,
    };
    let open = DoorAction::Open {
        factor: 1.0,
        force: false,
    };
    let lock = DoorAction::Lock { with_sound: true };
    let unlock = DoorAction::Unlock { with_sound: true };

    let mut guard = DoorSyncGuard::new();
    // 1. Outbound dedup: first Close allowed, 20ms physics-frame spam dropped, >0.35s allowed again.
    assert!(guard.allow_local_outbound(guid, &close, 10.00));
    assert!(!guard.allow_local_outbound(guid, &close, 10.02));
    assert!(!guard.allow_local_outbound(guid, &close, 10.30));
    assert!(guard.allow_local_outbound(guid, &close, 10.40));
    // Opposite action (Open) is allowed immediately after our own Close.
    assert!(guard.allow_local_outbound(guid, &open, 10.45));

    // 2. Remote apply suppresses same-kind echoes for 0.65s and opposite physics bounce for 0.25s.
    guard.record_remote_applied(guid, &close, 20.00);
    assert!(!guard.allow_local_outbound(guid, &close, 20.02));
    assert!(!guard.allow_local_outbound(guid, &close, 20.60));
    assert!(!guard.allow_local_outbound(guid, &open, 20.10));
    // After 0.25s rebound window, deliberate local Open is allowed; Lock/Unlock are never blocked by Close.
    assert!(guard.allow_local_outbound(guid, &lock, 20.05));
    assert!(guard.allow_local_outbound(guid, &open, 20.30));
    assert!(guard.allow_local_outbound(guid, &close, 20.70));

    // 3. Redundant remote door moves are skipped when already moving toward or settled in target state.
    assert!(should_skip_redundant_door_action(
        &close,
        DOOR_MOVEMENT_CLOSING,
        DOOR_OPEN_AJAR,
        false
    ));
    assert!(should_skip_redundant_door_action(
        &close,
        DOOR_MOVEMENT_NONE,
        DOOR_OPEN_CLOSED,
        false
    ));
    assert!(!should_skip_redundant_door_action(
        &close,
        DOOR_MOVEMENT_NONE,
        DOOR_OPEN_FULL,
        false
    ));
    assert!(!should_skip_redundant_door_action(
        &close,
        DOOR_MOVEMENT_NONE,
        DOOR_OPEN_AJAR,
        false
    ));
    assert!(should_skip_redundant_door_action(
        &open,
        DOOR_MOVEMENT_OPENING,
        DOOR_OPEN_AJAR,
        false
    ));
    assert!(should_skip_redundant_door_action(
        &open,
        DOOR_MOVEMENT_NONE,
        DOOR_OPEN_FULL,
        false
    ));
    assert!(!should_skip_redundant_door_action(
        &open,
        DOOR_MOVEMENT_NONE,
        DOOR_OPEN_CLOSED,
        false
    ));
    assert!(should_skip_redundant_door_action(
        &lock,
        DOOR_MOVEMENT_NONE,
        DOOR_OPEN_CLOSED,
        true
    ));
    assert!(should_skip_redundant_door_action(
        &unlock,
        DOOR_MOVEMENT_NONE,
        DOOR_OPEN_CLOSED,
        false
    ));
}

#[test]
fn wave1_elevator_bugs_gravity_presets_floor_tunnel_and_sit_melee_helpers() {
    use crate::game_sync::{
        COLLISION_DETECTION_MODE_CONTINUOUS, GRAVITY_PRESET_EARTH, GRAVITY_PRESET_SHIP,
        GRAVITY_PRESET_ZERO, LOOSE_ITEM_DROP_DIST_UP, OFFSET_ITEM_EXTENSION_ADDITIONAL_OPS,
        OFFSET_ITEM_EXTENSION_ITEM, RVA_ITEM_MELEE_WEAPON_ANIMATE,
        RVA_RIGIDBODY_SET_COLLISION_DETECTION_MODE, can_strike_remote_peer_with_melee,
        is_additive_deck_stream, next_in_playable_world, parse_gravity_preset,
        should_clamp_mp_time_scale, sit_state_changed,
    };
    use crate::protocol::CharacterSitState;

    // #438 BUG A: loadingScenes == true mid-elevator MUST preserve in_playable_world == true so
    // is_additive_deck_stream evaluates true on elevator enter/exit, while loadingGame == true
    // or dead localChar drops in_playable_world to false!
    let prev_in_world = true;
    let during_elevator = next_in_playable_world(prev_in_world, true, true, false, true);
    assert!(
        during_elevator,
        "in-world additive elevator load must preserve in_playable_world"
    );
    assert!(is_additive_deck_stream(
        1,
        during_elevator,
        false,
        false,
        0x1000,
        0x1000
    ));
    assert!(!next_in_playable_world(true, true, true, true, true));
    assert!(!next_in_playable_world(true, true, true, false, false));
    assert!(!next_in_playable_world(true, false, false, false, false));
    assert!(next_in_playable_world(false, true, false, false, true));

    // #438 BUG B: Time::set_timeScale clamp MUST yield immediately when loadingScenes == true
    // even if MP_TIME_LOCK_ACTIVE is still true on the same frame!
    assert!(should_clamp_mp_time_scale(true, Some((true, false))));
    assert!(!should_clamp_mp_time_scale(true, Some((true, true))));
    assert!(!should_clamp_mp_time_scale(true, Some((false, false))));
    assert!(!should_clamp_mp_time_scale(false, Some((true, false))));
    assert!(!should_clamp_mp_time_scale(true, None));

    // #431 §1: Gravity presets
    assert_eq!(
        parse_gravity_preset("off"),
        Some(("0G", GRAVITY_PRESET_ZERO))
    );
    assert_eq!(
        parse_gravity_preset("0G"),
        Some(("0G", GRAVITY_PRESET_ZERO))
    );
    assert_eq!(
        parse_gravity_preset("ship"),
        Some(("Ship (0.51G)", GRAVITY_PRESET_SHIP))
    );
    assert_eq!(
        parse_gravity_preset("earth"),
        Some(("Earth (1G)", GRAVITY_PRESET_EARTH))
    );
    assert_eq!(parse_gravity_preset("mars"), None);

    // #431 §2: Floor-tunneling constants
    assert!((LOOSE_ITEM_DROP_DIST_UP - 0.15).abs() < 1e-6);
    assert_eq!(COLLISION_DETECTION_MODE_CONTINUOUS, 1);
    assert_eq!(RVA_RIGIDBODY_SET_COLLISION_DETECTION_MODE, 0x2B9E880);

    // #431 §3 & §4: Sit state change detection & 1-click crop eligibility + verified offsets
    let s1 = CharacterSitState {
        sitting_id: 12,
        speed: 1.0,
        mirror: false,
        variations: [0.0, 0.5, 1.0],
    };
    let s1_jitter = CharacterSitState {
        speed: 1.002,
        variations: [0.001, 0.5, 1.0],
        ..s1
    };
    let s2 = CharacterSitState {
        variations: [0.0, 0.75, 1.0],
        ..s1
    };
    assert!(!sit_state_changed(None, None));
    assert!(sit_state_changed(None, Some(s1)));
    assert!(sit_state_changed(Some(s1), None));
    assert!(!sit_state_changed(Some(s1), Some(s1_jitter)));
    assert!(sit_state_changed(Some(s1), Some(s2)));

    assert!(can_strike_remote_peer_with_melee(0, true));
    assert!(!can_strike_remote_peer_with_melee(0, false));
    assert!(!can_strike_remote_peer_with_melee(1, true));
    assert_eq!(OFFSET_ITEM_EXTENSION_ITEM, 0x30);
    assert_eq!(OFFSET_ITEM_EXTENSION_ADDITIONAL_OPS, 0x38);
    assert_eq!(RVA_ITEM_MELEE_WEAPON_ANIMATE, 0x817790);

    // #455/#459: Wave 3 Co-Op Leash ActionWheel predicates & world tie clamp
    use crate::game_sync::peer_ops_state::{
        can_leash_remote_peer, can_take_leash_on_clone, can_tie_leash_on_clone,
        can_unleash_remote_peer, can_yank_remote_peer, clamp_world_tie_pos,
    };
    use crate::protocol::{LeashAnchor, LeashEntry};
    let held_by_me = Some(LeashEntry {
        leashed_peer_id: 2,
        anchor: LeashAnchor::Peer(1),
        max_length_m: 2.0,
    });
    let tied_world = Some(LeashEntry {
        leashed_peer_id: 2,
        anchor: LeashAnchor::WorldPoint(NetVec3::new(1.0, 1.0, 1.0)),
        max_length_m: 2.0,
    });
    assert!(can_leash_remote_peer(0, 1, 2, None));
    assert!(!can_leash_remote_peer(1, 1, 2, None));
    assert!(!can_leash_remote_peer(0, 0, 2, None));
    assert!(!can_leash_remote_peer(0, 1, 2, held_by_me));
    assert!(can_leash_remote_peer(0, 1, 2, tied_world));
    assert_eq!(
        super::methods_items::METHOD_RIGIDBODY_SET_USE_GRAVITY.expected_rva,
        0x2B9ED90
    );
    assert!(can_unleash_remote_peer(1, held_by_me));
    assert!(can_unleash_remote_peer(1, tied_world));
    assert!(!can_unleash_remote_peer(1, None));
    assert!(can_yank_remote_peer(0, 1, held_by_me));
    assert!(!can_yank_remote_peer(0, 1, tied_world));
    assert!(can_tie_leash_on_clone(0, 1, held_by_me));
    assert!(!can_tie_leash_on_clone(0, 1, tied_world));
    assert!(can_take_leash_on_clone(0, 1, tied_world));
    assert!(!can_take_leash_on_clone(0, 1, held_by_me));
    let clamped = clamp_world_tie_pos(NetVec3::ZERO, NetVec3::new(10.0, 0.0, 0.0), 3.0);
    assert!((clamped.x - 3.0).abs() < 1e-4);
}
