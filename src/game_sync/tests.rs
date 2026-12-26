use super::hooks::{
    gameplay_hook_targets, record_door_lock, record_door_unlock, record_elevator_call,
    record_elevator_start_moving,
};
use super::methods::{
    CachedMethod, METHOD_ACTOR_GET_NAME, METHOD_ANIMATOR_SET_APPLY_ROOT_MOTION,
    METHOD_ANIMATOR_SET_FLOAT_ID, METHOD_BLEND_SHAPES_RESET_ALL,
    METHOD_CHARACTER_DEACTIVATE_CARRIER_HANDLES, METHOD_CHARACTER_MODEL_APPLY_MORPHS,
    METHOD_CHARACTER_MODEL_APPLY_SKIN, METHOD_CHARACTER_MODEL_SET_MATERIAL_ROUGHNESS,
    METHOD_CHARACTER_MODEL_SET_MATERIAL_TINT, METHOD_CHARACTER_MODEL_SET_TEMPLATE,
    METHOD_CHARACTER_SET_ACTIVE, METHOD_CHARACTER_TELEPORT, METHOD_CHARACTER_TEMPLATE_INIT,
    METHOD_CHARACTER_UPDATE_ANIMATOR, METHOD_DOOR_LOCK, METHOD_DOOR_START_CLOSE,
    METHOD_DOOR_START_OPEN, METHOD_DOOR_UNLOCK, METHOD_ELEVATOR_CALL, METHOD_ELEVATOR_START_MOVING,
    METHOD_GAME_MANAGER_GO_TO_MAIN_MENU, METHOD_GAME_MANAGER_LOAD_GAME,
    METHOD_GAME_OBJECT_GET_COMPONENT, METHOD_ITEM_DO_DESTROY, METHOD_ITEM_KIT_UNPACK,
    METHOD_ITEM_REMOVE_ITEM, METHOD_OBJECT_DESTROY, METHOD_OBJECT_DONT_DESTROY_ON_LOAD,
    METHOD_OBJECT_INSTANTIATE_POS_ROT, METHOD_OBJECT_INSTANTIATE_SINGLE,
    METHOD_RENDERER_GET_SHARED_MATERIALS, METHOD_RENDERER_SET_SHARED_MATERIALS,
    METHOD_RIGIDBODY_GET_VELOCITY, METHOD_RIGIDBODY_SET_IS_KINEMATIC, METHOD_SESSION_SAVE_TO_DISK,
};
use super::*;
use fots_modloader_sdk::generated::{MethodRva, offsets, rvas};

