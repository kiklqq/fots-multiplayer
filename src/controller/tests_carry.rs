use super::*;
use crate::protocol::{CarryStyle, HOST_PEER_ID, PeerActionKind};
use crate::transport::{CarryTable, GameToNet};
use crate::ui_state::MpCommand;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn carry_table_enforces_mutual_exclusion_stop_and_disconnect_cleanup() {
    use crate::protocol::Packet;

    let mut table = CarryTable::new();
    // Self-carry or zero peer IDs must be rejected.
    assert!(table.try_start(1, 1, CarryStyle::Shoulder).is_none());
    assert!(table.try_start(0, 2, CarryStyle::Shoulder).is_none());
    assert!(table.try_start(1, 0, CarryStyle::Front).is_none());

    // Valid carry: Peer #1 carries Peer #2 (Shoulder).
    assert_eq!(
        table.try_start(1, 2, CarryStyle::Shoulder),
        Some(Packet::CarryState {
            carrier_peer_id: 1,
            carried_peer_id: 2,
            style: Some(CarryStyle::Shoulder),
        })
    );
    assert_eq!(table.carrying(1), Some((2, CarryStyle::Shoulder)));
    assert_eq!(table.carried_by(2), Some((1, CarryStyle::Shoulder)));
    assert!(table.is_peer_busy(1));
    assert!(table.is_peer_busy(2));

    // Mutual exclusion: neither #1 nor #2 can enter another carry pair.
    assert!(table.try_start(1, 3, CarryStyle::Front).is_none());
    assert!(table.try_start(2, 3, CarryStyle::Front).is_none());
    assert!(table.try_start(3, 1, CarryStyle::Shoulder).is_none());
    assert!(table.try_start(3, 2, CarryStyle::Front).is_none());

    // Disjoint pair (#3 carries #4) is allowed simultaneously.
    assert_eq!(
        table.try_start(3, 4, CarryStyle::Front),
        Some(Packet::CarryState {
            carrier_peer_id: 3,
            carried_peer_id: 4,
            style: Some(CarryStyle::Front),
        })
    );
    assert_eq!(table.catchup_packets().len(), 2);

    // Wrong carrier cannot stop #1's carry.
    assert!(table.stop(2, 1).is_none());
    assert!(table.stop(1, 3).is_none());

    // #1 puts down #2 cleanly.
    assert_eq!(
        table.stop(1, 2),
        Some(Packet::CarryState {
            carrier_peer_id: 1,
            carried_peer_id: 2,
            style: None,
        })
    );
    assert!(!table.is_peer_busy(1));
    assert!(!table.is_peer_busy(2));

    // Disconnecting carried peer #4 auto-clears #3's carry.
    assert_eq!(
        table.remove_peer(4),
        vec![Packet::CarryState {
            carrier_peer_id: 3,
            carried_peer_id: 4,
            style: None,
        }]
    );
    assert!(table.is_empty());
}

