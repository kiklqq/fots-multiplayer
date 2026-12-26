//! Host-authoritative Timed Locks (`#438` §3 / `#448` §3) and Wave 2 device-control controller
//! helpers (Vibe/Shock Remote, Bio-Injector, and Timed Lock countdown/expiry/masking).

use crate::chat_rp::{clean_rp_item_display_name, AutoRpInteraction};
use crate::controller::MultiplayerController;
use crate::game_sync::apply_gravity_request;
use crate::game_sync::GravityState;
use crate::protocol::{
    DeviceControlKind, ItemLockSyncData, NetVec3, PersistentGuid, TargetRef, TimedLockInfo,
    STATE_HEAL_PEER_ID,
};
use crate::transport::GameToNet;
use crate::ui_state::{LockedPeerItemSnapshot, LogKind, NetMode};
use fots_modloader_il2cpp::Il2CppApi;
use std::collections::HashMap;

/// Minimum/maximum allowed timed-lock duration in seconds (`5s..=1h`).
pub const MIN_TIMED_LOCK_SECS: f32 = 5.0;
pub const MAX_TIMED_LOCK_SECS: f32 = 3600.0;

/// Periodic Host broadcast interval (seconds) while at least one timed lock is ticking.
const TIMED_LOCK_BROADCAST_INTERVAL_SECS: f32 = 1.0;

/// Active timed-lock state maintained authoritatively on the Host.
#[derive(Debug, Clone, PartialEq)]
pub struct TimedLockEntry {
    pub item_guid: PersistentGuid,
    pub target_peer_id: u32,
    pub item_label: String,
    pub remaining_secs: f32,
    pub hidden: bool,
}

/// Expired timed lock returned by [`TimedLockTable::tick`] for auto-unlock + `/do` broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpiredTimedLock {
    pub item_guid: PersistentGuid,
    pub target_peer_id: u32,
    pub item_label: String,
}

/// Host-authoritative table of active restraint countdown timers (`#448`).
#[derive(Debug, Default, Clone)]
pub struct TimedLockTable {
    entries: HashMap<PersistentGuid, TimedLockEntry>,
    dirty: bool,
}

impl TimedLockTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        if !self.entries.is_empty() {
            self.entries.clear();
            self.dirty = true;
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn take_dirty(&mut self) -> bool {
        core::mem::take(&mut self.dirty)
    }

    /// Arm or replace a timed lock for `(target_peer_id, item_guid)`.
    pub fn arm(
        &mut self,
        item_guid: PersistentGuid,
        target_peer_id: u32,
        item_label: &str,
        duration_secs: f32,
        hidden: bool,
    ) -> bool {
        if item_guid.is_empty() || target_peer_id == 0 || !duration_secs.is_finite() {
            return false;
        }
        let clamped = duration_secs.clamp(MIN_TIMED_LOCK_SECS, MAX_TIMED_LOCK_SECS);
        let label = clean_rp_item_display_name(item_label);
        self.entries.insert(
            item_guid,
            TimedLockEntry {
                item_guid,
                target_peer_id,
                item_label: label,
                remaining_secs: clamped,
                hidden,
            },
        );
        self.dirty = true;
        true
    }

    /// Explicitly cancel a timed lock by `item_guid`.
    pub fn cancel(&mut self, item_guid: PersistentGuid) -> Option<TimedLockEntry> {
        let removed = self.entries.remove(&item_guid);
        if removed.is_some() {
            self.dirty = true;
        }
        removed
    }

    /// Auto-cancel if the restraint was unlocked manually before expiry.
    pub fn on_item_unlocked(&mut self, item_guid: PersistentGuid) -> bool {
        self.cancel(item_guid).is_some()
    }

    /// Cancel all timed locks targeting a departing `peer_id`.
    pub fn remove_peer(&mut self, peer_id: u32) -> usize {
        let before = self.entries.len();
        self.entries.retain(|_, e| e.target_peer_id != peer_id);
        let removed = before.saturating_sub(self.entries.len());
        if removed > 0 {
            self.dirty = true;
        }
        removed
    }

