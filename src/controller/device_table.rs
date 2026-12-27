//! Active remote-controlled device state table (`ItemEgg` vibrator / `ItemZapper` shock) and
//! worn-item unequip reconciliation (`#575`).
//!
//! Invariants:
//! - Remote control is strictly **other players only** (`target_peer_id != local_peer_id`).
//! - Unequipping an `ItemEgg` or `ItemZapper` immediately stops vibration/zapping on the detached
//!   item, clears the active device table, and broadcasts a clean OFF state so all peers' F9 UI
//!   and clones clear immediately — and re-equipping later starts cleanly OFF.

use crate::controller::MultiplayerController;
use crate::protocol::{DeviceControlKind, ShockCommand, VibeCommand};
use crate::transport::GameToNet;
use crate::ui_state::NetMode;
use fots_modloader_il2cpp::Il2CppObject;
use std::collections::HashMap;

/// Interval (seconds) for worn `ItemEgg` / `ItemZapper` presence & unequip reconciliation (`#575`).
const DEVICE_RECONCILE_INTERVAL_SECS: f32 = 0.25;

/// Tracked live remote-controlled device state for a single peer (`#575`).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct PeerDeviceState {
    /// Active `ItemEgg` vibration pattern (`None` = OFF, `Some(idx >= 0)` = vibrating).
    pub vibe_pattern: Option<i32>,
    /// Active `ItemEgg` inflation flag (`true` = inflated).
    pub vibe_inflated: bool,
    /// Active `ItemEgg` stimulation multiplier override (`None` = default).
    pub vibe_strength: Option<f32>,
    /// `true` while an `ItemZapper` sustained shock is active.
    pub zap_active: bool,
}

impl PeerDeviceState {
    #[inline]
    pub fn is_vibe_active(&self) -> bool {
        self.vibe_pattern.is_some()
    }

    #[inline]
    pub fn has_any_vibe_state(&self) -> bool {
        self.vibe_pattern.is_some() || self.vibe_inflated || self.vibe_strength.is_some()
    }

    #[inline]
    pub fn is_idle(&self) -> bool {
        !self.has_any_vibe_state() && !self.zap_active
    }
}

/// Returns `true` iff `target_peer_id` is a valid **remote** peer target for F9 Remote Control
/// (strictly rejects `0`, `local_peer_id`, and disconnected peers, `#575`).
#[inline]
pub fn is_valid_remote_device_target(
    target_peer_id: u32,
    local_peer_id: u32,
    is_connected_peer: bool,
) -> bool {
    target_peer_id != 0 && target_peer_id != local_peer_id && is_connected_peer
}

/// Returns `true` if `cmd` is an explicit OFF/Stop command (`Vibe(Pattern(idx < 0))` or
/// `Shock(Stop)`), allowed to broadcast from a wearer when they unequip a device.
#[inline]
pub fn is_device_off_command(cmd: &DeviceControlKind) -> bool {
    matches!(
        cmd,
        DeviceControlKind::Vibe(VibeCommand::Pattern(idx)) if *idx < 0
    ) || matches!(
        cmd,
        DeviceControlKind::Vibe(VibeCommand::Strength(f)) if !f.is_finite() || *f <= 0.05
    ) || matches!(cmd, DeviceControlKind::Shock(ShockCommand::Stop))
}

/// Per-peer table of active remote-controlled `ItemEgg` / `ItemZapper` states (`#575`).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ActiveDeviceTable {
    entries: HashMap<u32, PeerDeviceState>,
}

