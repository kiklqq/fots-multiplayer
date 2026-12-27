use super::*;
use core::f32::consts::FRAC_PI_2;
use fots_modloader_sdk::il2cpp::{read_field, write_value_field};
use std::sync::{Mutex, OnceLock};

fn approx(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn verified_dummy_clone_rvas_and_offsets_match_re() {
    // UnityEngine.Object clone/lifecycle RVAs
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

    // CharacterModel / BlendShapesController / CharacterTemplate skin-swap RVAs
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
        rvas::proto::blend_shapes_controller::RESET_ALL_BLEND_SHAPES.rva,
        0x718580
    );
    assert!(!rvas::proto::blend_shapes_controller::RESET_ALL_BLEND_SHAPES.icf_shared);
    assert_eq!(rvas::proto::character_template::INIT.rva, 0x787AA0);
    assert!(!rvas::proto::character_template::INIT.icf_shared);

    // Character / Unity pose, carrier handle, & ItemKit RVAs
    assert_eq!(rvas::proto::character::SET_ACTIVE.rva, 0x756340);
    assert!(!rvas::proto::character::SET_ACTIVE.icf_shared);
    assert_eq!(rvas::proto::character::SET_CONTROL_MODE.rva, 0x7585F0);
    assert_eq!(rvas::proto::character::TELEPORT.rva, 0x75ED10);
    assert_eq!(rvas::proto::character::UPDATE_ANIMATOR.rva, 0x7631B0);
    assert!(!rvas::proto::character::UPDATE_ANIMATOR.icf_shared);
    assert_eq!(
        rvas::proto::character::DEACTIVATE_CARRIER_HANDLES.rva,
        0x727180
    );
    assert!(!rvas::proto::character::DEACTIVATE_CARRIER_HANDLES.icf_shared);
    assert_eq!(rvas::proto::item_kit::UNPACK.rva, 0x8142C0);
    assert!(!rvas::proto::item_kit::UNPACK.icf_shared);
    assert_eq!(rvas::unity_engine::game_object::SET_ACTIVE.rva, 0x2B21770);
    assert!(!rvas::unity_engine::game_object::SET_ACTIVE.icf_shared);
    assert_eq!(rvas::unity_engine::animator::SET_FLOAT_ID.rva, 0x2AD9B90);
    assert_eq!(rvas::unity_engine::behaviour::SET_ENABLED.rva, 0x2B1E330);
    assert_eq!(
        rvas::unity_engine::rigidbody::SET_IS_KINEMATIC.rva,
        0x2B9EAD0
    );
    assert_eq!(rvas::unity_engine::rigidbody::GET_VELOCITY.rva, 0x2B9E600);
    assert_eq!(
        rvas::unity_engine::animator::SET_APPLY_ROOT_MOTION.rva,
        0x2ADAB70
    );
    assert_eq!(RVA_BRAIN_SHUTDOWN, 0xBFBE20);
    assert_eq!(RVA_BRAIN_SET_UPDATE_MODE, 0xBFBC30);
    assert_eq!(RVA_BEHAVIOR_DISABLE_BEHAVIOR, 0xC348B0);
    assert_eq!(RVA_CHARACTER_SET_DEFAULT_AOC, 0x759040);
    assert_eq!(RVA_CHARACTER_CACHE_ANIMATED_HIP, 0x723990);
    assert_eq!(RVA_BLEND_SHAPES_REBUILD, 0x717D30);
    assert_eq!(OFFSET_BLEND_SHAPES_CHARACTER, 0x30);
    assert_eq!(OFFSET_BLEND_SHAPES_WRAPPERS, 0x38);
    assert_eq!(OFFSET_BLEND_SHAPES_SMR_BODY, 0x50);
    assert_eq!(RVA_GAME_OBJECT_GET_COMPONENTS_INTERNAL, 0x2B21470);
    assert_eq!(RVA_PUPPET_MASTER_FIX_MUSCLE_POSITIONS, 0x60ED40);
    assert_eq!(RVA_PUPPET_MASTER_TELEPORT, 0x61BCB0);
    assert_eq!(rvas::proto::character::SET_DEFAULT_AOC.rva, 0x759040);
    assert!(!rvas::proto::character::SET_DEFAULT_AOC.icf_shared);

    // Field offsets on Persistent / Actor / Character / CharacterModel
    assert_eq!(offsets::proto::game_manager::instance::IS_PLAYING, 0x311);
    assert_eq!(offsets::proto::game_manager::instance::SESSION, 0x328);
    assert_eq!(offsets::proto::game_manager::instance::LOCAL_PLAYER, 0x370);
    assert_eq!(offsets::proto::game_manager::instance::CHARACTERS, 0x390);
    assert_eq!(
        offsets::proto::game_manager::instance::LOADING_SCENES,
        0x488
    );
    assert_eq!(offsets::proto::persistent::instance::IS_PERSISTENT, 0x18);
    assert_eq!(offsets::proto::actor::instance::MANUAL_ID, 0xC8);
    assert_eq!(offsets::proto::actor::instance::SCENE_INDEPENDENT, 0xC9);
    assert_eq!(offsets::proto::actor::instance::USE, 0xEC);
    assert_eq!(offsets::proto::actor::instance::IGNORE, 0xED);
    assert_eq!(offsets::proto::actor::instance::BEHAVIOR_TREES, 0x1C8);
    assert_eq!(offsets::proto::actor::instance::BRAINS, 0x1D0);
    assert_eq!(offsets::proto::generic_controller::instance::PLAYER, 0x4C0);
    assert_eq!(
        offsets::proto::character::instance::MUST_BE_CONTROLLED_BY_PLAYER_INDEX,
        0x4C8
    );
    assert_eq!(offsets::proto::character::instance::AOC, 0xCA0);
    assert_eq!(
        offsets::proto::character::instance::ANIMATOR_CONTROLLER_IS_INSTANTIATED,
        0xCA8
    );
    assert_eq!(
        offsets::proto::character::instance::IS_CONTROLLED_BY_PLAYER,
        0xEBB
    );
    assert_eq!(
        offsets::proto::persistent::instance::CACHED_GUID_COMPONENT,
        0x70
    );
    assert_eq!(OFFSET_GUID_COMPONENT_GUID, 0x18);
    assert_eq!(OFFSET_GUID_COMPONENT_SERIALIZED_GUID, 0x28);
    assert_eq!(OFFSET_BRAIN_SLOTS, 0x68);
    assert_eq!(OFFSET_LIST_SIZE, 0x18);
    assert_eq!(OFFSET_CHARACTER_MODEL_ALLOW_CHANGING_SKIN_MATERIALS, 0x35);
    assert_eq!(CHARACTER_MODEL_RESTED_TRAITS.len(), 14);
    assert_eq!(OFFSET_TRAIT_VALUE, 0x20);
    assert_eq!(OFFSET_TRAIT_PREVIOUS_VALUE, 0x24);
    assert_eq!(OFFSET_TRAIT_FROZEN, 0x50);
    assert_eq!(offsets::proto::character::instance::CONTROL_MODE, 0x4D0);
    assert_eq!(offsets::proto::character::instance::SKIP_MOVE, 0x4D8);
    assert_eq!(
        offsets::proto::character::instance::SPEED_FACTOR_FOR_AI,
        0x5CC
    );
    assert_eq!(offsets::proto::character::instance::IS_GROUNDED, 0x65D);
    assert_eq!(offsets::proto::character::instance::STANCE, 0x660);
    assert_eq!(offsets::proto::character::instance::CHARACTER_INPUT, 0x708);
    assert_eq!(
        offsets::proto::character::instance::HORIZONTAL_MAGNITUDE_RAW,
        0x730
    );
    assert_eq!(
        offsets::proto::character::instance::HORIZONTAL_MAGNITUDE,
        0x738
    );
    assert_eq!(offsets::proto::character::instance::TURN_AMOUNT, 0x76C);
    assert_eq!(offsets::proto::character::instance::NAV_MESH_AGENT, 0x800);
    assert_eq!(offsets::proto::character::instance::ANIMATOR, 0x820);
    assert_eq!(offsets::proto::character::instance::RIGIDBODY, 0x828);
    assert_eq!(
        offsets::proto::character::instance::RAGDOLL_CONTROLLER,
        0x838
    );
    assert_eq!(
        offsets::proto::character::instance::BLEND_SHAPES_CONTROLLER,
        0x840
    );
    assert_eq!(offsets::proto::character::instance::MODEL, 0x850);
    assert_eq!(
        offsets::proto::ragdoll_controller::instance::PUPPET_MASTER,
        0x18
    );
    assert_eq!(offsets::proto::character_model::instance::TEMPLATE, 0x20);
    assert_eq!(offsets::proto::character_model::instance::BODY, 0x28);
    assert_eq!(
        offsets::proto::character::instance::ALWAYS_NEED_PUPPET,
        0xA71
    );
    assert_eq!(
        offsets::proto::character::instance::CACHED_NEED_PUPPET,
        0xA72
    );
    assert_eq!(offsets::proto::character::instance::DEBUG_GO, 0x7D0);
    assert_eq!(
        offsets::proto::character::instance::DEBUG_DESTINATION,
        0x7D8
    );
    assert_eq!(offsets::proto::character::instance::CARRIERS_DATA, 0xB38);
    assert_eq!(offsets::proto::character::instance::WAS_MOVING, 0xDA4);
    assert_eq!(
        offsets::proto::character::statics::HASH_VERTICAL_VELOCITY,
        0x08
    );
    assert_eq!(offsets::proto::util_carry_data::instance::HANDLE, 0x10);
    assert_eq!(offsets::proto::operable::instance::AVAILABLE, 0x308);
    assert_eq!(offsets::proto::character_template::instance::SEX, 0x20);
    assert_eq!(
        offsets::proto::character_template::instance::SKIN_MATERIALS,
        0x128
    );
    assert_eq!(
        offsets::proto::character_template::instance::INITIAL_ITEM_KITS,
        0x2E8
    );
    assert_eq!(offsets::proto::item::instance::DISPLAYED_ON_SCREEN, 0x3AB);
    assert_eq!(offsets::proto::item::instance::CONTENTS, 0x430);
}

