use super::*;
use crate::protocol::compress_world_snapshot;
use std::net::{IpAddr, Ipv4Addr};
use std::time::Instant;

fn wait_for_event<F>(rx: &Receiver<NetToGame>, timeout: Duration, mut pred: F) -> NetToGame
where
    F: FnMut(&NetToGame) -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(rem.min(Duration::from_millis(50))) {
            Ok(ev) => {
                if pred(&ev) {
                    return ev;
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                panic!("network event channel disconnected while waiting");
            }
        }
    }
    panic!("timed out waiting for expected NetToGame event");
}

#[test]
fn connect_token_enforces_60_second_timeout_and_three_channels() {
    let cfg = build_connection_config();
    assert_eq!(cfg.server_channels_config.len(), 3);
    assert_eq!(cfg.client_channels_config.len(), 3);
    assert_eq!(cfg.server_channels_config[0].channel_id, 0);
    assert_eq!(cfg.server_channels_config[1].channel_id, 1);
    assert_eq!(cfg.server_channels_config[2].channel_id, 2);

    let token = generate_client_connect_token(
        unix_now(),
        42,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 7777),
    )
    .expect("token generation failed");
    assert_eq!(token.timeout_seconds, 60);
}

#[test]
fn ch0_sequence_filter_handles_wraparound_and_drops_stale() {
    let mut filter = Ch0SequenceFilter::new();
    assert!(filter.accept(2, 10));
    assert!(!filter.accept(2, 9));
    assert!(!filter.accept(2, 10));
    assert!(filter.accept(2, 11));

    assert!(filter.accept(3, 65_534));
    assert!(filter.accept(3, 65_535));
    assert!(filter.accept(3, 0));
    assert!(!filter.accept(3, 65_535));
    assert!(filter.accept(3, 1));
}