    /// Advance all active timers by `dt_secs` and return any locks that reached `<= 0.0`.
    pub fn tick(&mut self, dt_secs: f32) -> Vec<ExpiredTimedLock> {
        if self.entries.is_empty() || !dt_secs.is_finite() || dt_secs <= 0.0 {
            return Vec::new();
        }
        let mut expired_guids = Vec::new();
        for (&guid, entry) in self.entries.iter_mut() {
            entry.remaining_secs -= dt_secs;
            if entry.remaining_secs <= 0.0 {
                expired_guids.push(guid);
            }
        }
        if expired_guids.is_empty() {
            return Vec::new();
        }
        expired_guids.sort_by_key(|g| g.0);
        self.dirty = true;
        expired_guids
            .into_iter()
            .filter_map(|g| self.entries.remove(&g))
            .map(|e| ExpiredTimedLock {
                item_guid: e.item_guid,
                target_peer_id: e.target_peer_id,
                item_label: e.item_label,
            })
            .collect()
    }

    /// Export unmasked raw lock entries sorted deterministically for Host broadcast.
    pub fn raw_locks(&self) -> Vec<TimedLockInfo> {
        let mut out: Vec<TimedLockInfo> = self
            .entries
            .values()
            .map(|e| TimedLockInfo {
                item_guid: e.item_guid,
                target_peer_id: e.target_peer_id,
                item_label: e.item_label.clone(),
                remaining_secs: Some(e.remaining_secs.max(0.0)),
                hidden: e.hidden,
            })
            .collect();
        out.sort_by_key(|l| (l.target_peer_id, l.item_guid.0));
        out
    }

    /// Export locks masked for `viewer_peer_id` (`remaining_secs = None` for hidden locks on self).
    pub fn snapshot_for_viewer(&self, viewer_peer_id: u32) -> Vec<TimedLockInfo> {
        mask_timed_locks_for_viewer(&self.raw_locks(), viewer_peer_id)
    }
}

/// Mask `remaining_secs = None` on any `hidden == true` lock targeting `viewer_peer_id`.
pub fn mask_timed_locks_for_viewer(
    locks: &[TimedLockInfo],
    viewer_peer_id: u32,
) -> Vec<TimedLockInfo> {
    locks
        .iter()
        .map(|l| {
            let mut copy = l.clone();
            if copy.hidden && copy.target_peer_id == viewer_peer_id {
                copy.remaining_secs = None;
            }
            copy
        })
        .collect()
}

/// Format the atmospheric `/do` RP line emitted when a Host-authoritative timed lock expires.
pub fn format_timed_lock_expired_do(target_name: &str, item_label: &str) -> String {
    let target = {
        let t = target_name.trim();
        if t.is_empty() {
            "someone"
        } else {
            t
        }
    };
    let item = clean_rp_item_display_name(item_label);
    format!("* A soft metallic click echoes as the timed lock on {target}'s {item} releases.")
}

impl MultiplayerController {
    /// Host-authoritative gravity preset application + immediate `Ch1` `GravitySync` broadcast (`#431` §1).
    pub(crate) fn apply_and_broadcast_host_gravity(
        &mut self,
        label: &str,
        gravity: NetVec3,
        change_speed: f32,
    ) -> bool {
        if self.mode != NetMode::Host {
            self.push_log(
                LogKind::System,
                None,
                "Only the Host can change ship gravity.",
            );
            return false;
        }
        if !self.in_playable_world {
            self.push_log(
                LogKind::System,
                None,
                "Enter the playable world before changing ship gravity.",
            );
            return false;
        }
        if Il2CppApi::get().is_some() {
            let _ = unsafe { apply_gravity_request(gravity, Some(change_speed)) };
        }
        let state = GravityState {
            gravity,
            target_gravity: gravity,
            change_speed,
        };
        self.last_broadcast_gravity = Some(state);
        self.latest_host_gravity = Some(state);
        if let Some(rt) = &self.runtime {
            let _ = rt.send(GameToNet::BroadcastGravity {
                gravity,
                target_gravity: gravity,
                change_speed,
            });
        }
        let msg = format!("Gravity set to {label} ({:.2} m/s²)", gravity.y);
        self.push_log(LogKind::System, None, msg.clone());
        crate::plugin::push_chat_line_to_host(Some("System"), &msg);
        true
    }