#[test]
fn local_char_clone_guard_overwrites_and_restores_on_drop_and_unwind() {
    #[repr(align(8))]
    struct FakeCharBuf([u8; 0xF00]);

    let mut buf = FakeCharBuf([0u8; 0xF00]);
    let ptr = buf.0.as_mut_ptr() as *mut Il2CppObject;
    let fake_player = 0xCAFE_BABE_0000usize as *mut Il2CppObject;

    // Seed realistic localChar ("Sandy") values including PlayerManager*, live AOC flag, and player flag.
    unsafe {
        write_value_field::<u8>(ptr, offsets::proto::persistent::instance::IS_PERSISTENT, 1);
        write_value_field::<u8>(ptr, offsets::proto::actor::instance::MANUAL_ID, 1);
        write_value_field::<u8>(ptr, offsets::proto::actor::instance::USE, 1);
        write_value_field::<*mut Il2CppObject>(
            ptr,
            offsets::proto::generic_controller::instance::PLAYER,
            fake_player,
        );
        write_value_field::<i32>(
            ptr,
            offsets::proto::character::instance::MUST_BE_CONTROLLED_BY_PLAYER_INDEX,
            0,
        );
        write_value_field::<u8>(
            ptr,
            offsets::proto::character::instance::ANIMATOR_CONTROLLER_IS_INSTANTIATED,
            1,
        );
        write_value_field::<u8>(
            ptr,
            offsets::proto::character::instance::IS_CONTROLLED_BY_PLAYER,
            1,
        );
    }

    // 1. Normal RAII drop restores all 7 fields.
    {
        let _guard = unsafe { LocalCharCloneGuard::enter(ptr) }.expect("guard enter failed");
        unsafe {
            assert_eq!(
                read_field::<u8>(ptr, offsets::proto::persistent::instance::IS_PERSISTENT),
                0
            );
            assert_eq!(
                read_field::<u8>(ptr, offsets::proto::actor::instance::MANUAL_ID),
                0
            );
            assert_eq!(
                read_field::<u8>(ptr, offsets::proto::actor::instance::USE),
                0
            );
            assert!(
                read_field::<*mut Il2CppObject>(
                    ptr,
                    offsets::proto::generic_controller::instance::PLAYER
                )
                .is_null()
            );
            assert_eq!(
                read_field::<i32>(
                    ptr,
                    offsets::proto::character::instance::MUST_BE_CONTROLLED_BY_PLAYER_INDEX
                ),
                -1
            );
            assert_eq!(
                read_field::<u8>(
                    ptr,
                    offsets::proto::character::instance::ANIMATOR_CONTROLLER_IS_INSTANTIATED
                ),
                0
            );
            assert_eq!(
                read_field::<u8>(
                    ptr,
                    offsets::proto::character::instance::IS_CONTROLLED_BY_PLAYER
                ),
                0
            );
        }
    }
    unsafe {
        assert_eq!(
            read_field::<u8>(ptr, offsets::proto::persistent::instance::IS_PERSISTENT),
            1
        );
        assert_eq!(
            read_field::<u8>(ptr, offsets::proto::actor::instance::MANUAL_ID),
            1
        );
        assert_eq!(
            read_field::<u8>(ptr, offsets::proto::actor::instance::USE),
            1
        );
        assert_eq!(
            read_field::<*mut Il2CppObject>(
                ptr,
                offsets::proto::generic_controller::instance::PLAYER
            ),
            fake_player
        );
        assert_eq!(
            read_field::<i32>(
                ptr,
                offsets::proto::character::instance::MUST_BE_CONTROLLED_BY_PLAYER_INDEX
            ),
            0
        );
        assert_eq!(
            read_field::<u8>(
                ptr,
                offsets::proto::character::instance::ANIMATOR_CONTROLLER_IS_INSTANTIATED
            ),
            1
        );
        assert_eq!(
            read_field::<u8>(
                ptr,
                offsets::proto::character::instance::IS_CONTROLLED_BY_PLAYER
            ),
            1
        );
    }

    // 2. Panic unwind inside guarded scope ALSO restores all 7 fields.
    let ptr_addr = ptr as usize;
    let unwind_res = std::panic::catch_unwind(|| {
        let p = ptr_addr as *mut Il2CppObject;
        let _guard = unsafe { LocalCharCloneGuard::enter(p) }.expect("guard enter failed");
        unsafe {
            assert_eq!(
                read_field::<i32>(
                    p,
                    offsets::proto::character::instance::MUST_BE_CONTROLLED_BY_PLAYER_INDEX
                ),
                -1
            );
            assert_eq!(
                read_field::<u8>(
                    p,
                    offsets::proto::character::instance::ANIMATOR_CONTROLLER_IS_INSTANTIATED
                ),
                0
            );
        }
        panic!("simulated Instantiate failure");
    });
    assert!(unwind_res.is_err());

    unsafe {
        assert_eq!(
            read_field::<u8>(ptr, offsets::proto::persistent::instance::IS_PERSISTENT),
            1
        );
        assert_eq!(
            read_field::<u8>(ptr, offsets::proto::actor::instance::MANUAL_ID),
            1
        );
        assert_eq!(
            read_field::<u8>(ptr, offsets::proto::actor::instance::USE),
            1
        );
        assert_eq!(
            read_field::<*mut Il2CppObject>(
                ptr,
                offsets::proto::generic_controller::instance::PLAYER
            ),
            fake_player
        );
        assert_eq!(
            read_field::<i32>(
                ptr,
                offsets::proto::character::instance::MUST_BE_CONTROLLED_BY_PLAYER_INDEX
            ),
            0
        );
        assert_eq!(
            read_field::<u8>(
                ptr,
                offsets::proto::character::instance::ANIMATOR_CONTROLLER_IS_INSTANTIATED
            ),
            1
        );
        assert_eq!(
            read_field::<u8>(
                ptr,
                offsets::proto::character::instance::IS_CONTROLLED_BY_PLAYER
            ),
            1
        );
    }

    // 3. Null pointer returns Err cleanly.
    assert!(unsafe { LocalCharCloneGuard::enter(core::ptr::null_mut()) }.is_err());
}