#[test]
#[allow(clippy::assertions_on_constants)]
fn all_targeted_rvas_and_offsets_are_non_icf_and_verified() {
    // Component / Transform / Time
    assert_eq!(rvas::unity_engine::component::GET_TRANSFORM.rva, 0x2B1EB10);
    assert!(!rvas::unity_engine::component::GET_TRANSFORM.icf_shared);
    assert_eq!(
        rvas::unity_engine::component::GET_GAME_OBJECT.rva,
        0x2B1EA60
    );
    assert!(!rvas::unity_engine::component::GET_GAME_OBJECT.icf_shared);
    assert_eq!(rvas::unity_engine::transform::GET_POSITION.rva, 0x2B35100);
    assert!(!rvas::unity_engine::transform::GET_POSITION.icf_shared);
    assert_eq!(rvas::unity_engine::transform::SET_POSITION.rva, 0x2B35910);
    assert!(!rvas::unity_engine::transform::SET_POSITION.icf_shared);
    assert_eq!(rvas::unity_engine::transform::GET_ROTATION.rva, 0x2B35270);
    assert!(!rvas::unity_engine::transform::GET_ROTATION.icf_shared);
    assert_eq!(rvas::unity_engine::transform::SET_ROTATION.rva, 0x2B35A60);
    assert!(!rvas::unity_engine::transform::SET_ROTATION.icf_shared);
    assert_eq!(rvas::unity_engine::time::GET_TIME_SCALE.rva, 0x2B310F0);
    assert!(!rvas::unity_engine::time::GET_TIME_SCALE.icf_shared);
    assert_eq!(rvas::unity_engine::time::SET_TIME_SCALE.rva, 0x2B312A0);
    assert!(!rvas::unity_engine::time::SET_TIME_SCALE.icf_shared);

    // UnityEngine.Object clone/lifecycle RVAs (all non-ICF)
    assert_eq!(rvas::unity_engine::object::INSTANTIATE_A3.rva, 0x2B250F0);
    assert!(!rvas::unity_engine::object::INSTANTIATE_A3.icf_shared);
    assert_eq!(rvas::unity_engine::object::INSTANTIATE_A1.rva, 0x2B24F20);
    assert!(!rvas::unity_engine::object::INSTANTIATE_A1.icf_shared);
    assert_eq!(
        rvas::unity_engine::object::DONT_DESTROY_ON_LOAD.rva,
        0x2B247A0
    );
    assert!(!rvas::unity_engine::object::DONT_DESTROY_ON_LOAD.icf_shared);
    assert_eq!(rvas::unity_engine::object::DESTROY_A1.rva, 0x2B24730);
    assert!(!rvas::unity_engine::object::DESTROY_A1.icf_shared);

    // Persistent / PlayerManager / Character
    assert_eq!(offsets::proto::persistent::instance::CACHED_GUID, 0x60);
    assert_eq!(rvas::proto::persistent::GET_GUID_A1.rva, 0x8942A0);
    assert!(!rvas::proto::persistent::GET_GUID_A1.icf_shared);
    assert_eq!(
        offsets::proto::player_manager::instance::CHARACTER_BACKING,
        0x318
    );
    assert_eq!(offsets::proto::character::instance::STANCE, 0x660);
    assert_eq!(offsets::proto::character::instance::MODEL, 0x850);

    // Door hooks (all icf_shared == false)
    assert_eq!(rvas::proto::door::UNLOCK.rva, 0x7BEA10);
    assert!(!rvas::proto::door::UNLOCK.icf_shared);
    assert_eq!(rvas::proto::door::LOCK.rva, 0x7BD530);
    assert!(!rvas::proto::door::LOCK.icf_shared);
    assert_eq!(rvas::proto::door::START_OPEN.rva, 0x7BE030);
    assert!(!rvas::proto::door::START_OPEN.icf_shared);
    assert_eq!(rvas::proto::door::START_CLOSE.rva, 0x7BDEE0);
    assert!(!rvas::proto::door::START_CLOSE.icf_shared);

    // Elevator / ElevatorUI hooks (all icf_shared == false)
    assert_eq!(rvas::proto::elevator::CALL.rva, 0x7C15C0);
    assert!(!rvas::proto::elevator::CALL.icf_shared);
    assert_eq!(rvas::proto::elevator::START_MOVING.rva, 0x7C4D30);
    assert!(!rvas::proto::elevator::START_MOVING.icf_shared);
    assert_eq!(rvas::proto::elevator::SET_POSITION.rva, 0x7C49C0);
    assert!(!rvas::proto::elevator::SET_POSITION.icf_shared);
    assert_eq!(offsets::proto::elevator::instance::FLOORS, 0xA0);
    assert_eq!(
        offsets::proto::elevator::instance::CURRENT_FLOOR_INDEX,
        0xF8
    );
    assert_eq!(rvas::proto::elevator_ui::ON_BUTTON_PRESSED.rva, 0x7C03A0);
    assert!(!rvas::proto::elevator_ui::ON_BUTTON_PRESSED.icf_shared);

    // CharacterModel & BlendShapesController & CharacterTemplate customization helpers
    assert_eq!(
        rvas::proto::character_model::APPLY_CHARACTER_MORPHS.rva,
        0x774DF0
    );
    assert!(!rvas::proto::character_model::APPLY_CHARACTER_MORPHS.icf_shared);
    assert_eq!(
        rvas::proto::character_model::APPLY_CHARACTER_SKIN.rva,
        0x775010
    );
    assert!(!rvas::proto::character_model::APPLY_CHARACTER_SKIN.icf_shared);
    assert_eq!(
        rvas::proto::character_model::SET_CHARACTER_TEMPLATE.rva,
        0x77AB80
    );
    assert!(!rvas::proto::character_model::SET_CHARACTER_TEMPLATE.icf_shared);
    assert_eq!(
        rvas::proto::character_model::SET_MATERIAL_TINT.rva,
        0x77CAB0
    );
    assert!(!rvas::proto::character_model::SET_MATERIAL_TINT.icf_shared);
    assert_eq!(
        rvas::proto::character_model::SET_MATERIAL_ROUGHNESS.rva,
        0x77CA00
    );
    assert!(!rvas::proto::character_model::SET_MATERIAL_ROUGHNESS.icf_shared);
    assert_eq!(
        rvas::proto::blend_shapes_controller::RESET_ALL_BLEND_SHAPES.rva,
        0x718580
    );
    assert!(!rvas::proto::blend_shapes_controller::RESET_ALL_BLEND_SHAPES.icf_shared);
    assert_eq!(rvas::proto::character_template::INIT.rva, 0x787AA0);
    assert!(!rvas::proto::character_template::INIT.icf_shared);

    // World Snapshot & Avatar hook RVAs
    assert_eq!(rvas::proto::session::SAVE_TO_DISK.rva, 0x8C4120);
    assert!(!rvas::proto::session::SAVE_TO_DISK.icf_shared);
    assert_eq!(rvas::proto::game_manager::LOAD_GAME.rva, 0x840310);
    assert!(!rvas::proto::game_manager::LOAD_GAME.icf_shared);
    assert_eq!(rvas::proto::game_manager::GO_TO_MAIN_MENU.rva, 0x83D3E0);
    assert!(!rvas::proto::game_manager::GO_TO_MAIN_MENU.icf_shared);
    assert_eq!(rvas::proto::character::SET_ACTIVE.rva, 0x756340);
    assert!(!rvas::proto::character::SET_ACTIVE.icf_shared);
    assert_eq!(rvas::proto::character::UPDATE_ANIMATOR.rva, 0x7631B0);
    assert!(!rvas::proto::character::UPDATE_ANIMATOR.icf_shared);
    assert_eq!(
        rvas::proto::character::DEACTIVATE_CARRIER_HANDLES.rva,
        0x727180
    );
    assert!(!rvas::proto::character::DEACTIVATE_CARRIER_HANDLES.icf_shared);
    assert_eq!(rvas::proto::item_kit::UNPACK.rva, 0x8142C0);
    assert!(!rvas::proto::item_kit::UNPACK.icf_shared);

    // In-game multiplayer nickname display hooks (Actor::get_Name 0x6D4760 is NOT hooked)
    assert_eq!(rvas::proto::operable::GET_SHORT_NAME.rva, 0x87B920);
    assert!(!rvas::proto::operable::GET_SHORT_NAME.icf_shared);
    assert_eq!(rvas::proto::actor::GET_DISPLAY_NAME_A1.rva, 0x6D42C0);
    assert!(!rvas::proto::actor::GET_DISPLAY_NAME_A1.icf_shared);

    let targets = gameplay_hook_targets();
    assert_eq!(targets.len(), 21);
    assert_eq!(
        rvas::proto::action_manager::GET_STANDING_MOVEMENT.rva,
        0x82B300
    );
    assert!(!rvas::proto::action_manager::GET_STANDING_MOVEMENT.icf_shared);
    assert!(
        targets
            .iter()
            .all(|(_, rva, _, _)| !rva.icf_shared && rva.rva != rvas::proto::actor::GET_NAME.rva)
    );
    assert_eq!(RVA_PLAYER_MANAGER_SET_FAST_FORWARD.rva, 0x85A520);
    assert!(!RVA_PLAYER_MANAGER_SET_FAST_FORWARD.icf_shared);
    assert_eq!(OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR, 0x880);
    assert_eq!(OFFSET_EHA_HEAD_COMPONENT, 0x120);
    assert_eq!(super::methods::RVA_EHA_GET_HEAD_DIRECTION, 0xA09530);
    assert_eq!(super::methods::RVA_CAMERA_GET_MAIN, 0x2AE6510);
    assert_eq!(super::methods::RVA_CHARACTER_GET_SPEECH_CLARITY, 0x734D00);
    assert_eq!(rvas::proto::character::START.rva, 0x75CC30);
    assert_eq!(rvas::proto::character::UPDATE.rva, 0x766E10);
    assert_eq!(rvas::proto::character::EXECUTE_FIXED_UPDATE.rva, 0x72B570);
    assert_eq!(rvas::proto::character::LATE_UPDATE.rva, 0x73AF80);
    assert_eq!(rvas::proto::character::ON_ENABLE.rva, 0x742590);
    assert_eq!(
        rvas::proto::character::REFRESH_PUPPET_ACTIVITY.rva,
        0x74F300
    );
    assert_eq!(offsets::proto::character::instance::ARMS_ALTERNATE, 0x690);
    assert_eq!(offsets::proto::character::instance::ARMS_HORIZONTAL, 0x694);
    assert_eq!(offsets::proto::character::instance::ARMS_VERTICAL, 0x698);
    assert_eq!(offsets::proto::character::instance::GUARD_HEIGHT, 0xD7C);
    assert_eq!(offsets::proto::operable::instance::AVAILABLE, 0x308);
}