    /// Collect all currently locked worn items on connected peers (from `ShadowLedger`) for UI timed-lock controls.
    pub(crate) fn collect_locked_peer_items(&self) -> Vec<LockedPeerItemSnapshot> {
        let mut items = Vec::new();
        for (&guid, rec) in self.shadow_ledger.entity_ledger.records() {
            if !rec.lock.as_ref().is_some_and(|l| l.locked) {
                continue;
            }
            let Some(TargetRef::PeerBody(pid)) = rec.owner.as_ref().map(|o| o.target) else {
                continue;
            };
            if pid != self.local_peer_id && !self.peers.contains_key(&pid) {
                continue;
            }
            let target_name = if pid == self.local_peer_id {
                self.profile.player_name.clone()
            } else {
                self.peer_display_name(pid)
            };
            let raw_prefab = rec
                .spawn
                .as_ref()
                .map(|s| s.prefab.as_str())
                .or_else(|| {
                    rec.owner
                        .as_ref()
                        .and_then(|o| o.replaced_prefab.as_deref())
                })
                .unwrap_or("restraint");
            items.push(LockedPeerItemSnapshot {
                item_guid: guid,
                target_peer_id: pid,
                target_name,
                item_label: clean_rp_item_display_name(raw_prefab),
            });
        }
        items.sort_by(|a, b| {
            (a.target_peer_id, &a.item_label, a.item_guid.0).cmp(&(
                b.target_peer_id,
                &b.item_label,
                b.item_guid.0,
            ))
        });
        items
    }

    /// Dispatch a local user-initiated Wave 2 device / injector / timed-lock command.
    pub(crate) fn send_local_device_control(
        &mut self,
        target_peer_id: u32,
        command: DeviceControlKind,
    ) {
        if self.mode == NetMode::Offline || target_peer_id == 0 {
            return;
        }
        let target_name = if target_peer_id == self.local_peer_id {
            self.profile.player_name.clone()
        } else {
            self.peer_display_name(target_peer_id)
        };
        match &command {
            DeviceControlKind::Vibe(_) | DeviceControlKind::Shock(_) => {
                self.emit_auto_rp_interaction(AutoRpInteraction::PressRemote);
            }
            DeviceControlKind::Inject(mode) => {
                self.emit_auto_rp_interaction(AutoRpInteraction::InjectPeer {
                    mode: *mode,
                    target: &target_name,
                });
            }
            DeviceControlKind::TimedLockSet { item_label, .. } => {
                self.emit_auto_rp_interaction(AutoRpInteraction::ArmTimedLock {
                    item: item_label,
                    target: &target_name,
                });
            }
            DeviceControlKind::TimedLockCancel { .. } => {}
        }

        // If we ARE the Host and handling a Host-authoritative timed lock or self-target, apply locally too.
        if self.mode == NetMode::Host
            && matches!(
                command,
                DeviceControlKind::TimedLockSet { .. } | DeviceControlKind::TimedLockCancel { .. }
            )
        {
            self.handle_host_timed_lock_command(self.local_peer_id, target_peer_id, command);
            return;
        }
        let is_audible_device = matches!(
            command,
            DeviceControlKind::Vibe(_) | DeviceControlKind::Shock(_)
        );
        if target_peer_id == self.local_peer_id {
            self.apply_local_device_command(self.local_peer_id, &command);
            if !is_audible_device {
                return;
            }
        } else if self.mode == NetMode::Host && is_audible_device && Il2CppApi::get().is_some() {
            let _ = unsafe {
                self.scene_bridge
                    .avatars()
                    .apply_remote_device_command(target_peer_id, &command)
            };
        }
        if let Some(rt) = &self.runtime {
            let _ = rt.send(GameToNet::SendPeerDeviceControl {
                target_peer_id,
                command,
            });
        }
    }