#[test]
fn guid_component_neutralize_and_restore_clears_both_guid_and_serialized_bytes() {
    #[repr(align(8))]
    struct FakeGuidComp([u8; 0x40]);

    let mut buf = FakeGuidComp([0u8; 0x40]);
    let comp = buf.0.as_mut_ptr() as *mut Il2CppObject;
    let orig_guid: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    let fake_bytes = 0x1234_5678usize as *mut Il2CppObject;

    unsafe {
        write_value_field(comp, OFFSET_GUID_COMPONENT_GUID, orig_guid);
        write_value_field(comp, OFFSET_GUID_COMPONENT_SERIALIZED_GUID, fake_bytes);

        let saved = neutralize_guid_component(comp);
        assert_eq!(
            read_field::<[u8; 16]>(comp, OFFSET_GUID_COMPONENT_GUID),
            [0u8; 16]
        );
        assert!(
            read_field::<*mut Il2CppObject>(comp, OFFSET_GUID_COMPONENT_SERIALIZED_GUID).is_null()
        );

        restore_guid_component(&saved);
        assert_eq!(
            read_field::<[u8; 16]>(comp, OFFSET_GUID_COMPONENT_GUID),
            orig_guid
        );
        assert_eq!(
            read_field::<*mut Il2CppObject>(comp, OFFSET_GUID_COMPONENT_SERIALIZED_GUID),
            fake_bytes
        );
    }
}

#[test]
fn brain_slots_neutralize_and_restore_zeroes_list_size_and_restores_cleanly() {
    #[repr(align(8))]
    struct FakeBrain([u8; 0x80]);
    #[repr(align(8))]
    struct FakeList([u8; 0x28]);

    let mut brain_buf = FakeBrain([0u8; 0x80]);
    let mut list_buf = FakeList([0u8; 0x28]);
    let brain = brain_buf.0.as_mut_ptr() as *mut Il2CppObject;
    let list = list_buf.0.as_mut_ptr() as *mut Il2CppObject;

    unsafe {
        write_value_field(brain, OFFSET_BRAIN_SLOTS, list);
        write_value_field::<i32>(list, OFFSET_LIST_SIZE, 4);

        let saved = neutralize_brain_slots(brain).expect("expected Some(SavedBrainSlots)");
        assert_eq!(saved.saved_size, 4);
        assert_eq!(read_field::<i32>(list, OFFSET_LIST_SIZE), 0);
        // Backing list pointer stays intact on source Brain.
        assert_eq!(
            read_field::<*mut Il2CppObject>(brain, OFFSET_BRAIN_SLOTS),
            list
        );

        restore_brain_slots(&saved);
        assert_eq!(read_field::<i32>(list, OFFSET_LIST_SIZE), 4);
        assert!(neutralize_brain_slots(core::ptr::null_mut()).is_none());
    }
}

