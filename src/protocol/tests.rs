use super::*;

fn sample_appearance() -> CharacterAppearance {
    CharacterAppearance {
        template_name: "Isabelle".to_string(),
        skin_tint: [0.95, 0.82, 0.74, 1.0],
        roughness: 0.42,
        clothes_prefabs: vec!["Suit_Jumpsuit".to_string(), "Boots_Mag".to_string()],
    }
}

#[test]
fn postcard_roundtrip_all_packet_variants() {
    let guid = PersistentGuid([
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F,
        0x10,
    ]);
    let peer = PeerInfo {
        peer_id: 2,
        player_uid: "a1b2c3d4e5f60718293a4b5c6d7e8f90".to_string(),
        name: "Alice".to_string(),
        preset: "Isabelle".to_string(),
        appearance: sample_appearance(),
    };

    let packets = vec![
        (
            Channel::ReliableOrdered,
            Packet::Hello {
                protocol_version: PROTOCOL_VERSION,
                player_uid: "a1b2c3d4e5f60718293a4b5c6d7e8f90".to_string(),
                name: "Alice".to_string(),
                preset: "Isabelle".to_string(),
                appearance: sample_appearance(),
                resume_epoch: None,
                previous_peer_id: None,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::Hello {
                protocol_version: PROTOCOL_VERSION,
                player_uid: "a1b2c3d4e5f60718293a4b5c6d7e8f90".to_string(),
                name: "Alice".to_string(),
                preset: "Isabelle".to_string(),
                appearance: sample_appearance(),
                resume_epoch: Some(2),
                previous_peer_id: Some(3),
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::Welcome {
                assigned_peer_id: 2,
                host_peer_id: 1,
                host_epoch: 1,
                scene_handle: 42,
                peers: vec![peer.clone()],
                server_tick: 1200,
                spawn_pos: Some(NetVec3::new(1.2, 0.0, -3.4)),
                spawn_rot: Some(NetQuat::IDENTITY),
                expects_world_snapshot: true,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::Welcome {
                assigned_peer_id: 3,
                host_peer_id: 2,
                host_epoch: 2,
                scene_handle: 42,
                peers: vec![peer.clone()],
                server_tick: 2400,
                spawn_pos: None,
                spawn_rot: None,
                expects_world_snapshot: false,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::WorldSnapshotChunk {
                transfer_id: 7,
                chunk_index: 0,
                total_chunks: 3,
                data: vec![0x78, 0x9C, 0x01, 0x02, 0x03],
            },
        ),
        (Channel::ReliableOrdered, Packet::PeerJoined(peer)),
        (
            Channel::ReliableOrdered,
            Packet::PeerLeft {
                peer_id: 2,
                reason: "disconnected".to_string(),
            },
        ),
        (
            Channel::UnreliableSequenced,
            Packet::Ping {
                nonce: 999,
                sent_ms: 123_456,
            },
        ),
        (
            Channel::UnreliableSequenced,
            Packet::Pong {
                nonce: 999,
                echoed_ms: 123_456,
            },
        ),
        (
            Channel::UnreliableSequenced,
            Packet::PlayerTransform {
                peer_id: 2,
                seq: 65_535,
                timestamp_ms: 55_000,
                pos: NetVec3::new(1.5, -2.25, 10.0),
                rot: NetQuat::new(
                    0.0,
                    core::f32::consts::FRAC_1_SQRT_2,
                    0.0,
                    core::f32::consts::FRAC_1_SQRT_2,
                ),
                vel: NetVec3::new(0.5, 2.25, -1.2),
                look_dir: NetVec3::new(0.0, 0.1, 0.995),
                stance: 1,
                anim_input: NetVec3::new(0.25, 0.0, 0.95),
                anim_horiz_mag: 0.88,
                is_grounded: false,
                control_mode: 1,
                arms_alternate: -42,
                arms_horizontal: 64,
                arms_vertical: 127,
                guard_height: 180,
                override_arms_weight: 230,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::DoorRequest {
                door_guid: guid,
                action: DoorAction::Unlock { with_sound: true },
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::DoorState {
                door_guid: guid,
                action: DoorAction::Open {
                    factor: 1.0,
                    force: false,
                },
                locked: false,
                open: true,
                initiator_peer_id: 2,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::ElevatorRequest {
                elevator_guid: guid,
                action: ElevatorAction::Call {
                    floor_index: 3,
                    force: true,
                },
                cabin_pos: NetVec3::new(4.0, 12.0, -3.5),
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::ElevatorSync {
                elevator_guid: guid,
                action: ElevatorAction::StartMoving,
                target_floor_index: 3,
                cabin_pos: NetVec3::new(4.0, 12.0, -3.5),
                initiator_peer_id: 1,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::TeleportOverride {
                target_peer_id: 2,
                seq: 7,
                pos: NetVec3::new(4.0, 12.0, -3.5),
                rot: NetQuat::IDENTITY,
                reason: "elevator gather".to_string(),
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::AppearanceUpdate {
                peer_id: 2,
                appearance: sample_appearance(),
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::ChatMsg {
                sender_peer_id: 1,
                sender_name: "Host".to_string(),
                text: "Ready for Deck 3?".to_string(),
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::OwnershipRequest {
                object_guid: guid,
                kind: OwnershipKind::Exclusive,
                lock: true,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::OwnershipGrant {
                object_guid: guid,
                owner_peer_id: 2,
                kind: OwnershipKind::Exclusive,
                is_owner_locked: true,
                generation: 3,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::OwnershipRelease {
                object_guid: guid,
                former_owner_peer_id: 2,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::SceneLoading { scene_handle: 9 },
        ),
        (
            Channel::ReliableOrdered,
            Packet::SceneReady {
                peer_id: 2,
                scene_handle: 9,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::SceneBarrierCleared { scene_handle: 9 },
        ),
        (
            Channel::ReliableUnordered,
            Packet::OneShotEffect {
                kind: "door_unlock_chime".to_string(),
                pos: NetVec3::new(1.0, 2.0, 3.0),
                param: 0.85,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::SpawnEntity(SpawnEntityData {
                guid,
                prefab: "Tape_Strip".to_string(),
                is_item: true,
                pos: NetVec3::new(3.0, 1.2, -5.5),
                rot: NetQuat::IDENTITY,
                quantity: Some(3),
                spawner_peer_id: 2,
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::DespawnEntity {
                guid,
                initiator_peer_id: 1,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::ItemOwnerSync(ItemOwnerSyncData {
                item_guid: guid,
                target: TargetRef::WorldGuid(PersistentGuid([0x55; 16])),
                params: vec!["store".to_string()],
                level: 1,
                sort_type: 0,
                drop_pos: None,
                drop_rot: None,
                replaced_by_guid: Some(PersistentGuid([0x99; 16])),
                replaced_prefab: Some("Handcuffs_Rigged".to_string()),
                initiator_peer_id: 2,
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::ItemLockSync(ItemLockSyncData {
                item_guid: guid,
                locked: true,
                with_sound: true,
                initiator_peer_id: 1,
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::ItemSecuritySync(ItemSecuritySyncData {
                item_guid: guid,
                security: 42.5,
                sequence_index: 3,
                initiator_peer_id: 2,
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::ItemQuantitySync(ItemQuantitySyncData {
                item_guid: guid,
                quantity: 7,
                initiator_peer_id: 2,
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::TetherSync(TetherSyncData {
                tether_guid: guid,
                active: true,
                immediate: false,
                source: TargetRef::PeerBody(2),
                target: TargetRef::WorldGuid(PersistentGuid([0x77; 16])),
                tether_data_name: "ShortLeash".to_string(),
                force_ragdoll: false,
                spring_factor: 1.0,
                damper_factor: 0.5,
                min_distance_factor: 0.2,
                max_distance_factor: 1.8,
                initiator_peer_id: 1,
            }),
        ),
        (
            Channel::UnreliableSequenced,
            Packet::LooseItemTransform(LooseItemTransformData {
                item_guid: guid,
                seq: 17,
                pos: NetVec3::new(1.0, 0.5, -2.0),
                rot: NetQuat::IDENTITY,
                vel: NetVec3::new(0.2, -0.1, 0.3),
                ang_vel: NetVec3::new(0.0, 0.5, 0.0),
                settled: false,
                owner_peer_id: 2,
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::RequestEntityState { guid },
        ),
        (
            Channel::UnreliableSequenced,
            Packet::CharacterVitalsSync(CharacterVitalsData {
                peer_id: 2,
                seq: 19,
                status_flags: character_status::RESTED_DEFAULT | character_status::GAGGED,
                stamina: quantize_unit_f32(0.35),
                sweat: quantize_unit_f32(0.65),
                contentment: quantize_signed_f32(-0.25),
                excitation: quantize_signed_f32(0.5),
                ..CharacterVitalsData::rested(2)
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::CharacterExpressionSync(CharacterExpressionData {
                peer_id: 2,
                action: ExpressionAction::Start {
                    expr_type: 2,
                    name: "pouty".to_string(),
                    priority: 50,
                    weight: 1.0,
                    fade_in: 0.1,
                    exec_duration: 3.0,
                    fade_out: 0.2,
                },
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::CharacterExpressionSync(CharacterExpressionData {
                peer_id: 2,
                action: ExpressionAction::Stop {
                    expr_type: 2,
                    fade_out: -1.0,
                },
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::CharacterSplatsSync(CharacterSplatsData {
                peer_id: 2,
                serialized_splats: "splat_body_01;0.5,0.2".to_string(),
            }),
        ),
        (
            Channel::ReliableUnordered,
            Packet::CharacterVocalSync(CharacterVocalData {
                peer_id: 2,
                event: CharacterVocalEvent::DamageComment {
                    type_str: "blunt".to_string(),
                    body_part: 60,
                    intensity: 0.75,
                    delay: 0.1,
                    can_interrupt: true,
                },
            }),
        ),
        (
            Channel::ReliableUnordered,
            Packet::CharacterVocalSync(CharacterVocalData {
                peer_id: 2,
                event: CharacterVocalEvent::DamageSound {
                    type_str: "slap".to_string(),
                    body_part: 80,
                    intensity: 0.6,
                },
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::CharacterSpeechSync(CharacterSpeechData {
                peer_id: 2,
                node_full_name: "Ship/Intro/Line01".to_string(),
                speech_type: 0,
                text: "Mmmph! Привет!".to_string(),
                volume: 0.85,
                clarity: 0.3,
                duration: 3.2,
            }),
        ),
        (
            Channel::UnreliableSequenced,
            Packet::PlayerRagdollPose(PlayerRagdollPoseData {
                peer_id: 2,
                seq: 42,
                hips_pos: NetVec3::new(1.2, -149.1, -3.4),
                hips_rot: NetQuat::new(0.1, 0.2, 0.3, 0.927).normalized(),
                bone_rots: [pack_smallest_three_quat(
                    NetQuat::new(0.25, -0.5, 0.25, 0.79).normalized(),
                ); RAGDOLL_CHILD_BONE_COUNT],
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::CharacterAnimEvent(CharacterAnimEventData {
                peer_id: 2,
                kind: AnimEventKind::Operation {
                    phase: 1,
                    mirror: true,
                },
                layer_suffix: 20,
                state_name: "Pickup".to_string(),
                layer_weight: 255,
                ease_in_ms: 100,
                ease_out_ms: 200,
                duration_ms: 650,
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::CharacterAnimEvent(CharacterAnimEventData {
                peer_id: 2,
                kind: AnimEventKind::OneShot { layer_prefix: 1 },
                layer_suffix: 0,
                state_name: "HitFront".to_string(),
                layer_weight: 230,
                ease_in_ms: 50,
                ease_out_ms: 150,
                duration_ms: 900,
            }),
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerAction {
                actor_peer_id: 1,
                target_peer_id: 2,
                action: PeerActionKind::Push {
                    dir: NetVec3::new(0.0, 0.24, 0.97),
                    impulse: DEFAULT_PEER_PUSH_IMPULSE,
                },
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerAction {
                actor_peer_id: 1,
                target_peer_id: 2,
                action: PeerActionKind::HelpStandUp,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerAction {
                actor_peer_id: 1,
                target_peer_id: 2,
                action: PeerActionKind::CarryStart {
                    style: CarryStyle::Shoulder,
                },
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerAction {
                actor_peer_id: 2,
                target_peer_id: 1,
                action: PeerActionKind::CarryStart {
                    style: CarryStyle::Front,
                },
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerAction {
                actor_peer_id: 1,
                target_peer_id: 2,
                action: PeerActionKind::CarryStop,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::CarryState {
                carrier_peer_id: 1,
                carried_peer_id: 2,
                style: Some(CarryStyle::Shoulder),
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::CarryState {
                carrier_peer_id: 1,
                carried_peer_id: 2,
                style: None,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::GravitySync {
                gravity: NetVec3::new(0.0, -5.04, 0.0),
                target_gravity: NetVec3::new(0.0, -5.04, 0.0),
                change_speed: 2.5,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::CharacterSitSync {
                peer_id: 2,
                sit: Some(CharacterSitState {
                    sitting_id: 14,
                    speed: 1.0,
                    mirror: true,
                    variations: [0.25, 0.5, 0.75],
                }),
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerAction {
                actor_peer_id: 1,
                target_peer_id: 2,
                action: PeerActionKind::MeleeHit,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerDeviceControl {
                actor_peer_id: 1,
                target_peer_id: 2,
                command: DeviceControlKind::Vibe(VibeCommand::Pattern(2)),
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerDeviceControl {
                actor_peer_id: 1,
                target_peer_id: 2,
                command: DeviceControlKind::Shock(ShockCommand::Zap {
                    power: 0.75,
                    duration: 1.5,
                }),
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerDeviceControl {
                actor_peer_id: 1,
                target_peer_id: 2,
                command: DeviceControlKind::Inject(InjectorMode::Sedative),
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerDeviceControl {
                actor_peer_id: 1,
                target_peer_id: 2,
                command: DeviceControlKind::TimedLockSet {
                    item_guid: guid,
                    item_label: "Armbinder".to_string(),
                    duration_secs: 120.0,
                    hidden: true,
                },
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerDeviceControl {
                actor_peer_id: 1,
                target_peer_id: 2,
                command: DeviceControlKind::TimedLockCancel { item_guid: guid },
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::TimedLockStatus {
                locks: vec![TimedLockInfo {
                    item_guid: guid,
                    target_peer_id: 2,
                    item_label: "Armbinder".to_string(),
                    remaining_secs: Some(95.5),
                    hidden: false,
                }],
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerAction {
                actor_peer_id: 1,
                target_peer_id: 2,
                action: PeerActionKind::LeashStart { max_length_m: 2.0 },
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerAction {
                actor_peer_id: 1,
                target_peer_id: 2,
                action: PeerActionKind::LeashTieAt {
                    pos: NetVec3::new(1.5, 0.8, -2.0),
                },
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerAction {
                actor_peer_id: 1,
                target_peer_id: 2,
                action: PeerActionKind::LeashSetLength { max_length_m: 0.8 },
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerAction {
                actor_peer_id: 1,
                target_peer_id: 2,
                action: PeerActionKind::LeashYank,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::PeerAction {
                actor_peer_id: 1,
                target_peer_id: 2,
                action: PeerActionKind::LeashStop,
            },
        ),
        (
            Channel::ReliableOrdered,
            Packet::LeashState {
                leashes: vec![
                    LeashEntry {
                        leashed_peer_id: 2,
                        anchor: LeashAnchor::Peer(1),
                        max_length_m: 2.0,
                    },
                    LeashEntry {
                        leashed_peer_id: 3,
                        anchor: LeashAnchor::WorldPoint(NetVec3::new(3.0, 1.0, -4.0)),
                        max_length_m: 3.5,
                    },
                ],
            },
        ),
    ];

    for (idx, (channel, payload)) in packets.into_iter().enumerate() {
        let raw = encode_packet(&payload).expect("encode_packet failed");
        let dec_pkt = decode_packet(&raw).expect("decode_packet failed");
        assert_eq!(dec_pkt, payload, "packet roundtrip mismatch at index {idx}");

        let env = WireEnvelope {
            channel,
            seq: (idx as u16).wrapping_add(65_530),
            ack: 42,
            ack_bits: 0xDEAD_BEEF,
            payload,
        };
        let bytes = encode_envelope(&env).expect("encode_envelope failed");
        let decoded = decode_envelope(&bytes).expect("decode_envelope failed");
        assert_eq!(decoded, env, "envelope roundtrip mismatch at index {idx}");
    }
}

#[test]
fn sequence_wraparound_semantics() {
    assert!(seq_more_recent(1, 0));
    assert!(!seq_more_recent(0, 1));
    assert!(!seq_more_recent(42, 42));

    assert!(seq_more_recent(0, 65_535));
    assert!(seq_more_recent(10, 65_530));
    assert!(!seq_more_recent(65_535, 0));
    assert!(!seq_more_recent(65_530, 10));

    assert!(seq_more_recent(32_768, 0));
    assert!(!seq_more_recent(0, 32_768));

    assert_eq!(seq_diff(0, 65_535), 1);
    assert_eq!(seq_diff(65_535, 0), -1);
    assert_eq!(seq_diff(5, 65_534), 7);
}

#[test]
fn world_snapshot_flate2_chunk_split_reassemble_roundtrip() {
    let mut raw_sav = String::with_capacity(1_750_000);
    for i in 0..18_000 {
        raw_sav.push_str(&format!(
            "actor_{i:05}=pos:({:.3},{:.3},{:.3});rot:(0,0,0,1);scene:Deck_{};locked:{}\n",
            (i as f32) * 0.125,
            ((i % 13) as f32) * 0.5,
            -((i % 97) as f32) * 0.25,
            i % 6,
            i % 2 == 0
        ));
    }
    assert!(raw_sav.len() > 1_200_000);

    let compressed = compress_world_snapshot(raw_sav.as_bytes()).expect("compress failed");
    assert!(
        compressed.len() < raw_sav.len() / 4,
        "expected strong compression ratio: {} -> {}",
        raw_sav.len(),
        compressed.len()
    );

    let chunks = split_snapshot_chunks(42, &compressed, SNAPSHOT_CHUNK_SIZE);
    assert!(chunks.len() >= 2, "expected multiple 32 KiB chunks");
    for pkt in &chunks {
        if let Packet::WorldSnapshotChunk { data, .. } = pkt {
            assert!(data.len() <= SNAPSHOT_CHUNK_SIZE);
        } else {
            panic!("expected WorldSnapshotChunk");
        }
    }

    let mut assembler = SnapshotAssembler::new();
    let mut completed = None;
    for (idx, pkt) in chunks.iter().rev().enumerate() {
        let Packet::WorldSnapshotChunk {
            transfer_id,
            chunk_index,
            total_chunks,
            data,
        } = pkt
        else {
            unreachable!()
        };
        let res = assembler
            .push_chunk(*transfer_id, *chunk_index, *total_chunks, data.clone())
            .expect("push_chunk failed");
        if idx == 0 {
            let dup = assembler
                .push_chunk(*transfer_id, *chunk_index, *total_chunks, data.clone())
                .expect("duplicate push_chunk failed");
            assert!(dup.is_none());
        }
        if let Some(bytes) = res {
            completed = Some(bytes);
        }
    }

    let reconstructed = completed.expect("snapshot should be complete");
    assert_eq!(reconstructed, raw_sav.as_bytes());
    assert!(assembler.progress().is_none());
}

#[test]
fn persistent_guid_parse_str_roundtrips_display_mixed_endian_layout() {
    let original = PersistentGuid([
        0x12, 0x9E, 0xAC, 0x3C, 0x2D, 0xF2, 0xB6, 0x4B, 0xA0, 0x4B, 0x01, 0x05, 0xD0, 0xCD, 0x86,
        0xB0,
    ]);
    let text = original.to_string();
    assert_eq!(text, "3cac9e12-f22d-4bb6-a04b-0105d0cd86b0");
    assert_eq!(PersistentGuid::parse_str(&text), Some(original));
    assert_eq!(
        PersistentGuid::parse_str(&text.to_ascii_uppercase()),
        Some(original)
    );
    assert_eq!(PersistentGuid::parse_str("not-a-guid"), None);
    assert_eq!(PersistentGuid::parse_str(""), None);
}

#[test]
fn sanitize_client_snapshot_detaches_host_items_preserves_records_and_extracts_worn_restraints() {
    let sandy_guid = "3cac9e12-f22d-4bb6-a04b-0105d0cd86b0";
    let gail_guid = "91d79c0b-023e-4e9d-87ca-366fc9a00e60";
    let shirt_guid = "06e8a6d2-996e-4cb6-8ec2-f236fdf4b6f0";
    let collar_guid = "2ac35b1c-d2e3-4413-8af5-f5f414a9f10d";
    let bag_guid = "aaaa1111-2222-3333-4444-555566667777";
    let sav = [
        "session: version=\"0.23\" ### scenes=[\"Root\",\"Actors\",\"LV 15\"]",
        "5bd4cf4a-8556-4f1b-ada8-56ca9d48a70d_Proto.Character: guid=\"5bd4cf4a-8556-4f1b-ada8-56ca9d48a70d\" ### name=\"DAL\" ### active=true ### iskinematic=true ### sceneindependent=true ### controlmode=0",
        &format!("{sandy_guid}_Proto.Character: guid=\"{sandy_guid}\" ### name=\"SANDY\" ### active=true ### iskinematic=true ### prefabname=\"sandy\" ### sceneindependent=true ### controlmode=1 ### stance=11"),
        &format!("{shirt_guid}_Proto.Item: guid=\"{shirt_guid}\" ### name=\"WorkShirt\" ### active=true ### isinstantiated=false ### iskinematic=false ### prefabname=\"workshirt\" ### owner=\"{sandy_guid}\" ### attachmentlevel=0 ### attachmentparams=[\"body\"]"),
        &format!("{collar_guid}_Proto.Item: guid=\"{collar_guid}\" ### name=\"Sandy's slave collar\" ### active=true ### isinstantiated=true ### prefabname=\"elegancecollar\" ### owner=\"{sandy_guid}\" ### attachmentlevel=1 ### attachmentparams=[\"neck\"] ### security=75.5 ### lock=true"),
        &format!("{bag_guid}_Proto.Item: guid=\"{bag_guid}\" ### name=\"Host Pouch\" ### prefabname=\"pouch\" ### owner=\"{sandy_guid}\" ### attachmentlevel=0 ### attachmentparams=[\"waist\"]"),
        &format!("bbbb1111-2222-3333-4444-555566667777_Proto.Item: guid=\"bbbb1111-2222-3333-4444-555566667777\" ### name=\"Nested Key\" ### owner=\"{bag_guid}\""),
        "efc3cc1c-acdb-4e89-992b-b09edf32fa20_Proto.Item: guid=\"efc3cc1c-acdb-4e89-992b-b09edf32fa20\" ### name=\"Loose Handcuffs\" ### active=true ### iskinematic=false",
        &format!("70e4874b-ac3b-4d02-b318-2f3849723085_Proto.Item: guid=\"70e4874b-ac3b-4d02-b318-2f3849723085\" ### name=\"BreakawayBoots\" ### owner=\"{gail_guid}\""),
        "11112222-3333-4444-5555-666677778888_Proto.Door: guid=\"11112222-3333-4444-5555-666677778888\" ### name=\"AirlockDoor\" ### locked=false",
    ]
    .join("\n");

    let extracted = extract_and_sanitize_client_snapshot(&sav, None);
    let sanitized = &extracted.sanitized_sav;

    // Host's items are DETACHED (not owned by Client's SANDY) yet PRESERVED in the save so
    // Session::RestoreScene never destroys scene-resident clothes/restraints before PeerBody(1) binds!
    assert!(!sanitized.contains(&format!("owner=\"{sandy_guid}\"")));
    assert!(sanitized.contains("WorkShirt"));
    assert!(sanitized.contains("Sandy's slave collar"));
    assert!(sanitized.contains("Host Pouch"));
    // Nested key stays owned by Host Pouch (NOT Client's SANDY) so it travels with Host Pouch!
    assert!(sanitized.contains(&format!("name=\"Nested Key\" ### owner=\"{bag_guid}\"")));
    assert!(sanitized.contains("Loose Handcuffs"));
    assert!(sanitized.contains(&format!(
        "name=\"BreakawayBoots\" ### owner=\"{gail_guid}\""
    )));
    assert!(sanitized.contains("AirlockDoor"));
    assert!(sanitized.contains("name=\"DAL\""));

    let shirt_line = sanitized
        .lines()
        .find(|l| l.contains("WorkShirt"))
        .expect("WorkShirt line preserved");
    assert!(!shirt_line.contains("owner="));
    assert!(!shirt_line.contains("attachmentparams="));
    assert!(!shirt_line.contains("attachmentlevel="));
    assert!(shirt_line.contains("iskinematic=true"));
    assert!(shirt_line.contains("active=true"));

    // Extracted Host worn items preserve exact GUIDs, params, levels, lock, and security!
    assert_eq!(extracted.host_worn_items.len(), 3);
    assert_eq!(
        extracted.host_worn_items[0].item_guid,
        PersistentGuid::parse_str(shirt_guid).unwrap()
    );
    assert_eq!(extracted.host_worn_items[0].prefab_name, "workshirt");
    assert_eq!(extracted.host_worn_items[0].attachment_params, vec!["body"]);
    assert_eq!(extracted.host_worn_items[0].attachment_level, 0);
    assert!(!extracted.host_worn_items[0].is_instantiated);

    assert_eq!(
        extracted.host_worn_items[1].item_guid,
        PersistentGuid::parse_str(collar_guid).unwrap()
    );
    assert_eq!(extracted.host_worn_items[1].prefab_name, "elegancecollar");
    assert_eq!(extracted.host_worn_items[1].attachment_params, vec!["neck"]);
    assert_eq!(extracted.host_worn_items[1].attachment_level, 1);
    assert_eq!(extracted.host_worn_items[1].locked, Some(true));
    assert_eq!(extracted.host_worn_items[1].security, Some(75.5));
    assert!(extracted.host_worn_items[1].is_instantiated);

    let sandy_line = sanitized
        .lines()
        .find(|l| l.contains("name=\"SANDY\""))
        .expect("SANDY line preserved");
    assert!(sandy_line.contains("controlmode=0"));
    assert!(sandy_line.contains("iskinematic=false"));
    assert!(!sandy_line.contains("controlmode=1"));
    assert!(!sandy_line.contains("iskinematic=true"));

    // Explicit host_player_guid override detaches only that GUID's items.
    let extracted_gail = extract_and_sanitize_client_snapshot(&sav, Some(gail_guid));
    assert!(!extracted_gail
        .sanitized_sav
        .contains(&format!("owner=\"{gail_guid}\"")));
    assert!(extracted_gail
        .sanitized_sav
        .contains(&format!("owner=\"{sandy_guid}\"")));
    assert_eq!(extracted_gail.host_worn_items.len(), 1);
}

#[test]
fn sanitize_client_snapshot_neutralizes_and_extracts_host_tethers_only() {
    let sandy_guid = "3cac9e12-f22d-4bb6-a04b-0105d0cd86b0";
    let collar_guid = "2ac35b1c-d2e3-4413-8af5-f5f414a9f10d";
    let hook_guid = "44444444-5555-6666-7777-888888888888";
    let npc_guid = "91d79c0b-023e-4e9d-87ca-366fc9a00e60";
    let post_guid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

    let sav = [
        format!("{sandy_guid}_Proto.Character: guid=\"{sandy_guid}\" ### name=\"SANDY\" ### active=true ### iskinematic=true ### prefabname=\"sandy\" ### sceneindependent=true ### controlmode=1"),
        format!("{collar_guid}_Proto.Item: guid=\"{collar_guid}\" ### name=\"Sandy's slave collar\" ### owner=\"{sandy_guid}\" ### lock=true"),
        // Tether referencing player_guid directly
        format!("11111111-1111-1111-1111-111111111111_Proto.Tether: guid=\"11111111-1111-1111-1111-111111111111\" ### isactive=true ### src=\"{sandy_guid}\" ### tgt=\"{hook_guid}\" ### spring=\"1.5/0/1.5/1.5\" ### max=\"3/0/3/3\""),
        // Tether referencing Host's worn collar item
        format!("22222222-2222-2222-2222-222222222222_Proto.Tether: guid=\"22222222-2222-2222-2222-222222222222\" ### isactive=true ### src=\"{hook_guid}\" ### tgt=\"{collar_guid}\""),
        // Unrelated NPC-to-post tether must remain active and intact
        format!("33333333-3333-3333-3333-333333333333_Proto.Tether: guid=\"33333333-3333-3333-3333-333333333333\" ### isactive=true ### src=\"{npc_guid}\" ### tgt=\"{post_guid}\""),
    ]
    .join("\n");

    let extracted = extract_and_sanitize_client_snapshot(&sav, None);
    let sanitized = &extracted.sanitized_sav;
    let zero_guid = "00000000-0000-0000-0000-000000000000";

    let t1 = sanitized
        .lines()
        .find(|l| l.starts_with("11111111-"))
        .expect("player tether line preserved");
    assert!(t1.contains("isactive=false"));
    assert!(t1.contains(&format!("src=\"{zero_guid}\"")));
    assert!(t1.contains(&format!("tgt=\"{zero_guid}\"")));
    assert!(!t1.contains("isactive=true"));
    assert!(!t1.contains(sandy_guid));

    let t2 = sanitized
        .lines()
        .find(|l| l.starts_with("22222222-"))
        .expect("collar tether line preserved");
    assert!(t2.contains("isactive=false"));
    assert!(t2.contains(&format!("src=\"{zero_guid}\"")));
    assert!(t2.contains(&format!("tgt=\"{zero_guid}\"")));
    assert!(!t2.contains(collar_guid));

    let t3 = sanitized
        .lines()
        .find(|l| l.starts_with("33333333-"))
        .expect("unrelated NPC tether line preserved");
    assert!(t3.contains("isactive=true"));
    assert!(t3.contains(npc_guid));
    assert!(t3.contains(post_guid));

    // Extracted Host tethers remap Host player_guid -> PeerBody(HOST_PEER_ID) while keeping item/world GUIDs!
    assert_eq!(extracted.host_tethers.len(), 2);
    assert_eq!(
        extracted.host_tethers[0].source,
        TargetRef::PeerBody(HOST_PEER_ID)
    );
    assert_eq!(
        extracted.host_tethers[0].target,
        TargetRef::WorldGuid(PersistentGuid::parse_str(hook_guid).unwrap())
    );
    assert!((extracted.host_tethers[0].spring_factor - 1.5).abs() < 1e-4);
    assert!((extracted.host_tethers[0].max_distance_factor - 3.0).abs() < 1e-4);

    assert_eq!(
        extracted.host_tethers[1].source,
        TargetRef::WorldGuid(PersistentGuid::parse_str(hook_guid).unwrap())
    );
    assert_eq!(
        extracted.host_tethers[1].target,
        TargetRef::WorldGuid(PersistentGuid::parse_str(collar_guid).unwrap())
    );
}

#[test]
fn character_vitals_quantization_delta_gating_and_status_edge() {
    assert_eq!(PROTOCOL_VERSION, 10);
    assert_eq!(character_status::HAS_COLLAR, 1 << 11);
    assert_eq!(character_attitude::SUBMISSIVE, 100);
    assert_eq!(character_attitude::CASUAL, 200);
    assert_eq!(character_attitude::DOMINANT, 300);
    let rested = CharacterVitalsData::rested(1);
    let mut dom = rested;
    dom.attitude = character_attitude::DOMINANT;
    assert_eq!(
        dom.should_transmit(Some(&rested), 0.1, 2, 2.0),
        (true, true)
    );
    assert_eq!(character_status::HOPPING, 1 << 9);
    assert_eq!(character_status::SUBMISSIVE, 1 << 10);
    let lower_mask = character_status::CONSCIOUS
        | character_status::ALIVE
        | character_status::CUMMING
        | character_status::IN_PAIN
        | character_status::GAGGED
        | character_status::BLINDFOLDED
        | character_status::BOUND_ARMS
        | character_status::BOUND_LEGS
        | character_status::UPRIGHT;
    assert_eq!(
        lower_mask & (character_status::HOPPING | character_status::SUBMISSIVE),
        0
    );
    let mut hop_vitals = CharacterVitalsData::rested(1);
    hop_vitals.status_flags |= character_status::HOPPING;
    assert_eq!(
        hop_vitals.should_transmit(Some(&CharacterVitalsData::rested(1)), 0.05, 2, 2.0),
        (true, true)
    );
    assert_eq!(quantize_unit_f32(0.0), 0);
    assert_eq!(quantize_unit_f32(1.0), 255);
    assert_eq!(quantize_unit_f32(f32::NAN), 0);
    assert!((dequantize_unit_u8(quantize_unit_f32(0.35)) - 0.35).abs() < 0.005);
    assert!((dequantize_unit_u8(quantize_unit_f32(0.65)) - 0.65).abs() < 0.005);
    assert_eq!(quantize_signed_f32(-1.0), -127);
    assert_eq!(quantize_signed_f32(1.0), 127);
    assert!((dequantize_signed_i8(quantize_signed_f32(-0.5)) - (-0.5)).abs() < 0.01);

    let base = CharacterVitalsData::rested(1);
    assert_eq!(base.should_transmit(None, 0.0, 2, 2.0), (true, true));
    assert_eq!(
        base.should_transmit(Some(&base), 0.25, 2, 2.0),
        (false, false)
    );
    assert_eq!(
        base.should_transmit(Some(&base), 2.0, 2, 2.0),
        (true, false)
    );

    let mut small = base;
    small.stamina = base.stamina.saturating_sub(1);
    assert_eq!(
        small.should_transmit(Some(&base), 0.5, 2, 2.0),
        (false, false)
    );

    let mut sweaty = base;
    sweaty.sweat = quantize_unit_f32(0.65);
    assert_eq!(
        sweaty.should_transmit(Some(&base), 0.25, 2, 2.0),
        (true, false)
    );
    assert!(sweaty.skin_shine_changed(&base, 2));
    assert!(!sweaty.nipples_changed(&base, 2));

    let mut gagged = base;
    gagged.status_flags |= character_status::GAGGED;
    assert_eq!(
        gagged.should_transmit(Some(&base), 0.1, 2, 2.0),
        (true, true)
    );
}

#[test]
fn smallest_three_quat_pack_unpack_preserves_all_axes_and_hemispheres() {
    let cases = [
        NetQuat::IDENTITY,
        NetQuat::new(0.0, 1.0, 0.0, 0.0),
        NetQuat::new(1.0, 0.0, 0.0, 0.0),
        NetQuat::new(0.0, 0.0, 1.0, 0.0),
        NetQuat::new(-0.3, 0.5, -0.4, 0.7).normalized(),
        NetQuat::new(0.85, -0.25, 0.15, -0.43).normalized(),
        NetQuat::new(-0.1, -0.82, 0.45, -0.34).normalized(),
        NetQuat::new(0.2, 0.3, -0.88, -0.31).normalized(),
    ];
    for q in cases {
        let packed = pack_smallest_three_quat(q);
        let unpacked = unpack_smallest_three_quat(packed);
        // Quaternions q and -q represent the identical 3D rotation (`|dot| ~ 1.0`).
        let dot = q.dot(unpacked).abs();
        assert!(
            dot > 0.9999,
            "smallest-3 roundtrip drift for {q:?}: unpacked={unpacked:?} dot={dot}"
        );
    }
}