#[test]
fn localhost_renet2_udp_full_coop_integration() {
    let host_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let mut host = NetRuntime::start_host(
        host_addr,
        "HostPlayer".to_string(),
        7,
        CharacterAppearance::default(),
    )
    .expect("start_host failed");
    let bound_host = host.bound_addr();

    let mut client = NetRuntime::start_client(
        bound_host,
        "ClientPlayer".to_string(),
        CharacterAppearance {
            template_name: "Crew_B".to_string(),
            skin_tint: [0.9, 0.8, 0.7, 1.0],
            roughness: 0.35,
            clothes_prefabs: vec!["PilotSuit".to_string()],
        },
    )
    .expect("start_client failed");

    let joined_ev = wait_for_event(host.receiver(), Duration::from_secs(3), |ev| {
        matches!(ev, NetToGame::PeerJoined(_))
    });
    let client_peer_id = match joined_ev {
        NetToGame::PeerJoined(info) => {
            assert_eq!(info.name, "ClientPlayer");
            assert_eq!(info.appearance.template_name, "Crew_B");
            info.peer_id
        }
        _ => unreachable!(),
    };

    let connected_ev = wait_for_event(client.receiver(), Duration::from_secs(3), |ev| {
        matches!(ev, NetToGame::Connected { .. })
    });
    match connected_ev {
        NetToGame::Connected {
            local_peer_id,
            scene_handle,
            peers,
            ..
        } => {
            assert_eq!(local_peer_id, client_peer_id);
            assert_eq!(scene_handle, 7);
            assert_eq!(peers.len(), 2);
        }
        _ => unreachable!(),
    }

    let sample = |x: f32| LocalTransformSample {
        timestamp_ms: 1000,
        pos: NetVec3::new(x, 1.5, -4.0),
        rot: NetQuat::IDENTITY,
        vel: NetVec3::new(1.0, 0.0, 0.0),
        look_dir: NetVec3::new(0.0, 0.0, 1.0),
        stance: 2,
        anim_input: NetVec3::new(0.0, 0.0, 0.8),
        anim_horiz_mag: 0.8,
        is_grounded: true,
        control_mode: 0,
        arms_alternate: 0,
        arms_horizontal: 0,
        arms_vertical: 0,
        guard_height: 0,
        override_arms_weight: 0,
    };
    client
        .send(GameToNet::SendTransformWithSeq {
            seq: 20,
            sample: sample(20.0),
        })
        .unwrap();
    thread::sleep(Duration::from_millis(25));
    client
        .send(GameToNet::SendTransformWithSeq {
            seq: 19,
            sample: sample(19.0),
        })
        .unwrap();
    thread::sleep(Duration::from_millis(25));
    client
        .send(GameToNet::SendTransformWithSeq {
            seq: 21,
            sample: sample(21.0),
        })
        .unwrap();

    let x1 = wait_for_event(host.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::RemoteTransform { .. })
    });
    let x2 = wait_for_event(host.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::RemoteTransform { .. })
    });
    match (x1, x2) {
        (
            NetToGame::RemoteTransform { pos: p1, .. },
            NetToGame::RemoteTransform { pos: p2, .. },
        ) => {
            assert!((p1.x - 20.0).abs() < 1e-4);
            assert!((p2.x - 21.0).abs() < 1e-4);
        }
        _ => unreachable!(),
    }

    let door_guid = PersistentGuid([0xAA; 16]);
    client
        .send(GameToNet::DoorInteract {
            door_guid,
            action: DoorAction::Unlock { with_sound: true },
            locked: false,
            open: false,
        })
        .unwrap();
    let host_door = wait_for_event(host.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyDoorState { .. })
    });
    assert!(matches!(
        host_door,
        NetToGame::ApplyDoorState {
            door_guid: g,
            locked: false,
            initiator_peer_id,
            ..
        } if g == door_guid && initiator_peer_id == client_peer_id
    ));
    let client_door = wait_for_event(client.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyDoorState { .. })
    });
    assert!(matches!(
        client_door,
        NetToGame::ApplyDoorState { door_guid: g, .. } if g == door_guid
    ));

    let elev_guid = PersistentGuid([0xBB; 16]);
    let cabin_pos = NetVec3::new(12.0, 24.0, -8.0);
    client
        .send(GameToNet::ElevatorInteract {
            elevator_guid: elev_guid,
            action: ElevatorAction::Call {
                floor_index: 2,
                force: false,
            },
            target_floor_index: 2,
            cabin_pos,
        })
        .unwrap();

    let host_elev = wait_for_event(host.receiver(), Duration::from_secs(2), |ev| {
        assert!(!matches!(ev, NetToGame::ApplyTeleportOverride { .. }));
        matches!(ev, NetToGame::ApplyElevatorSync { .. })
    });
    assert!(matches!(
        host_elev,
        NetToGame::ApplyElevatorSync {
            elevator_guid: g,
            target_floor_index: 2,
            ..
        } if g == elev_guid
    ));

    let client_elev = wait_for_event(client.receiver(), Duration::from_secs(2), |ev| {
        assert!(!matches!(ev, NetToGame::ApplyTeleportOverride { .. }));
        matches!(ev, NetToGame::ApplyElevatorSync { .. })
    });
    assert!(matches!(
        client_elev,
        NetToGame::ApplyElevatorSync { elevator_guid: g, .. } if g == elev_guid
    ));

    host.send(GameToNet::ElevatorInteract {
        elevator_guid: elev_guid,
        action: ElevatorAction::StartMoving,
        target_floor_index: 3,
        cabin_pos: NetVec3::new(12.0, 36.0, -8.0),
    })
    .unwrap();
    let client_elev_move = wait_for_event(client.receiver(), Duration::from_secs(2), |ev| {
        assert!(!matches!(ev, NetToGame::ApplyTeleportOverride { .. }));
        matches!(
            ev,
            NetToGame::ApplyElevatorSync {
                action: ElevatorAction::StartMoving,
                ..
            }
        )
    });
    assert!(matches!(
        client_elev_move,
        NetToGame::ApplyElevatorSync {
            elevator_guid: g,
            target_floor_index: 3,
            ..
        } if g == elev_guid
    ));
    thread::sleep(Duration::from_millis(80));
    while let Some(ev) = host.try_recv() {
        assert!(!matches!(ev, NetToGame::ApplyTeleportOverride { .. }));
    }
    while let Some(ev) = client.try_recv() {
        assert!(!matches!(ev, NetToGame::ApplyTeleportOverride { .. }));
    }

    let item_guid = PersistentGuid([0xCC; 16]);
    client
        .send(GameToNet::RequestOwnership {
            object_guid: item_guid,
            kind: OwnershipKind::Exclusive,
            lock: true,
        })
        .unwrap();
    let grant = wait_for_event(client.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::OwnershipGranted { .. })
    });
    assert!(matches!(
        grant,
        NetToGame::OwnershipGranted {
            object_guid: g,
            owner_peer_id,
            is_owner_locked: true,
            ..
        } if g == item_guid && owner_peer_id == client_peer_id
    ));

    host.send(GameToNet::RequestOwnership {
        object_guid: item_guid,
        kind: OwnershipKind::Exclusive,
        lock: false,
    })
    .unwrap();
    let denied = wait_for_event(host.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::OwnershipDenied { .. })
    });
    assert!(matches!(
        denied,
        NetToGame::OwnershipDenied {
            object_guid: g,
            current_owner,
            ..
        } if g == item_guid && current_owner == client_peer_id
    ));

    host.send(GameToNet::NotifySceneLoaded { scene_handle: 12 })
        .unwrap();
    let client_loading = wait_for_event(client.receiver(), Duration::from_secs(2), |ev| {
        matches!(
            ev,
            NetToGame::LoadingBarrierUpdate {
                active: true,
                scene_handle: 12,
                ..
            }
        )
    });
    assert!(matches!(
        client_loading,
        NetToGame::LoadingBarrierUpdate { active: true, .. }
    ));

    client
        .send(GameToNet::NotifySceneLoaded { scene_handle: 12 })
        .unwrap();
    let client_cleared = wait_for_event(client.receiver(), Duration::from_secs(2), |ev| {
        matches!(
            ev,
            NetToGame::LoadingBarrierUpdate {
                active: false,
                scene_handle: 12,
                ..
            }
        )
    });
    assert!(matches!(
        client_cleared,
        NetToGame::LoadingBarrierUpdate { active: false, .. }
    ));

    client
        .send(GameToNet::TriggerOneShotEffect {
            kind: "airlock_hiss".to_string(),
            pos: NetVec3::new(1.0, 2.0, 3.0),
            param: 0.75,
        })
        .unwrap();
    let sfx = wait_for_event(host.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::OneShotEffectReceived { .. })
    });
    assert!(matches!(
        sfx,
        NetToGame::OneShotEffectReceived { ref kind, .. } if kind == "airlock_hiss"
    ));

    client
        .send(GameToNet::SendChat("Hello via renet2!".to_string()))
        .unwrap();
    let host_chat = wait_for_event(host.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ChatReceived { .. })
    });
    assert!(matches!(
        host_chat,
        NetToGame::ChatReceived {
            sender_peer_id,
            ref text,
            ..
        } if sender_peer_id == client_peer_id && text == "Hello via renet2!"
    ));

    let scene12_item = PersistentGuid([0xDD; 16]);
    client
        .send(GameToNet::RequestOwnership {
            object_guid: scene12_item,
            kind: OwnershipKind::Exclusive,
            lock: true,
        })
        .unwrap();
    let _ = wait_for_event(
        client.receiver(),
        Duration::from_secs(2),
        |ev| matches!(ev, NetToGame::OwnershipGranted { object_guid, .. } if *object_guid == scene12_item),
    );

    client.shutdown();
    let mut got_left = false;
    let mut got_released = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while !(got_left && got_released) && Instant::now() < deadline {
        if let Ok(ev) = host.receiver().recv_timeout(Duration::from_millis(50)) {
            match ev {
                NetToGame::PeerLeft { peer_id, .. } if peer_id == client_peer_id => {
                    got_left = true;
                }
                NetToGame::OwnershipReleased {
                    object_guid,
                    former_owner_peer_id,
                } if object_guid == scene12_item && former_owner_peer_id == client_peer_id => {
                    got_released = true;
                }
                _ => {}
            }
        }
    }
    assert!(
        got_left,
        "host did not receive PeerLeft on clean disconnect"
    );
    assert!(
        got_released,
        "host did not auto-release departed client's locked ownership"
    );
    host.shutdown();
}