#[test]
fn cloned_model_traits_reset_to_rested_and_frozen_with_aliasing_guard() {
    #[repr(align(8))]
    struct FakeModel([u8; 0x120]);
    #[repr(align(8))]
    struct FakeTrait([u8; 0x68]);

    let mut model_buf = FakeModel([0u8; 0x120]);
    let model = model_buf.0.as_mut_ptr() as *mut Il2CppObject;
    let mut trait_bufs: Vec<FakeTrait> = (0..CHARACTER_MODEL_RESTED_TRAITS.len())
        .map(|_| FakeTrait([0u8; 0x68]))
        .collect();

    unsafe {
        // Seed exhausted/excited trait values (stamina=0.0, pleasure=0.9, orgasm=0.8, frozen=0).
        for (i, &(off, _)) in CHARACTER_MODEL_RESTED_TRAITS.iter().enumerate() {
            let t_ptr = trait_bufs[i].0.as_mut_ptr() as *mut Il2CppObject;
            write_value_field::<f32>(t_ptr, OFFSET_TRAIT_VALUE, 0.0);
            write_value_field::<f32>(t_ptr, OFFSET_TRAIT_PREVIOUS_VALUE, 0.0);
            write_value_field::<u8>(t_ptr, OFFSET_TRAIT_FROZEN, 0);
            write_value_field(model, off, t_ptr);
        }

        // Aliasing local_model MUST refuse all writes.
        assert_eq!(reset_cloned_model_traits_to_rested(model, model), 0);
        let stamina_ptr = trait_bufs[3].0.as_mut_ptr() as *mut Il2CppObject;
        assert_eq!(read_field::<f32>(stamina_ptr, OFFSET_TRAIT_VALUE), 0.0);

        // Distinct local_model resets & freezes all 11 traits cleanly.
        let fake_local_model = 0x9999_0000usize as *mut Il2CppObject;
        let updated = reset_cloned_model_traits_to_rested(model, fake_local_model);
        assert_eq!(updated, CHARACTER_MODEL_RESTED_TRAITS.len());

        for (i, &(_, expected_val)) in CHARACTER_MODEL_RESTED_TRAITS.iter().enumerate() {
            let t_ptr = trait_bufs[i].0.as_mut_ptr() as *mut Il2CppObject;
            assert!(approx(
                read_field::<f32>(t_ptr, OFFSET_TRAIT_VALUE),
                expected_val,
                1e-6
            ));
            assert!(approx(
                read_field::<f32>(t_ptr, OFFSET_TRAIT_PREVIOUS_VALUE),
                expected_val,
                1e-6
            ));
            assert_eq!(read_field::<u8>(t_ptr, OFFSET_TRAIT_FROZEN), 1);
        }
    }
}

#[test]
fn cloned_dummy_item_strip_predicate_strips_visible_items_and_keeps_hidden_hair() {
    // Visible clothes, underwear, footwear, restraints, keys -> stripped on freshly cloned dummy.
    assert!(should_strip_cloned_dummy_item(true));
    // Hidden hair/eyebrows/eyelashes/body sub-meshes -> preserved (swapped separately by skin.rs).
    assert!(!should_strip_cloned_dummy_item(false));
}

static DESTROYED_ROOTS: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();

fn destroyed_roots() -> &'static Mutex<Vec<usize>> {
    DESTROYED_ROOTS.get_or_init(|| Mutex::new(Vec::new()))
}

unsafe fn mock_destroy_root(root_go: *mut Il2CppObject) {
    destroyed_roots()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(root_go as usize);
}

#[test]
fn remote_avatar_registry_destroys_cloned_root_go_on_unbind_clear_and_drop() {
    destroyed_roots()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();

    let char_1 = 0x1000_1110usize;
    let root_1 = 0x2000_1110usize;
    let char_2 = 0x1000_2220usize;
    let root_2 = 0x2000_2220usize;
    let char_3 = 0x1000_3330usize;
    let root_3 = 0x2000_3330usize;

    {
        let mut reg = RemoteAvatarRegistry::with_destroy_fn(mock_destroy_root);
        reg.insert_test_slot(
            2,
            RemoteAvatarSlot {
                char_gc_handle: None,
                root_go_gc_handle: None,
                char_raw_ptr: char_1,
                root_go_raw_ptr: root_1,
                preset_name: "Isabelle".to_string(),
                last_pos: NetVec3::ZERO,
                last_yaw: None,
                last_control_mode: Some(0),
                smoother: RemoteAnimatorSmoother::new(),
            },
        );
        reg.insert_test_slot(
            3,
            RemoteAvatarSlot {
                char_gc_handle: None,
                root_go_gc_handle: None,
                char_raw_ptr: char_2,
                root_go_raw_ptr: root_2,
                preset_name: "Virginia".to_string(),
                last_pos: NetVec3::ZERO,
                last_yaw: None,
                last_control_mode: Some(0),
                smoother: RemoteAnimatorSmoother::new(),
            },
        );

        assert!(reg.has_avatar(2));
        assert!(is_protected_avatar_ptr(char_1 as *mut Il2CppObject));

        // 1. unbind_peer destroys peer #2's cloneRootGo and unregisters protection.
        reg.unbind_peer(2);
        assert!(!reg.has_avatar(2));
        assert!(!is_protected_avatar_ptr(char_1 as *mut Il2CppObject));
        assert!(reg.has_avatar(3));

        // 2. clear() destroys remaining peer #3's cloneRootGo.
        reg.clear();
        assert!(!reg.has_avatar(3));
        assert!(!is_protected_avatar_ptr(char_2 as *mut Il2CppObject));

        // 3. Drop destroys peer #4's cloneRootGo automatically.
        reg.insert_test_slot(
            4,
            RemoteAvatarSlot {
                char_gc_handle: None,
                root_go_gc_handle: None,
                char_raw_ptr: char_3,
                root_go_raw_ptr: root_3,
                preset_name: "Mina".to_string(),
                last_pos: NetVec3::ZERO,
                last_yaw: None,
                last_control_mode: Some(0),
                smoother: RemoteAnimatorSmoother::new(),
            },
        );
    }

    assert!(!is_protected_avatar_ptr(char_3 as *mut Il2CppObject));
    let destroyed = destroyed_roots()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    assert_eq!(destroyed, vec![root_1, root_2, root_3]);
}

