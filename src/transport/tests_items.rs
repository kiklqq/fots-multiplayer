use super::*;
use crate::protocol::{
    ItemLockSyncData, ItemOwnerSyncData, ItemSecuritySyncData, SpawnEntityData, TargetRef,
    HOST_PEER_ID,
};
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
fn localhost_renet2_simultaneous_locker_grab_arbitration_and_request_entity_state_self_heal() {
    let host_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let mut host = NetRuntime::start_host(
        host_addr,
        "Host".to_string(),
        1,
        CharacterAppearance::default(),
    )
    .expect("start_host failed");
    let bound_host = host.bound_addr();

    let mut client_a = NetRuntime::start_client(
        bound_host,
        "ClientA".to_string(),
        CharacterAppearance::default(),
    )
    .expect("start_client A failed");
    let mut client_b = NetRuntime::start_client(
        bound_host,
        "ClientB".to_string(),
        CharacterAppearance::default(),
    )
    .expect("start_client B failed");

    let peer_a = match wait_for_event(client_a.receiver(), Duration::from_secs(3), |ev| {
        matches!(ev, NetToGame::Connected { .. })
    }) {
        NetToGame::Connected { local_peer_id, .. } => local_peer_id,
        _ => unreachable!(),
    };
    let peer_b = match wait_for_event(client_b.receiver(), Duration::from_secs(3), |ev| {
        matches!(ev, NetToGame::Connected { .. })
    }) {
        NetToGame::Connected { local_peer_id, .. } => local_peer_id,
        _ => unreachable!(),
    };

    // 1. Host dynamically spawns an item inside a locker, locks & sets restraint security.
    let dynamic_item = PersistentGuid([0x91; 16]);
    let locker_guid = PersistentGuid([0x92; 16]);
    host.send(GameToNet::SpawnEntity(SpawnEntityData {
        guid: dynamic_item,
        prefab: "Police_Handcuffs".to_string(),
        is_item: true,
        pos: NetVec3::new(2.0, 1.0, -3.0),
        rot: NetQuat::IDENTITY,
        quantity: Some(1),
        spawner_peer_id: HOST_PEER_ID,
    }))
    .unwrap();
    host.send(GameToNet::ItemOwnerSync(ItemOwnerSyncData {
        item_guid: dynamic_item,
        target: TargetRef::WorldGuid(locker_guid),
        params: vec!["store".to_string()],
        level: 0,
        sort_type: 0,
        drop_pos: None,
        drop_rot: None,
        replaced_by_guid: None,
        replaced_prefab: None,
        initiator_peer_id: HOST_PEER_ID,
    }))
    .unwrap();
    host.send(GameToNet::ItemLockSync(ItemLockSyncData {
        item_guid: dynamic_item,
        locked: false,
        with_sound: false,
        initiator_peer_id: HOST_PEER_ID,
    }))
    .unwrap();
    host.send(GameToNet::ItemSecuritySync(ItemSecuritySyncData {
        item_guid: dynamic_item,
        security: 75.0,
        sequence_index: 1,
        initiator_peer_id: HOST_PEER_ID,
    }))
    .unwrap();

    // Wait until Client A receives the spawn + initial locker owner.
    let _ = wait_for_event(client_a.receiver(), Duration::from_secs(2), |ev| {
        matches!(
            ev,
            NetToGame::ApplyItemOwnerSync(d)
                if d.item_guid == dynamic_item && d.target == TargetRef::WorldGuid(locker_guid)
        )
    });

    // 2. Simultaneous locker grab race: Client A grabs first, then Client B tries to grab the
    //    exact same item from the locker. Host grants Client A and sends Client B an authoritative
    //    rollback showing TargetRef::PeerBody(peer_a)!
    client_a
        .send(GameToNet::ItemOwnerSync(ItemOwnerSyncData {
            item_guid: dynamic_item,
            target: TargetRef::PeerBody(peer_a),
            params: vec!["hand_right".to_string()],
            level: 0,
            sort_type: 0,
            drop_pos: None,
            drop_rot: None,
            replaced_by_guid: None,
            replaced_prefab: None,
            initiator_peer_id: peer_a,
        }))
        .unwrap();

    // Wait until Host has accepted Client A's grab before Client B races in.
    let _ = wait_for_event(host.receiver(), Duration::from_secs(2), |ev| {
        matches!(
            ev,
            NetToGame::ApplyItemOwnerSync(d)
                if d.item_guid == dynamic_item && d.target == TargetRef::PeerBody(peer_a)
        )
    });

    // Drain any queued broadcasts on Client B before issuing Client B's conflicting grab.
    let _ = wait_for_event(client_b.receiver(), Duration::from_secs(2), |ev| {
        matches!(
            ev,
            NetToGame::ApplyItemOwnerSync(d)
                if d.item_guid == dynamic_item && d.target == TargetRef::PeerBody(peer_a)
        )
    });

    client_b
        .send(GameToNet::ItemOwnerSync(ItemOwnerSyncData {
            item_guid: dynamic_item,
            target: TargetRef::PeerBody(peer_b),
            params: vec!["hand_right".to_string()],
            level: 0,
            sort_type: 0,
            drop_pos: None,
            drop_rot: None,
            replaced_by_guid: None,
            replaced_prefab: None,
            initiator_peer_id: peer_b,
        }))
        .unwrap();

    // Client B MUST receive authoritative rollback pointing to PeerBody(peer_a) with initiator != peer_b!
    let rollback = wait_for_event(client_b.receiver(), Duration::from_secs(2), |ev| {
        matches!(
            ev,
            NetToGame::ApplyItemOwnerSync(d)
                if d.item_guid == dynamic_item
                    && d.target == TargetRef::PeerBody(peer_a)
                    && d.initiator_peer_id != peer_b
        )
    });
    assert!(matches!(rollback, NetToGame::ApplyItemOwnerSync(_)));

    // 3. Self-healing RequestEntityState for a known dynamic item returns SpawnEntity + Owner + Lock + Security.
    client_b
        .send(GameToNet::RequestEntityState { guid: dynamic_item })
        .unwrap();

    let mut saw_spawn = false;
    let mut saw_owner = false;
    let mut saw_security = false;
    let mut owner_before_security = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while !(saw_spawn && saw_owner && saw_security) && Instant::now() < deadline {
        if let Ok(ev) = client_b.receiver().recv_timeout(Duration::from_millis(50)) {
            match ev {
                NetToGame::ApplySpawnEntity(s) if s.guid == dynamic_item => {
                    assert_eq!(s.prefab, "Police_Handcuffs");
                    saw_spawn = true;
                }
                NetToGame::ApplyItemOwnerSync(o)
                    if o.item_guid == dynamic_item && o.target == TargetRef::PeerBody(peer_a) =>
                {
                    saw_owner = true;
                }
                NetToGame::ApplyItemSecuritySync(sec) if sec.item_guid == dynamic_item => {
                    assert!((sec.security - 75.0).abs() < 1e-4);
                    owner_before_security = saw_owner;
                    saw_security = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_spawn, "RequestEntityState must reply with SpawnEntity");
    assert!(
        saw_owner,
        "RequestEntityState must reply with ItemOwnerSync"
    );
    assert!(
        saw_security && owner_before_security,
        "RequestEntityState must send ItemSecuritySync AFTER ItemOwnerSync"
    );

    // 4. Self-healing RequestEntityState for an explicitly destroyed GUID returns DespawnEntity,
    //    while an untracked pre-existing scene GUID returns empty (never destroys scene lockers!).
    let destroyed_guid = PersistentGuid([0xEE; 16]);
    host.send(GameToNet::DespawnEntity {
        guid: destroyed_guid,
    })
    .unwrap();
    let _ = wait_for_event(
        client_b.receiver(),
        Duration::from_secs(2),
        |ev| matches!(ev, NetToGame::ApplyDespawnEntity { guid, .. } if *guid == destroyed_guid),
    );
    client_b
        .send(GameToNet::RequestEntityState {
            guid: destroyed_guid,
        })
        .unwrap();
    let despawn = wait_for_event(
        client_b.receiver(),
        Duration::from_secs(2),
        |ev| matches!(ev, NetToGame::ApplyDespawnEntity { guid, .. } if *guid == destroyed_guid),
    );
    assert!(matches!(despawn, NetToGame::ApplyDespawnEntity { .. }));

    client_a.shutdown();
    client_b.shutdown();
    host.shutdown();
}

#[test]
fn build_entity_state_response_returns_empty_for_untracked_and_despawn_for_destroyed() {
    use crate::ownership::OwnershipTable;
    use crate::protocol::{Packet, STATE_HEAL_PEER_ID};

    let mut ledger = HostEntityLedger::new();
    let mut ownership = OwnershipTable::new();

    // Pre-existing scene locker/furniture never dynamically spawned must NEVER be despawned.
    let untracked_locker = PersistentGuid([0xA1; 16]);
    assert!(
        ledger
            .build_entity_state_response(untracked_locker)
            .is_empty(),
        "untracked scene GUID must return empty response, not DespawnEntity"
    );

    // Explicitly destroyed GUID must return DespawnEntity tagged with STATE_HEAL_PEER_ID.
    let destroyed_item = PersistentGuid([0xA2; 16]);
    ledger.record_despawn(destroyed_item, &mut ownership);
    assert_eq!(
        ledger.build_entity_state_response(destroyed_item),
        vec![Packet::DespawnEntity {
            guid: destroyed_item,
            initiator_peer_id: STATE_HEAL_PEER_ID,
        }]
    );

    // Tracked live entity replies are tagged with STATE_HEAL_PEER_ID so even the original
    // initiator peer does not drop its own self-healing response as an echo.
    let live_item = PersistentGuid([0xA3; 16]);
    ledger.record_spawn(SpawnEntityData {
        guid: live_item,
        prefab: "Tape_Strip".to_string(),
        is_item: true,
        pos: NetVec3::ZERO,
        rot: NetQuat::IDENTITY,
        quantity: Some(2),
        spawner_peer_id: 2,
    });
    let resp = ledger.build_entity_state_response(live_item);
    assert_eq!(resp.len(), 2);
    assert!(matches!(
        resp[0],
        Packet::SpawnEntity(ref s) if s.guid == live_item && s.spawner_peer_id == STATE_HEAL_PEER_ID
    ));
    assert!(matches!(
        resp[1],
        Packet::ItemQuantitySync(ref q) if q.item_guid == live_item && q.initiator_peer_id == STATE_HEAL_PEER_ID
    ));
}

#[test]
fn arbitrate_item_owner_allows_cross_peer_untying_while_preserving_hand_grab_races() {
    use crate::ownership::OwnershipTable;

    let mut ledger = HostEntityLedger::new();
    let mut ownership = OwnershipTable::new();
    let cuffs = PersistentGuid([0xB1; 16]);
    let rigged_cuffs = PersistentGuid([0xB2; 16]);

    // 1. Peer 2 puts handcuffs onto Peer 3 (with replaceOnOwnerChange unrigged -> rigged).
    let put_on = ledger.arbitrate_item_owner(
        &mut ownership,
        ItemOwnerSyncData {
            item_guid: cuffs,
            target: TargetRef::PeerBody(3),
            params: vec!["wear".to_string()],
            level: 1,
            sort_type: 0,
            drop_pos: None,
            drop_rot: None,
            replaced_by_guid: Some(rigged_cuffs),
            replaced_prefab: Some("Handcuffs_Rigged".to_string()),
            initiator_peer_id: 2,
        },
        2,
    );
    assert!(matches!(put_on, ItemOwnerArbitration::Accepted(_)));
    let worn_entry = ownership
        .get(&rigged_cuffs)
        .expect("rigged cuffs tracked in ownership");
    assert!(!worn_entry.is_owner_locked);
    assert_eq!(worn_entry.kind, OwnershipKind::Transient);

    // 2. Host (peer 1) unties/removes the worn cuffs from Peer 3 to the floor — MUST succeed!
    let untie = ledger.arbitrate_item_owner(
        &mut ownership,
        ItemOwnerSyncData {
            item_guid: rigged_cuffs,
            target: TargetRef::None,
            params: Vec::new(),
            level: 0,
            sort_type: 0,
            drop_pos: Some(NetVec3::new(1.0, 0.2, 2.0)),
            drop_rot: Some(NetQuat::IDENTITY),
            replaced_by_guid: None,
            replaced_prefab: None,
            initiator_peer_id: HOST_PEER_ID,
        },
        HOST_PEER_ID,
    );
    assert!(matches!(untie, ItemOwnerArbitration::Accepted(_)));

    // 3. Peer 2 also removes another worn item directly into Peer 2's hand — MUST succeed!
    let rope = PersistentGuid([0xB3; 16]);
    assert!(matches!(
        ledger.arbitrate_item_owner(
            &mut ownership,
            ItemOwnerSyncData {
                item_guid: rope,
                target: TargetRef::PeerBody(3),
                params: vec!["wrists".to_string()],
                level: 0,
                sort_type: 0,
                drop_pos: None,
                drop_rot: None,
                replaced_by_guid: None,
                replaced_prefab: None,
                initiator_peer_id: 3,
            },
            3,
        ),
        ItemOwnerArbitration::Accepted(_)
    ));
    assert!(matches!(
        ledger.arbitrate_item_owner(
            &mut ownership,
            ItemOwnerSyncData {
                item_guid: rope,
                target: TargetRef::PeerBody(2),
                params: vec!["hand_right".to_string()],
                level: 0,
                sort_type: 0,
                drop_pos: None,
                drop_rot: None,
                replaced_by_guid: None,
                replaced_prefab: None,
                initiator_peer_id: 2,
            },
            2,
        ),
        ItemOwnerArbitration::Accepted(_)
    ));

    // 4. Simultaneous hand-grab race: while Peer 2 holds `rope` in hand_right, Peer 3's grab is rejected.
    let race_loser = ledger.arbitrate_item_owner(
        &mut ownership,
        ItemOwnerSyncData {
            item_guid: rope,
            target: TargetRef::PeerBody(3),
            params: vec!["hand_right".to_string()],
            level: 0,
            sort_type: 0,
            drop_pos: None,
            drop_rot: None,
            replaced_by_guid: None,
            replaced_prefab: None,
            initiator_peer_id: 3,
        },
        3,
    );
    assert!(matches!(
        race_loser,
        ItemOwnerArbitration::Rejected {
            current_owner: 2,
            ..
        }
    ));
}

#[test]
fn loose_item_transform_rejects_stale_seq_after_settled_and_allows_regrab_or_new_owner() {
    let mut ledger = HostEntityLedger::new();
    let item = PersistentGuid([0xC1; 16]);

    let make = |seq: u16, settled: bool, owner: u32, x: f32| LooseItemTransformData {
        item_guid: item,
        seq,
        pos: NetVec3::new(x, 0.5, 0.0),
        rot: NetQuat::IDENTITY,
        vel: NetVec3::ZERO,
        ang_vel: NetVec3::ZERO,
        settled,
        owner_peer_id: owner,
    };

    // Initial moving Ch0 frame seq=10 accepted.
    assert!(ledger.record_loose_transform(make(10, false, 2, 1.0)));
    // Out-of-order stale Ch0 frame seq=9 rejected.
    assert!(!ledger.record_loose_transform(make(9, false, 2, 0.5)));
    // Duplicate seq=10 moving rejected.
    assert!(!ledger.record_loose_transform(make(10, false, 2, 1.0)));
    // Reliable Ch1 settled frame seq=12 accepted.
    assert!(ledger.record_loose_transform(make(12, true, 2, 3.0)));
    // Delayed Ch0 moving frame seq=11 arriving AFTER settled=true MUST be rejected!
    assert!(!ledger.record_loose_transform(make(11, false, 2, 2.0)));
    assert_eq!(
        ledger
            .get(&item)
            .unwrap()
            .loose_transform
            .as_ref()
            .unwrap()
            .pos
            .x,
        3.0
    );
    // Same owner re-grabs item with strictly newer seq=13 -> accepted.
    assert!(ledger.record_loose_transform(make(13, false, 2, 4.0)));
    // New owner peer 3 grabs item with seq=1 -> accepted.
    assert!(ledger.record_loose_transform(make(1, false, 3, 5.0)));
    assert_eq!(
        ledger
            .get(&item)
            .unwrap()
            .loose_transform
            .as_ref()
            .unwrap()
            .owner_peer_id,
        3
    );
}

#[test]
fn join_catchup_packets_replay_existing_peer_clothes_and_restraints_in_causal_order() {
    use crate::ownership::OwnershipTable;
    use crate::protocol::{Packet, TetherSyncData, STATE_HEAL_PEER_ID};

    let mut ledger = HostEntityLedger::new();
    let mut ownership = OwnershipTable::new();

    let shirt = PersistentGuid([0xE1; 16]);
    let cuffs = PersistentGuid([0xE2; 16]);
    let tether = PersistentGuid([0xE3; 16]);
    let deleted = PersistentGuid([0xE4; 16]);

    // Peer #2 wears starter shirt + locked/secured cuffs + tether; another item was despawned.
    ledger.record_despawn(deleted, &mut ownership);
    ledger.record_spawn(SpawnEntityData {
        guid: shirt,
        prefab: "workshirt".to_string(),
        is_item: true,
        pos: NetVec3::ZERO,
        rot: NetQuat::IDENTITY,
        quantity: Some(1),
        spawner_peer_id: 2,
    });
    let _ = ledger.arbitrate_item_owner(
        &mut ownership,
        ItemOwnerSyncData {
            item_guid: shirt,
            target: TargetRef::PeerBody(2),
            params: vec!["body".to_string()],
            level: 0,
            sort_type: 0,
            drop_pos: None,
            drop_rot: None,
            replaced_by_guid: None,
            replaced_prefab: None,
            initiator_peer_id: 2,
        },
        2,
    );
    let _ = ledger.arbitrate_item_owner(
        &mut ownership,
        ItemOwnerSyncData {
            item_guid: cuffs,
            target: TargetRef::PeerBody(2),
            params: vec!["wrists".to_string()],
            level: 1,
            sort_type: 0,
            drop_pos: None,
            drop_rot: None,
            replaced_by_guid: None,
            replaced_prefab: None,
            initiator_peer_id: 1,
        },
        1,
    );
    ledger.record_lock(ItemLockSyncData {
        item_guid: cuffs,
        locked: true,
        with_sound: false,
        initiator_peer_id: 1,
    });
    ledger.record_security(ItemSecuritySyncData {
        item_guid: cuffs,
        security: 80.0,
        sequence_index: 2,
        initiator_peer_id: 2,
    });
    ledger.record_tether(TetherSyncData {
        tether_guid: tether,
        active: true,
        immediate: true,
        source: TargetRef::PeerBody(2),
        target: TargetRef::PeerBody(HOST_PEER_ID),
        tether_data_name: "ShortLeash".to_string(),
        force_ragdoll: false,
        spring_factor: 1.0,
        damper_factor: 1.0,
        min_distance_factor: 0.5,
        max_distance_factor: 2.0,
        initiator_peer_id: 1,
    });

    let pkts = ledger.build_join_catchup_packets();
    let idx_despawn = pkts
        .iter()
        .position(|p| matches!(p, Packet::DespawnEntity { guid, initiator_peer_id } if *guid == deleted && *initiator_peer_id == STATE_HEAL_PEER_ID))
        .expect("missing DespawnEntity");
    let idx_spawn = pkts
        .iter()
        .position(|p| matches!(p, Packet::SpawnEntity(s) if s.guid == shirt && s.spawner_peer_id == STATE_HEAL_PEER_ID))
        .expect("missing SpawnEntity");
    let idx_qty = pkts
        .iter()
        .position(|p| matches!(p, Packet::ItemQuantitySync(q) if q.item_guid == shirt && q.initiator_peer_id == STATE_HEAL_PEER_ID))
        .expect("missing ItemQuantitySync");
    let idx_owner_cuffs = pkts
        .iter()
        .position(|p| matches!(p, Packet::ItemOwnerSync(o) if o.item_guid == cuffs && o.target == TargetRef::PeerBody(2) && o.initiator_peer_id == STATE_HEAL_PEER_ID))
        .expect("missing ItemOwnerSync for cuffs");
    let idx_lock = pkts
        .iter()
        .position(|p| matches!(p, Packet::ItemLockSync(l) if l.item_guid == cuffs && l.locked && l.initiator_peer_id == STATE_HEAL_PEER_ID))
        .expect("missing ItemLockSync");
    let idx_sec = pkts
        .iter()
        .position(|p| matches!(p, Packet::ItemSecuritySync(s) if s.item_guid == cuffs && (s.security - 80.0).abs() < 1e-4 && s.initiator_peer_id == STATE_HEAL_PEER_ID))
        .expect("missing ItemSecuritySync");
    let idx_tether = pkts
        .iter()
        .position(|p| matches!(p, Packet::TetherSync(t) if t.tether_guid == tether && t.source == TargetRef::PeerBody(2) && t.initiator_peer_id == STATE_HEAL_PEER_ID))
        .expect("missing TetherSync");

    assert!(idx_despawn < idx_spawn);
    assert!(idx_spawn < idx_qty);
    assert!(idx_qty < idx_owner_cuffs);
    assert!(idx_owner_cuffs < idx_lock);
    assert!(idx_lock < idx_sec);
    assert!(idx_sec < idx_tether);
}