#[test]
fn localhost_renet2_deferred_welcome_and_chunked_world_snapshot_delivery() {
    let host_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let mut host = NetRuntime::start_host_with_profile(
        host_addr,
        "host_uid_0001".to_string(),
        "HostCap".to_string(),
        "Isabelle".to_string(),
        9,
        CharacterAppearance::default(),
        true,
    )
    .expect("start_host_with_profile failed");
    let bound_host = host.bound_addr();

    let mut client = NetRuntime::start_client_with_profile(
        bound_host,
        "client_uid_0002".to_string(),
        "GuestNav".to_string(),
        "Virginia".to_string(),
        CharacterAppearance {
            template_name: "Virginia".to_string(),
            ..CharacterAppearance::default()
        },
    )
    .expect("start_client_with_profile failed");

    let pending = wait_for_event(host.receiver(), Duration::from_secs(3), |ev| {
        matches!(ev, NetToGame::PeerHandshakePending { .. })
    });
    let target_peer_id = match pending {
        NetToGame::PeerHandshakePending { info } => {
            assert_eq!(info.player_uid, "client_uid_0002");
            assert_eq!(info.name, "GuestNav");
            assert_eq!(info.preset, "Virginia");
            info.peer_id
        }
        _ => unreachable!(),
    };

    let mut raw_sav = String::with_capacity(320_000);
    for i in 0..4_000 {
        raw_sav.push_str(&format!("entry_{i:04}=deck_{};state={};\n", i % 5, i * 17));
    }
    let compressed = compress_world_snapshot(raw_sav.as_bytes()).expect("compress failed");
    let expected_spawn = NetVec3::new(4.2, 1.0, -7.5);
    host.send(GameToNet::CompletePeerWelcome {
        target_peer_id,
        scene_handle: 9,
        spawn_pos: Some(expected_spawn),
        spawn_rot: Some(NetQuat::IDENTITY),
        snapshot_compressed: Some(compressed),
    })
    .expect("send CompletePeerWelcome failed");

    let connected = wait_for_event(client.receiver(), Duration::from_secs(3), |ev| {
        matches!(ev, NetToGame::Connected { .. })
    });
    match connected {
        NetToGame::Connected {
            local_peer_id,
            spawn_pos,
            expects_world_snapshot,
            ..
        } => {
            assert_eq!(local_peer_id, target_peer_id);
            assert_eq!(spawn_pos, Some(expected_spawn));
            assert!(expects_world_snapshot);
        }
        _ => unreachable!(),
    }

    let snap_ev = wait_for_event(client.receiver(), Duration::from_secs(5), |ev| {
        matches!(ev, NetToGame::WorldSnapshotReceived { .. })
    });
    match snap_ev {
        NetToGame::WorldSnapshotReceived { raw_save_bytes, .. } => {
            assert_eq!(raw_save_bytes, raw_sav.as_bytes());
        }
        _ => unreachable!(),
    }

    client.shutdown();
    host.shutdown();
}

