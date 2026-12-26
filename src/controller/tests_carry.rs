use super::*;
use crate::protocol::{CarryStyle, PeerActionKind, HOST_PEER_ID};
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
