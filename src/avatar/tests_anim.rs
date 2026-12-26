use super::*;

fn approx(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

#[test]
fn skin_material_padding_and_human_hair_filters() {
    assert_eq!(pad_skin_materials_len(17, 18), 18);
    assert_eq!(pad_skin_materials_len(18, 18), 18);
    assert_eq!(pad_skin_materials_len(0, 18), 18);
    assert_eq!(pad_skin_materials_len(19, 18), 19);

    assert!(is_compatible_template_sex(0, Some(0)));
    assert!(!is_compatible_template_sex(1, Some(0)));
    assert!(is_compatible_template_sex(-1, Some(0)));
    assert!(is_compatible_template_sex(0, None));

    assert!(is_cloned_template_name("Kate(Clone)"));
    assert!(is_cloned_template_name("natalie(clone)"));
    assert!(!is_cloned_template_name("Sandy"));
    assert_eq!(strip_clone_suffix("Sandy(Clone)"), "Sandy");
    assert_eq!(strip_clone_suffix("  Kate (Clone) "), "Kate");
    assert_eq!(strip_clone_suffix("Virginia"), "Virginia");

    for ok in [
        "Sandy", "Virginia", "Kate", "Jenny", "Natalie", "Mina", "Laura", "Gail", "Isabelle",
    ] {
        assert!(
            is_compatible_human_preset_name(ok),
            "{ok} should be allowed"
        );
    }
    for bad in [
        "Monica7N",
        "P_Monica7N",
        "Bart",
        "P_Bart",
        "DAL",
        "Dave",
        "Frank",
        "Robert",
        "WorkerBot",
    ] {
        assert!(
            !is_compatible_human_preset_name(bad),
            "{bad} should be excluded"
        );
    }

    for hair in [
        "Hair_Virginia",
        "Scalp",
        "Isabelle_Eyebrows",
        "G8F_Eyelashes",
        "Ponytail_Kate",
    ] {
        assert!(
            is_hair_or_face_attachment_name(hair),
            "{hair} should match hair/face"
        );
    }
    for cloth in [
        "Elegance arms(Clone)",
        "BreakawayBoots",
        "Tessa bra",
        "Police handcuffs",
        "Jumpsuit",
    ] {
        assert!(
            !is_hair_or_face_attachment_name(cloth),
            "{cloth} must not match hair/face"
        );
    }
}

#[test]
fn puppet_master_mode_switches_on_control_mode_and_animator_guard_nests() {
    // Cloned remote avatars keep PuppetMaster in Kinematic (1) with RagdollController disabled
    // across all control modes (16-bone ragdoll pose is driven directly onto humanoid bones).
    assert_eq!(
        puppet_master_mode_for_control_mode(0),
        (PUPPET_MASTER_MODE_KINEMATIC, false)
    );
    assert_eq!(
        puppet_master_mode_for_control_mode(1),
        (PUPPET_MASTER_MODE_KINEMATIC, false)
    );
    assert_eq!(
        puppet_master_mode_for_control_mode(2),
        (PUPPET_MASTER_MODE_KINEMATIC, false)
    );

    assert!(!is_driving_remote_animator());
    {
        let _g1 = DrivingRemoteAnimatorGuard::enter();
        assert!(is_driving_remote_animator());
        {
            let _g2 = DrivingRemoteAnimatorGuard::enter();
            assert!(is_driving_remote_animator());
        }
        assert!(is_driving_remote_animator());
    }
    assert!(!is_driving_remote_animator());
}

#[test]
fn ema_animator_smoothing_and_packet_loss_idle_fallback() {
    let mut smoother = RemoteAnimatorSmoother::new();

    let s0 = smoother.step(
        NetVec3::new(0.0, 0.0, 1.0),
        1.0,
        4.5,
        0.25,
        false,
        0.04,
        0.016,
    );
    assert!(approx(s0.horiz_mag, 1.0, 1e-4));
    assert!(approx(s0.vel_y, 4.5, 1e-4));
    assert!(!s0.is_grounded);
    assert!(s0.was_moving);
    assert!(!s0.timed_out);

    let s1 = smoother.step(NetVec3::ZERO, 0.0, 0.0, 0.0, true, 0.04, 0.016);
    assert!(s1.horiz_mag > 0.5 && s1.horiz_mag < 0.95);
    assert!(s1.is_grounded);

    let _ = smoother.step(
        NetVec3::new(0.0, 0.0, 1.0),
        1.0,
        3.0,
        0.5,
        false,
        0.04,
        0.25,
    );
    let mut last = s1;
    for _ in 0..80 {
        last = smoother.step(NetVec3::new(0.0, 0.0, 1.0), 1.0, 3.0, 0.5, false, 1.6, 0.02);
    }
    assert!(last.timed_out);
    assert_eq!(last.anim_input, NetVec3::ZERO);
    assert_eq!(last.horiz_mag, 0.0);
    assert_eq!(last.vel_y, 0.0);
    assert!(last.is_grounded);
    assert!(!last.was_moving);
}

#[test]
fn puppet_master_safety_guard_blocks_aliasing_uninitiated_and_null_behaviors() {
    use fots_modloader_sdk::il2cpp::write_value_field;

    assert_eq!(RVA_PUPPET_MASTER_FIX_MUSCLE_POSITIONS, 0x60ED40);
    assert_eq!(RVA_PUPPET_MASTER_INITIATE, 0x610F00);
    assert_eq!(OFFSET_PUPPET_MASTER_TARGET_ROOT, 0x20);
    assert_eq!(OFFSET_PUPPET_MASTER_MODE, 0x40);
    assert_eq!(OFFSET_PUPPET_MASTER_MUSCLES, 0x78);
    assert_eq!(OFFSET_PUPPET_MASTER_BEHAVIORS, 0xE0);
    assert_eq!(OFFSET_PUPPET_MASTER_INITIATED, 0xE8);
    assert_eq!(OFFSET_PUPPET_MASTER_AWAKE_FAILED, 0x106);
    assert_eq!(OFFSET_MUSCLE_JOINT, 0x18);
    assert_eq!(OFFSET_MUSCLE_TARGET, 0x20);

    #[repr(align(8))]
    struct FakePmBuf([u8; 0x100]);

    let mut pm_buf = FakePmBuf([0u8; 0x100]);
    let clone_pm = pm_buf.0.as_mut_ptr() as *mut Il2CppObject;
    let local_pm = 0x1000_2000usize as *mut Il2CppObject;
    let local_tf = 0x2000_3000usize as *mut Il2CppObject;
    let clone_tf = 0x2000_4000usize as *mut Il2CppObject;
    let fake_behaviors = 0x3000_5000usize as *mut Il2CppObject;

    // 1. Null clone_pm is always rejected without dereferencing.
    let null_state =
        unsafe { read_puppet_master_safety_state(core::ptr::null_mut(), local_pm, local_tf) };
    assert!(!is_puppet_master_safe_to_enable(&null_state));

    // 2. Uninitiated (initiated == 0, behaviors == null) is rejected (zero FixedUpdate NRE spam).
    unsafe {
        write_value_field(clone_pm, OFFSET_PUPPET_MASTER_TARGET_ROOT, clone_tf);
        write_value_field::<*mut Il2CppObject>(
            clone_pm,
            OFFSET_PUPPET_MASTER_BEHAVIORS,
            core::ptr::null_mut(),
        );
        write_value_field::<u8>(clone_pm, OFFSET_PUPPET_MASTER_INITIATED, 0);
    }
    let st_uninit = unsafe { read_puppet_master_safety_state(clone_pm, local_pm, local_tf) };
    assert!(!is_puppet_master_safe_to_enable(&st_uninit));

    // 3. initiated == 1 with behaviors == null is STILL rejected!
    unsafe {
        write_value_field::<u8>(clone_pm, OFFSET_PUPPET_MASTER_INITIATED, 1);
    }
    let st_null_beh = unsafe { read_puppet_master_safety_state(clone_pm, local_pm, local_tf) };
    assert!(!is_puppet_master_safe_to_enable(&st_null_beh));

    // 4. behaviors != null with initiated == 0 is STILL rejected!
    unsafe {
        write_value_field(clone_pm, OFFSET_PUPPET_MASTER_BEHAVIORS, fake_behaviors);
        write_value_field::<u8>(clone_pm, OFFSET_PUPPET_MASTER_INITIATED, 0);
    }
    let st_not_init = unsafe { read_puppet_master_safety_state(clone_pm, local_pm, local_tf) };
    assert!(!is_puppet_master_safe_to_enable(&st_not_init));

    // 5. All fields valid, distinct clone_pm and clone_tf -> ALLOWED!
    unsafe {
        write_value_field::<u8>(clone_pm, OFFSET_PUPPET_MASTER_INITIATED, 1);
    }
    let st_ok = unsafe { read_puppet_master_safety_state(clone_pm, local_pm, local_tf) };
    assert!(is_puppet_master_safe_to_enable(&st_ok));

    // 6. HARD INVARIANT 1: clone_pm == local_pm -> REJECTED!
    let st_alias_pm = unsafe { read_puppet_master_safety_state(clone_pm, clone_pm, local_tf) };
    assert!(!is_puppet_master_safe_to_enable(&st_alias_pm));

    // 7. HARD INVARIANT 2: targetRoot == local_tf -> REJECTED!
    unsafe {
        write_value_field(clone_pm, OFFSET_PUPPET_MASTER_TARGET_ROOT, local_tf);
    }
    let st_alias_tf = unsafe { read_puppet_master_safety_state(clone_pm, local_pm, local_tf) };
    assert!(!is_puppet_master_safe_to_enable(&st_alias_tf));
}

#[test]
fn lowest_common_ancestor_resolves_multi_level_character_and_puppet_hierarchies() {
    // Siblings under shared parent 0x200
    assert_eq!(
        find_lowest_common_ancestor(&[0x101, 0x200, 0x300], &[0x102, 0x200, 0x300]),
        Some(0x200)
    );
    // Multi-level cousins (3 hops vs 2 hops) under root 0x900
    assert_eq!(
        find_lowest_common_ancestor(
            &[0x10, 0x20, 0x30, 0x900, 0xA00],
            &[0x50, 0x60, 0x900, 0xA00]
        ),
        Some(0x900)
    );
    // PuppetMaster is a child of localChar
    assert_eq!(
        find_lowest_common_ancestor(&[0x100, 0x200], &[0x150, 0x100, 0x200]),
        Some(0x100)
    );
    // Disjoint trees -> None
    assert_eq!(
        find_lowest_common_ancestor(&[0x10, 0x20], &[0x30, 0x40]),
        None
    );
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn phases_a_b_c_verified_rvas_and_offsets_match_re() {
    assert_eq!(OFFSET_CHARACTER_CAPSULE, 0x830);
    assert_eq!(RVA_COLLIDER_SET_ENABLED, 0x2B94590);

    // Phase A: Vitals, skin shine, nipples, splats
    assert_eq!(OFFSET_CHARACTER_MODEL_STAMINA, 0x88);
    assert_eq!(OFFSET_CHARACTER_MODEL_WETNESS, 0x100);
    assert_eq!(OFFSET_CHARACTER_MODEL_OIL, 0x108);
    assert_eq!(OFFSET_CHARACTER_MODEL_SWEAT, 0x110);
    assert_eq!(OFFSET_CHARACTER_MODEL_CONTENTMENT, 0x118);
    assert_eq!(OFFSET_CHARACTER_MODEL_EXCITATION, 0x120);
    assert_eq!(OFFSET_CHARACTER_MODEL_MOTIVATION, 0x128);
    assert_eq!(OFFSET_CHARACTER_MODEL_SPLATS, 0x130);
    assert_eq!(OFFSET_CHARACTER_MODEL_TEMPLATE_SET, 0x200);
    assert_eq!(OFFSET_EMOTION_VALUE, 0x18);
    assert_eq!(RVA_CHARACTER_UPDATE_SKIN_SHINE, 0x7666A0);
    assert_eq!(RVA_CHARACTER_UPDATE_NIPPLES, 0x766520);
    assert_eq!(RVA_CHARACTER_UPDATE_SPLATS, 0x766DE0);
    assert_eq!(RVA_CHARACTER_SET_EYE_AND_HEAD_ANIMATOR_WEIGHT, 0x759350);
    assert_eq!(RVA_CHARACTER_MODEL_SERIALIZE_SPLATS, 0x77AA10);
    assert_eq!(RVA_CHARACTER_MODEL_DESERIALIZE_SPLATS, 0x776950);
    assert_eq!(RVA_CHARACTER_MODEL_REMOVE_ALL_SPLATS, 0x77A5B0);

    // Phase B: Expressions
    assert_eq!(RVA_CHARACTER_GET_BODY_EXPRESSION_DESCRIPTOR, 0x72EA40);
    assert_eq!(RVA_ANIMATOR_SET_INTEGER_ID, 0x2ADA030);
    assert_eq!(RVA_ANIMATOR_SET_LAYER_WEIGHT, 0x2ADA0E0);
    assert_eq!(OFFSET_LAYER_BODY_FULL, 0xDC0);
    assert_eq!(OFFSET_LAYER_FACIAL_FULL, 0xDC4);
    assert_eq!(OFFSET_LAYER_FACIAL_PARTIAL, 0xDC8);
    assert_eq!(OFFSET_LAYER_VISEME, 0xDCC);
    assert_eq!(OFFSET_LAYER_HEAD, 0xDD0);

    // Phase C: Reactions, gag muffling, floating subtitles
    assert_eq!(RVA_CHARACTER_RECALCULATE_AUDIO_MIXER_GROUPS, 0x748330);
    assert_eq!(RVA_CHARACTER_RECALCULATE_OUTERMOST_BREATHING, 0x74A280);
    assert_eq!(RVA_UI_MANAGER_DISPLAY_SUBTITLE, 0x8636A0);
    assert_eq!(RVA_UTIL_GET_DETECTABLE_SOUND_MATCHING, 0x93D5F0);
    assert_eq!(RVA_AUDIO_SOURCE_PLAY, 0x2AE06A0);
    assert_eq!(RVA_AUDIO_SOURCE_SET_SPATIAL_BLEND, 0x2AE10C0);
    assert_eq!(OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION, 0x1A8);
    assert_eq!(OFFSET_CHARACTER_AUDIO_SOURCE_BODY, 0x930);
    assert_eq!(OFFSET_CHARACTER_AUDIO_SOURCE_BREATHING, 0x938);
}

#[test]
fn apply_vitals_to_clone_model_writes_14_traits_3_emotions_and_guards_aliasing() {
    use crate::protocol::{quantize_signed_f32, quantize_unit_f32};
    use fots_modloader_sdk::il2cpp::{read_field, write_value_field};

    #[repr(align(8))]
    struct FakeModel([u8; 0x210]);
    #[repr(align(8))]
    struct FakeTrait([u8; 0x68]);
    #[repr(align(8))]
    struct FakeEmotion([u8; 0x30]);

    let mut model_buf = FakeModel([0u8; 0x210]);
    let model = model_buf.0.as_mut_ptr() as *mut Il2CppObject;
    let trait_offs = [
        OFFSET_CHARACTER_MODEL_HEALTH,
        OFFSET_CHARACTER_MODEL_WILLPOWER,
        OFFSET_CHARACTER_MODEL_COMFORT,
        OFFSET_CHARACTER_MODEL_STAMINA,
        OFFSET_CHARACTER_MODEL_FOCUS,
        OFFSET_CHARACTER_MODEL_DESIRE,
        OFFSET_CHARACTER_MODEL_PLEASURE,
        OFFSET_CHARACTER_MODEL_ORGASM,
        OFFSET_CHARACTER_MODEL_AFTERGLOW,
        OFFSET_CHARACTER_MODEL_TEMPERATURE,
        OFFSET_CHARACTER_MODEL_BALANCE,
        OFFSET_CHARACTER_MODEL_WETNESS,
        OFFSET_CHARACTER_MODEL_OIL,
        OFFSET_CHARACTER_MODEL_SWEAT,
    ];
    let mut traits: Vec<FakeTrait> = (0..14).map(|_| FakeTrait([0u8; 0x68])).collect();
    let mut emotions: Vec<FakeEmotion> = (0..3).map(|_| FakeEmotion([0u8; 0x30])).collect();

    unsafe {
        write_value_field::<u8>(
            model,
            OFFSET_CHARACTER_MODEL_ALLOW_CHANGING_SKIN_MATERIALS,
            1,
        );
        for (i, &off) in trait_offs.iter().enumerate() {
            write_value_field(model, off, traits[i].0.as_mut_ptr() as *mut Il2CppObject);
        }
        write_value_field(
            model,
            OFFSET_CHARACTER_MODEL_CONTENTMENT,
            emotions[0].0.as_mut_ptr() as *mut Il2CppObject,
        );
        write_value_field(
            model,
            OFFSET_CHARACTER_MODEL_EXCITATION,
            emotions[1].0.as_mut_ptr() as *mut Il2CppObject,
        );
        write_value_field(
            model,
            OFFSET_CHARACTER_MODEL_MOTIVATION,
            emotions[2].0.as_mut_ptr() as *mut Il2CppObject,
        );

        let mut vitals = CharacterVitalsData::rested(2);
        vitals.stamina = quantize_unit_f32(0.35);
        vitals.sweat = quantize_unit_f32(0.65);
        vitals.contentment = quantize_signed_f32(-0.5);
        vitals.excitation = quantize_signed_f32(0.75);
        vitals.motivation = quantize_signed_f32(0.25);

        // Pointer-aliasing guard refuses all writes when clone_model == local_model.
        assert_eq!(apply_vitals_to_clone_model(model, model, &vitals), 0);
        assert_eq!(
            read_field::<u8>(model, OFFSET_CHARACTER_MODEL_ALLOW_CHANGING_SKIN_MATERIALS),
            1
        );

        // Distinct local_model writes all 14 traits (frozen=1), 3 emotions, and forces allowChangingSkinMaterials=0.
        let fake_local = 0xDEAD_0000usize as *mut Il2CppObject;
        assert_eq!(apply_vitals_to_clone_model(model, fake_local, &vitals), 14);
        assert_eq!(
            read_field::<u8>(model, OFFSET_CHARACTER_MODEL_ALLOW_CHANGING_SKIN_MATERIALS),
            0
        );
        let stamina_ptr = traits[3].0.as_mut_ptr() as *mut Il2CppObject;
        let sweat_ptr = traits[13].0.as_mut_ptr() as *mut Il2CppObject;
        assert!(approx(
            read_field::<f32>(stamina_ptr, OFFSET_TRAIT_VALUE),
            0.35,
            0.01
        ));
        assert!(approx(
            read_field::<f32>(sweat_ptr, OFFSET_TRAIT_VALUE),
            0.65,
            0.01
        ));
        assert_eq!(read_field::<u8>(stamina_ptr, OFFSET_TRAIT_FROZEN), 1);
        assert_eq!(read_field::<u8>(sweat_ptr, OFFSET_TRAIT_FROZEN), 1);

        let emo0 = emotions[0].0.as_mut_ptr() as *mut Il2CppObject;
        let emo1 = emotions[1].0.as_mut_ptr() as *mut Il2CppObject;
        let emo2 = emotions[2].0.as_mut_ptr() as *mut Il2CppObject;
        assert!(approx(
            read_field::<f32>(emo0, OFFSET_EMOTION_VALUE),
            -0.5,
            0.02
        ));
        assert!(approx(
            read_field::<f32>(emo1, OFFSET_EMOTION_VALUE),
            0.75,
            0.02
        ));
        assert!(approx(
            read_field::<f32>(emo2, OFFSET_EMOTION_VALUE),
            0.25,
            0.02
        ));
    }
}

#[test]
fn remote_expression_player_lifecycle_preemption_and_viseme_ducking() {
    let mut player = RemoteExpressionPlayer::new();
    let pain_desc = ResolvedExpressionDesc {
        id: 7,
        max_weight_under_viseme: 0.35,
        default_fade_in: 0.1,
        default_exec_duration: 0.5,
        default_fade_out: 0.2,
    };

    assert!(player.start_resolved(
        ExpressionSlot::FacialFull,
        pain_desc,
        50,
        1.0,
        0.1,
        0.2,
        0.1,
    ));

    // Lower priority expression is rejected while active.
    let low_desc = ResolvedExpressionDesc {
        id: 2,
        max_weight_under_viseme: 1.0,
        default_fade_in: 0.0,
        default_exec_duration: 0.5,
        default_fade_out: 0.1,
    };
    assert!(!player.start_resolved(ExpressionSlot::FacialFull, low_desc, 10, 1.0, 0.0, 0.5, 0.1));

    // Step through FadeIn -> Hold
    let s1 = player.step(0.05);
    assert_eq!(s1[ExpressionSlot::FacialFull as usize].set_expr_id, Some(7));
    assert!(approx(
        s1[ExpressionSlot::FacialFull as usize]
            .layer_weight
            .unwrap(),
        0.5,
        0.02
    ));
    let s2 = player.step(0.05);
    assert_eq!(s2[ExpressionSlot::FacialFull as usize].set_expr_id, None);
    assert_eq!(
        player.track(ExpressionSlot::FacialFull).phase,
        ExpressionPhase::Hold
    );

    // Viseme activation ducks FacialFull to max_weight_under_viseme (0.35).
    let viseme_desc = ResolvedExpressionDesc {
        id: 3,
        max_weight_under_viseme: 1.0,
        default_fade_in: 0.0,
        default_exec_duration: -1.0,
        default_fade_out: 0.05,
    };
    assert!(player.start_resolved(
        ExpressionSlot::Viseme,
        viseme_desc,
        10,
        1.0,
        0.0,
        -1.0,
        0.05
    ));
    let s3 = player.step(0.05);
    assert!(approx(
        s3[ExpressionSlot::FacialFull as usize]
            .layer_weight
            .unwrap(),
        0.35,
        0.01
    ));

    // Hold expires -> FadeOut -> Idle
    let _ = player.step(0.20);
    assert_eq!(
        player.track(ExpressionSlot::FacialFull).phase,
        ExpressionPhase::FadeOut
    );
    let _ = player.step(0.15);
    assert_eq!(
        player.track(ExpressionSlot::FacialFull).phase,
        ExpressionPhase::Idle
    );

    // Infinite-hold Viseme stays active until stop_slot() is called.
    assert_eq!(
        player.track(ExpressionSlot::Viseme).phase,
        ExpressionPhase::Hold
    );
    player.stop_slot(TYPE_VISEME, 0.0);
    let _ = player.step(0.016);
    assert_eq!(
        player.track(ExpressionSlot::Viseme).phase,
        ExpressionPhase::Idle
    );
}

#[test]
fn ragdoll_clone_pos_sanitizer_and_vocal_queue_behave_cleanly() {
    let floor_y = -149.95;
    // Unphysical +0.95m hip-origin jump on ragdoll entry with ~0 vertical velocity -> clamped to floor_y.
    let clamped = sanitize_ragdoll_clone_pos(
        NetVec3::new(-15.5, floor_y + 0.95, 11.9),
        0.05,
        Some(floor_y),
        1,
        false,
    );
    assert!(approx(clamped.y, floor_y, 1e-4));

    // Grounded ragdoll pose (within 0.65m) -> preserved verbatim.
    let grounded = sanitize_ragdoll_clone_pos(
        NetVec3::new(-15.5, floor_y + 0.05, 11.9),
        0.0,
        Some(floor_y),
        1,
        false,
    );
    assert!(approx(grounded.y, floor_y + 0.05, 1e-4));

    // Genuine fast upward motion (vel_y >= 1.5) or explicit teleport -> preserved.
    let launched = sanitize_ragdoll_clone_pos(
        NetVec3::new(-15.5, floor_y + 1.2, 11.9),
        3.0,
        Some(floor_y),
        1,
        false,
    );
    assert!(approx(launched.y, floor_y + 1.2, 1e-4));
    let tp = sanitize_ragdoll_clone_pos(
        NetVec3::new(-15.5, floor_y + 2.0, 11.9),
        0.0,
        Some(floor_y),
        1,
        true,
    );
    assert!(approx(tp.y, floor_y + 2.0, 1e-4));

    // PendingVocalQueue drains delayed events accurately.
    let mut q = PendingVocalQueue::new();
    q.push(
        0.2,
        CharacterVocalEvent::DamageComment {
            type_str: "pain".to_string(),
            body_part: 1,
            intensity: 0.8,
            delay: 0.2,
            can_interrupt: true,
        },
    );
    assert_eq!(q.len(), 1);
    assert!(q.drain_ready(0.1).is_empty());
    assert_eq!(q.drain_ready(0.15).len(), 1);
    assert!(q.is_empty());

    assert_eq!(
        format_remote_subtitle_text("HostAuto", "  Ouch!  "),
        "[HostAuto] Ouch!"
    );
    assert_eq!(format_remote_subtitle_text("  ", "Hello"), "Hello");
    assert_eq!(format_remote_subtitle_text("HostAuto", "   "), "");
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn clickable_operable_standing_arms_and_16_bone_ragdoll_constants_and_slerp() {
    use crate::protocol::{
        RAGDOLL_CHILD_BONE_COUNT, pack_smallest_three_quat, unpack_smallest_three_quat,
    };

    // Clickables & ReferenceCharacter offsets (#107 / #128 / #178)
    assert_eq!(OFFSET_CHARACTER_CLICKABLES, 0x9F8);
    assert_eq!(OFFSET_CHARACTER_INITIALIZED, 0xE84);
    assert_eq!(OFFSET_REFERENCE_CHARACTER_CHAR, 0x18);
    assert_eq!(RVA_TRANSFORM_SET_PARENT, 0x2B34280);

    // Standing-mode individual arm manipulation & Shift OverrideArms layer offsets (#107 / #172)
    assert_eq!(OFFSET_CHARACTER_ARMS_ALTERNATE, 0x690);
    assert_eq!(OFFSET_CHARACTER_ARMS_HORIZONTAL, 0x694);
    assert_eq!(OFFSET_CHARACTER_ARMS_VERTICAL, 0x698);
    assert_eq!(OFFSET_CHARACTER_GUARD_HEIGHT, 0xD7C);
    assert_eq!(OFFSET_RAGDOLL_CONTROLLER_BODY_OVERRIDE_INDEXES, 0x4A0);
    assert_eq!(BODY_OVERRIDE_ZONE_ARMS, 3);
    assert_eq!(OFFSET_RAGDOLL_CONTROLLER_IS_USING_ARMS, 0x5A5);
    assert_eq!(RVA_ANIMATOR_GET_LAYER_WEIGHT, 0x2AD9300);

    // 17-bone ragdoll pose RVAs, FinalIK disable offsets, & layout (Hips + 16 child humanoid bones)
    assert_eq!(OFFSET_RAGDOLL_CONTROLLER_HIP, 0x40);
    assert_eq!(OFFSET_CHARACTER_LOOK_AT_IK, 0x858);
    assert_eq!(OFFSET_CHARACTER_FULL_BODY_BIPED_IK, 0x860);
    assert_eq!(OFFSET_CHARACTER_GROUNDER, 0x868);
    assert_eq!(OFFSET_CHARACTER_AIM_IK_PRIMARY, 0x968);
    assert_eq!(OFFSET_CHARACTER_AIM_IK_SECONDARY, 0x970);
    assert_eq!(RVA_ANIMATOR_GET_BONE_TRANSFORM, 0x2AD8BF0);
    assert_eq!(RVA_TRANSFORM_GET_LOCAL_ROTATION, 0x2B34E70);
    assert_eq!(RVA_TRANSFORM_SET_LOCAL_ROTATION, 0x2B35710);
    assert_eq!(BONE_HIPS, 0);
    assert_eq!(BONE_NECK, 9);
    assert_eq!(RAGDOLL_CHILD_BONES.len(), RAGDOLL_CHILD_BONE_COUNT);
    assert_eq!(RAGDOLL_CHILD_BONES[0], BONE_SPINE);
    assert_eq!(RAGDOLL_CHILD_BONES[2], BONE_NECK);
    assert_eq!(RAGDOLL_CHILD_BONES[15], BONE_RIGHT_FOOT);

    // Smallest-three quaternion round-trip + slerp midpoint accuracy
    for q in [
        NetQuat::IDENTITY,
        NetQuat::new(0.5, 0.5, 0.5, 0.5),
        NetQuat::new(-0.70710677, 0.0, 0.70710677, 0.0),
        NetQuat::new(0.25, -0.65, 0.45, -0.56).normalized(),
    ] {
        let packed = pack_smallest_three_quat(q);
        let unpacked = unpack_smallest_three_quat(packed);
        let dot = (q.x * unpacked.x + q.y * unpacked.y + q.z * unpacked.z + q.w * unpacked.w).abs();
        assert!(dot > 0.9999, "smallest-three roundtrip drift: dot={dot}");
    }

    let q_90y = NetQuat::new(
        0.0,
        (core::f32::consts::FRAC_PI_4).sin(),
        0.0,
        (core::f32::consts::FRAC_PI_4).cos(),
    );
    let mid = slerp_unit_quat(NetQuat::IDENTITY, q_90y, 0.5);
    let exp_y = (core::f32::consts::FRAC_PI_8).sin();
    assert!(approx(mid.y, exp_y, 1e-4));
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn remote_action_anim_player_operation_oneshot_timeout_and_ragdoll_clear() {
    use crate::protocol::{AnimEventKind, CharacterAnimEventData};

    assert_eq!(RVA_ANIMATOR_GET_LAYER_INDEX, 0x2AD9270);
    assert_eq!(RVA_ANIMATOR_PLAY_STATE_LAYER, 0x2AD9930);
    assert_eq!(RVA_ANIMATOR_SET_INTEGER_STRING, 0x2ADA080);
    assert_eq!(RVA_ANIMATOR_SET_BOOL_STRING, 0x2AD9AD0);
    assert_eq!(
        format_action_state_path(ActionLayerSlot::OperationUpperBody, "Pickup"),
        "OperationUpperBody.Pickup"
    );
    assert_eq!(
        format_action_state_path(ActionLayerSlot::SingleFullBody, "SingleFullBody.Recoil"),
        "SingleFullBody.Recoil"
    );

    let mut player = RemoteActionAnimPlayer::new();

    // 1. Operation phase 1 (Initiating) -> FadeIn -> Hold -> phase 2 (Executing) -> phase 3 (Terminating) -> FadeOut -> Idle
    let op1 = CharacterAnimEventData {
        peer_id: 2,
        kind: AnimEventKind::Operation {
            phase: 1,
            mirror: true,
        },
        layer_suffix: 20, // UpperBody
        state_name: "Pickup".to_string(),
        layer_weight: 255,
        ease_in_ms: 100,
        ease_out_ms: 100,
        duration_ms: 0,
    };
    assert!(player.apply_event(&op1));
    assert_eq!(player.received_count, 1);

    let step1 = player.step(0.05);
    assert_eq!(step1.len(), 1);
    assert_eq!(step1[0].slot, ActionLayerSlot::OperationUpperBody);
    let cmd1 = step1[0].cmd.as_ref().expect("expected phase 1 command");
    assert_eq!(cmd1.set_phase, Some(0));
    assert_eq!(cmd1.set_mirror, Some(true));
    assert_eq!(
        cmd1.play_state.as_deref(),
        Some("OperationUpperBody.Pickup")
    );
    assert!(approx(step1[0].layer_weight.unwrap(), 0.5, 0.02));

    let _ = player.step(0.06);
    assert_eq!(
        player.track(ActionLayerSlot::OperationUpperBody).phase,
        ActionAnimPhase::Hold
    );

    // Phase 2 sets phase=1
    let mut op2 = op1.clone();
    op2.kind = AnimEventKind::Operation {
        phase: 2,
        mirror: true,
    };
    assert!(player.apply_event(&op2));
    let step2 = player.step(0.05);
    assert_eq!(step2[0].cmd.as_ref().unwrap().set_phase, Some(1));

    // Phase 3 sets phase=2, waits (duration - ease_out) = 0.2s, then fades out over 0.1s
    let mut op3 = op1.clone();
    op3.kind = AnimEventKind::Operation {
        phase: 3,
        mirror: true,
    };
    op3.duration_ms = 300;
    assert!(player.apply_event(&op3));
    let step3 = player.step(0.05);
    assert_eq!(step3[0].cmd.as_ref().unwrap().set_phase, Some(2));
    assert_eq!(
        player.track(ActionLayerSlot::OperationUpperBody).phase,
        ActionAnimPhase::WaitFadeOut
    );
    let _ = player.step(0.20);
    assert_eq!(
        player.track(ActionLayerSlot::OperationUpperBody).phase,
        ActionAnimPhase::FadeOut
    );
    let _ = player.step(0.15);
    assert_eq!(
        player.track(ActionLayerSlot::OperationUpperBody).phase,
        ActionAnimPhase::Idle
    );

    // 2. OneShot animation (Hit/UpperBody) + clear_for_ragdoll resets active layers immediately
    let hit = CharacterAnimEventData {
        peer_id: 2,
        kind: AnimEventKind::OneShot { layer_prefix: 1 },
        layer_suffix: 20,
        state_name: "Zap".to_string(),
        layer_weight: 255,
        ease_in_ms: 0,
        ease_out_ms: 100,
        duration_ms: 600,
    };
    assert!(player.apply_event(&hit));
    assert_eq!(
        player.track(ActionLayerSlot::HitUpperBody).phase,
        ActionAnimPhase::WaitFadeOut
    );
    let cleared = player.clear_for_ragdoll();
    assert_eq!(cleared, vec![(ActionLayerSlot::HitUpperBody, 0.0)]);
    assert_eq!(
        player.track(ActionLayerSlot::HitUpperBody).phase,
        ActionAnimPhase::Idle
    );

    // 3. Protected animator pointer & avatar->peer_id registry add/remove
    let fake_anim = 0xBEEF_1234_0000usize as *mut Il2CppObject;
    assert!(!is_protected_animator_ptr(fake_anim));
    register_protected_animator_ptr(fake_anim as usize);
    assert!(is_protected_animator_ptr(fake_anim));
    unregister_protected_animator_ptr(fake_anim as usize);
    assert!(!is_protected_animator_ptr(fake_anim));

    let fake_char = 0xCAFE_5678_0000usize as *mut Il2CppObject;
    assert_eq!(peer_id_for_avatar_ptr(fake_char), None);
    register_avatar_peer_id(fake_char as usize, 42);
    assert_eq!(peer_id_for_avatar_ptr(fake_char), Some(42));
    unregister_avatar_peer_id(fake_char as usize);
    assert_eq!(peer_id_for_avatar_ptr(fake_char), None);
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn peer_actions_verified_rvas_offsets_and_push_lift_normalization() {
    use crate::protocol::AnimEventKind;
    assert_eq!(CMD_MP_EQUIP_HELD, "mp_equip_held");
    assert_eq!(CMD_MP_HELP_UP, "mp_help_up");
    assert_eq!(CMD_MP_OPEN_INV, "mp_open_inv");
    assert_eq!(CMD_MP_PUSH, "mp_push");
    assert!(PRIORITY_MP_EQUIP_HELD > PRIORITY_MP_HELP_UP);
    assert!(PRIORITY_MP_HELP_UP > PRIORITY_MP_OPEN_INV);
    assert!(PRIORITY_MP_OPEN_INV > PRIORITY_MP_PUSH);
    assert_eq!(
        ActionLayerSlot::from_event(AnimEventKind::OneShot { layer_prefix: 2 }, 20),
        Some(ActionLayerSlot::OperationUpperBody)
    );
    assert_eq!(OFFSET_OPERABLE_DEFAULT_RANGE, 0x358);
    assert_eq!(OFFSET_OPERABLE_SQR_RANGE, 0x35C);
    assert_eq!(OFFSET_OPERABLE_DETECT_DIST_FROM_CENTER, 0x364);
    assert_eq!(OFFSET_OPERABLE_OPERATIONS, 0x368);
    assert_eq!(OFFSET_OPERABLE_OPERATIONS_ORIG, 0x370);
    assert_eq!(OFFSET_OPERABLE_CACHED_COMMANDS, 0x3A0);
    assert_eq!(RVA_CHARACTER_CACHE_COMMANDS, 0x723AD0);
    assert_eq!(RVA_ITEM_HANDLES, 0x7E8030);
    assert_eq!(OFFSET_OP_TMPL_LABEL, 0x18);
    assert_eq!(OFFSET_OP_TMPL_COMMAND, 0x60);
    assert_eq!(OFFSET_OP_TMPL_DATA_INITIATING, 0x78);
    assert_eq!(OFFSET_OP_TMPL_DATA_EXECUTING, 0x80);
    assert_eq!(OFFSET_OP_TMPL_DATA_TERMINATING, 0x88);
    assert_eq!(OFFSET_OP_TMPL_MOBILE, 0xA4);
    assert_eq!(OFFSET_OP_TMPL_CONDITIONS_OP, 0xB8);
    assert_eq!(OFFSET_OP_TMPL_CONDITIONS_GROUPS, 0xC0);
    assert_eq!(OFFSET_PHASE_DATA_DURATION, 0x10);
    assert_eq!(OFFSET_PHASE_DATA_FREE, 0x14);
    assert_eq!(OFFSET_CHARACTER_SITTING_ON, 0xCF0);
    assert!(approx(DEFAULT_PUSH_IMPULSE, 75.0, 1e-4));

    assert_eq!(RVA_CHARACTER_ACTIVATE_PUPPET, 0x71F680);
    assert_eq!(RVA_CHARACTER_SWITCH_TO_RAGDOLL_MODE, 0x75E8B0);
    assert_eq!(RVA_CHARACTER_SWITCH_TO_ANIMATED_MODE, 0x75E760);
    assert_eq!(RVA_CHARACTER_IS_CONSCIOUS, 0x7384B0);
    assert_eq!(RVA_CHARACTER_IS_CONTROL_MODE_ALLOWED, 0x7384F0);
    assert_eq!(RVA_CHARACTER_IS_FORCED_RAGDOLL_BY_TETHERS, 0x7387F0);
    assert_eq!(RVA_RAGDOLL_CONTROLLER_KILL_VELOCITY, 0x8A96F0);
    assert_eq!(RVA_RAGDOLL_CONTROLLER_SET_UPRIGHT, 0x8AEF30);
    assert_eq!(RVA_RAGDOLL_CONTROLLER_ADD_FORCE, 0x89A900);

    // Deferred PendingPushImpulse waits while control_mode == 0, fires once control_mode == 1.
    let mut pending = Some(PendingPushImpulse {
        target_char_ptr: 0x1234,
        dir: NetVec3::new(0.0, 0.15, 0.99),
        force: DEFAULT_PUSH_IMPULSE,
        ttl_ticks: 3,
    });
    assert_eq!(step_pending_push_slot(&mut pending, 0x1234, 0), None);
    assert_eq!(pending.unwrap().ttl_ticks, 2);
    let fired = step_pending_push_slot(&mut pending, 0x1234, 1).expect("fires on ragdoll mode");
    assert!(approx(fired.1, DEFAULT_PUSH_IMPULSE, 1e-4));
    assert!(pending.is_none());

    // Mismatched character pointer or TTL exhaustion clears pending impulse cleanly.
    let mut expiring = Some(PendingPushImpulse {
        target_char_ptr: 0x1234,
        dir: NetVec3::new(0.0, 0.15, 0.99),
        force: 75.0,
        ttl_ticks: 1,
    });
    assert_eq!(step_pending_push_slot(&mut expiring, 0x1234, 0), None);
    assert!(expiring.is_none());

    let flat = compute_push_vector_with_lift(NetVec3::new(0.0, 0.0, 2.0));
    let len = (flat.x * flat.x + flat.y * flat.y + flat.z * flat.z).sqrt();
    assert!(approx(len, 1.0, 1e-4));
    assert!(flat.y >= 0.14 && flat.z > 0.90);

    let upward = compute_push_vector_with_lift(NetVec3::new(0.0, 0.8, 0.6));
    assert!(approx(upward.y, 0.8, 1e-4));
    assert!(approx(upward.z, 0.6, 1e-4));

    let zero = compute_push_vector_with_lift(NetVec3::ZERO);
    let zero_len = (zero.x * zero.x + zero.y * zero.y + zero.z * zero.z).sqrt();
    assert!(approx(zero_len, 1.0, 1e-4));
    assert!(zero.y >= 0.14);
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn head_look_verified_constants_target_math_and_angle_limits() {
    assert_eq!(OFFSET_CHARACTER_CAN_LOOK_IDLY, 0x656);
    assert_eq!(OFFSET_CHARACTER_LOOK_TARGET_CONTROLLER, 0x878);
    assert_eq!(OFFSET_CHARACTER_EYE_AND_HEAD_ANIMATOR, 0x880);
    assert_eq!(OFFSET_CHARACTER_MAX_HEAD_PITCH_UP, 0xA90);
    assert_eq!(OFFSET_CHARACTER_MAX_HEAD_PITCH_DOWN, 0xA94);
    assert_eq!(OFFSET_CHARACTER_MAX_HEAD_YAW, 0xA98);
    assert_eq!(OFFSET_CHARACTER_CAN_LOOK_AROUND, 0xC10);

    assert_eq!(OFFSET_EHA_MAIN_WEIGHT, 0x18);
    assert_eq!(OFFSET_EHA_HEAD_WEIGHT, 0x44);
    assert_eq!(OFFSET_EHA_MAX_HEAD_PITCH_UP, 0x70);
    assert_eq!(OFFSET_EHA_MAX_HEAD_PITCH_DOWN, 0x74);
    assert_eq!(OFFSET_EHA_MAX_HEAD_YAW, 0x78);
    assert_eq!(OFFSET_EHA_HEAD_COMPONENT, 0x120);
    assert_eq!(OFFSET_EHA_EYES_WEIGHT, 0x128);
    assert_eq!(OFFSET_EHA_UPDATE_TYPE, 0x150);
    assert_eq!(OFFSET_EHA_EYELIDS_WEIGHT, 0x160);
    assert_eq!(OFFSET_EHA_CURRENT_HEAD_TARGET_POI, 0x270);
    assert_eq!(OFFSET_EHA_CURRENT_EYE_TARGET_POI, 0x278);
    assert_eq!(OFFSET_EHA_CREATED_TARGET_XFORMS, 0x2A8);
    assert_eq!(OFFSET_EHA_IS_INITIALIZED, 0x390);
    assert_eq!(OFFSET_EHA_LOOK_TARGET, 0x3A8);
    assert_eq!(EHA_UPDATE_TYPE_EXTERNAL, 2);
    assert_eq!(EHA_LOOK_TARGET_SPECIFIC_THING, 6);

    assert_eq!(RVA_EHA_GET_HEAD_DIRECTION, 0xA09530);
    assert_eq!(RVA_EHA_GET_OWN_EYE_CENTER, 0xA0A100);
    assert_eq!(RVA_EHA_LOOK_AT_SPECIFIC_THING_VEC3, 0xA0D3F0);
    assert_eq!(RVA_EHA_UPDATE1, 0xA0F6B0);
    assert_eq!(RVA_EHA_UPDATE2, 0xA0F980);

    // 3D yaw + pitch look direction projects accurately at 10m ahead of eye_origin.
    let origin = NetVec3::new(1.0, 2.0, -3.0);
    let target = compute_head_look_target(
        origin,
        NetVec3::new(3.0, 4.0, 0.0),
        HEAD_LOOK_TARGET_DISTANCE_M,
    )
    .expect("valid non-zero look direction");
    assert!(approx(target.x, 1.0 + 0.6 * 10.0, 1e-4));
    assert!(approx(target.y, 2.0 + 0.8 * 10.0, 1e-4));
    assert!(approx(target.z, -3.0, 1e-4));

    // Reject zero, non-finite, or non-positive distance inputs safely.
    assert_eq!(compute_head_look_target(origin, NetVec3::ZERO, 10.0), None);
    assert_eq!(
        compute_head_look_target(origin, NetVec3::new(f32::NAN, 0.0, 1.0), 10.0),
        None
    );
    assert_eq!(
        compute_head_look_target(
            NetVec3::new(f32::INFINITY, 0.0, 0.0),
            NetVec3::new(0.0, 0.0, 1.0),
            10.0
        ),
        None
    );
    assert_eq!(
        compute_head_look_target(origin, NetVec3::new(0.0, 0.0, 1.0), 0.0),
        None
    );

    // Angle limits protect against First-Person View zeroed limits while clamping extremes.
    assert!(approx(resolve_head_angle_limit(0.0, 40.0), 40.0, 1e-4));
    assert!(approx(resolve_head_angle_limit(f32::NAN, 40.0), 40.0, 1e-4));
    assert!(approx(resolve_head_angle_limit(35.0, 40.0), 35.0, 1e-4));
    assert!(approx(resolve_head_angle_limit(120.0, 75.0), 90.0, 1e-4));

    // `#305`: FOV clamping keeps behind-back look directions within ±70° yaw / ±38° pitch, and
    // EMA smoothing converges smoothly without instantaneous jumps.
    assert_eq!(OFFSET_EHA_ON_CANNOT_GET_TARGET_INTO_VIEW, 0x20);
    assert_eq!(OFFSET_EHA_ON_TARGET_DESTROYED, 0x28);
    assert_eq!(OFFSET_EHA_USE_HEAD_JITTER, 0x140);
    assert_eq!(OFFSET_HEAD_COMPONENT_ANIMATION_TYPE, 0x148);
    assert_eq!(HEAD_ANIMATION_TYPE_SMOOTH_DAMPING, 1);

    let backward = clamp_look_dir_to_body_fov(NetVec3::new(0.2, 0.95, -1.0), NetQuat::IDENTITY)
        .expect("clamped");
    assert!(
        backward.z > 0.0,
        "behind-back yaw must clamp forward within ±70°"
    );
    assert!(backward.y <= 39.0_f32.to_radians().sin());

    let mut hl = RemoteHeadLookState::default();
    let d0 = hl
        .step_dir(NetVec3::new(0.0, 0.0, 1.0), NetQuat::IDENTITY, 0.016)
        .unwrap();
    let d1 = hl
        .step_dir(NetVec3::new(1.0, 0.0, 1.0), NetQuat::IDENTITY, 0.016)
        .unwrap();
    assert!(d1.x > d0.x && d1.x < 0.707);
    assert!(approx(
        head_look_eye_height_for_stance(11),
        EYE_HEIGHT_STANDING_M,
        1e-4
    ));
    assert!(approx(
        head_look_eye_height_for_stance(10),
        EYE_HEIGHT_CROUCHING_M,
        1e-4
    ));
    assert!(approx(
        head_look_eye_height_for_stance(2),
        EYE_HEIGHT_PRONE_M,
        1e-4
    ));
}

#[test]
fn clickable_anchor_smoothing_deadband_and_chat_bubble_rich_text_formatting() {
    // 1. Stance -> chest height mapping (Util.Stance enum values).
    assert!(approx(
        clickable_target_chest_y(11),
        CLICKABLE_CHEST_Y_STANDING,
        1e-4
    ));
    assert!(approx(
        clickable_target_chest_y(10),
        CLICKABLE_CHEST_Y_CROUCHING,
        1e-4
    ));
    assert!(approx(
        clickable_target_chest_y(9),
        CLICKABLE_CHEST_Y_CROUCHING,
        1e-4
    ));
    assert!(approx(
        clickable_target_chest_y(5),
        CLICKABLE_CHEST_Y_CROUCHING,
        1e-4
    ));
    assert!(approx(
        clickable_target_chest_y(1),
        CLICKABLE_CHEST_Y_PRONE,
        1e-4
    ));
    assert!(approx(
        clickable_target_chest_y(8),
        CLICKABLE_CHEST_Y_PRONE,
        1e-4
    ));

    // 2. Standing EMA smoothly converges toward crouching height without instantaneous jumps.
    let mut anchor = ClickableAnchorState::default();
    let y1 = anchor.step_standing_y(10, 0.05);
    assert!(y1 < CLICKABLE_CHEST_Y_STANDING && y1 > CLICKABLE_CHEST_Y_CROUCHING);
    let mut y_final = y1;
    for _ in 0..40 {
        y_final = anchor.step_standing_y(10, 0.05);
    }
    assert!(approx(y_final, CLICKABLE_CHEST_Y_CROUCHING, 0.01));

    // 3. Ragdoll deadband filters tiny micro-vibrations (< 0.015m) while smoothing real motion.
    let base_hips = NetVec3::new(1.0, -149.0, 2.0);
    let r0 = anchor.step_ragdoll_world(base_hips, 0.016);
    assert!(approx(
        r0.y,
        base_hips.y + CLICKABLE_RAGDOLL_HIPS_Y_OFFSET,
        1e-4
    ));
    let jitter_hips = NetVec3::new(1.005, -148.995, 2.005);
    let r_jitter = anchor.step_ragdoll_world(jitter_hips, 0.016);
    assert_eq!(
        r_jitter, r0,
        "micro-vibration inside deadband must not move anchor"
    );

    let moved_hips = NetVec3::new(2.0, -149.0, 2.0);
    let r_moved = anchor.step_ragdoll_world(moved_hips, 0.05);
    assert!(r_moved.x > r0.x && r_moved.x < moved_hips.x);

    // 4. Empty speaker_name omits `[Name] ` prefix and preserves rich-text color tags verbatim.
    assert_eq!(
        format_remote_subtitle_text("", "<color=#8A909C>psst, over here</color>"),
        "<color=#8A909C>psst, over here</color>"
    );
    assert_eq!(
        format_remote_subtitle_text("   ", "<color=#C6A8E8>* waves hello</color>"),
        "<color=#C6A8E8>* waves hello</color>"
    );
    assert_eq!(
        format_remote_subtitle_text("HostAuto", "Hello!"),
        "[HostAuto] Hello!"
    );
}

#[test]
fn vitals_status_bubble_edge_detection_hysteresis_cooldown_and_chat_guard() {
    use crate::protocol::{character_status, quantize_unit_f32};
    let mut state = RemoteVitalsState::default();
    let base = CharacterVitalsData::rested(2);

    // 1. Initial sync (prev == None) never emits join-time spam.
    assert_eq!(state.evaluate_status_bubble(None, &base), None);

    // 2. CONSCIOUS true -> false => Unconscious, false -> true => Waking up...
    let mut ko = base;
    ko.status_flags &= !character_status::CONSCIOUS;
    assert_eq!(
        state.evaluate_status_bubble(Some(base), &ko),
        Some(StatusBubbleKind::Unconscious)
    );
    assert_eq!(
        StatusBubbleKind::Unconscious.rich_text(),
        "<color=#C98B8B>Unconscious</color>"
    );
    // Immediate repeat stays quiet (no edge + cooldown).
    assert_eq!(state.evaluate_status_bubble(Some(ko), &ko), None);

    assert_eq!(
        state.evaluate_status_bubble(Some(ko), &base),
        Some(StatusBubbleKind::WakingUp)
    );
    assert_eq!(
        StatusBubbleKind::WakingUp.rich_text(),
        "<color=#9EC4A6>Waking up...</color>"
    );

    // 3. Stamina exhaustion hysteresis (< 0.15 triggers, must recover >= 0.30 to re-arm) + 6s cooldown.
    let mut low_stam = base;
    low_stam.stamina = quantize_unit_f32(0.10);
    assert_eq!(
        state.evaluate_status_bubble(Some(base), &low_stam),
        Some(StatusBubbleKind::Exhausted)
    );
    assert_eq!(
        StatusBubbleKind::Exhausted.rich_text(),
        "<color=#D4B886>Exhausted</color>"
    );

    // Partial recovery to 0.22 does NOT re-arm exhaustion.
    let mut mid_stam = base;
    mid_stam.stamina = quantize_unit_f32(0.22);
    assert_eq!(
        state.evaluate_status_bubble(Some(low_stam), &mid_stam),
        None
    );
    assert_eq!(
        state.evaluate_status_bubble(Some(mid_stam), &low_stam),
        None
    );

    // Recovery >= 0.30 re-arms, but 6s cooldown still blocks until timer expires.
    let mut recovered = base;
    recovered.stamina = quantize_unit_f32(0.35);
    assert_eq!(
        state.evaluate_status_bubble(Some(low_stam), &recovered),
        None
    );
    assert_eq!(
        state.evaluate_status_bubble(Some(recovered), &low_stam),
        None
    );

    // Advance 6.5s (> 6.0s cooldown), re-arm, then drop again -> triggers cleanly!
    for _ in 0..30 {
        state.advance_status_timers(0.25);
    }
    assert_eq!(
        state.evaluate_status_bubble(Some(low_stam), &recovered),
        None
    );
    assert_eq!(
        state.evaluate_status_bubble(Some(recovered), &low_stam),
        Some(StatusBubbleKind::Exhausted)
    );

    // 4. Shivering (< 0.20 enter, >= 0.32 re-arm), InPain, and Overwhelmed edges.
    let mut cold = base;
    cold.temperature = quantize_unit_f32(0.15);
    assert_eq!(
        state.evaluate_status_bubble(Some(base), &cold),
        Some(StatusBubbleKind::Shivering)
    );
    assert_eq!(
        StatusBubbleKind::Shivering.rich_text(),
        "<color=#96B8CE>Shivering</color>"
    );

    let mut pain = base;
    pain.status_flags |= character_status::IN_PAIN;
    assert_eq!(
        state.evaluate_status_bubble(Some(base), &pain),
        Some(StatusBubbleKind::InPain)
    );
    assert_eq!(
        StatusBubbleKind::InPain.rich_text(),
        "<color=#D69A7A>In pain</color>"
    );

    // 5. Active RP chat/speech bubble suppresses status bubbles so chat is never overwritten.
    state.note_speech_bubble_active(4.0);
    let mut cumming = base;
    cumming.status_flags |= character_status::CUMMING;
    assert_eq!(state.evaluate_status_bubble(Some(base), &cumming), None);
    assert_eq!(
        StatusBubbleKind::Overwhelmed.rich_text(),
        "<color=#D1A3C4>Overwhelmed</color>"
    );

    // After speech bubble expires, a fresh edge emits normally.
    for _ in 0..20 {
        state.advance_status_timers(0.25);
    }
    assert_eq!(
        state.evaluate_status_bubble(Some(base), &cumming),
        Some(StatusBubbleKind::Overwhelmed)
    );
}