#[test]
fn coop_carry_end_to_end_putdown_command_and_disconnect_cleanup() {
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    let mut host = MultiplayerController::new();
    let mut client = MultiplayerController::new();
    let tmp_dir = std::env::temp_dir().join(format!(
        "fots_mp_carry_test_{}",
        crate::profile::generate_player_uid()
    ));
    host.profile_path = Some(tmp_dir.join("host_profile.json"));
    client.profile_path = Some(tmp_dir.join("client_profile.json"));
    host.on_scene_loaded(11);
    client.on_scene_loaded(11);

    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "CarryHost".to_string(),
    });
    let host_addr = host.snapshot().bound_addr.expect("host bound_addr");
    let connect_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), host_addr.port());
    client.handle_command(MpCommand::Connect {
        addr: connect_addr,
        name: "CarryClient".to_string(),
    });

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut client_peer_id = 0u32;
    while Instant::now() < deadline {
        host.tick(0.016);
        client.tick(0.016);
        let c = client.snapshot();
        if c.local_peer_id != 0 && host.snapshot().peers.len() == 1 {
            client_peer_id = c.local_peer_id;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_ne!(client_peer_id, 0);

    // 1. Host requests Shoulder carry on Client -> Host arbitrates & broadcasts CarryState.
    if let Some(rt) = &host.runtime {
        rt.send(GameToNet::SendPeerAction {
            target_peer_id: client_peer_id,
            action: PeerActionKind::CarryStart {
                style: CarryStyle::Shoulder,
            },
        })
        .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        host.tick(0.016);
        client.tick(0.016);
        if host.carry_table().carrying(HOST_PEER_ID) == Some((client_peer_id, CarryStyle::Shoulder))
            && client.carry_table().carried_by(client_peer_id)
                == Some((HOST_PEER_ID, CarryStyle::Shoulder))
        {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        host.snapshot().carrying_peer_name.as_deref(),
        Some("CarryClient")
    );
    assert_eq!(
        client.carry_table().carried_by(client_peer_id),
        Some((HOST_PEER_ID, CarryStyle::Shoulder))
    );

    // 2. Mutual exclusion: while carried, Client attempting to carry Host must be ignored.
    if let Some(rt) = &client.runtime {
        rt.send(GameToNet::SendPeerAction {
            target_peer_id: HOST_PEER_ID,
            action: PeerActionKind::CarryStart {
                style: CarryStyle::Front,
            },
        })
        .unwrap();
    }
    for _ in 0..10 {
        host.tick(0.016);
        client.tick(0.016);
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        host.carry_table().carrying(HOST_PEER_ID),
        Some((client_peer_id, CarryStyle::Shoulder))
    );

    // 3. Host clicks UI "Put Down" command -> both Host & Client clear carry state cleanly.
    host.handle_command(MpCommand::PutDownCarriedPeer);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        host.tick(0.016);
        client.tick(0.016);
        if host.carry_table().is_empty() && client.carry_table().is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(host.carry_table().is_empty());
    assert!(client.carry_table().is_empty());
    assert!(host.snapshot().carrying_peer_name.is_none());

    // 4. Client picks up Host (Front), then disconnects -> Host auto-clears carry state!
    if let Some(rt) = &client.runtime {
        rt.send(GameToNet::SendPeerAction {
            target_peer_id: HOST_PEER_ID,
            action: PeerActionKind::CarryStart {
                style: CarryStyle::Front,
            },
        })
        .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        host.tick(0.016);
        client.tick(0.016);
        if host.carry_table().carried_by(HOST_PEER_ID) == Some((client_peer_id, CarryStyle::Front))
        {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        host.carry_table().carried_by(HOST_PEER_ID),
        Some((client_peer_id, CarryStyle::Front))
    );

    client.shutdown();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        host.tick(0.016);
        if host.carry_table().is_empty() && host.snapshot().peers.is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(host.carry_table().is_empty());

    host.shutdown();
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn main_menu_auto_disconnect_and_awaiting_snapshot_gate_prevent_stale_scene_and_zombie_host() {
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    use crate::controller::relay_migration::ActiveRelaySession;
    use crate::transport::NetToGame;

    // 1. Hosting (Direct + Relay room) returning to Main Menu MUST stop server & leave room (#385/#409).
    let mut host = MultiplayerController::new();
    host.on_scene_loaded(2);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "Host".to_string(),
    });
    host.active_relay = Some(ActiveRelaySession {
        room_id: 77,
        room_name: "HostRoom".to_string(),
        relay_addr: "127.0.0.1:41234".parse().unwrap(),
        relay_token: [0xCD; 16],
        relay_token_hex: "cd".repeat(16),
        heartbeat_accum_secs: 0.0,
    });
    assert_eq!(host.snapshot().mode, NetMode::Host);
    assert!(host.session_entered_playable_world);
    assert!(host.runtime.is_some());
    // Mid-load transitions (loading_scenes = true OR loading_game = true) must NOT disconnect.
    assert!(!host.maybe_auto_disconnect_on_main_menu(false, true, false));
    assert!(!host.maybe_auto_disconnect_on_main_menu(false, false, true));
    assert_eq!(host.snapshot().mode, NetMode::Host);
    // Settled Main Menu (!is_playing && !loading_scenes && !loading_game) MUST stop hosting & leave relay room.
    assert!(host.maybe_auto_disconnect_on_main_menu(false, false, false));
    assert_eq!(host.snapshot().mode, NetMode::Offline);
    assert!(host.runtime.is_none());
    assert!(host.active_relay.is_none());
    assert!(!host.is_pending_return_to_main_menu());

    // 2. Client joining from an already-loaded playable scene sets awaiting_host_snapshot_load = true
    //    so on_scene_loaded NEVER emits SceneReady prematurely before snapshot reload (#385).
    let mut client = MultiplayerController::new();
    client.on_scene_loaded(5); // Already playing a local save!
    assert!(client.in_playable_world);
    client.set_mode(NetMode::Client);
    client.awaiting_host_snapshot_load = true;
    client.session_entered_playable_world = false;
    assert!(client.is_client_awaiting_snapshot());
    // Must NOT auto-disconnect while transitioning from old scene into Host's snapshot.
    assert!(!client.maybe_auto_disconnect_on_main_menu(false, false, false));
    assert_eq!(client.snapshot().mode, NetMode::Client);

    // Connected with expects_world_snapshot=true keeps the gate armed.
    client.handle_net_event(NetToGame::Connected {
        local_peer_id: 2,
        host_peer_id: 1,
        host_epoch: 1,
        scene_handle: 2,
        peers: Vec::new(),
        spawn_pos: None,
        spawn_rot: None,
        expects_world_snapshot: true,
    });
    assert!(client.is_client_awaiting_snapshot());

    // Connected with expects_world_snapshot=false clears the gate.
    client.handle_net_event(NetToGame::Connected {
        local_peer_id: 2,
        host_peer_id: 1,
        host_epoch: 1,
        scene_handle: 2,
        peers: Vec::new(),
        spawn_pos: None,
        spawn_rot: None,
        expects_world_snapshot: false,
    });
    assert!(!client.is_client_awaiting_snapshot());

    // 3. Refusing Host Migration promotion outside a playable world prevents zombie Main-Menu Host (#388).
    let mut mm_client = MultiplayerController::new();
    mm_client.set_mode(NetMode::Client);
    mm_client.local_peer_id = 2;
    mm_client.host_peer_id = 1;
    mm_client.host_epoch = 1;
    mm_client.in_playable_world = false;
    mm_client.active_relay = Some(ActiveRelaySession {
        room_id: 9,
        room_name: "ZombieCheck".to_string(),
        relay_addr: "127.0.0.1:41234".parse().unwrap(),
        relay_token: [0xAB; 16],
        relay_token_hex: "ab".repeat(16),
        heartbeat_accum_secs: 0.0,
    });
    mm_client.handle_host_migration_signal(2, 2, 1, false);
    assert_eq!(
        mm_client.snapshot().mode,
        NetMode::Offline,
        "Main-Menu peer must refuse host promotion and leave cleanly"
    );
    assert!(mm_client.active_relay.is_none());
}

#[test]
fn additive_elevator_deck_stream_preserves_carry_and_host_gravity_syncs_to_client() {
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    // 1. Additive deck stream preserves carry, preset-applied flag, and avoids full teardown.
    let mut ctrl = MultiplayerController::new();
    ctrl.on_scene_loaded(2);
    ctrl.set_mode(NetMode::Host);
    ctrl.local_peer_id = 1;
    ctrl.last_local_char_ptr = 0x1D38_C190;
    ctrl.local_preset_applied_in_world = true;
    ctrl.apply_carry_state_change(1, 2, Some(CarryStyle::Shoulder));
    assert_eq!(
        ctrl.carry_table().carrying(1),
        Some((2, CarryStyle::Shoulder))
    );

    // Additive deck stream (mode = 1, same local_char, in_playable_world, !awaiting_snapshot)
    ctrl.on_scene_loaded_with_mode(-95346, 1);
    assert_eq!(
        ctrl.carry_table().carrying(1),
        Some((2, CarryStyle::Shoulder)),
        "additive elevator deck stream must NOT wipe active carry_table"
    );
    assert!(
        ctrl.local_preset_applied_in_world,
        "additive elevator deck stream must NOT reset local_preset_applied_in_world"
    );

    // Full reload (mode = 0) clears carry_table & local_preset_applied_in_world cleanly.
    ctrl.on_scene_loaded_with_mode(3, 0);
    assert!(ctrl.carry_table().is_empty());
    assert!(!ctrl.local_preset_applied_in_world);

    // 2. Host -> Client GravitySync delivery + late-join replay over loopback renet2.
    let mut host = MultiplayerController::new();
    let mut client = MultiplayerController::new();
    host.on_scene_loaded(2);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "GravHost".to_string(),
    });
    let host_port = host.snapshot().bound_addr.expect("host bound_addr").port();
    let host_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), host_port);
    if let Some(rt) = &host.runtime {
        let _ = rt.send(GameToNet::BroadcastGravity {
            gravity: NetVec3::new(0.0, -5.04, 0.0),
            target_gravity: NetVec3::new(0.0, -5.04, 0.0),
            change_speed: 2.0,
        });
    }
    client.handle_command(MpCommand::Connect {
        addr: host_addr,
        name: "GravClient".to_string(),
    });

    for _ in 0..160 {
        host.tick(0.016);
        client.tick(0.016);
        if client.snapshot().local_peer_id != 0 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_ne!(client.snapshot().local_peer_id, 0);
    // NotifySceneLoaded triggers Host's SceneReady catchup including latest_gravity!
    client.on_scene_loaded(2);
    for _ in 0..100 {
        host.tick(0.016);
        client.tick(0.016);
        if client.latest_host_gravity.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let received = client
        .latest_host_gravity
        .expect("late-joining client must receive authoritative Host GravitySync on SceneReady");
    assert!((received.gravity.y - (-5.04)).abs() < 1e-3);
    assert!((received.change_speed - 2.0).abs() < 1e-3);

    client.shutdown();
    host.shutdown();
}

#[test]
fn voice_mute_tracks_mode_and_auto_rp_emits_remote_interactions_only() {
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    use crate::avatar::{are_character_voices_muted, set_character_voices_muted};
    use crate::game_sync::LocalGameEvent;
    use crate::protocol::{
        ItemOwnerSyncData, NetQuat, NetVec3, PersistentGuid, SpawnEntityData, TargetRef,
        TetherSyncData,
    };
    use crate::ui_state::LogKind;

    set_character_voices_muted(false);
    let mut host = MultiplayerController::new();
    let mut client = MultiplayerController::new();
    assert!(
        !are_character_voices_muted(),
        "Offline singleplayer must keep character voices unmuted"
    );

    host.on_scene_loaded(2);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "Alice".to_string(),
    });
    assert!(
        !are_character_voices_muted(),
        "Hosting multiplayer must keep original character voices/subtitles unmuted by default"
    );
    let host_port = host.snapshot().bound_addr.expect("host bound_addr").port();
    let host_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), host_port);
    client.handle_command(MpCommand::Connect {
        addr: host_addr,
        name: "Bob".to_string(),
    });

    for _ in 0..160 {
        host.tick(0.016);
        client.tick(0.016);
        if client.snapshot().local_peer_id != 0 && host.peers.contains_key(&2) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(client.snapshot().local_peer_id, 2);
    assert!(host.peers.contains_key(&2));

    // Seed an item worn on Bob (#2) in Host's shadow ledger and test Lock/Unlock/Remove/Tether
    // auto-/me emission without live IL2CPP pointers.
    let item_guid = PersistentGuid([0xC1; 16]);
    host.shadow_ledger.record_spawn(SpawnEntityData {
        guid: item_guid,
        prefab: "LeatherArmbinder_01(Clone)".to_string(),
        is_item: true,
        pos: NetVec3::ZERO,
        rot: NetQuat::IDENTITY,
        quantity: None,
        spawner_peer_id: 1,
    });
    host.shadow_ledger.record_item_owner(ItemOwnerSyncData {
        item_guid,
        target: TargetRef::PeerBody(2),
        params: Vec::new(),
        level: 0,
        sort_type: 0,
        drop_pos: None,
        drop_rot: None,
        replaced_by_guid: None,
        replaced_prefab: None,
        initiator_peer_id: 1,
    });

    // Lock + duplicate lock (deduped) + unlock + remove on remote peer Bob (#2).
    for locked in [true, true, false] {
        host.handle_local_phase2_event(LocalGameEvent::ItemLockChanged {
            item_guid,
            locked,
            with_sound: true,
        });
    }
    host.handle_local_phase2_event(LocalGameEvent::ItemOwnerChanged {
        item_guid,
        old_owner_ptr: 0,
        target_ptr: 0,
        target_guid: None,
        params: Vec::new(),
        level: 0,
        sort_type: 0,
        drop_pos: Some(NetVec3::ZERO),
        drop_rot: Some(NetQuat::IDENTITY),
        replaced_by_guid: None,
        replaced_prefab: None,
        active_obj_ptr: 0,
    });

    // Lock on self (Host #1) must emit ZERO auto-/me lines.
    let self_item = PersistentGuid([0xC2; 16]);
    host.shadow_ledger.record_spawn(SpawnEntityData {
        guid: self_item,
        prefab: "BallGag".to_string(),
        is_item: true,
        pos: NetVec3::ZERO,
        rot: NetQuat::IDENTITY,
        quantity: None,
        spawner_peer_id: 1,
    });
    host.shadow_ledger.record_item_owner(ItemOwnerSyncData {
        item_guid: self_item,
        target: TargetRef::PeerBody(1),
        params: Vec::new(),
        level: 0,
        sort_type: 0,
        drop_pos: None,
        drop_rot: None,
        replaced_by_guid: None,
        replaced_prefab: None,
        initiator_peer_id: 1,
    });
    host.handle_local_phase2_event(LocalGameEvent::ItemLockChanged {
        item_guid: self_item,
        locked: true,
        with_sound: true,
    });

    // Detach tether previously attached to remote peer Bob (#2).
    let tether_guid = PersistentGuid([0xC3; 16]);
    host.shadow_ledger.record_tether(TetherSyncData {
        tether_guid,
        active: true,
        immediate: false,
        source: TargetRef::PeerBody(2),
        target: TargetRef::None,
        tether_data_name: "Chain".to_string(),
        force_ragdoll: false,
        spring_factor: 1.0,
        damper_factor: 1.0,
        min_distance_factor: 1.0,
        max_distance_factor: 1.0,
        initiator_peer_id: 1,
    });
    host.handle_local_phase2_event(LocalGameEvent::TetherChanged {
        tether_guid,
        active: false,
        immediate: false,
        source_ptr: 0,
        source_guid: None,
        target_ptr: 0,
        target_guid: None,
        tether_data_name: String::new(),
        force_ragdoll: false,
        spring_factor: 1.0,
        damper_factor: 1.0,
        min_distance_factor: 1.0,
        max_distance_factor: 1.0,
    });

    // Put down carried peer via request_local_carry_stop emits PutDown auto-/me.
    host.apply_carry_state_change(1, 2, Some(CarryStyle::Shoulder));
    assert!(host.request_local_carry_stop("F9 button"));

    // Pump network so Client receives Host's broadcasted auto-/me chat lines.
    for _ in 0..80 {
        host.tick(0.016);
        client.tick(0.016);
        thread::sleep(Duration::from_millis(5));
    }

    let client_chats: Vec<String> = client
        .snapshot()
        .recent_log
        .into_iter()
        .filter(|e| e.kind == LogKind::Chat)
        .map(|e| e.text)
        .collect();
    assert_eq!(
        client_chats
            .iter()
            .filter(|t| t.as_str() == "* Alice locks Leather Armbinder on Bob.")
            .count(),
        1,
        "duplicate lock state must emit exactly once: {client_chats:?}"
    );
    assert!(
        client_chats
            .iter()
            .any(|t| t == "* Alice unlocks Leather Armbinder on Bob."),
        "expected unlock auto-/me: {client_chats:?}"
    );
    assert!(
        client_chats
            .iter()
            .any(|t| t == "* Alice removes Leather Armbinder from Bob."),
        "expected remove auto-/me: {client_chats:?}"
    );
    assert!(
        client_chats
            .iter()
            .any(|t| t == "* Alice detaches a tether from Bob."),
        "expected detach tether auto-/me: {client_chats:?}"
    );
    assert!(
        client_chats.iter().any(|t| t == "* Alice puts Bob down."),
        "expected put down auto-/me: {client_chats:?}"
    );
    assert!(
        !client_chats.iter().any(|t| t.contains("Ball Gag")),
        "self-interactions must NOT emit auto-/me spam: {client_chats:?}"
    );

    client.shutdown();
    host.shutdown();
    assert!(
        !are_character_voices_muted(),
        "Disconnecting back to Offline must keep character voices unmuted"
    );
}

