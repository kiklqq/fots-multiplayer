use super::*;
use crate::transport::NetToGame;
use crate::ui_state::MpCommand;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::thread;
use std::time::Duration;

#[test]
fn controller_host_and_client_lifecycle_ai_flag_and_chat() {
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    let mut host = MultiplayerController::new();
    let mut client = MultiplayerController::new();
    let tmp_dir = std::env::temp_dir().join(format!("fots_mp_test_{}", std::process::id()));
    let host_profile = tmp_dir.join("host_profile.json");
    let client_profile = tmp_dir.join("client_profile.json");
    host.profile_path = Some(host_profile);
    client.profile_path = Some(client_profile);

    host.on_scene_loaded(11);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "Captain".to_string(),
    });
    let host_snap = host.snapshot();
    assert_eq!(host_snap.mode, NetMode::Host);
    assert!(!host_snap.suppress_client_ai);
    let host_addr = host_snap.bound_addr.expect("host bound_addr missing");
    let connect_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), host_addr.port());

    client.handle_command(MpCommand::Connect {
        addr: connect_addr,
        name: "Engineer".to_string(),
    });
    assert!(client.suppress_client_ai());

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut connected = false;
    while Instant::now() < deadline {
        host.tick(0.016);
        client.tick(0.016);
        let h = host.snapshot();
        let c = client.snapshot();
        if h.peers.len() == 1 && c.local_peer_id != 0 && c.peers.len() == 1 {
            assert!(!h.suppress_client_ai);
            assert!(c.suppress_client_ai);
            connected = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        connected,
        "host and client controllers did not finish handshake"
    );

    client.handle_command(MpCommand::SendChat("Systems nominal".to_string()));
    let mut chat_seen = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        host.tick(0.016);
        client.tick(0.016);
        if host
            .snapshot()
            .recent_log
            .iter()
            .any(|e| e.kind == LogKind::Chat && e.text == "Engineer says: Systems nominal")
        {
            chat_seen = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(chat_seen, "host snapshot did not record client chat");

    client.handle_command(MpCommand::SaveProfile {
        player_name: "Navigator".to_string(),
        preset: "Virginia".to_string(),
    });
    host.handle_command(MpCommand::SaveProfile {
        player_name: "Admiral".to_string(),
        preset: "Isabelle".to_string(),
    });
    let mut names_synced = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        host.tick(0.016);
        client.tick(0.016);
        let h_sees_client = host
            .snapshot()
            .peers
            .iter()
            .any(|p| p.name == "Navigator" && p.preset == "Virginia");
        let c_sees_host = client
            .snapshot()
            .peers
            .iter()
            .any(|p| p.name == "Admiral" && p.preset == "Isabelle");
        if h_sees_client && c_sees_host {
            names_synced = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        names_synced,
        "SaveProfile rename/preset did not propagate between host and client"
    );
    assert_eq!(client.snapshot().local_preset, "Virginia");
    assert_eq!(client.local_appearance.template_name, "Virginia");
    assert_eq!(host.snapshot().local_preset, "Isabelle");
    assert_eq!(host.local_appearance.template_name, "Isabelle");

    client.shutdown();
    host.shutdown();
    let _ = fs::remove_dir_all(&tmp_dir);
    assert_eq!(host.snapshot().mode, NetMode::Offline);
    assert_eq!(client.snapshot().mode, NetMode::Offline);
    assert!(!client.suppress_client_ai());
}

#[test]
fn manual_teleport_to_peer_uses_x_offset_and_auto_override_is_ignored() {
    let mut ctrl = MultiplayerController::new();
    ctrl.set_mode(NetMode::Client);
    ctrl.local_peer_id = 2;
    ctrl.prev_local_pos = Some(NetVec3::new(1.0, 2.0, 3.0));
    ctrl.peers.insert(
        1,
        RemotePeerState {
            info: PeerInfo {
                peer_id: 1,
                player_uid: "host_uid".to_string(),
                name: "Host".to_string(),
                preset: "Isabelle".to_string(),
                appearance: CharacterAppearance::default(),
            },
            rtt_ms: 12.0,
            scene_handle: 5,
            last_pos: NetVec3::new(10.0, 2.5, -4.0),
            last_rot: NetQuat::IDENTITY,
            last_control_mode: 0,
            needs_hard_teleport: false,
            bind_cooldown_secs: 0.0,
            interp: InterpolationBuffer::default(),
        },
    );

    ctrl.handle_net_event(NetToGame::ApplyTeleportOverride {
        target_peer_id: 2,
        seq: 1,
        pos: NetVec3::new(99.0, 99.0, 99.0),
        rot: NetQuat::IDENTITY,
        reason: "elevator gather".to_string(),
    });
    assert_eq!(ctrl.prev_local_pos, Some(NetVec3::new(1.0, 2.0, 3.0)));
    assert!(!ctrl
        .snapshot()
        .recent_log
        .iter()
        .any(|e| e.kind == LogKind::Teleport));

    ctrl.handle_command(MpCommand::TeleportToPeer(1));
    let expected = compute_manual_teleport_target(NetVec3::new(10.0, 2.5, -4.0));
    assert!((expected.x - 10.8).abs() < 1e-4);
    assert!((expected.y - 2.5).abs() < 1e-4);
    assert!((expected.z - (-4.0)).abs() < 1e-4);
    assert_eq!(ctrl.prev_local_pos, Some(expected));
    assert!(ctrl
        .snapshot()
        .recent_log
        .iter()
        .any(|e| e.kind == LogKind::Teleport && e.text.contains("10.80")));
}

#[test]
fn client_disconnect_arms_pending_return_to_main_menu_only_when_world_loaded_or_loading() {
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    let mut host = MultiplayerController::new();
    host.set_mode(NetMode::Host);
    host.awaiting_snapshot_load_finish = true;
    host.handle_command(MpCommand::Disconnect);
    assert!(!host.is_pending_return_to_main_menu());

    let mut client_menu = MultiplayerController::new();
    client_menu.set_mode(NetMode::Client);
    client_menu.handle_net_event(NetToGame::Disconnected {
        reason: "timed out".to_string(),
    });
    assert!(!client_menu.is_pending_return_to_main_menu());

    let mut client_net_drop = MultiplayerController::new();
    client_net_drop.set_mode(NetMode::Client);
    client_net_drop.awaiting_snapshot_load_finish = true;
    client_net_drop.handle_net_event(NetToGame::Disconnected {
        reason: "host crashed".to_string(),
    });
    assert_eq!(client_net_drop.snapshot().mode, NetMode::Offline);
    assert!(client_net_drop.is_pending_return_to_main_menu());

    let mut client_user_dc = MultiplayerController::new();
    client_user_dc.set_mode(NetMode::Client);
    client_user_dc.pending_world_load_path = Some(PathBuf::from("join_session.sav"));
    client_user_dc.handle_command(MpCommand::Disconnect);
    assert_eq!(client_user_dc.snapshot().mode, NetMode::Offline);
    assert!(client_user_dc.is_pending_return_to_main_menu());
}

#[test]
fn controller_loose_transform_seq_filtering_untracks_local_item_and_self_heal_bypasses_echo() {
    use crate::protocol::{LooseItemTransformData, STATE_HEAL_PEER_ID};

    let mut ctrl = MultiplayerController::new();
    ctrl.set_mode(NetMode::Client);
    ctrl.local_peer_id = 2;

    let item = PersistentGuid([0xD1; 16]);
    ctrl.tracked_loose_items.insert(
        item,
        TrackedLooseItem {
            seq: 5,
            remaining_min_samples: LOOSE_ITEM_MIN_SAMPLES,
        },
    );

    // State-heal peer ID (0) must never be filtered as self-echo, while local_peer_id (2) is.
    assert!(!ctrl.is_self_echo(STATE_HEAL_PEER_ID));
    assert!(ctrl.is_self_echo(2));
    assert!(!ctrl.is_self_echo(1));

    // Remote settled LooseItemTransform removes item from tracked_loose_items.
    ctrl.handle_net_phase2_event(NetToGame::ApplyLooseItemTransform(LooseItemTransformData {
        item_guid: item,
        seq: 20,
        pos: NetVec3::new(2.0, 0.5, 1.0),
        rot: NetQuat::IDENTITY,
        vel: NetVec3::ZERO,
        ang_vel: NetVec3::ZERO,
        settled: true,
        owner_peer_id: 1,
    }));
    assert!(!ctrl.tracked_loose_items.contains_key(&item));

    // Re-insert locally, then send a stale Ch0 packet (seq=19 < settled seq=20) from peer 1:
    // the stale packet must be dropped before touching tracked_loose_items.
    ctrl.tracked_loose_items.insert(
        item,
        TrackedLooseItem {
            seq: 6,
            remaining_min_samples: LOOSE_ITEM_MIN_SAMPLES,
        },
    );
    ctrl.handle_net_phase2_event(NetToGame::ApplyLooseItemTransform(LooseItemTransformData {
        item_guid: item,
        seq: 19,
        pos: NetVec3::new(1.0, 0.5, 1.0),
        rot: NetQuat::IDENTITY,
        vel: NetVec3::new(1.0, 0.0, 0.0),
        ang_vel: NetVec3::ZERO,
        settled: false,
        owner_peer_id: 1,
    }));
    assert!(ctrl.tracked_loose_items.contains_key(&item));
}

#[test]
fn world_snapshot_preserves_host_clothes_and_restraints_for_peer_body_1_across_scene_loads() {
    use crate::game_sync::PendingEntityAction;
    use crate::protocol::{extract_and_sanitize_client_snapshot, TargetRef, HOST_PEER_ID};

    let sandy_guid = "3cac9e12-f22d-4bb6-a04b-0105d0cd86b0";
    let shirt_guid = "06e8a6d2-996e-4cb6-8ec2-f236fdf4b6f0";
    let cuffs_guid = "a8904215-8639-4c13-9bf8-e9c6c1cfe940";
    let tether_guid = "93a19540-cb08-4a15-aa9d-574d7f8609bf";
    let hook_guid = "44444444-5555-6666-7777-888888888888";

    let raw_sav = [
        format!("{sandy_guid}_Proto.Character: guid=\"{sandy_guid}\" ### name=\"SANDY\" ### active=true ### iskinematic=true ### prefabname=\"sandy\" ### sceneindependent=true ### controlmode=1"),
        format!("{shirt_guid}_Proto.Item: guid=\"{shirt_guid}\" ### name=\"WorkShirt\" ### active=true ### isinstantiated=false ### prefabname=\"workshirt\" ### owner=\"{sandy_guid}\" ### attachmentlevel=0 ### attachmentparams=[\"body\"]"),
        format!("{cuffs_guid}_Proto.Item: guid=\"{cuffs_guid}\" ### name=\"Police handcuffs\" ### active=true ### isinstantiated=false ### prefabname=\"handcuffs_detention\" ### owner=\"{sandy_guid}\" ### attachmentlevel=1 ### attachmentparams=[\"wrists\"] ### security=65.0 ### lock=true"),
        format!("{tether_guid}_Proto.Tether: guid=\"{tether_guid}\" ### isactive=true ### src=\"{sandy_guid}\" ### tgt=\"{hook_guid}\""),
    ]
    .join("\n");

    let extracted = extract_and_sanitize_client_snapshot(&raw_sav, None);
    assert!(!extracted
        .sanitized_sav
        .contains(&format!("owner=\"{sandy_guid}\"")));
    assert_eq!(extracted.host_worn_items.len(), 2);
    assert_eq!(extracted.host_tethers.len(), 1);

    let mut client = MultiplayerController::new();
    client.set_mode(NetMode::Client);
    client.local_peer_id = 2;
    client.awaiting_snapshot_load_finish = true;
    client.pending_host_worn_snapshot = Some(PendingHostWornSnapshot {
        items: extracted.host_worn_items,
        tethers: extracted.host_tethers,
    });

    // Additive scene loads during GameManager::LoadGame clear scene_bridge,
    // but MUST NOT wipe pending_host_worn_snapshot!
    client.on_scene_loaded(10);
    client.on_scene_loaded(11);
    assert!(client.pending_host_worn_snapshot.is_some());

    // Once LoadGame completes, queue_host_worn_snapshot queues Host's clothes, locked/secured
    // handcuffs, and tether onto PeerBody(1) in causal order (Owner -> Lock -> Security -> Tether).
    let worn = client
        .pending_host_worn_snapshot
        .take()
        .expect("pending_host_worn_snapshot must survive additive scene loads");
    client.queue_host_worn_snapshot(worn);

    let queued = client
        .scene_bridge
        .pending_entities_mut()
        .take_for_peer(HOST_PEER_ID);
    // 2 Owners (WorkShirt + cuffs) + 1 Lock (cuffs) + 1 Security (cuffs) + 1 Tether = 5 actions
    assert_eq!(queued.len(), 5);
    assert!(matches!(
        &queued[0],
        PendingEntityAction::Owner(o) if o.target == TargetRef::PeerBody(HOST_PEER_ID) && o.params == vec!["body"]
    ));
    assert!(matches!(
        &queued[1],
        PendingEntityAction::Owner(o) if o.target == TargetRef::PeerBody(HOST_PEER_ID) && o.params == vec!["wrists"] && o.level == 1
    ));
    assert!(matches!(
        &queued[2],
        PendingEntityAction::Lock(l) if l.locked
    ));
    assert!(matches!(
        &queued[3],
        PendingEntityAction::Security(s) if (s.security - 65.0).abs() < 1e-4
    ));
    assert!(matches!(
        &queued[4],
        PendingEntityAction::Tether(t) if t.active && t.source == TargetRef::PeerBody(HOST_PEER_ID)
    ));
}

#[test]
fn controller_connect_resolves_colliding_preset_and_save_profile_syncs_back_to_sandy() {
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    let mut host = MultiplayerController::new();
    let mut client = MultiplayerController::new();
    let tmp_dir = std::env::temp_dir().join(format!(
        "fots_mp_preset_collision_{}_{}",
        std::process::id(),
        crate::profile::generate_player_uid()
    ));
    host.profile_path = Some(tmp_dir.join("profile.json"));
    client.profile_path = Some(tmp_dir.join("profile-2.json"));

    // Both Host and Client start with explicit "Sandy" — Client MUST auto-resolve collision on join!
    host.profile.preset = "Sandy".to_string();
    host.profile.preset_explicit = true;
    host.local_appearance.template_name = "Sandy".to_string();

    client.profile.preset = "Sandy".to_string();
    client.profile.preset_explicit = true;
    client.local_appearance.template_name = "Sandy".to_string();

    host.on_scene_loaded(11);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "HostSandy".to_string(),
    });
    let host_addr = host.snapshot().bound_addr.expect("host bound_addr");
    let connect_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), host_addr.port());
    client.handle_command(MpCommand::Connect {
        addr: connect_addr,
        name: "ClientJoin".to_string(),
    });

    let mut distinct_synced = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        host.tick(0.016);
        client.tick(0.016);
        let c = client.snapshot();
        let h = host.snapshot();
        if c.local_peer_id != 0
            && !c.local_preset.eq_ignore_ascii_case("Sandy")
            && h.peers
                .iter()
                .any(|p| p.preset.eq_ignore_ascii_case(&c.local_preset))
        {
            distinct_synced = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        distinct_synced,
        "client with colliding explicit Sandy preset must auto-pick a distinct preset and sync it to host"
    );
    assert_eq!(client.snapshot().local_preset, "Virginia");
    assert_eq!(host.snapshot().local_preset, "Sandy");

    // Later, if Client explicitly clicks Save Profile with "Sandy", Host must receive and record "Sandy".
    client.handle_command(MpCommand::SaveProfile {
        player_name: "Test2".to_string(),
        preset: "Sandy".to_string(),
    });
    let mut sandy_synced = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        host.tick(0.016);
        client.tick(0.016);
        if host.snapshot().peers.iter().any(|p| {
            p.name == "Test2" && p.preset == "Sandy" && p.appearance.template_name == "Sandy"
        }) {
            sandy_synced = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        sandy_synced,
        "explicit SaveProfile back to Sandy must update Host peer preset and appearance.template_name"
    );

    client.shutdown();
    host.shutdown();
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn controller_peer_action_push_and_help_up_route_bidirectionally() {
    use crate::protocol::{PeerActionKind, DEFAULT_PEER_PUSH_IMPULSE, HOST_PEER_ID};
    use crate::transport::GameToNet;

    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    let mut host = MultiplayerController::new();
    let mut client = MultiplayerController::new();
    let tmp_dir = std::env::temp_dir().join(format!(
        "fots_mp_peer_action_{}_{}",
        std::process::id(),
        crate::profile::generate_player_uid()
    ));
    host.profile_path = Some(tmp_dir.join("profile.json"));
    client.profile_path = Some(tmp_dir.join("profile-2.json"));

    host.on_scene_loaded(11);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "HostPush".to_string(),
    });
    let host_addr = host.snapshot().bound_addr.expect("host bound_addr");
    let connect_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), host_addr.port());
    client.handle_command(MpCommand::Connect {
        addr: connect_addr,
        name: "ClientTarget".to_string(),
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

    // Host -> Client: Push + HelpStandUp
    if let Some(rt) = &host.runtime {
        rt.send(GameToNet::SendPeerAction {
            target_peer_id: client_peer_id,
            action: PeerActionKind::Push {
                dir: NetVec3::new(0.0, 0.25, 1.0).normalized(),
                impulse: DEFAULT_PEER_PUSH_IMPULSE,
            },
        })
        .unwrap();
        rt.send(GameToNet::SendPeerAction {
            target_peer_id: client_peer_id,
            action: PeerActionKind::HelpStandUp,
        })
        .unwrap();
    }
    // Client -> Host: Push
    if let Some(rt) = &client.runtime {
        rt.send(GameToNet::SendPeerAction {
            target_peer_id: HOST_PEER_ID,
            action: PeerActionKind::Push {
                dir: NetVec3::new(1.0, 0.2, 0.0).normalized(),
                impulse: DEFAULT_PEER_PUSH_IMPULSE,
            },
        })
        .unwrap();
    }

    let mut all_seen = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        host.tick(0.016);
        client.tick(0.016);
        let c_pushed = client
            .snapshot()
            .recent_log
            .iter()
            .any(|e| e.text.contains("pushed you!"));
        let c_helped = client
            .snapshot()
            .recent_log
            .iter()
            .any(|e| e.text.contains("helped you stand up"));
        let h_pushed = host
            .snapshot()
            .recent_log
            .iter()
            .any(|e| e.text.contains("pushed you!"));
        if c_pushed && c_helped && h_pushed {
            all_seen = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        all_seen,
        "bidirectional PeerAction Push & HelpStandUp did not deliver across Host and Client"
    );

    client.shutdown();
    host.shutdown();
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn relay_host_migration_resume_skips_snapshot_preserves_peer_id_and_uses_dynamic_host_peer_id() {
    use crate::controller::shadow_ledger::ShadowLedger;
    use crate::protocol::{ItemOwnerSyncData, PeerInfo, TargetRef};
    use crate::transport::relay_socket::{FLAG_CONTROL, FLAG_DATA, RELAY_HEADER_LEN};
    use crate::transport::{NetRuntime, RelayClientStartParams, RelayHeader, RelayHostStartParams};
    use std::collections::HashMap;
    use std::net::UdpSocket;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();

    // Minimal in-process 12-byte UDP relay forwarder for room 42 (epoch 2).
    let relay_sock = UdpSocket::bind("127.0.0.1:0").expect("bind loopback relay");
    let relay_addr = relay_sock.local_addr().expect("relay local_addr");
    relay_sock
        .set_read_timeout(Some(Duration::from_millis(20)))
        .expect("set_read_timeout");
    let stop_relay = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop_relay);
    let relay_thread = thread::spawn(move || {
        let mut peer_addrs: HashMap<u16, SocketAddr> = HashMap::new();
        let mut buf = [0u8; 2048];
        while !stop_bg.load(Ordering::Acquire) {
            if let Ok((n, from)) = relay_sock.recv_from(&mut buf) {
                let Some(hdr) = RelayHeader::decode(&buf[..n]) else {
                    continue;
                };
                if hdr.room_id != 42 {
                    continue;
                }
                if hdr.flags == FLAG_CONTROL && hdr.src_peer != 0 {
                    peer_addrs.insert(hdr.src_peer, from);
                } else if hdr.flags == FLAG_DATA && hdr.host_epoch == 2 {
                    peer_addrs.insert(hdr.src_peer, from);
                    if let Some(&dst) = peer_addrs.get(&hdr.dst_peer) {
                        let _ = relay_sock.send_to(&buf[..n], dst);
                    }
                }
            }
        }
    });

    // Peer #2 promotes ShadowLedger from departed Host #1 -> Epoch 2 Host (#2).
    let mut shadow = ShadowLedger::new();
    let keycard = PersistentGuid([0x99; 16]);
    shadow.record_welcome(
        7,
        &[
            PeerInfo {
                peer_id: 1,
                player_uid: "host1".to_string(),
                name: "OldHost".to_string(),
                preset: "Sandy".to_string(),
                appearance: CharacterAppearance::default(),
            },
            PeerInfo {
                peer_id: 2,
                player_uid: "peer2".to_string(),
                name: "ElectedHost".to_string(),
                preset: "Virginia".to_string(),
                appearance: CharacterAppearance::default(),
            },
            PeerInfo {
                peer_id: 3,
                player_uid: "peer3".to_string(),
                name: "SurvivorClient".to_string(),
                preset: "Kate".to_string(),
                appearance: CharacterAppearance::default(),
            },
        ],
    );
    shadow.record_peer_pos(1, NetVec3::new(2.0, 0.5, -1.0));
    shadow.record_item_owner(ItemOwnerSyncData {
        item_guid: keycard,
        target: TargetRef::PeerBody(1),
        params: vec!["rhand".to_string()],
        level: 0,
        sort_type: 0,
        drop_pos: None,
        drop_rot: None,
        replaced_by_guid: None,
        replaced_prefab: None,
        initiator_peer_id: 1,
    });
    let promoted = shadow.promote_to_host(1, 2);

    let token = [0xAB; 16];
    let mut host2 = MultiplayerController::new();
    host2.set_mode(NetMode::Host);
    host2.local_peer_id = 2;
    host2.host_peer_id = 2;
    host2.host_epoch = 2;
    host2.profile.player_name = "ElectedHost".to_string();
    host2.profile.preset = "Virginia".to_string();
    host2.runtime = Some(
        NetRuntime::start_relay_host(RelayHostStartParams {
            relay_addr,
            room_id: 42,
            local_peer_id: 2,
            host_epoch: 2,
            relay_token: token,
            shared_udp: None,
            host_uid: host2.profile.player_uid.clone(),
            host_name: host2.profile.player_name.clone(),
            host_preset: host2.profile.preset.clone(),
            scene_handle: 7,
            appearance: host2.local_appearance.clone(),
            deferred_welcome: true, // MUST be skipped when Peer #3 sends resume_epoch = Some(2)!
            promoted_state: Some(promoted),
        })
        .expect("start_relay_host"),
    );

    // Peer #3 reconnects over Relay targeting dynamic host_peer_id = 2 with resume_epoch = Some(2).
    let mut client3 = MultiplayerController::new();
    client3.set_mode(NetMode::Client);
    client3.local_peer_id = 3;
    client3.host_peer_id = 2;
    client3.host_epoch = 2;
    client3.profile.player_name = "SurvivorClient".to_string();
    client3.profile.preset = "Kate".to_string();
    client3.runtime = Some(
        NetRuntime::start_relay_client(RelayClientStartParams {
            relay_addr,
            room_id: 42,
            local_peer_id: 3,
            host_peer_id: 2,
            host_epoch: 2,
            relay_token: token,
            shared_udp: None,
            resume_epoch: Some(2),
            player_uid: client3.profile.player_uid.clone(),
            name: client3.profile.player_name.clone(),
            preset: client3.profile.preset.clone(),
            appearance: client3.local_appearance.clone(),
        })
        .expect("start_relay_client"),
    );

    let mut resumed = false;
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        host2.tick(0.016);
        client3.tick(0.016);
        let h = host2.snapshot();
        let c = client3.snapshot();
        if c.local_peer_id == 3
            && c.host_peer_id == 2
            && c.host_epoch == 2
            && c.peers.iter().any(|p| p.peer_id == 2)
            && h.peers.iter().any(|p| p.peer_id == 3)
        {
            // Zero snapshot reload on migration resume!
            assert!(client3.pending_world_load_path.is_none());
            assert!(!client3.awaiting_snapshot_load_finish);
            assert!(host2.pending_host_handshakes.is_empty());
            resumed = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        resumed,
        "Peer #3 did not seamlessly resume on promoted Host #2 (epoch 2) without snapshot reload"
    );

    // Chat continues flowing smoothly between Peer #3 and promoted Host #2!
    client3.handle_command(MpCommand::SendChat("Epoch 2 live!".to_string()));
    let mut chat_ok = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        host2.tick(0.016);
        client3.tick(0.016);
        if host2
            .snapshot()
            .recent_log
            .iter()
            .any(|e| e.kind == LogKind::Chat && e.text.ends_with("says: Epoch 2 live!"))
        {
            chat_ok = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(chat_ok, "chat failed after zero-reload host migration");
    let _ = RELAY_HEADER_LEN;

    client3.shutdown();
    host2.shutdown();
    stop_relay.store(true, Ordering::Release);
    let _ = relay_thread.join();
}

#[test]
fn client_spawner_spawn_and_drop_normalize_prefab_track_loose_samples_and_sync_to_host() {
    use crate::game_sync::LocalGameEvent;
    use crate::protocol::TargetRef;
    use std::thread;
    use std::time::{Duration, Instant};

    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    let mut host = MultiplayerController::new();
    let mut client = MultiplayerController::new();
    let tmp_dir = std::env::temp_dir().join(format!("fots_mp_spawn_drop_{}", std::process::id()));
    host.profile_path = Some(tmp_dir.join("host_profile.json"));
    client.profile_path = Some(tmp_dir.join("client_profile.json"));

    host.on_scene_loaded(11);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "Host".to_string(),
    });
    let host_addr = host.snapshot().bound_addr.expect("host bound_addr");
    let connect_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), host_addr.port());
    client.handle_command(MpCommand::Connect {
        addr: connect_addr,
        name: "Client".to_string(),
    });

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        host.tick(0.016);
        client.tick(0.016);
        if client.local_peer_id != 0 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(client.local_peer_id, 2);

    // 1. Client spawns a non-repo item whose Unity Object.name carried "(Clone)".
    let guid = PersistentGuid([0xB4; 16]);
    let spawn_pos = NetVec3::new(3.5, -149.5, 6.2);
    client.handle_local_phase2_event(LocalGameEvent::EntitySpawned {
        guid,
        prefab: "BodyHarness(Clone)".to_string(),
        is_item: true,
        pos: spawn_pos,
        rot: NetQuat::IDENTITY,
        quantity: Some(1),
        obj_ptr: 0,
    });
    assert_eq!(
        client
            .tracked_loose_items
            .get(&guid)
            .map(|t| t.remaining_min_samples),
        Some(LOOSE_ITEM_MIN_SAMPLES),
        "newly spawned loose item must be tracked with minimum sample window"
    );

    // 2. Client drops the item onto the floor with verified floor drop_pos.
    let drop_pos = NetVec3::new(4.1, -149.9, 6.8);
    client.handle_local_phase2_event(LocalGameEvent::ItemOwnerChanged {
        item_guid: guid,
        target_ptr: 0,
        target_guid: None,
        params: Vec::new(),
        level: 0,
        sort_type: 0,
        drop_pos: Some(drop_pos),
        drop_rot: Some(NetQuat::IDENTITY),
        replaced_by_guid: None,
        replaced_prefab: None,
        active_obj_ptr: 0,
    });
    assert_eq!(
        client
            .tracked_loose_items
            .get(&guid)
            .map(|t| t.remaining_min_samples),
        Some(LOOSE_ITEM_MIN_SAMPLES),
        "dropped item must refresh minimum loose-physics broadcast window"
    );

    // 3. Host receives normalized SpawnEntity ("BodyHarness", not "BodyHarness(Clone)") AND
    //    floor ItemOwnerSync (TargetRef::None + exact floor drop_pos) in its ShadowLedger!
    let mut synced = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        host.tick(0.016);
        client.tick(0.016);
        if let Some(rec) = host.shadow_ledger.entity_ledger.get(&guid) {
            if let (Some(sp), Some(ow)) = (&rec.spawn, &rec.owner) {
                assert_eq!(sp.prefab, "BodyHarness");
                assert_eq!(sp.pos, spawn_pos);
                assert_eq!(ow.target, TargetRef::None);
                assert_eq!(ow.drop_pos, Some(drop_pos));
                assert!(!host.shadow_ledger.entity_ledger.is_destroyed(&guid));
                synced = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        synced,
        "Host did not receive normalized Client spawner SpawnEntity + floor drop ItemOwnerSync"
    );

    client.shutdown();
    host.shutdown();
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn hosting_is_blocked_in_main_menu_and_allowed_in_playable_world() {
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    let mut ctrl = MultiplayerController::new();
    let tmp_dir = std::env::temp_dir().join(format!(
        "fots_mp_menu_host_guard_{}_{}",
        std::process::id(),
        crate::profile::generate_player_uid()
    ));
    ctrl.profile_path = Some(tmp_dir.join("profile.json"));

    // Main Menu state (in_playable_world == false): both Direct Host and Relay Host are refused.
    assert!(!ctrl.snapshot().in_playable_world);
    ctrl.handle_command(MpCommand::StartHost {
        port: 0,
        name: "MenuUser".to_string(),
    });
    assert_eq!(ctrl.snapshot().mode, NetMode::Offline);
    assert!(ctrl
        .snapshot()
        .snapshot_status
        .contains("Load a save / enter a level"));

    ctrl.handle_command(MpCommand::HostRelayRoom {
        room_name: "Menu Room".to_string(),
        password: None,
        max_players: 4,
        player_name: "MenuUser".to_string(),
    });
    assert_eq!(ctrl.snapshot().mode, NetMode::Offline);

    // Entering a playable level enables hosting cleanly.
    ctrl.on_scene_loaded(42);
    assert!(ctrl.snapshot().in_playable_world);
    ctrl.handle_command(MpCommand::StartHost {
        port: 0,
        name: "LevelHost".to_string(),
    });
    assert_eq!(ctrl.snapshot().mode, NetMode::Host);
    assert!(ctrl.snapshot().bound_addr.is_some());

    ctrl.shutdown();
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn rp_chat_help_is_local_and_whisper_fades_beyond_range() {
    let mut ctrl = MultiplayerController::new();
    ctrl.local_peer_id = 1;
    ctrl.prev_local_pos = Some(NetVec3::new(1.0, 0.0, 0.0));
    ctrl.peers.insert(
        2,
        RemotePeerState {
            info: PeerInfo {
                peer_id: 2,
                player_uid: "uid-2".to_string(),
                name: "Virginia".to_string(),
                preset: "Virginia".to_string(),
                appearance: CharacterAppearance::default(),
            },
            rtt_ms: 10.0,
            scene_handle: 11,
            last_pos: NetVec3::new(12.0, 0.0, 0.0),
            last_rot: NetQuat::IDENTITY,
            last_control_mode: 0,
            needs_hard_teleport: false,
            bind_cooldown_secs: 0.0,
            interp: InterpolationBuffer::default(),
        },
    );

    ctrl.handle_command(MpCommand::SendChat("/help".to_string()));
    assert!(ctrl
        .snapshot()
        .recent_log
        .iter()
        .any(|e| e.kind == LogKind::System && e.text.contains("/me") && e.text.contains("/do")));

    // Whisper from peer 12m away (> 6.5m) fades to inaudible emote.
    ctrl.handle_net_event(NetToGame::ChatReceived {
        sender_peer_id: 2,
        sender_name: "Virginia".to_string(),
        text: "Virginia whispers: secret code".to_string(),
    });
    assert!(ctrl.snapshot().recent_log.iter().any(|e| {
        e.kind == LogKind::Chat
            && e.sender.is_none()
            && e.text == "* Virginia whispers something too quiet to hear..."
    }));

    // Move peer within 3m -> whisper arrives verbatim.
    ctrl.peers.get_mut(&2).unwrap().last_pos = NetVec3::new(3.0, 0.0, 0.0);
    ctrl.handle_net_event(NetToGame::ChatReceived {
        sender_peer_id: 2,
        sender_name: "Virginia".to_string(),
        text: "Virginia whispers: close secret".to_string(),
    });
    assert!(ctrl.snapshot().recent_log.iter().any(|e| {
        e.kind == LogKind::Chat && e.sender.is_none() && e.text == "Virginia whispers: close secret"
    }));

    // Move peer 35m away: /me, /do, /roll, says are dropped, /s and [OOC] still arrive.
    ctrl.peers.get_mut(&2).unwrap().last_pos = NetVec3::new(36.0, 0.0, 0.0);
    for far_ic in [
        "Virginia says: too far",
        "* Virginia waves",
        "* A distant sound. (( Virginia ))",
        "* Virginia rolls 19/20",
    ] {
        ctrl.handle_net_event(NetToGame::ChatReceived {
            sender_peer_id: 2,
            sender_name: "Virginia".to_string(),
            text: far_ic.to_string(),
        });
    }
    ctrl.handle_net_event(NetToGame::ChatReceived {
        sender_peer_id: 2,
        sender_name: "Virginia".to_string(),
        text: "Virginia shouts: Echo!".to_string(),
    });
    ctrl.handle_net_event(NetToGame::ChatReceived {
        sender_peer_id: 2,
        sender_name: "Virginia".to_string(),
        text: "[OOC] Virginia: (( across the ship ))".to_string(),
    });
    let snap = ctrl.snapshot();
    assert!(!snap.recent_log.iter().any(|e| e.text.contains("too far")));
    assert!(!snap.recent_log.iter().any(|e| e.text.contains("waves")));
    assert!(!snap
        .recent_log
        .iter()
        .any(|e| e.text.contains("distant sound")));
    assert!(!snap.recent_log.iter().any(|e| e.text.contains("19/20")));
    assert!(snap
        .recent_log
        .iter()
        .any(|e| e.text == "Virginia shouts: Echo!"));
    assert!(snap
        .recent_log
        .iter()
        .any(|e| e.text == "[OOC] Virginia: (( across the ship ))"));

    // ApplyCharacterVitals updates BOUND_ARMS gating for mp_open_inv.
    let _lock = crate::game_sync::hooks::outbound_sync_test_lock();
    let mut v = crate::protocol::CharacterVitalsData::rested(2);
    v.status_flags |= crate::protocol::character_status::BOUND_ARMS;
    ctrl.handle_net_event(NetToGame::ApplyCharacterVitals(v));
    assert!(crate::game_sync::hooks_anim::is_peer_hands_bound(2));
    v.status_flags &= !crate::protocol::character_status::BOUND_ARMS;
    ctrl.handle_net_event(NetToGame::ApplyCharacterVitals(v));
    assert!(!crate::game_sync::hooks_anim::is_peer_hands_bound(2));
}

#[test]
fn main_menu_auto_disconnect_and_awaiting_snapshot_gate_prevent_stale_scene_and_zombie_host() {
    use crate::controller::relay_migration::ActiveRelaySession;

    // 1. Auto-disconnect when an in-world Host or Client returns to Main Menu (#385).
    let mut host = MultiplayerController::new();
    host.on_scene_loaded(2);
    host.handle_command(MpCommand::StartHost {
        port: 0,
        name: "Host".to_string(),
    });
    assert_eq!(host.snapshot().mode, NetMode::Host);
    assert!(host.session_entered_playable_world);
    // Mid-load transition (loading_scenes = true) must NOT disconnect.
    assert!(!host.maybe_auto_disconnect_on_main_menu(false, true));
    assert_eq!(host.snapshot().mode, NetMode::Host);
    // Settled Main Menu (!is_playing && !loading_scenes) MUST auto-disconnect cleanly.
    assert!(host.maybe_auto_disconnect_on_main_menu(false, false));
    assert_eq!(host.snapshot().mode, NetMode::Offline);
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
    assert!(!client.maybe_auto_disconnect_on_main_menu(false, false));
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