    /// Execute an incoming Vibe / Shock / Bio-Injector command on our real `localChar`.
    pub(crate) fn apply_local_device_command(
        &mut self,
        actor_peer_id: u32,
        command: &DeviceControlKind,
    ) {
        let actor_name = if actor_peer_id == self.local_peer_id {
            self.profile.player_name.clone()
        } else {
            self.peer_display_name(actor_peer_id)
        };
        let il2cpp_ready = Il2CppApi::get().is_some();
        match *command {
            DeviceControlKind::Vibe(vibe_cmd) => {
                if il2cpp_ready {
                    if let Some(lc) = unsafe { crate::game_sync::read_local_character() } {
                        let _ = unsafe { crate::avatar::apply_local_vibe_command(lc, vibe_cmd) };
                    }
                }
                self.push_log(
                    LogKind::System,
                    None,
                    format!("{actor_name} triggered remote vibe ({vibe_cmd:?})"),
                );
            }
            DeviceControlKind::Shock(shock_cmd) => {
                if il2cpp_ready {
                    if let Some(lc) = unsafe { crate::game_sync::read_local_character() } {
                        let _ = unsafe { crate::avatar::apply_local_shock_command(lc, shock_cmd) };
                    }
                }
                self.push_log(
                    LogKind::System,
                    None,
                    format!("{actor_name} triggered remote shock ({shock_cmd:?})"),
                );
            }
            DeviceControlKind::Inject(mode) => {
                if il2cpp_ready {
                    if let Some(lc) = unsafe { crate::game_sync::read_local_character() } {
                        unsafe { crate::avatar::apply_local_injector_effect(lc, mode) };
                    }
                }
                self.push_log(
                    LogKind::System,
                    None,
                    format!("{actor_name} injected you with a {}", mode.label()),
                );
            }
            DeviceControlKind::TimedLockSet { .. } | DeviceControlKind::TimedLockCancel { .. } => {}
        }
    }

    /// Host-authoritative handler for `TimedLockSet` / `TimedLockCancel`.
    pub(crate) fn handle_host_timed_lock_command(
        &mut self,
        actor_peer_id: u32,
        target_peer_id: u32,
        command: DeviceControlKind,
    ) {
        if self.mode != NetMode::Host {
            return;
        }
        match command {
            DeviceControlKind::TimedLockSet {
                item_guid,
                item_label,
                duration_secs,
                hidden,
            } => {
                if self.timed_locks.arm(
                    item_guid,
                    target_peer_id,
                    &item_label,
                    duration_secs,
                    hidden,
                ) {
                    let target_name = if target_peer_id == self.local_peer_id {
                        self.profile.player_name.clone()
                    } else {
                        self.peer_display_name(target_peer_id)
                    };
                    self.push_log(
                        LogKind::System,
                        None,
                        format!(
                            "Timed lock armed on {target_name}'s {} ({:.0}s, hidden={hidden}, by #{actor_peer_id})",
                            clean_rp_item_display_name(&item_label),
                            duration_secs.clamp(MIN_TIMED_LOCK_SECS, MAX_TIMED_LOCK_SECS)
                        ),
                    );
                    self.broadcast_host_timed_locks();
                }
            }
            DeviceControlKind::TimedLockCancel { item_guid } => {
                if let Some(cancelled) = self.timed_locks.cancel(item_guid) {
                    self.push_log(
                        LogKind::System,
                        None,
                        format!("Cancelled timed lock on {}", cancelled.item_label),
                    );
                    self.broadcast_host_timed_locks();
                }
            }
            _ => {}
        }
    }

    /// Auto-cancel a Host timed lock when the restraint is unlocked early.
    pub(crate) fn on_host_item_unlocked_cancel_timed_lock(&mut self, item_guid: PersistentGuid) {
        if self.mode == NetMode::Host && self.timed_locks.on_item_unlocked(item_guid) {
            self.broadcast_host_timed_locks();
        }
    }