#[test]
fn local_arms_bound_blocks_remote_pair_and_device_control() {
    use crate::protocol::{DeviceControlKind, VibeCommand};

    let mut host = MultiplayerController::new();
    let mut client = MultiplayerController::new();
    host.on_scene_loaded(2);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "Alice".to_string(),
    });
    let host_port = host.snapshot().bound_addr.expect("host bound_addr").port();
    let host_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), host_port);
    client.handle_command(MpCommand::Connect {
        addr: host_addr,
        name: "Bob".to_string(),
    });
    for _ in 0..160 {
        host.tick(0.016);
        client.tick(0.016);
        if client.snapshot().local_peer_id != 0 && host.peers.contains_key(&2) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(client.snapshot().local_peer_id, 2);

    // Hands bound -> pairing and sending Vibe/Shock commands are rejected.
    host.local_arms_bound = true;
    assert!(host.snapshot().local_arms_bound);
    host.handle_command(MpCommand::PairRemotePeer(Some(2)));
    assert_eq!(host.paired_remote_peer_id, None);
    host.handle_command(MpCommand::SendDeviceControl {
        target_peer_id: 2,
        command: DeviceControlKind::Vibe(VibeCommand::Pattern(0)),
    });
    assert!(
        host.device_table.get(2).is_none(),
        "bound arms must reject SendDeviceControl"
    );

    // Hands free -> pairing and device control succeed, and unpair still works even if re-bound.
    host.local_arms_bound = false;
    host.handle_command(MpCommand::PairRemotePeer(Some(2)));
    assert_eq!(host.paired_remote_peer_id, Some(2));
    host.handle_command(MpCommand::SendDeviceControl {
        target_peer_id: 2,
        command: DeviceControlKind::Vibe(VibeCommand::Pattern(1)),
    });
    assert!(host.device_table.get(2).is_some());

    host.local_arms_bound = true;
    host.handle_command(MpCommand::PairRemotePeer(None));
    assert_eq!(host.paired_remote_peer_id, None);

    client.shutdown();
    host.shutdown();
}