#[test]
fn local_input_velocity_to_character_space_and_yaw_turn() {
    let fwd = compute_local_animator_input(
        NetVec3::new(0.0, 0.0, 3.5),
        NetQuat::IDENTITY,
        Some(0.0),
        0.016,
    );
    assert!(approx(fwd.character_input.x, 0.0, 1e-4));
    assert!(approx(fwd.character_input.z, 1.0, 1e-4));
    assert!(approx(fwd.horizontal_magnitude, 1.0, 1e-4));
    assert!(approx(fwd.turn_amount, 0.0, 1e-4));

    let half = FRAC_PI_2 * 0.5;
    let rot_90 = NetQuat::new(0.0, half.sin(), 0.0, half.cos());
    let turned_fwd =
        compute_local_animator_input(NetVec3::new(1.75, 0.0, 0.0), rot_90, Some(FRAC_PI_2), 0.02);
    assert!(approx(turned_fwd.character_input.x, 0.0, 1e-4));
    assert!(approx(turned_fwd.character_input.z, 0.5, 1e-4));
    assert!(approx(turned_fwd.horizontal_magnitude, 0.5, 1e-4));

    let strafe_right =
        compute_local_animator_input(NetVec3::new(0.0, 0.0, -3.5), rot_90, Some(FRAC_PI_2), 0.02);
    assert!(approx(strafe_right.character_input.x, 1.0, 1e-4));
    assert!(approx(strafe_right.character_input.z, 0.0, 1e-4));

    let idle = compute_local_animator_input(
        NetVec3::new(0.01, 0.0, 0.02),
        NetQuat::IDENTITY,
        Some(0.0),
        0.016,
    );
    assert_eq!(idle.character_input, NetVec3::ZERO);
    assert_eq!(idle.horizontal_magnitude, 0.0);

    let q_past_pi = NetQuat::new(0.0, (-3.04f32 * 0.5).sin(), 0.0, (-3.04f32 * 0.5).cos());
    let turn_wrap = compute_local_animator_input(NetVec3::ZERO, q_past_pi, Some(3.04), 0.1);
    assert!(
        turn_wrap.turn_amount > 0.5 && turn_wrap.turn_amount <= 1.0,
        "expected smooth positive wrapped turn_amount, got {}",
        turn_wrap.turn_amount
    );

    let spawn = compute_right_offset_spawn(NetVec3::new(10.0, 1.0, 20.0), NetQuat::IDENTITY, 1.2);
    assert!(approx(spawn.x, 11.2, 1e-4));
    assert!(approx(spawn.y, 1.0, 1e-4));
    assert!(approx(spawn.z, 20.0, 1e-4));

    let spawn_rot = compute_right_offset_spawn(NetVec3::new(10.0, 1.0, 20.0), rot_90, 1.2);
    assert!(approx(spawn_rot.x, 10.0, 1e-4));
    assert!(approx(spawn_rot.y, 1.0, 1e-4));
    assert!(approx(spawn_rot.z, 18.8, 1e-4));
}

#[test]
fn protected_avatar_ptr_registry_add_remove() {
    let fake = 0xDEAD_BEEF_1000usize as *mut Il2CppObject;
    assert!(!is_protected_avatar_ptr(fake));
    register_protected_ptr(fake as usize);
    assert!(is_protected_avatar_ptr(fake));
    unregister_protected_ptr(fake as usize);
    assert!(!is_protected_avatar_ptr(fake));
}