impl ActiveDeviceTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    #[cfg(test)]
    #[inline]
    pub fn get(&self, peer_id: u32) -> Option<PeerDeviceState> {
        self.entries.get(&peer_id).copied()
    }

    #[inline]
    pub fn is_vibe_active(&self, peer_id: u32) -> bool {
        self.entries
            .get(&peer_id)
            .is_some_and(PeerDeviceState::is_vibe_active)
    }

    #[cfg(test)]
    #[inline]
    pub fn is_zap_active(&self, peer_id: u32) -> bool {
        self.entries.get(&peer_id).is_some_and(|s| s.zap_active)
    }

    /// Record a dispatched or received [`DeviceControlKind`] against `target_peer_id`.
    pub fn record_command(&mut self, target_peer_id: u32, cmd: &DeviceControlKind) {
        if target_peer_id == 0 {
            return;
        }
        match *cmd {
            DeviceControlKind::Vibe(VibeCommand::Pattern(idx)) => {
                if idx < 0 {
                    self.clear_vibe(target_peer_id);
                } else {
                    self.entries.entry(target_peer_id).or_default().vibe_pattern = Some(idx);
                }
            }
            DeviceControlKind::Vibe(VibeCommand::Inflate(inflated)) => {
                let st = self.entries.entry(target_peer_id).or_default();
                st.vibe_inflated = inflated;
                if st.is_idle() {
                    self.entries.remove(&target_peer_id);
                }
            }
            DeviceControlKind::Vibe(VibeCommand::Strength(mult)) => {
                if !mult.is_finite() || mult <= 0.05 {
                    self.clear_vibe(target_peer_id);
                } else {
                    let st = self.entries.entry(target_peer_id).or_default();
                    if st.vibe_pattern.is_none() {
                        st.vibe_pattern = Some(0);
                    }
                    st.vibe_strength = Some(mult);
                }
            }
            DeviceControlKind::Shock(ShockCommand::Zap { duration, .. }) => {
                if duration.is_finite() && duration > 0.0 {
                    self.entries.entry(target_peer_id).or_default().zap_active = true;
                }
            }
            DeviceControlKind::Shock(ShockCommand::Stop) => {
                self.clear_zap(target_peer_id);
            }
            DeviceControlKind::Inject(_) => {}
        }
    }

    /// Clear stale `ItemEgg` vibe state for `peer_id` (e.g. on unequip). Returns `true` iff any
    /// vibe state was previously active/non-default.
    pub fn clear_vibe(&mut self, peer_id: u32) -> bool {
        let Some(st) = self.entries.get_mut(&peer_id) else {
            return false;
        };
        let had = st.has_any_vibe_state();
        st.vibe_pattern = None;
        st.vibe_inflated = false;
        st.vibe_strength = None;
        if st.is_idle() {
            self.entries.remove(&peer_id);
        }
        had
    }

    /// Clear stale `ItemZapper` shock state for `peer_id` (e.g. on unequip). Returns `true` iff a
    /// shock was previously marked active.
    pub fn clear_zap(&mut self, peer_id: u32) -> bool {
        let Some(st) = self.entries.get_mut(&peer_id) else {
            return false;
        };
        let had = st.zap_active;
        st.zap_active = false;
        if st.is_idle() {
            self.entries.remove(&peer_id);
        }
        had
    }

    /// Remove all tracked device state for a departed peer.
    pub fn remove_peer(&mut self, peer_id: u32) -> bool {
        self.entries.remove(&peer_id).is_some()
    }
}

impl MultiplayerController {
    /// Broadcast a silent wearer-initiated OFF state (`Vibe(Pattern(-1))` or `Shock(Stop)`) to
    /// peers when our `localChar` unequips a worn `ItemEgg` / `ItemZapper` (`#575`).
    pub(crate) fn broadcast_local_device_cleared(&mut self, command: DeviceControlKind) {
        if self.mode == NetMode::Offline
            || self.local_peer_id == 0
            || !is_device_off_command(&command)
        {
            return;
        }
        if let Some(rt) = &self.runtime {
            let _ = rt.send(GameToNet::SendPeerDeviceControl {
                target_peer_id: self.local_peer_id,
                command,
            });
        }
    }