#[test]
fn host_gravity_command_sit_sync_late_join_and_melee_hit_route_end_to_end() {
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    use crate::game_sync::{GRAVITY_PRESET_EARTH, GRAVITY_PRESET_ZERO};
    use crate::protocol::{CharacterSitState, PeerActionKind};
    use crate::transport::GameToNet;

    let mut host = MultiplayerController::new();
    let mut client = MultiplayerController::new();
    host.on_scene_loaded(2);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "GravHost".to_string(),
    });
    let host_port = host.snapshot().bound_addr.expect("host bound_addr").port();
    let host_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), host_port);

    // Host sits on a bed BEFORE Client joins -> late-join SceneReady catchup must replay it!
    let bed_sit = CharacterSitState {
        sitting_id: 21,
        speed: 1.0,
        mirror: true,
        variations: [0.2, 0.5, 0.8],
    };
    if let Some(rt) = &host.runtime {
        let _ = rt.send(GameToNet::SendCharacterSitState(Some(bed_sit)));
    }

    client.handle_command(MpCommand::Connect {
        addr: host_addr,
        name: "SitClient".to_string(),
    });
    for _ in 0..160 {
        host.tick(0.016);
        client.tick(0.016);
        if client.snapshot().local_peer_id != 0 && host.peers.contains_key(&2) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(client.snapshot().local_peer_id, 2);

    // Trigger SceneReady so Host sends catchup including latest_sit.
    client.on_scene_loaded(2);
    for _ in 0..100 {
        host.tick(0.016);
        client.tick(0.016);
        if client.last_remote_sit.get(&1).copied() == Some(bed_sit) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        client.last_remote_sit.get(&1).copied(),
        Some(bed_sit),
        "late-joining Client must receive Host's active CharacterSitState on SceneReady"
    );
    assert_eq!(
        client.shadow_ledger.latest_sit.get(&1).copied(),
        Some(bed_sit),
        "ShadowLedger must mirror remote CharacterSitState for migration"
    );

    // Host uses /gravity off -> Client receives 0G!
    host.handle_command(MpCommand::SendChat("/gravity off".to_string()));
    // Client trying /gravity earth must be rejected locally without overriding Host!
    client.handle_command(MpCommand::SendChat("/gravity earth".to_string()));
    for _ in 0..80 {
        host.tick(0.016);
        client.tick(0.016);
        if client
            .latest_host_gravity
            .is_some_and(|g| g.gravity == GRAVITY_PRESET_ZERO)
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        client.latest_host_gravity.map(|g| g.gravity),
        Some(GRAVITY_PRESET_ZERO)
    );

    // Host uses UI SetGravity(Earth 1G) -> Client receives -9.81!
    host.handle_command(MpCommand::SetGravity {
        label: "Earth (1G)".to_string(),
        gravity: GRAVITY_PRESET_EARTH,
        change_speed: 2.0,
    });
    // Host strikes Client with 1-click Riding Crop -> Client receives MeleeHit!
    if let Some(rt) = &host.runtime {
        let _ = rt.send(GameToNet::SendPeerAction {
            target_peer_id: 2,
            action: PeerActionKind::MeleeHit,
        });
    }
    for _ in 0..80 {
        host.tick(0.016);
        client.tick(0.016);
        if client
            .latest_host_gravity
            .is_some_and(|g| g.gravity == GRAVITY_PRESET_EARTH)
            && client
                .snapshot()
                .recent_log
                .iter()
                .any(|e| e.text.contains("GravHost struck you!"))
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        client.latest_host_gravity.map(|g| g.gravity),
        Some(GRAVITY_PRESET_EARTH)
    );
    assert!(
        client
            .snapshot()
            .recent_log
            .iter()
            .any(|e| e.text.contains("GravHost struck you!")),
        "Client must receive MeleeHit reaction log"
    );

    client.shutdown();
    host.shutdown();
}