#[test]
fn nickname_overrides_set_update_remove_clear_and_fast_path_counter() {
    let overrides = NicknameOverrides::new();
    let ptr_a = 0x1111_0000usize;
    let ptr_b = 0x2222_0000usize;

    assert!(overrides.is_empty());
    assert_eq!(overrides.count(), 0);
    assert_eq!(overrides.override_text_for(ptr_a), None);
    assert_eq!(overrides.lookup_il2cpp_str(ptr_a), None);

    overrides.set(0, "Ignored");
    overrides.set(ptr_a, "   ");
    assert_eq!(overrides.count(), 0);

    overrides.set(ptr_a, "  Captain  ");
    overrides.set(ptr_b, "Engineer");
    assert_eq!(overrides.count(), 2);
    assert!(!overrides.is_empty());
    assert_eq!(
        overrides.override_text_for(ptr_a).as_deref(),
        Some("Captain")
    );
    assert_eq!(
        overrides.override_text_for(ptr_b).as_deref(),
        Some("Engineer")
    );
    assert_eq!(overrides.lookup_il2cpp_str(ptr_a), None);

    overrides.set(ptr_a, "Captain");
    assert_eq!(overrides.count(), 2);
    overrides.set(ptr_a, "Commander");
    assert_eq!(overrides.count(), 2);
    assert_eq!(
        overrides.override_text_for(ptr_a).as_deref(),
        Some("Commander")
    );

    overrides.set(ptr_a, "  ");
    assert_eq!(overrides.count(), 1);
    assert_eq!(overrides.override_text_for(ptr_a), None);
    assert_eq!(
        overrides.override_text_for(ptr_b).as_deref(),
        Some("Engineer")
    );

    assert!(!overrides.remove(ptr_a));
    assert!(overrides.remove(ptr_b));
    assert_eq!(overrides.count(), 0);
    assert!(overrides.is_empty());

    overrides.set(ptr_a, "Host");
    overrides.set(ptr_b, "Guest");
    assert_eq!(overrides.count(), 2);
    overrides.clear();
    assert_eq!(overrides.count(), 0);
    assert!(overrides.is_empty());
    assert_eq!(overrides.override_text_for(ptr_a), None);
    assert_eq!(overrides.override_text_for(ptr_b), None);
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn verified_speed_multiplier_and_animator_layer_constants_match_re() {
    assert_eq!(RVA_CHARACTER_RECALCULATE_CACHED_SPEED_MULTIPLIERS, 0x748D80);
    assert_eq!(OFFSET_CHARACTER_CACHED_STANDING_SPEED_MULTIPLIERS, 0x5A8);
    assert_eq!(OFFSET_CHARACTER_CACHED_CROUCH_SPEED_MULTIPLIERS, 0x5B0);
    assert_eq!(OFFSET_CHARACTER_CACHED_PRONE_SPEED_MULTIPLIERS, 0x5B8);
    assert_eq!(OFFSET_CHARACTER_BASE_ANIMATOR_LAYER_INDEX, 0xDB4);
    assert_eq!(OFFSET_CHARACTER_RAGDOLL_ANIMATOR_LAYER_INDEX, 0xDB8);
    assert_eq!(
        CHARACTER_ANIMATOR_LAYER_OFFSETS[0],
        OFFSET_CHARACTER_BASE_ANIMATOR_LAYER_INDEX
    );
    assert_eq!(
        CHARACTER_ANIMATOR_LAYER_OFFSETS[1],
        OFFSET_CHARACTER_RAGDOLL_ANIMATOR_LAYER_INDEX
    );

    // `#400`/`#402`: `mark_item_scene_independent_raw` stamps `Actor.sceneIndependent (+0xC9) = 1`.
    let mut item_buf = [0u8; 0x100];
    unsafe {
        assert!(!mark_item_scene_independent_raw(core::ptr::null_mut()));
        assert!(mark_item_scene_independent_raw(
            item_buf.as_mut_ptr().cast::<Il2CppObject>()
        ));
    }
    assert_eq!(
        item_buf[offsets::proto::actor::instance::SCENE_INDEPENDENT],
        1
    );
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn mp_character_voice_mute_flag_speech_filter_and_audio_rvas() {
    assert_eq!(RVA_AUDIO_SOURCE_SET_MUTE, 0x2AE0F00);
    assert_eq!(RVA_AUDIO_SOURCE_STOP, 0x2AE07D0);
    assert_eq!(OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION, 0x1A8);
    assert_eq!(OFFSET_CHARACTER_AUDIO_SOURCE_BREATHING, 0x938);

    // Vanilla dialogue voice-over (`node_full_name` non-empty) is blocked when muted;
    // text-only MP RP chat & vitals bubbles (`node_full_name` empty) remain visible!
    assert!(should_block_remote_speech_for_voice_mute(
        true,
        "Sandy/Hurt_01"
    ));
    assert!(!should_block_remote_speech_for_voice_mute(
        false,
        "Sandy/Hurt_01"
    ));
    assert!(!should_block_remote_speech_for_voice_mute(true, ""));
    assert!(!should_block_remote_speech_for_voice_mute(true, "   "));

    set_character_voices_muted(true);
    assert!(are_character_voices_muted());
    set_character_voices_muted(false);
    assert!(!are_character_voices_muted());

    // `#417`/`#419`: verified `MagicaCloth.MagicaMeshCloth` TypeMeta.
    assert_eq!(TYPE_MAGICA_MESH_CLOTH.assembly, "MagicaCloth.dll");
    assert_eq!(TYPE_MAGICA_MESH_CLOTH.namespace, "MagicaCloth");
    assert_eq!(TYPE_MAGICA_MESH_CLOTH.name, "MagicaMeshCloth");
    assert_eq!(TYPE_MAGICA_MESH_CLOTH.typedef_index, 11996);

    // `#430` / `#530` / `#531`: verified `Proto.Character.Attitude`, `SubToggle` override from
    // Dominant/Casual, `containedAttachments (+0x448)`, and `OverrideArms` fade-out preservation.
    assert_eq!(OFFSET_CHARACTER_ATTITUDE, 0x668);
    assert_eq!(OFFSET_ITEM_CONTAINED_ATTACHMENTS, 0x448);
    assert_eq!(RVA_CHARACTER_SET_ATTITUDE, 0x756FB0);
    assert_eq!(normalize_character_attitude(100), 100);
    assert_eq!(normalize_character_attitude(200), 200);
    assert_eq!(normalize_character_attitude(300), 300);
    assert_eq!(normalize_character_attitude(0), 200);
    assert_eq!(resolve_effective_character_attitude(300, true), 100);
    assert_eq!(resolve_effective_character_attitude(200, true), 100);
    assert_eq!(resolve_effective_character_attitude(300, false), 300);
    assert_eq!(resolve_effective_character_attitude(200, false), 200);

    // Without an active override, Shift release cleanly fades down to 0.0.
    assert_eq!(
        resolve_override_arms_layer_weight(0.05, 1.0, false),
        Some(0.05)
    );
    assert_eq!(
        resolve_override_arms_layer_weight(0.0, 0.5, false),
        Some(0.0)
    );
    // With an active attitude/carry/restraint override, fade-out never lowers below current weight,
    // while Shift press (> current) can still raise it to 1.0.
    assert_eq!(resolve_override_arms_layer_weight(0.05, 1.0, true), None);
    assert_eq!(resolve_override_arms_layer_weight(0.0, 0.8, true), None);
    assert_eq!(
        resolve_override_arms_layer_weight(1.0, 0.6, true),
        Some(1.0)
    );
}

fn wear_leaf(label: &str, param: &str, priority: i32) -> WearMenuNode {
    WearMenuNode::Leaf(WearOptionSpec {
        label: label.into(),
        params: vec![param.into()],
        priority,
    })
}

fn wear_group(label: &str, priority: i32, children: Vec<WearMenuNode>) -> WearMenuNode {
    WearMenuNode::Group {
        label: label.into(),
        priority,
        children,
    }
}

fn collect_all_leaf_params(nodes: &[WearMenuNode], out: &mut Vec<String>) {
    for n in nodes {
        match n {
            WearMenuNode::Leaf(s) => out.extend(s.params.iter().cloned()),
            WearMenuNode::Group { children, .. } => collect_all_leaf_params(children, out),
        }
    }
}

fn assert_all_rings_within_cap(nodes: &[WearMenuNode], cap: usize) {
    assert!(nodes.len() <= cap, "ring len {} > cap {cap}", nodes.len());
    for n in nodes {
        if let WearMenuNode::Group { children, .. } = n {
            assert!(!children.is_empty());
            assert_all_rings_within_cap(children, cap);
        }
    }
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn equip_submenu_constants_filter_dedup_and_root_label() {
    assert_eq!(MP_CMD_EQUIP_HELD_OPT, "mp_equip_held_opt");
    assert_eq!(EQUIP_SUBMENU_POOL_SIZE, 8);
    assert_eq!(EQUIP_SUBMENU_INITIAL_NODES, 16);
    assert_eq!(EQUIP_SUBMENU_MAX_NODES, 64);
    assert_eq!(OFFSET_OP_TMPL_ICON, 0x28);

    let raw = vec![
        WearOptionSpec {
            label: "Hold in hand".into(),
            params: vec!["right_hand".into()],
            priority: 10,
        },
        WearOptionSpec {
            label: "Store in bag".into(),
            params: vec!["store".into()],
            priority: 5,
        },
        WearOptionSpec {
            label: "  Tie wrists behind back ".into(),
            params: vec!["wrists_back".into()],
            priority: 20,
        },
        WearOptionSpec {
            label: "tie wrists behind back".into(),
            params: vec!["WRISTS_BACK".into()],
            priority: 15,
        },
        WearOptionSpec {
            label: "Tie wrists in front".into(),
            params: vec!["wrists_front".into()],
            priority: 18,
        },
        WearOptionSpec {
            label: "   ".into(),
            params: vec!["ankles".into()],
            priority: 12,
        },
    ];

    let filtered = filter_and_dedup_wear_options(raw, EQUIP_SUBMENU_POOL_SIZE);
    assert_eq!(filtered.len(), 3);
    assert_eq!(filtered[0].label, "Tie wrists behind back");
    assert_eq!(filtered[0].params, vec!["wrists_back"]);
    assert_eq!(filtered[1].label, "Tie wrists in front");
    assert_eq!(filtered[2].label, "ankles");
    assert_eq!(filtered[2].params, vec!["ankles"]);

    let many: Vec<WearOptionSpec> = (0..12)
        .map(|i| WearOptionSpec {
            label: format!("Mode {i}"),
            params: vec![format!("slot_{i}")],
            priority: i,
        })
        .collect();
    assert_eq!(
        filter_and_dedup_wear_options(many, EQUIP_SUBMENU_POOL_SIZE).len(),
        8
    );

    assert_eq!(
        format_equip_submenu_root_label(Some("Rope(Clone)")),
        "Put on Rope"
    );
    assert_eq!(format_equip_submenu_root_label(Some("   ")), "Put on");
    assert_eq!(format_equip_submenu_root_label(None), "Put on");

    assert!(is_excluded_device_wearable_name("Sci-Fi Handlight(Clone)"));
    assert!(is_excluded_device_wearable_name("drive_spinning_orbit"));
    assert!(!is_excluded_device_wearable_name("dru_larus_1(Clone)"));
    assert!(!is_excluded_device_wearable_name(
        "tape_player_robert_on_sirens"
    ));
    assert!(!is_excluded_device_wearable_name("armbinder(Clone)"));
    assert!(!is_excluded_device_wearable_name("chaincollar"));
}

#[test]
fn nested_wear_menu_tree_preserves_rope_hierarchy_prunes_collapses_and_paginates() {
    let raw_rope = vec![
        wear_group(
            "Hold / Store",
            50,
            vec![
                wear_leaf("Hold in right hand", "rhand", 10),
                wear_leaf("Store in pocket", "store", 5),
            ],
        ),
        wear_group(
            "Wear...",
            40,
            vec![
                wear_group(
                    "Wear on arms...",
                    30,
                    vec![
                        wear_leaf("Wrists behind back", "wrists_back", 20),
                        wear_leaf("wrists behind back", "WRISTS_BACK", 19),
                        wear_group(
                            "Advanced elbows...",
                            15,
                            vec![
                                wear_leaf("Box tie", "box_tie", 14),
                                wear_leaf("Strict elbows", "elbows_strict", 13),
                            ],
                        ),
                    ],
                ),
                wear_group(
                    "Wear on legs...",
                    25,
                    vec![
                        wear_leaf("Ankles together", "ankles", 20),
                        wear_leaf("Hogtie", "hogtie", 18),
                    ],
                ),
                wear_group(
                    "Single wrapper",
                    10,
                    vec![wear_leaf("Waist harness", "waist", 9)],
                ),
            ],
        ),
    ];

    let normalized = normalize_wear_menu_tree(raw_rope, EQUIP_SUBMENU_POOL_SIZE);
    assert_eq!(normalized.len(), 3);
    match &normalized[0] {
        WearMenuNode::Group {
            label, children, ..
        } => {
            assert_eq!(label, "Wear on arms...");
            assert_eq!(children.len(), 2);
            assert!(matches!(
                &children[1],
                WearMenuNode::Group { label, children, .. }
                if label == "Advanced elbows..." && children.len() == 2
            ));
        }
        other => panic!("expected arms group, got {other:?}"),
    }
    assert!(matches!(
        &normalized[1],
        WearMenuNode::Group { label, children, .. }
        if label == "Wear on legs..." && children.len() == 2
    ));
    assert!(matches!(
        &normalized[2],
        WearMenuNode::Leaf(spec) if spec.label == "Waist harness" && spec.params == vec!["waist"]
    ));
    assert_eq!(count_wear_menu_nodes(&normalized), 9);

    let many: Vec<WearMenuNode> = (0..17)
        .map(|i| wear_leaf(&format!("Tie {i}"), &format!("tie_{i}"), 100 - i))
        .collect();
    let paginated = normalize_wear_menu_tree(many, EQUIP_SUBMENU_POOL_SIZE);
    assert_all_rings_within_cap(&paginated, EQUIP_SUBMENU_POOL_SIZE);
    assert_eq!(paginated.len(), 8);
    assert!(matches!(
        paginated.last(),
        Some(WearMenuNode::Group { label, children, .. })
        if label == EQUIP_SUBMENU_MORE_LABEL && children.len() == 8
    ));
    let mut all_params = Vec::new();
    collect_all_leaf_params(&paginated, &mut all_params);
    assert_eq!(all_params.len(), 17);
    assert_eq!(all_params[0], "tie_0");
    assert_eq!(all_params[16], "tie_16");
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn devices_prefabs_rvas_vibe_clamping_and_injector_ramps() {
    use crate::avatar::devices::*;
    use crate::protocol::InjectorMode;

    assert_eq!(TYPE_ITEM_EGG.typedef_index, 2268);
    assert_eq!(TYPE_ITEM_ZAPPER.typedef_index, 2295);
    assert_eq!(TYPE_PROTO_TRAIT.typedef_index, 2783);
    assert_eq!(OFFSET_ITEM_CURRENT_LOCATION, 0x418);
    assert_eq!(ITEM_LOCATION_WORN, 1);
    assert_eq!(OFFSET_ITEM_EXTENSIONS, 0x438);
    assert_eq!(OFFSET_ITEM_ATTACHMENT, 0x440);
    assert_eq!(OFFSET_ATTACHMENT_ACTIVE, 0x10);
    assert_eq!(OFFSET_ATTACHMENT_FORMS, 0x38);
    assert_eq!(OFFSET_ITEM_EXTENSION_ITEM, 0x30);
    assert_eq!(OFFSET_ITEM_EGG_AUDIO_SOURCE_VIBRATE, 0x50);
    assert_eq!(OFFSET_ITEM_EGG_VIBRATE_SPEED_FACTOR, 0x68);
    assert_eq!(OFFSET_ITEM_EGG_VIBRATE_STRENGTH_FACTOR, 0x6C);
    assert_eq!(OFFSET_ITEM_EGG_VIBRATE_TIME, 0x70);
    assert_eq!(OFFSET_ITEM_EGG_STIM_INFLATED, 0x74);
    assert_eq!(OFFSET_ITEM_EGG_STIM_DEFLATED, 0x78);
    assert_eq!(OFFSET_ITEM_EGG_CURRENT_VIBRATION_INDEX, 0x80);
    assert_eq!(OFFSET_ITEM_EGG_MAX_PLEASURE, 0xBC);
    assert_eq!(OFFSET_ITEM_EGG_PATTERNS, 0xC8);
    assert_eq!(OFFSET_ITEM_EGG_VIBRATE_MASTER_FACTOR, 0xD0);
    assert_eq!(OFFSET_ITEM_ZAPPER_SHORT_EFFECTS, 0x60);
    assert_eq!(OFFSET_ITEM_ZAPPER_LONG_EFFECTS, 0x68);
    assert_eq!(OFFSET_ITEM_ZAPPER_AUDIO_SOURCE, 0x70);
    assert_eq!(OFFSET_ITEM_ZAPPER_PERIOD, 0x78);
    assert_eq!(OFFSET_ITEM_ZAPPER_IS_ZAPPING, 0xE0);
    assert_eq!(RVA_ITEM_IS_WORN, 0x7E94C0);
    assert_eq!(RVA_ITEM_REGISTER, 0x7EF310);
    assert_eq!(RVA_ITEM_EXTENSION_GET_WEARER, 0x810D20);
    assert_eq!(RVA_ITEM_ZAPPER_GET_EFFECT, 0x84AD80);
    assert_eq!(RVA_ITEM_ZAPPER_DAMAGE, 0x84A950);

    let (inf4, def4, str4) = compute_vibe_egg_params(0.5, 0.1, DEFAULT_VIBE_STIM_MULTIPLIER);
    assert!((inf4 - 2.0).abs() < 1e-5);
    assert!((def4 - 1.0).abs() < 1e-5);
    assert!((0.8..=1.35).contains(&str4));
    let (inf8, _, str8) = compute_vibe_egg_params(1.0, 1.0, 20.0);
    assert!((inf8 - 8.0).abs() < 1e-5);
    assert!((str8 - 1.35).abs() < 1e-5);

    // `#581`/`#583`: preserve sustained duration whenever `has_long_effects == true` (even on inactive GOs).
    assert_eq!(resolve_zapper_effective_duration(1.0, false), 0.0);
    assert_eq!(resolve_zapper_effective_duration(0.0, true), 0.0);
    assert!((resolve_zapper_effective_duration(0.1, true) - 0.2).abs() < 1e-5);
    assert!((resolve_zapper_effective_duration(1.5, true) - 1.5).abs() < 1e-5);
    assert!((resolve_zapper_effective_duration(9.0, true) - 4.0).abs() < 1e-5);

    // ActiveLocalShockTimer periodic damage stepping & guaranteed stop at expiry.
    let mut shock = ActiveLocalShockTimer::new(0.85, 0.6, 0.25);
    assert_eq!(
        shock.step(0.1),
        ShockTickOutput {
            damage_ticks: 0,
            finished: false
        }
    );
    assert_eq!(
        shock.step(0.2),
        ShockTickOutput {
            damage_ticks: 1,
            finished: false
        }
    );
    assert_eq!(
        shock.step(0.2),
        ShockTickOutput {
            damage_ticks: 1,
            finished: false
        }
    );
    let fin = shock.step(0.2);
    assert!(fin.finished && shock.remaining_secs == 0.0);

    // `#598`: ItemEgg shock deltas, health floor (0.15), face expression tier, and verified RVAs.
    assert_eq!(RVA_CHARACTER_START_BODY_EXPRESSION, 0x75BE90);
    assert_eq!(RVA_CHARACTER_STOP_BODY_EXPRESSION, 0x75DFD0);
    assert_eq!(RVA_CHARACTER_PLAY_DAMAGE_SOUND, 0x745890);
    assert_eq!(RVA_CHARACTER_PLAY_DAMAGE_COMMENT, 0x745430);
    let low_egg = compute_egg_shock_deltas(0.35, 0.8);
    assert_eq!(low_egg.face_expression, "pain");
    assert!((low_egg.comfort_delta + 0.042).abs() < 1e-5);
    assert!((low_egg.health_min_limit - 0.15).abs() < 1e-5);
    let high_egg = compute_egg_shock_deltas(0.85, 2.0);
    assert_eq!(high_egg.face_expression, "scream");
    assert!((high_egg.stamina_delta + 0.085).abs() < 1e-5);
    assert!((high_egg.health_delta + 0.0255).abs() < 1e-5);
    assert_eq!(RVA_ITEM_GET_CONTENTS, 0x7E5740);
    assert_eq!(RVA_ITEM_EGG_SET_VIBRATION_PATTERN, 0x8105F0);
    assert_eq!(RVA_ITEM_EGG_INFLATE, 0x80F8D0);
    assert_eq!(RVA_ITEM_ZAPPER_ZAP, 0x84BEA0);
    assert_eq!(RVA_ITEM_ZAPPER_STOP_ZAP, 0x84BCD0);
    assert_eq!(RVA_TRAIT_MODIFY, 0x8F8780);
    assert_eq!(RVA_TRAIT_SET_VALUE, 0x8F8E80);
    assert_eq!(RVA_CHARACTER_MODEL_STIMULATE, 0x77CB70);

    assert!(is_bio_injector_prefab("Sci-Fi Handlight"));
    assert!(is_bio_injector_prefab("sci-fi handlight(Clone)"));
    assert!(is_bio_injector_prefab("drive_spinning_orbit"));
    assert!(!is_bio_injector_prefab("dru_larus_1"));

    assert_eq!(clamp_vibe_pattern_index(-1, 4), -1);
    assert_eq!(clamp_vibe_pattern_index(-5, 4), -1);
    assert_eq!(clamp_vibe_pattern_index(0, 0), -1);
    assert_eq!(clamp_vibe_pattern_index(0, 3), 0);
    assert_eq!(clamp_vibe_pattern_index(2, 3), 2);
    assert_eq!(clamp_vibe_pattern_index(9, 3), 2);

    // Continuous slider intensity action (`#577`): <= 0.05 turns OFF, > 0.05 from OFF auto-starts Pat 1 (0).
    assert_eq!(resolve_vibe_strength_action(0.0, 1), (true, None, 0.0));
    assert_eq!(resolve_vibe_strength_action(0.05, 0), (true, None, 0.0));
    assert_eq!(resolve_vibe_strength_action(2.5, -1), (false, Some(0), 2.5));
    assert_eq!(resolve_vibe_strength_action(3.0, 2), (false, None, 3.0));

    let mut fx = ActiveInjectorEffects::new();
    assert!(!fx.is_active());
    fx.trigger(InjectorMode::Sedative);
    assert!(fx.is_active());
    let s1 = fx.step(0.2);
    assert!(s1.stamina_delta < 0.0 && s1.focus_delta < 0.0);
    assert_eq!(s1.stimulate_amount, 0.0);

    fx.trigger(InjectorMode::Stimulant);
    assert!(!fx.is_active());

    fx.trigger(InjectorMode::Aphrodisiac);
    let mut shine_fired = false;
    for _ in 0..8 {
        let o = fx.step(0.25);
        assert!(o.stimulate_amount > 0.0 && o.sweat_delta > 0.0);
        if o.update_skin_shine {
            shine_fired = true;
        }
    }
    assert!(shine_fired);
    fx.clear();
    assert!(!fx.is_active());
}