    /// Periodically (~4 Hz) inspect `local_char` and bound remote clones for unequipped `ItemEgg`
    /// or `ItemZapper` items: stop residual vibration/zap immediately, clear stale device-table
    /// state, and broadcast clean OFF state to all peers (`#575`).
    ///
    /// # Safety
    /// Unity main thread only.
    pub(crate) unsafe fn tick_worn_device_cleanup(
        &mut self,
        local_char: *mut Il2CppObject,
        dt_secs: f32,
    ) {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        self.device_reconcile_accum_secs += dt_secs;
        if self.device_reconcile_accum_secs < DEVICE_RECONCILE_INTERVAL_SECS {
            return;
        }
        self.device_reconcile_accum_secs = 0.0;

        if self.local_peer_id != 0 {
            let expect_vibe_off = !self.device_table.is_vibe_active(self.local_peer_id);
            let presence = unsafe {
                crate::avatar::reconcile_character_worn_devices(
                    local_char,
                    self.local_peer_id,
                    expect_vibe_off,
                )
            };
            if !presence.has_worn_egg || presence.egg_removed {
                let had_vibe = self.device_table.clear_vibe(self.local_peer_id);
                if had_vibe || presence.egg_removed {
                    self.broadcast_local_device_cleared(DeviceControlKind::Vibe(
                        VibeCommand::Pattern(-1),
                    ));
                }
            }
            if !presence.has_worn_zapper || presence.zapper_removed {
                let had_zap = self.device_table.clear_zap(self.local_peer_id);
                if had_zap || presence.zapper_removed {
                    self.broadcast_local_device_cleared(DeviceControlKind::Shock(
                        ShockCommand::Stop,
                    ));
                }
            }
        }

        let peer_ids: Vec<u32> = self.peers.keys().copied().collect();
        for peer_id in peer_ids {
            let Some(clone_ptr) = self.scene_bridge.avatars().bound_raw_ptr(peer_id) else {
                continue;
            };
            let expect_vibe_off = !self.device_table.is_vibe_active(peer_id);
            let presence = unsafe {
                crate::avatar::reconcile_character_worn_devices(clone_ptr, peer_id, expect_vibe_off)
            };
            if !presence.has_worn_egg || presence.egg_removed {
                self.device_table.clear_vibe(peer_id);
            }
            if !presence.has_worn_zapper || presence.zapper_removed {
                self.device_table.clear_zap(peer_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_device_target_guard_rejects_self_zero_and_disconnected_peers() {
        assert!(!is_valid_remote_device_target(0, 1, true));
        assert!(!is_valid_remote_device_target(1, 1, true));
        assert!(!is_valid_remote_device_target(2, 1, false));
        assert!(is_valid_remote_device_target(2, 1, true));

        assert!(is_device_off_command(&DeviceControlKind::Vibe(
            VibeCommand::Pattern(-1)
        )));
        assert!(!is_device_off_command(&DeviceControlKind::Vibe(
            VibeCommand::Pattern(0)
        )));
        assert!(is_device_off_command(&DeviceControlKind::Shock(
            ShockCommand::Stop
        )));
        assert!(!is_device_off_command(&DeviceControlKind::Shock(
            ShockCommand::Zap {
                power: 0.5,
                duration: 1.0,
            }
        )));
    }

    #[test]
    fn active_device_table_clears_vibe_and_zapper_cleanly_on_unequip() {
        let mut tbl = ActiveDeviceTable::new();

        // Turn on egg pattern 2 + inflate + 4x strength + active zap on peer #2.
        tbl.record_command(2, &DeviceControlKind::Vibe(VibeCommand::Pattern(2)));
        tbl.record_command(2, &DeviceControlKind::Vibe(VibeCommand::Inflate(true)));
        tbl.record_command(2, &DeviceControlKind::Vibe(VibeCommand::Strength(4.0)));
        tbl.record_command(
            2,
            &DeviceControlKind::Shock(ShockCommand::Zap {
                power: 0.8,
                duration: 2.0,
            }),
        );
        assert!(tbl.is_vibe_active(2));
        assert!(tbl.is_zap_active(2));
        assert_eq!(tbl.get(2).unwrap().vibe_pattern, Some(2));
        assert!(tbl.get(2).unwrap().vibe_inflated);

        // Unequip egg -> clears vibe state cleanly while leaving zap state intact.
        assert!(tbl.clear_vibe(2));
        assert!(!tbl.is_vibe_active(2));
        assert!(tbl.is_zap_active(2));
        assert!(!tbl.clear_vibe(2), "second clear_vibe is a no-op");

        // Strength <= 0.05 turns vibe OFF; dragging slider > 0.05 from OFF auto-starts Pat 1 (0).
        tbl.record_command(2, &DeviceControlKind::Vibe(VibeCommand::Strength(2.5)));
        assert!(tbl.is_vibe_active(2));
        assert_eq!(tbl.get(2).unwrap().vibe_pattern, Some(0));
        assert_eq!(tbl.get(2).unwrap().vibe_strength, Some(2.5));
        tbl.record_command(2, &DeviceControlKind::Vibe(VibeCommand::Strength(0.0)));
        assert!(!tbl.is_vibe_active(2));

        // Unequip zapper -> clears zap state and prunes idle peer entry.
        assert!(tbl.clear_zap(2));
        assert!(!tbl.is_zap_active(2));
        assert!(tbl.get(2).is_none());

        // Disconnect removes any remaining peer state.
        tbl.record_command(3, &DeviceControlKind::Vibe(VibeCommand::Pattern(1)));
        assert!(tbl.remove_peer(3));
        assert!(tbl.get(3).is_none());
    }
}
