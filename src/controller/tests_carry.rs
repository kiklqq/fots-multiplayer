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