#[test]
fn localhost_renet2_vitals_reactions_and_late_join_catchup() {
    use crate::protocol::{
        CharacterExpressionData, CharacterSpeechData, CharacterSplatsData, CharacterVitalsData,
        CharacterVocalData, CharacterVocalEvent, ExpressionAction, HOST_PEER_ID, character_status,
        quantize_unit_f32,
    };

    let mut host = NetRuntime::start_host(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        "HostVitals".to_string(),
        5,
        CharacterAppearance::default(),
    )
    .expect("host start failed");
    let host_addr = host.bound_addr();

    // Seed Host vitals & splats BEFORE client joins to exercise SceneReady catchup.
    let host_vitals = CharacterVitalsData {
        peer_id: HOST_PEER_ID,
        seq: 1,
        status_flags: character_status::RESTED_DEFAULT | character_status::GAGGED,
        stamina: quantize_unit_f32(0.35),
        sweat: quantize_unit_f32(0.65),
        ..CharacterVitalsData::rested(HOST_PEER_ID)
    };
    host.send(GameToNet::SendCharacterVitals {
        data: host_vitals,
        reliable: true,
    })
    .unwrap();
    host.send(GameToNet::SendCharacterSplats(CharacterSplatsData {
        peer_id: HOST_PEER_ID,
        serialized_splats: "splat_host_01".to_string(),
    }))
    .unwrap();

    let mut client = NetRuntime::start_client(
        host_addr,
        "ClientVitals".to_string(),
        CharacterAppearance::default(),
    )
    .expect("client start failed");

    let connected = wait_for_event(client.receiver(), Duration::from_secs(3), |ev| {
        matches!(ev, NetToGame::Connected { .. })
    });
    let client_peer_id = match connected {
        NetToGame::Connected { local_peer_id, .. } => local_peer_id,
        _ => unreachable!(),
    };

    // Client signals SceneReady -> receives Host's cached vitals + splats.
    client
        .send(GameToNet::NotifySceneLoaded { scene_handle: 5 })
        .unwrap();
    let catchup_vitals = wait_for_event(client.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyCharacterVitals(_))
    });
    assert!(matches!(
        catchup_vitals,
        NetToGame::ApplyCharacterVitals(v)
            if v.peer_id == HOST_PEER_ID
                && v.stamina == quantize_unit_f32(0.35)
                && v.sweat == quantize_unit_f32(0.65)
                && (v.status_flags & character_status::GAGGED) != 0
    ));
    let catchup_splats = wait_for_event(client.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyCharacterSplats(_))
    });
    assert!(matches!(
        catchup_splats,
        NetToGame::ApplyCharacterSplats(s)
            if s.peer_id == HOST_PEER_ID && s.serialized_splats == "splat_host_01"
    ));

    // Host -> Client expression, vocal, and speech delivery.
    host.send(GameToNet::SendCharacterExpression(
        CharacterExpressionData {
            peer_id: HOST_PEER_ID,
            action: ExpressionAction::Start {
                expr_type: 2,
                name: "pouty".to_string(),
                priority: 50,
                weight: 1.0,
                fade_in: 0.1,
                exec_duration: 3.0,
                fade_out: 0.2,
            },
        },
    ))
    .unwrap();
    host.send(GameToNet::SendCharacterVocal(CharacterVocalData {
        peer_id: HOST_PEER_ID,
        event: CharacterVocalEvent::DamageSound {
            type_str: "blunt".to_string(),
            body_part: 60,
            intensity: 0.8,
        },
    }))
    .unwrap();
    host.send(GameToNet::SendCharacterSpeech(CharacterSpeechData {
        peer_id: HOST_PEER_ID,
        node_full_name: "Ship/Deck/Line1".to_string(),
        speech_type: 0,
        text: "Привет!".to_string(),
        volume: 0.9,
        clarity: 0.4,
        duration: 2.5,
    }))
    .unwrap();

    let mut got_expr = None;
    let mut got_vocal = None;
    let mut got_speech = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    while (got_expr.is_none() || got_vocal.is_none() || got_speech.is_none())
        && Instant::now() < deadline
    {
        if let Ok(ev) = client.receiver().recv_timeout(Duration::from_millis(20)) {
            match ev {
                NetToGame::ApplyCharacterExpression(e) => got_expr = Some(e),
                NetToGame::ApplyCharacterVocal(v) => got_vocal = Some(v),
                NetToGame::ApplyCharacterSpeech(s) => got_speech = Some(s),
                _ => {}
            }
        }
    }
    assert!(
        got_expr.as_ref().is_some_and(|e| e.peer_id == HOST_PEER_ID),
        "missing ApplyCharacterExpression"
    );
    assert!(
        got_vocal
            .as_ref()
            .is_some_and(|v| v.peer_id == HOST_PEER_ID),
        "missing ApplyCharacterVocal"
    );
    assert!(
        got_speech.as_ref().is_some_and(|s| {
            s.peer_id == HOST_PEER_ID
                && s.text == "Привет!"
                && s.node_full_name == "Ship/Deck/Line1"
        }),
        "missing ApplyCharacterSpeech"
    );

    // Client -> Host vitals with stale-sequence drop on Ch0.
    let mut client_v2 = CharacterVitalsData::rested(client_peer_id);
    client_v2.seq = 10;
    client_v2.stamina = quantize_unit_f32(0.40);
    client
        .send(GameToNet::SendCharacterVitals {
            data: client_v2,
            reliable: false,
        })
        .unwrap();
    let rx_host_v = wait_for_event(host.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyCharacterVitals(_))
    });
    assert!(matches!(
        rx_host_v,
        NetToGame::ApplyCharacterVitals(v) if v.peer_id == client_peer_id && v.seq == 10
    ));

    // Host -> Client 16-bone PlayerRagdollPose delivery on Ch0.
    let ragdoll_pose = crate::protocol::PlayerRagdollPoseData {
        peer_id: HOST_PEER_ID,
        seq: 7,
        hips_pos: NetVec3::new(1.5, -149.1, -2.2),
        hips_rot: NetQuat::IDENTITY,
        bone_rots: [[0, 0, 0]; crate::protocol::RAGDOLL_CHILD_BONE_COUNT],
    };
    host.send(GameToNet::SendRagdollPose(ragdoll_pose)).unwrap();
    let rx_ragdoll = wait_for_event(client.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyRagdollPose(_))
    });
    assert!(matches!(
        rx_ragdoll,
        NetToGame::ApplyRagdollPose(p) if p.peer_id == HOST_PEER_ID && p.seq == 7
    ));

    // Host -> Client CharacterAnimEvent delivery on Ch1 (ReliableOrdered).
    let anim_ev = crate::protocol::CharacterAnimEventData {
        peer_id: HOST_PEER_ID,
        kind: crate::protocol::AnimEventKind::Operation {
            phase: 1,
            mirror: false,
        },
        layer_suffix: 20,
        state_name: "Pickup".to_string(),
        layer_weight: 255,
        ease_in_ms: 100,
        ease_out_ms: 200,
        duration_ms: 600,
    };
    host.send(GameToNet::SendCharacterAnimEvent(anim_ev))
        .unwrap();
    let rx_anim = wait_for_event(client.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyCharacterAnimEvent(_))
    });
    assert!(matches!(
        rx_anim,
        NetToGame::ApplyCharacterAnimEvent(a)
            if a.peer_id == HOST_PEER_ID && a.state_name == "Pickup" && a.layer_suffix == 20
    ));

    client.shutdown();
    host.shutdown();
}

