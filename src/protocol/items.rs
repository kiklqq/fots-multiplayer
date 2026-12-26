//! Phase 2 wire protocol types for world items, containers/lockers, restraints, tethers,
//! loose physics items, and dynamic entity spawn/despawn synchronization.

use crate::protocol::{NetQuat, NetVec3, PersistentGuid};
use serde::{Deserialize, Serialize};

/// Network peer identifier (`HOST_PEER_ID == 1`, clients `>= 2`).
pub type PeerId = u32;

/// Sentinel peer identifier tagging Host `RequestEntityState` self-healing replies so receivers
/// never drop state-heal responses as local self-echoes.
pub const STATE_HEAL_PEER_ID: PeerId = 0;

/// Unified addressing for item owners and tether endpoints across peers and world objects.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TargetRef {
    /// No owner / loose item on the floor (or unbound tether end).
    #[default]
    None,
    /// Persistent world object (locker, container, prop, furniture, NPC, or another item).
    WorldGuid(PersistentGuid),
    /// Connected player character (`localChar` on that peer, cloned dummy on all other peers).
    PeerBody(PeerId),
}

/// Authoritative dynamic prefab spawn descriptor (`InstantiateItem` / `InstantiatePersistent`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpawnEntityData {
    pub guid: PersistentGuid,
    pub prefab: String,
    pub is_item: bool,
    pub pos: NetVec3,
    pub rot: NetQuat,
    pub quantity: Option<i32>,
    pub spawner_peer_id: PeerId,
}

/// Authoritative item ownership/attachment change (`Proto.Item::SetOwner` universal funnel).
///
/// Covers floor <-> hand <-> container/locker (`["store"]`) <-> body (clothes & restraints),
/// plus atomic `replaceOnOwnerChange` swaps via `replaced_by_guid` + `replaced_prefab`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemOwnerSyncData {
    pub item_guid: PersistentGuid,
    pub target: TargetRef,
    pub params: Vec<String>,
    pub level: i32,
    pub sort_type: i32,
    pub drop_pos: Option<NetVec3>,
    pub drop_rot: Option<NetQuat>,
    pub replaced_by_guid: Option<PersistentGuid>,
    pub replaced_prefab: Option<String>,
    pub initiator_peer_id: PeerId,
}

/// Authoritative lock state change (`Proto.ItemLock::Lock`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemLockSyncData {
    pub item_guid: PersistentGuid,
    pub locked: bool,
    pub with_sound: bool,
    pub initiator_peer_id: PeerId,
}

/// Restraint struggle / lockpick progress (`Proto.ItemRestraint::SetSecurity`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemSecuritySyncData {
    pub item_guid: PersistentGuid,
    pub security: f32,
    pub sequence_index: i32,
    pub initiator_peer_id: PeerId,
}

/// Stack / consumable quantity update (`Proto.Item::SetQuantity`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemQuantitySyncData {
    pub item_guid: PersistentGuid,
    pub quantity: i32,
    pub initiator_peer_id: PeerId,
}

/// Leash / rope tether state (`Proto.Tether::{Apply, Clear, SetTetherData}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TetherSyncData {
    pub tether_guid: PersistentGuid,
    pub active: bool,
    pub immediate: bool,
    pub source: TargetRef,
    pub target: TargetRef,
    pub tether_data_name: String,
    pub force_ragdoll: bool,
    pub spring_factor: f32,
    pub damper_factor: f32,
    pub min_distance_factor: f32,
    pub max_distance_factor: f32,
    pub initiator_peer_id: PeerId,
}

/// Loose world physics item transform sample (`Ch0` while moving, `Ch1` when `settled == true`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LooseItemTransformData {
    pub item_guid: PersistentGuid,
    pub seq: u16,
    pub pos: NetVec3,
    pub rot: NetQuat,
    pub vel: NetVec3,
    pub ang_vel: NetVec3,
    pub settled: bool,
    pub owner_peer_id: PeerId,
}