#[test]
fn outbound_sync_gate_suppresses_hooks_and_ignores_forced_elevator_calls() {
    let _lock = super::hooks::outbound_sync_test_lock();
    let mut fake_obj = vec![0u8; 0x400];
    let guid_off = offsets::proto::persistent::instance::CACHED_GUID;
    fake_obj[guid_off..guid_off + 16]
        .copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
    let obj_ptr = fake_obj.as_mut_ptr() as *mut Il2CppObject;

    set_outbound_sync_enabled(false);
    let _ = drain_local_events();
    assert!(!is_outbound_sync_enabled());

    unsafe {
        record_door_unlock(obj_ptr, true);
        record_door_lock(obj_ptr, false);
        record_elevator_call(obj_ptr, 0, 0);
        record_elevator_call(obj_ptr, 0, 1);
        record_elevator_start_moving(obj_ptr);
    }
    assert!(
        drain_local_events().is_empty(),
        "OUTBOUND_SYNC_ENABLED == false must suppress all door/elevator hook events"
    );

    set_outbound_sync_enabled(true);
    unsafe {
        record_elevator_call(obj_ptr, 0, 1);
    }
    assert!(
        drain_local_events().is_empty(),
        "Elevator::Call(force=true) must always be ignored"
    );

    unsafe {
        record_door_unlock(obj_ptr, true);
        record_elevator_call(obj_ptr, 2, 0);
    }
    let recorded = drain_local_events();
    assert_eq!(recorded.len(), 2);
    assert!(matches!(
        recorded[0],
        LocalGameEvent::DoorAction {
            action: DoorAction::Unlock { with_sound: true },
            ..
        }
    ));
    assert!(matches!(
        recorded[1],
        LocalGameEvent::ElevatorAction {
            action: ElevatorAction::Call {
                floor_index: 2,
                force: false
            },
            target_floor_index: 2,
            ..
        }
    ));

    set_outbound_sync_enabled(false);
}