#[test]
fn bystander_vibe_shock_broadcast_while_inject_stays_targeted() {
    use crate::protocol::{
        DeviceControlKind, HOST_PEER_ID, InjectorMode, ShockCommand, VibeCommand,
    };

    let mut host = NetRuntime::start_host(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        "Host".to_string(),
        2,
        CharacterAppearance::default(),
    )
    .expect("host start failed");
    let host_addr = host.bound_addr();

    let mut cass = NetRuntime::start_client(
        host_addr,
        "Cass".to_string(),
        CharacterAppearance::default(),
    )
    .expect("cass start failed");
    let cass_pid = match wait_for_event(cass.receiver(), Duration::from_secs(3), |ev| {
        matches!(ev, NetToGame::Connected { .. })
    }) {
        NetToGame::Connected { local_peer_id, .. } => local_peer_id,
        _ => unreachable!(),
    };

    let mut kali = NetRuntime::start_client(
        host_addr,
        "Kali".to_string(),
        CharacterAppearance::default(),
    )
    .expect("kali start failed");
    let kali_pid = match wait_for_event(kali.receiver(), Duration::from_secs(3), |ev| {
        matches!(ev, NetToGame::Connected { .. })
    }) {
        NetToGame::Connected { local_peer_id, .. } => local_peer_id,
        _ => unreachable!(),
    };
    assert_ne!(cass_pid, kali_pid);

    // 1. Cass -> Kali Vibe: Host, Kali (target), AND Cass (remote holder) all receive it.
    let vibe_cmd = DeviceControlKind::Vibe(VibeCommand::Pattern(2));
    cass.send(GameToNet::SendPeerDeviceControl {
        target_peer_id: kali_pid,
        command: vibe_cmd.clone(),
    })
    .unwrap();
    let host_vibe = wait_for_event(host.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyPeerDeviceControl { .. })
    });
    let kali_vibe = wait_for_event(kali.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyPeerDeviceControl { .. })
    });
    let cass_vibe = wait_for_event(cass.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyPeerDeviceControl { .. })
    });
    for ev in [host_vibe, kali_vibe, cass_vibe] {
        assert!(matches!(
            ev,
            NetToGame::ApplyPeerDeviceControl {
                actor_peer_id,
                target_peer_id,
                command: DeviceControlKind::Vibe(VibeCommand::Pattern(2)),
            } if actor_peer_id == cass_pid && target_peer_id == kali_pid
        ));
    }

    // 2. Host -> Kali Shock: BOTH Kali (target) and bystander Cass receive it.
    let shock_cmd = DeviceControlKind::Shock(ShockCommand::Zap {
        power: 0.75,
        duration: 1.0,
    });
    host.send(GameToNet::SendPeerDeviceControl {
        target_peer_id: kali_pid,
        command: shock_cmd,
    })
    .unwrap();
    let kali_shock = wait_for_event(kali.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyPeerDeviceControl { .. })
    });
    let cass_shock = wait_for_event(cass.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyPeerDeviceControl { .. })
    });
    for ev in [kali_shock, cass_shock] {
        assert!(matches!(
            ev,
            NetToGame::ApplyPeerDeviceControl {
                actor_peer_id: HOST_PEER_ID,
                target_peer_id,
                command: DeviceControlKind::Shock(ShockCommand::Zap { .. }),
            } if target_peer_id == kali_pid
        ));
    }

    // 3. Cass -> Kali Inject: ONLY Kali receives it (Host bystander does not).
    cass.send(GameToNet::SendPeerDeviceControl {
        target_peer_id: kali_pid,
        command: DeviceControlKind::Inject(InjectorMode::Sedative),
    })
    .unwrap();
    let kali_inj = wait_for_event(kali.receiver(), Duration::from_secs(2), |ev| {
        matches!(ev, NetToGame::ApplyPeerDeviceControl { .. })
    });
    assert!(matches!(
        kali_inj,
        NetToGame::ApplyPeerDeviceControl {
            actor_peer_id,
            target_peer_id,
            command: DeviceControlKind::Inject(InjectorMode::Sedative),
        } if actor_peer_id == cass_pid && target_peer_id == kali_pid
    ));
    let host_got_inject = (0..10).any(|_| {
        host.receiver()
            .recv_timeout(Duration::from_millis(15))
            .is_ok_and(|ev| {
                matches!(
                    ev,
                    NetToGame::ApplyPeerDeviceControl {
                        command: DeviceControlKind::Inject(_),
                        ..
                    }
                )
            })
    });
    assert!(
        !host_got_inject,
        "Inject must stay targeted to target_peer_id only"
    );

    kali.shutdown();
    cass.shutdown();
    host.shutdown();
}