#[test]
fn wave2_remote_vibe_shock_and_bio_injector_end_to_end() {
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    use crate::protocol::{DeviceControlKind, InjectorMode, ShockCommand, VibeCommand};
    use crate::ui_state::LogKind;

    let mut host = MultiplayerController::new();
    let mut client = MultiplayerController::new();
    host.on_scene_loaded(2);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "Alice".to_string(),
    });
    let host_port = host.snapshot().bound_addr.expect("host bound_addr").port();
    let host_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), host_port);
    client.handle_command(MpCommand::Connect {
        addr: host_addr,
        name: "Bob".to_string(),
    });
    for _ in 0..160 {
        host.tick(0.016);
        client.tick(0.016);
        if client.snapshot().local_peer_id != 0 && host.peers.contains_key(&2) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(client.snapshot().local_peer_id, 2);
    assert_ne!(
        crate::game_sync::peer_ops_state::hook_local_peer_id(),
        0,
        "hook_local_peer_id must be synced on connect BEFORE any leash is created (#506)"
    );

    // 1. Self-pairing and self-targeted remote control must be rejected (`#575`: other players only).
    host.handle_command(MpCommand::PairRemotePeer(Some(1)));
    assert_eq!(
        host.snapshot().paired_remote_peer_id,
        None,
        "self-pair must be rejected"
    );
    host.handle_command(MpCommand::SendDeviceControl {
        target_peer_id: 1,
        command: DeviceControlKind::Vibe(VibeCommand::Pattern(1)),
    });
    assert!(
        !host.device_table.is_vibe_active(1),
        "self-targeted remote vibe must be rejected"
    );

    // 2. Host sends Vibe, Shock, and Bio-Injector commands to Client (#2).
    host.handle_command(MpCommand::PairRemotePeer(Some(2)));
    assert_eq!(host.snapshot().paired_remote_peer_id, Some(2));
    host.handle_command(MpCommand::SendDeviceControl {
        target_peer_id: 2,
        command: DeviceControlKind::Vibe(VibeCommand::Pattern(1)),
    });
    host.handle_command(MpCommand::SendDeviceControl {
        target_peer_id: 2,
        command: DeviceControlKind::Shock(ShockCommand::Zap {
            power: 0.8,
            duration: 1.5,
        }),
    });
    host.handle_command(MpCommand::SendDeviceControl {
        target_peer_id: 2,
        command: DeviceControlKind::Inject(InjectorMode::Sedative),
    });

    // Pump network so Client receives device controls.
    for _ in 0..80 {
        host.tick(0.016);
        client.tick(0.016);
        if client
            .snapshot()
            .recent_log
            .iter()
            .any(|e| e.text.contains("injected you with a sedative"))
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    assert!(host.device_table.is_vibe_active(2));
    assert!(host.device_table.is_zap_active(2));
    assert!(client.device_table.is_vibe_active(2));
    assert!(client.device_table.is_zap_active(2));

    // 3. Wearer unequips egg & zapper -> clears local device table and broadcasts clean OFF to Host.
    assert!(client.device_table.clear_vibe(2));
    client.broadcast_local_device_cleared(DeviceControlKind::Vibe(VibeCommand::Pattern(-1)));
    assert!(client.device_table.clear_zap(2));
    client.broadcast_local_device_cleared(DeviceControlKind::Shock(ShockCommand::Stop));
    for _ in 0..60 {
        host.tick(0.016);
        client.tick(0.016);
        if !host.device_table.is_vibe_active(2) && !host.device_table.is_zap_active(2) {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !host.device_table.is_vibe_active(2) && !host.device_table.is_zap_active(2),
        "Host device table must clear immediately when Client unequips egg/zapper"
    );

    let c_snap = client.snapshot();
    assert!(
        c_snap
            .recent_log
            .iter()
            .any(|e| e.text.contains("triggered remote vibe")),
        "Client must receive Vibe command"
    );
    assert!(
        c_snap
            .recent_log
            .iter()
            .any(|e| e.text.contains("triggered remote shock")),
        "Client must receive Shock command"
    );
    assert!(
        c_snap
            .recent_log
            .iter()
            .any(|e| e.text.contains("injected you with a sedative")),
        "Client must receive Inject(Sedative) command"
    );
    assert!(
        c_snap
            .recent_log
            .iter()
            .any(|e| e.kind == LogKind::Chat && e.text == "* Alice injects Bob with a sedative."),
        "expected auto-/me injection emote"
    );

    client.shutdown();
    host.shutdown();
}

#[test]
fn wave3_coop_leash_start_tie_length_yank_unleash_and_disconnect_end_to_end() {
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    use crate::protocol::{LeashAnchor, NetVec3, PeerActionKind};
    use crate::ui_state::LogKind;

    let mut host = MultiplayerController::new();
    let mut client = MultiplayerController::new();
    host.on_scene_loaded(2);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "Alice".to_string(),
    });
    let host_port = host.snapshot().bound_addr.expect("host bound_addr").port();
    let host_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), host_port);
    client.handle_command(MpCommand::Connect {
        addr: host_addr,
        name: "Bob".to_string(),
    });
    for _ in 0..160 {
        host.tick(0.016);
        client.tick(0.016);
        if client.snapshot().local_peer_id != 0 && host.peers.contains_key(&2) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(client.snapshot().local_peer_id, 2);

    // 1. Host clips a 2.0m leash onto Bob (#2).
    host.handle_command(MpCommand::LeashAction {
        target_peer_id: 2,
        action: PeerActionKind::LeashStart { max_length_m: 2.0 },
    });
    for _ in 0..60 {
        host.tick(0.016);
        client.tick(0.016);
        if client.snapshot().active_leashes.len() == 1 {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let leash = client.snapshot().active_leashes[0];
    assert_eq!(leash.leashed_peer_id, 2);
    assert_eq!(leash.anchor, LeashAnchor::Peer(1));
    assert!((leash.max_length_m - 2.0).abs() < 1e-4);

    // 2. Host adjusts length to 0.8m, yanks leash, then ties to a wall fixture.
    host.handle_command(MpCommand::LeashAction {
        target_peer_id: 2,
        action: PeerActionKind::LeashSetLength { max_length_m: 0.8 },
    });
    host.handle_command(MpCommand::LeashAction {
        target_peer_id: 2,
        action: PeerActionKind::LeashYank,
    });
    let wall = NetVec3::new(3.0, 1.2, -4.0);
    host.handle_command(MpCommand::LeashAction {
        target_peer_id: 2,
        action: PeerActionKind::LeashTieAt { pos: wall },
    });
    for _ in 0..80 {
        host.tick(0.016);
        client.tick(0.016);
        if client
            .snapshot()
            .active_leashes
            .first()
            .is_some_and(|e| e.anchor == LeashAnchor::WorldPoint(wall))
            && client
                .snapshot()
                .recent_log
                .iter()
                .any(|e| e.text.contains("Alice yanked your leash!"))
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let tied = client.snapshot().active_leashes[0];
    assert_eq!(tied.anchor, LeashAnchor::WorldPoint(wall));
    assert!((tied.max_length_m - 0.8).abs() < 1e-4);
    assert!(
        client.snapshot().recent_log.iter().any(
            |e| e.kind == LogKind::Chat && e.text == "* Alice clips a leash onto Bob's collar."
        ),
        "expected LeashClip auto-/me"
    );
    assert!(
        client
            .snapshot()
            .recent_log
            .iter()
            .any(|e| e.kind == LogKind::Chat && e.text == "* Alice sharply yanks Bob's leash!"),
        "expected LeashYank auto-/me"
    );
    assert!(
        client
            .snapshot()
            .recent_log
            .iter()
            .any(|e| e.kind == LogKind::Chat
                && e.text == "* Alice ties Bob's leash to a nearby fixture."),
        "expected LeashTie auto-/me"
    );

    // 3. Unleash clears active_leashes on both Host and Client.
    host.handle_command(MpCommand::LeashAction {
        target_peer_id: 2,
        action: PeerActionKind::LeashStop,
    });
    for _ in 0..60 {
        host.tick(0.016);
        client.tick(0.016);
        if client.snapshot().active_leashes.is_empty() && host.snapshot().active_leashes.is_empty()
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(client.snapshot().active_leashes.is_empty());
    assert!(host.snapshot().active_leashes.is_empty());

    client.shutdown();
    host.shutdown();
}

#[test]
fn duplicate_player_uid_evicts_stale_peer_on_rejoin_and_remote_only_bubble_target() {
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    use crate::chat_rp::extract_rp_floating_bubble;
    use crate::controller::net_events::resolve_chat_bubble_target;

    // 1. Remote-only floating bubble dispatch (`#486`: never render bubble above local character).
    assert_eq!(resolve_chat_bubble_target(0, 1), None);
    assert_eq!(resolve_chat_bubble_target(1, 1), None);
    assert_eq!(resolve_chat_bubble_target(2, 1), Some(2));
    assert!(extract_rp_floating_bubble("Cass says: hello!", "Cass").is_some());
    assert!(extract_rp_floating_bubble("* Cass waves cheerfully.", "Cass").is_some());
    assert!(extract_rp_floating_bubble("[OOC] Cass: brb", "Cass").is_none());

    // 2. Duplicate `player_uid` rejoin immediately evicts stale peer before 60s netcode timeout.
    let mut host = MultiplayerController::new();
    let mut c1 = MultiplayerController::new();
    let mut c2 = MultiplayerController::new();
    let shared_uid = "cass-rejoin-uid-0001".to_string();
    c1.profile.player_uid = shared_uid.clone();
    c2.profile.player_uid = shared_uid;

    host.on_scene_loaded(2);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "Host".to_string(),
    });
    let host_port = host.snapshot().bound_addr.expect("host bound_addr").port();
    let host_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), host_port);

    c1.handle_command(MpCommand::Connect {
        addr: host_addr,
        name: "Cass".to_string(),
    });
    for _ in 0..160 {
        host.tick(0.016);
        c1.tick(0.016);
        if c1.snapshot().local_peer_id == 2 && host.peers.contains_key(&2) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(c1.snapshot().local_peer_id, 2);
    assert!(host.peers.contains_key(&2));

    // Simulate c1 hanging/relaunching (do NOT disconnect c1!) while c2 rejoins with the same UID.
    c2.handle_command(MpCommand::Connect {
        addr: host_addr,
        name: "Cass".to_string(),
    });
    for _ in 0..160 {
        host.tick(0.016);
        c2.tick(0.016);
        if c2.snapshot().local_peer_id != 0
            && !host.peers.contains_key(&2)
            && host.peers.contains_key(&c2.snapshot().local_peer_id)
        {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !host.peers.contains_key(&2),
        "stale duplicate UID peer #2 must be evicted immediately on rejoin"
    );
    assert_eq!(
        host.peers.len(),
        1,
        "Host must have only the new rejoined peer (no duplicate clone!)"
    );
    assert!(
        host.snapshot()
            .recent_log
            .iter()
            .any(|e| e.text.contains("Cass left (reconnected)")),
        "Host log must record immediate 'reconnected' eviction"
    );

    c2.shutdown();
    c1.shutdown();
    host.shutdown();
}