    /// Advance Host timed-lock countdowns, auto-unlock expired restraints, and broadcast status at 1 Hz.
    pub(crate) fn tick_host_timed_locks(&mut self, dt_secs: f32) {
        if self.mode != NetMode::Host {
            return;
        }
        let expired = self.timed_locks.tick(dt_secs);
        for exp in expired {
            let unlock_data = ItemLockSyncData {
                item_guid: exp.item_guid,
                locked: false,
                with_sound: true,
                initiator_peer_id: STATE_HEAL_PEER_ID,
            };
            self.shadow_ledger.record_item_lock(unlock_data.clone());
            if Il2CppApi::get().is_some() {
                let _ = unsafe { self.scene_bridge.apply_item_lock_sync(&unlock_data) };
            }
            let target_name = if exp.target_peer_id == self.local_peer_id {
                self.profile.player_name.clone()
            } else {
                self.peer_display_name(exp.target_peer_id)
            };
            let do_line = format_timed_lock_expired_do(&target_name, &exp.item_label);
            if let Some(rt) = &self.runtime {
                let _ = rt.send(GameToNet::ItemLockSync(unlock_data));
                let _ = rt.send(GameToNet::SendChat(do_line));
            } else {
                self.push_log(LogKind::Chat, None, do_line);
            }
        }

        let dirty = self.timed_locks.take_dirty();
        self.timed_lock_broadcast_accum_secs += dt_secs;
        let periodic = !self.timed_locks.is_empty()
            && self.timed_lock_broadcast_accum_secs >= TIMED_LOCK_BROADCAST_INTERVAL_SECS;
        if dirty || periodic {
            self.timed_lock_broadcast_accum_secs = 0.0;
            self.broadcast_host_timed_locks();
        }
    }

    pub(crate) fn broadcast_host_timed_locks(&mut self) {
        if self.mode != NetMode::Host {
            return;
        }
        let raw = self.timed_locks.raw_locks();
        self.visible_timed_locks = mask_timed_locks_for_viewer(&raw, self.local_peer_id);
        if let Some(rt) = &self.runtime {
            let _ = rt.send(GameToNet::BroadcastTimedLocks { locks: raw });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_lock_table_counts_down_expires_cancels_and_masks_hidden_viewer() {
        let mut table = TimedLockTable::new();
        let g1 = PersistentGuid([0xA1; 16]);
        let g2 = PersistentGuid([0xA2; 16]);

        assert!(table.arm(g1, 2, "LeatherArmbinder_01(Clone)", 60.0, true));
        assert!(table.arm(g2, 3, "BallGag", 10.0, false));
        assert_eq!(table.len(), 2);

        // Hidden lock masks remaining_secs ONLY for target wearer (#2), visible to Host (#1) and others (#3).
        let for_host = table.snapshot_for_viewer(1);
        assert_eq!(for_host.len(), 2);
        assert_eq!(for_host[0].item_label, "Leather Armbinder");
        assert!(for_host[0].remaining_secs.is_some());
        let for_wearer = table.snapshot_for_viewer(2);
        assert_eq!(for_wearer[0].item_guid, g1);
        assert_eq!(for_wearer[0].remaining_secs, None);
        assert!(for_wearer[1].remaining_secs.is_some());

        // Early manual unlock cancels g1 cleanly.
        assert!(table.on_item_unlocked(g1));
        assert!(!table.on_item_unlocked(g1));
        assert_eq!(table.len(), 1);

        // Countdown & expiry on g2.
        assert!(table.tick(6.0).is_empty());
        let expired = table.tick(4.5);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].item_guid, g2);
        assert_eq!(expired[0].target_peer_id, 3);
        assert_eq!(expired[0].item_label, "Ball Gag");
        assert!(table.is_empty());

        assert_eq!(
            format_timed_lock_expired_do("Kate", "LeatherArmbinder(Clone)"),
            "* A soft metallic click echoes as the timed lock on Kate's Leather Armbinder releases."
        );
    }
}