#[test]
fn runtime_invoke_param_counts_match_verified_rvas() {
    let instance_checks: &[(&CachedMethod, MethodRva, i32)] = &[
        (
            &METHOD_DOOR_UNLOCK,
            rvas::proto::door::UNLOCK,
            ARGS_DOOR_UNLOCK,
        ),
        (&METHOD_DOOR_LOCK, rvas::proto::door::LOCK, ARGS_DOOR_LOCK),
        (
            &METHOD_DOOR_START_OPEN,
            rvas::proto::door::START_OPEN,
            ARGS_DOOR_START_OPEN,
        ),
        (
            &METHOD_DOOR_START_CLOSE,
            rvas::proto::door::START_CLOSE,
            ARGS_DOOR_START_CLOSE,
        ),
        (
            &METHOD_ELEVATOR_CALL,
            rvas::proto::elevator::CALL,
            ARGS_ELEVATOR_CALL,
        ),
        (
            &METHOD_ELEVATOR_START_MOVING,
            rvas::proto::elevator::START_MOVING,
            ARGS_ELEVATOR_START_MOVING,
        ),
        (
            &METHOD_CHARACTER_TELEPORT,
            rvas::proto::character::TELEPORT,
            ARGS_CHARACTER_TELEPORT,
        ),
        (
            &METHOD_CHARACTER_SET_ACTIVE,
            rvas::proto::character::SET_ACTIVE,
            ARGS_CHARACTER_SET_ACTIVE,
        ),
        (
            &METHOD_CHARACTER_UPDATE_ANIMATOR,
            rvas::proto::character::UPDATE_ANIMATOR,
            ARGS_CHARACTER_UPDATE_ANIMATOR,
        ),
        (
            &METHOD_GAME_MANAGER_LOAD_GAME,
            rvas::proto::game_manager::LOAD_GAME,
            ARGS_GAME_MANAGER_LOAD_GAME,
        ),
        (
            &METHOD_GAME_MANAGER_GO_TO_MAIN_MENU,
            rvas::proto::game_manager::GO_TO_MAIN_MENU,
            ARGS_GAME_MANAGER_GO_TO_MAIN_MENU,
        ),
        (
            &METHOD_SESSION_SAVE_TO_DISK,
            rvas::proto::session::SAVE_TO_DISK,
            ARGS_SESSION_SAVE_TO_DISK,
        ),
        (
            &METHOD_ACTOR_GET_NAME,
            rvas::proto::actor::GET_NAME,
            ARGS_ACTOR_GET_NAME,
        ),
        (
            &METHOD_GAME_OBJECT_GET_COMPONENT,
            rvas::unity_engine::game_object::GET_COMPONENT_A2,
            ARGS_GAME_OBJECT_GET_COMPONENT,
        ),
        (
            &METHOD_RIGIDBODY_SET_IS_KINEMATIC,
            rvas::unity_engine::rigidbody::SET_IS_KINEMATIC,
            ARGS_RIGIDBODY_SET_IS_KINEMATIC,
        ),
        (
            &METHOD_ANIMATOR_SET_APPLY_ROOT_MOTION,
            rvas::unity_engine::animator::SET_APPLY_ROOT_MOTION,
            ARGS_ANIMATOR_SET_APPLY_ROOT_MOTION,
        ),
        (
            &METHOD_CHARACTER_MODEL_APPLY_MORPHS,
            rvas::proto::character_model::APPLY_CHARACTER_MORPHS,
            ARGS_CHARACTER_MODEL_APPLY_MORPHS,
        ),
        (
            &METHOD_CHARACTER_MODEL_APPLY_SKIN,
            rvas::proto::character_model::APPLY_CHARACTER_SKIN,
            ARGS_CHARACTER_MODEL_APPLY_SKIN,
        ),
        (
            &METHOD_CHARACTER_MODEL_SET_TEMPLATE,
            rvas::proto::character_model::SET_CHARACTER_TEMPLATE,
            ARGS_CHARACTER_MODEL_SET_TEMPLATE,
        ),
        (
            &METHOD_CHARACTER_MODEL_SET_MATERIAL_TINT,
            rvas::proto::character_model::SET_MATERIAL_TINT,
            ARGS_CHARACTER_MODEL_SET_MATERIAL_TINT,
        ),
        (
            &METHOD_CHARACTER_MODEL_SET_MATERIAL_ROUGHNESS,
            rvas::proto::character_model::SET_MATERIAL_ROUGHNESS,
            ARGS_CHARACTER_MODEL_SET_MATERIAL_ROUGHNESS,
        ),
        (
            &METHOD_BLEND_SHAPES_RESET_ALL,
            rvas::proto::blend_shapes_controller::RESET_ALL_BLEND_SHAPES,
            ARGS_BLEND_SHAPES_RESET_ALL,
        ),
        (
            &METHOD_CHARACTER_TEMPLATE_INIT,
            rvas::proto::character_template::INIT,
            ARGS_CHARACTER_TEMPLATE_INIT,
        ),
        (
            &METHOD_CHARACTER_DEACTIVATE_CARRIER_HANDLES,
            rvas::proto::character::DEACTIVATE_CARRIER_HANDLES,
            ARGS_CHARACTER_DEACTIVATE_CARRIER_HANDLES,
        ),
        (
            &METHOD_RENDERER_GET_SHARED_MATERIALS,
            rvas::unity_engine::renderer::GET_SHARED_MATERIALS_A1,
            ARGS_RENDERER_GET_SHARED_MATERIALS,
        ),
        (
            &METHOD_RENDERER_SET_SHARED_MATERIALS,
            rvas::unity_engine::renderer::SET_SHARED_MATERIALS,
            ARGS_RENDERER_SET_SHARED_MATERIALS,
        ),
        (
            &METHOD_ITEM_KIT_UNPACK,
            rvas::proto::item_kit::UNPACK,
            ARGS_ITEM_KIT_UNPACK,
        ),
        (
            &METHOD_ITEM_REMOVE_ITEM,
            rvas::proto::item::REMOVE_ITEM,
            ARGS_ITEM_REMOVE_ITEM,
        ),
        (
            &METHOD_ITEM_DO_DESTROY,
            rvas::proto::item::DO_DESTROY,
            ARGS_ITEM_DO_DESTROY,
        ),
        (
            &METHOD_RIGIDBODY_GET_VELOCITY,
            rvas::unity_engine::rigidbody::GET_VELOCITY,
            ARGS_RIGIDBODY_GET_VELOCITY,
        ),
        (
            &METHOD_ANIMATOR_SET_FLOAT_ID,
            rvas::unity_engine::animator::SET_FLOAT_ID,
            ARGS_ANIMATOR_SET_FLOAT_ID,
        ),
    ];

    for &(cached, rva, expected_const) in instance_checks {
        let expected_from_rva = (rva.arity as i32) - 1;
        assert_eq!(
            expected_const, expected_from_rva,
            "{}: param count constant mismatch against rva arity",
            cached.label
        );
        assert_eq!(
            cached.args_count, expected_from_rva,
            "{}: CachedMethod::args_count mismatch against rva arity",
            cached.label
        );
        assert_eq!(
            cached.method_name.last(),
            Some(&0u8),
            "{}: method_name must be NUL-terminated",
            cached.label
        );
        assert!(!cached.label.is_empty());
    }

    let static_checks: &[(&CachedMethod, MethodRva, i32)] = &[
        (
            &METHOD_OBJECT_INSTANTIATE_POS_ROT,
            rvas::unity_engine::object::INSTANTIATE_A3,
            ARGS_OBJECT_INSTANTIATE_POS_ROT,
        ),
        (
            &METHOD_OBJECT_INSTANTIATE_SINGLE,
            rvas::unity_engine::object::INSTANTIATE_A1,
            ARGS_OBJECT_INSTANTIATE_SINGLE,
        ),
        (
            &METHOD_OBJECT_DONT_DESTROY_ON_LOAD,
            rvas::unity_engine::object::DONT_DESTROY_ON_LOAD,
            ARGS_OBJECT_DONT_DESTROY_ON_LOAD,
        ),
        (
            &METHOD_OBJECT_DESTROY,
            rvas::unity_engine::object::DESTROY_A1,
            ARGS_OBJECT_DESTROY,
        ),
    ];

    for &(cached, rva, expected_const) in static_checks {
        let expected_from_rva = rva.arity as i32;
        assert_eq!(
            expected_const, expected_from_rva,
            "{}: static param count constant mismatch against rva arity",
            cached.label
        );
        assert_eq!(
            cached.args_count, expected_from_rva,
            "{}: static CachedMethod::args_count mismatch against rva arity",
            cached.label
        );
        assert_eq!(cached.method_name.last(), Some(&0u8));
    }
}

#[test]
fn door_engage_action_only_emits_when_door_is_stationary() {
    assert_eq!(
        door_engage_action_for_movement(false, DOOR_MOVEMENT_NONE),
        Some((
            DoorAction::Open {
                factor: 1.0,
                force: false,
            },
            true
        ))
    );
    assert_eq!(
        door_engage_action_for_movement(true, DOOR_MOVEMENT_NONE),
        Some((
            DoorAction::Close {
                factor: 1.0,
                force: false,
            },
            false
        ))
    );
    assert_eq!(
        door_engage_action_for_movement(false, DOOR_MOVEMENT_OPENING),
        None
    );
    assert_eq!(
        door_engage_action_for_movement(true, DOOR_MOVEMENT_OPENING),
        None
    );
    assert_eq!(
        door_engage_action_for_movement(false, DOOR_MOVEMENT_CLOSING),
        None
    );
    assert_eq!(
        door_engage_action_for_movement(true, DOOR_MOVEMENT_CLOSING),
        None
    );
}

#[test]
fn additive_deck_stream_guards_and_gravity_restore_logic() {
    // Verified GravityManager / GameManager / Actor offsets & non-ICF RVA (#400/#401).
    assert_eq!(OFFSET_GAME_MANAGER_GRAVITY_MANAGER, 0x3F0);
    assert_eq!(OFFSET_GAME_MANAGER_LOADING_SCENES, 0x488);
    assert_eq!(OFFSET_GAME_MANAGER_LOADING_GAME, 0x489);
    assert_eq!(OFFSET_ACTOR_SCENE_INDEPENDENT, 0xC9);
    assert_eq!(OFFSET_GRAVITY_MANAGER_GRAVITY, 0xA8);
    assert_eq!(OFFSET_GRAVITY_MANAGER_TARGET_GRAVITY, 0xB4);
    assert_eq!(OFFSET_GRAVITY_MANAGER_CHANGE_SPEED, 0xC0);
    assert_eq!(RVA_GRAVITY_MANAGER_REQUEST_SET_GRAVITY, 0x852290);

    // 1. All 4 additive deck-stream guards must hold simultaneously.
    let lc = 0x1D38_C190_usize;
    assert!(is_additive_deck_stream(1, true, false, false, lc, lc));
    // mode != Additive (Single = 0) -> full reload
    assert!(!is_additive_deck_stream(0, true, false, false, lc, lc));
    // Not in playable world -> full reload
    assert!(!is_additive_deck_stream(1, false, false, false, lc, lc));
    // Mid-snapshot LoadGame -> full reload
    assert!(!is_additive_deck_stream(1, true, true, false, lc, lc));
    // GameManager.loadingGame == true -> full reload
    assert!(!is_additive_deck_stream(1, true, false, true, lc, lc));
    // localChar replaced or null -> full reload
    assert!(!is_additive_deck_stream(1, true, false, false, 0, 0));
    assert!(!is_additive_deck_stream(
        1,
        true,
        false,
        false,
        lc,
        0x1EE5_3870
    ));

    // 2. Gravity delta threshold (> 0.01) & non-finite rejection.
    let g_norm = GravityState {
        gravity: NetVec3::new(0.0, -5.04, 0.0),
        target_gravity: NetVec3::new(0.0, -5.04, 0.0),
        change_speed: 1.0,
    };
    let g_tiny = GravityState {
        gravity: NetVec3::new(0.0, -5.045, 0.0),
        target_gravity: NetVec3::new(0.0, -5.04, 0.0),
        change_speed: 1.0,
    };
    let g_earth = GravityState {
        gravity: NetVec3::new(0.0, -9.81, 0.0),
        target_gravity: NetVec3::new(0.0, -9.81, 0.0),
        change_speed: 1.0,
    };
    let g_zero = GravityState {
        gravity: NetVec3::ZERO,
        target_gravity: NetVec3::ZERO,
        change_speed: 1.0,
    };
    assert!(gravity_changed_significantly(None, g_norm));
    assert!(!gravity_changed_significantly(Some(g_norm), g_tiny));
    assert!(gravity_changed_significantly(Some(g_norm), g_earth));

    // 3. 0G deck-load collapse detection restores pre-load gravity only when non-zero -> ~0G.
    assert_eq!(
        should_restore_collapsed_gravity(Some(g_norm), g_zero),
        Some(g_norm.gravity)
    );
    assert_eq!(should_restore_collapsed_gravity(Some(g_norm), g_norm), None);
    assert_eq!(should_restore_collapsed_gravity(Some(g_zero), g_zero), None);
    assert_eq!(should_restore_collapsed_gravity(None, g_zero), None);
}
