#![forbid(unsafe_code)]
//! Players subtab, Host Gravity controls (`#431`), Remote Controller (Vibe/Shock), and
//! Co-Op Leash controls (`#455`/`#506`).

use crate::controller::leash_table::DEFAULT_LEASH_LENGTH_M;
use crate::game_sync::{
    DEFAULT_GRAVITY_CHANGE_SPEED, GRAVITY_PRESET_EARTH, GRAVITY_PRESET_SHIP, GRAVITY_PRESET_ZERO,
};
use crate::protocol::{
    DeviceControlKind, LeashAnchor, LeashEntry, NetVec3, PeerActionKind, ShockCommand, VibeCommand,
};
use crate::ui_state::{MpCommand, MpUiSnapshot, NetMode, PeerSnapshot};
use fots_modloader_sdk::ui::{Color32, Ui};
use std::time::{Duration, Instant};

pub(crate) const VIBE_SLIDER_DEFAULT: f32 = 4.0;
pub(crate) const VIBE_SLIDER_MIN: f32 = 0.0;
pub(crate) const VIBE_SLIDER_MAX: f32 = 6.0;
pub(crate) const VIBE_OFF_THRESHOLD: f32 = 0.05;
pub(crate) const VIBE_SLIDER_DEBOUNCE: Duration = Duration::from_millis(275);

/// Map a continuous slider value (`0.0..=6.0`) to a [`VibeCommand`] (`<= 0.05` turns Off).
pub(crate) fn vibe_command_for_slider_value(value: f32) -> VibeCommand {
    if !value.is_finite() || value <= VIBE_OFF_THRESHOLD {
        VibeCommand::Pattern(-1)
    } else {
        VibeCommand::Strength(value.clamp(VIBE_SLIDER_MIN, VIBE_SLIDER_MAX))
    }
}

/// Debounced UI state for the continuous F9 Vibe intensity slider (applies ~275ms after release/settle).
pub(crate) struct VibeSliderState {
    target_peer_id: Option<u32>,
    pub(crate) draft_power: f32,
    dirty: bool,
    last_changed: Option<Instant>,
}

impl Default for VibeSliderState {
    fn default() -> Self {
        Self {
            target_peer_id: None,
            draft_power: VIBE_SLIDER_DEFAULT,
            dirty: false,
            last_changed: None,
        }
    }
}

impl VibeSliderState {
    pub(crate) fn sync_target(&mut self, target_peer_id: u32) {
        if self.target_peer_id != Some(target_peer_id) {
            self.target_peer_id = Some(target_peer_id);
            self.draft_power = VIBE_SLIDER_DEFAULT;
            self.dirty = false;
            self.last_changed = None;
        }
    }

    pub(crate) fn clear_target(&mut self) {
        self.target_peer_id = None;
        self.dirty = false;
        self.last_changed = None;
    }

    pub(crate) fn on_slider_changed(&mut self, value: f32, now: Instant) {
        self.draft_power = if value.is_finite() {
            value.clamp(VIBE_SLIDER_MIN, VIBE_SLIDER_MAX)
        } else {
            0.0
        };
        self.dirty = true;
        self.last_changed = Some(now);
    }

    pub(crate) fn take_settled_command(&mut self, now: Instant) -> Option<VibeCommand> {
        if !self.dirty {
            return None;
        }
        let changed_at = self.last_changed?;
        if now.saturating_duration_since(changed_at) < VIBE_SLIDER_DEBOUNCE {
            return None;
        }
        self.dirty = false;
        self.last_changed = None;
        Some(vibe_command_for_slider_value(self.draft_power))
    }

    pub(crate) fn on_immediate_vibe_button(&mut self, cmd: VibeCommand) {
        self.dirty = false;
        self.last_changed = None;
        match cmd {
            VibeCommand::Pattern(p) if p < 0 => {
                self.draft_power = 0.0;
            }
            VibeCommand::Pattern(_) => {
                if self.draft_power <= VIBE_OFF_THRESHOLD {
                    self.draft_power = VIBE_SLIDER_DEFAULT;
                }
            }
            VibeCommand::Strength(s) => {
                self.draft_power = if s.is_finite() {
                    s.clamp(VIBE_SLIDER_MIN, VIBE_SLIDER_MAX)
                } else {
                    0.0
                };
            }
            VibeCommand::Inflate(_) => {}
        }
    }
}

fn draw_peer_row(
    ui: &mut Ui<'_>,
    peer: &PeerSnapshot,
    holding_leash: bool,
    can_pair_remote: bool,
    is_paired: bool,
) {
    let avatar_status = match &peer.bound_avatar_name {
        Some(bound) => format!("Avatar bound: {bound}"),
        None if peer.proxy_bound => format!("Avatar bound: {}", peer.preset),
        None => format!("Unbound (preset: {})", peer.preset),
    };
    let summary = format!(
        "#{} {} | {} | {:.0} ms | ({:.1}, {:.1}, {:.1})",
        peer.peer_id, peer.name, avatar_status, peer.rtt_ms, peer.pos.x, peer.pos.y, peer.pos.z,
    );
    ui.label(&summary);
    ui.horizontal(|ui| {
        if ui.button("TP to") {
            crate::send_command(MpCommand::TeleportToPeer(peer.peer_id));
        }
        if holding_leash {
            if ui.button("Unleash") {
                crate::send_command(MpCommand::LeashAction {
                    target_peer_id: peer.peer_id,
                    action: PeerActionKind::LeashStop,
                });
            }
        } else if ui.button("Leash") {
            crate::send_command(MpCommand::LeashAction {
                target_peer_id: peer.peer_id,
                action: PeerActionKind::LeashStart {
                    max_length_m: DEFAULT_LEASH_LENGTH_M,
                },
            });
        }
        if can_pair_remote {
            let pid_str = peer.peer_id.to_string();
            if is_paired {
                if ui.button_id("Unpair", &format!("peer_unpair_{pid_str}")) {
                    crate::send_command(MpCommand::PairRemotePeer(None));
                }
            } else if ui.button_id("Pair", &format!("peer_pair_{pid_str}")) {
                crate::send_command(MpCommand::PairRemotePeer(Some(peer.peer_id)));
            }
        }
    });
}

fn draw_host_gravity_row(ui: &mut Ui<'_>) {
    if ui.button("0G") {
        crate::send_command(MpCommand::SetGravity {
            label: "0G".to_string(),
            gravity: GRAVITY_PRESET_ZERO,
            change_speed: DEFAULT_GRAVITY_CHANGE_SPEED,
        });
    }
    if ui.button("Ship (0.51G)") {
        crate::send_command(MpCommand::SetGravity {
            label: "Ship (0.51G)".to_string(),
            gravity: GRAVITY_PRESET_SHIP,
            change_speed: DEFAULT_GRAVITY_CHANGE_SPEED,
        });
    }
    if ui.button("Earth (1G)") {
        crate::send_command(MpCommand::SetGravity {
            label: "Earth (1G)".to_string(),
            gravity: GRAVITY_PRESET_EARTH,
            change_speed: DEFAULT_GRAVITY_CHANGE_SPEED,
        });
    }
}

fn draw_remote_status_row(ui: &mut Ui<'_>, snap: &MpUiSnapshot, valid_paired_pid: Option<u32>) {
    let label = match (&snap.paired_remote_peer_name, valid_paired_pid) {
        (Some(name), Some(pid)) => format!("Paired: {name} (#{pid})"),
        (None, Some(pid)) => format!("Paired: Peer #{pid}"),
        _ => "Not paired — pick a target:".to_string(),
    };
    ui.colored_label(Color32::rgb(190, 210, 245), &label);
    if valid_paired_pid.is_some() && ui.button("Unpair") {
        crate::send_command(MpCommand::PairRemotePeer(None));
    }
}

fn draw_remote_pair_buttons_row(
    ui: &mut Ui<'_>,
    snap: &MpUiSnapshot,
    valid_paired_pid: Option<u32>,
) {
    for peer in &snap.peers {
        if peer.peer_id == snap.local_peer_id || valid_paired_pid == Some(peer.peer_id) {
            continue;
        }
        if ui.button(&format!("Pair {}", peer.name)) {
            crate::send_command(MpCommand::PairRemotePeer(Some(peer.peer_id)));
        }
    }
}

fn draw_vibe_row(ui: &mut Ui<'_>, target_peer_id: u32, vibe_slider: &mut VibeSliderState) {
    ui.label("Vibe:");
    let buttons = [
        ("Off", VibeCommand::Pattern(-1)),
        ("Pat 1", VibeCommand::Pattern(0)),
        ("Pat 2", VibeCommand::Pattern(1)),
        ("Pat 3", VibeCommand::Pattern(2)),
        ("Inflate", VibeCommand::Inflate(true)),
        ("Deflate", VibeCommand::Inflate(false)),
    ];
    for (lbl, cmd) in buttons {
        if ui.button(lbl) {
            vibe_slider.on_immediate_vibe_button(cmd);
            crate::send_command(MpCommand::SendDeviceControl {
                target_peer_id,
                command: DeviceControlKind::Vibe(cmd),
            });
        }
    }
}

fn draw_vibe_intensity_row(
    ui: &mut Ui<'_>,
    target_peer_id: u32,
    vibe_slider: &mut VibeSliderState,
) {
    let now = Instant::now();
    if ui.slider_f32(
        "Vibe",
        &mut vibe_slider.draft_power,
        VIBE_SLIDER_MIN..=VIBE_SLIDER_MAX,
    ) {
        vibe_slider.on_slider_changed(vibe_slider.draft_power, now);
    }
    let readout = if vibe_slider.draft_power <= VIBE_OFF_THRESHOLD {
        "Off".to_string()
    } else {
        format!("{:.1}x", vibe_slider.draft_power)
    };
    ui.colored_label(Color32::rgb(220, 185, 240), &readout);
    if let Some(cmd) = vibe_slider.take_settled_command(now) {
        crate::send_command(MpCommand::SendDeviceControl {
            target_peer_id,
            command: DeviceControlKind::Vibe(cmd),
        });
    }
}

fn draw_shock_row(ui: &mut Ui<'_>, target_peer_id: u32) {
    ui.label("Shock:");
    if ui.button("Zap Low") {
        crate::send_command(MpCommand::SendDeviceControl {
            target_peer_id,
            command: DeviceControlKind::Shock(ShockCommand::Zap {
                power: 0.35,
                duration: 0.8,
            }),
        });
    }
    if ui.button("Zap High") {
        crate::send_command(MpCommand::SendDeviceControl {
            target_peer_id,
            command: DeviceControlKind::Shock(ShockCommand::Zap {
                power: 0.90,
                duration: 2.0,
            }),
        });
    }
    if ui.button("Stop") {
        crate::send_command(MpCommand::SendDeviceControl {
            target_peer_id,
            command: DeviceControlKind::Shock(ShockCommand::Stop),
        });
    }
}

fn draw_leash_row(
    ui: &mut Ui<'_>,
    entry: &LeashEntry,
    wearer_name: &str,
    anchor_desc: &str,
    local_peer_id: u32,
) {
    let target = entry.leashed_peer_id;
    let is_holder = entry.anchor == LeashAnchor::Peer(local_peer_id);
    let is_tied = matches!(entry.anchor, LeashAnchor::WorldPoint(_));
    let is_wearer = target == local_peer_id;
    ui.colored_label(
        Color32::rgb(215, 195, 245),
        &format!("{wearer_name} ({anchor_desc}, {:.1}m)", entry.max_length_m),
    );
    if is_holder && ui.button("Tie Here") {
        crate::send_command(MpCommand::LeashAction {
            target_peer_id: target,
            action: PeerActionKind::LeashTieAt { pos: NetVec3::ZERO },
        });
    }
    if is_tied && !is_wearer && ui.button("Take Leash") {
        crate::send_command(MpCommand::LeashAction {
            target_peer_id: target,
            action: PeerActionKind::LeashStart {
                max_length_m: entry.max_length_m,
            },
        });
    }
    if is_holder || (is_tied && !is_wearer) {
        for (lbl, len) in [("0.8m", 0.8f32), ("2.0m", 2.0), ("3.5m", 3.5)] {
            if ui.button(lbl) {
                crate::send_command(MpCommand::LeashAction {
                    target_peer_id: target,
                    action: PeerActionKind::LeashSetLength { max_length_m: len },
                });
            }
        }
    }
    if is_holder && ui.button("Yank") {
        crate::send_command(MpCommand::LeashAction {
            target_peer_id: target,
            action: PeerActionKind::LeashYank,
        });
    }
    if (is_holder || (is_tied && !is_wearer)) && ui.button("Unleash") {
        crate::send_command(MpCommand::LeashAction {
            target_peer_id: target,
            action: PeerActionKind::LeashStop,
        });
    }
}

pub(crate) fn draw_players_subtab(
    ui: &mut Ui<'_>,
    snap: &MpUiSnapshot,
    vibe_slider: &mut VibeSliderState,
) {
    if let Some(carried_name) = &snap.carrying_peer_name {
        if ui.button(&format!("Put Down {carried_name}")) {
            crate::send_command(MpCommand::PutDownCarriedPeer);
        }
        ui.separator();
    }

    if snap.mode == NetMode::Host && snap.in_playable_world {
        ui.heading("Host Gravity Controls");
        ui.horizontal(draw_host_gravity_row);
        ui.colored_label(
            Color32::rgb(160, 175, 195),
            "Chat shortcut: /gravity off | ship | earth",
        );
        ui.separator();
    }

    let has_other_peers = snap.peers.iter().any(|p| p.peer_id != snap.local_peer_id);
    let valid_paired_pid = snap
        .paired_remote_peer_id
        .filter(|&pid| pid != snap.local_peer_id);
    if snap.mode != NetMode::Offline && (has_other_peers || valid_paired_pid.is_some()) {
        ui.heading("Remote Control (Vibe / Shock)");
        if snap.local_arms_bound {
            vibe_slider.clear_target();
            ui.colored_label(
                Color32::rgb(180, 165, 165),
                "Hands are bound — cannot use Remote Control",
            );
        } else {
            ui.horizontal(|ui| draw_remote_status_row(ui, snap, valid_paired_pid));
            let has_unpaired_remote = snap
                .peers
                .iter()
                .any(|p| p.peer_id != snap.local_peer_id && valid_paired_pid != Some(p.peer_id));
            if has_unpaired_remote {
                ui.horizontal(|ui| draw_remote_pair_buttons_row(ui, snap, valid_paired_pid));
            }
            if let Some(target_pid) = valid_paired_pid {
                vibe_slider.sync_target(target_pid);
                ui.horizontal(|ui| draw_vibe_row(ui, target_pid, vibe_slider));
                ui.horizontal(|ui| draw_vibe_intensity_row(ui, target_pid, vibe_slider));
                ui.horizontal(|ui| draw_shock_row(ui, target_pid));
            } else {
                vibe_slider.clear_target();
            }
        }
        ui.separator();
    } else {
        vibe_slider.clear_target();
    }

    if snap.mode != NetMode::Offline && !snap.active_leashes.is_empty() {
        ui.heading("Co-Op Leashes");
        let name_of = |pid: u32| -> String {
            if pid == snap.local_peer_id {
                snap.local_name.clone()
            } else {
                snap.peers
                    .iter()
                    .find(|p| p.peer_id == pid)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| format!("Peer #{pid}"))
            }
        };
        for entry in &snap.active_leashes {
            let anchor_desc = match entry.anchor {
                LeashAnchor::Peer(holder) => format!("held by {}", name_of(holder)),
                LeashAnchor::WorldPoint(_) => "tied to fixture".to_string(),
            };
            let wearer_name = name_of(entry.leashed_peer_id);
            ui.horizontal(|ui| {
                draw_leash_row(ui, entry, &wearer_name, &anchor_desc, snap.local_peer_id);
            });
        }
        ui.separator();
    }

    ui.heading(&format!("Connected Peers ({})", snap.peers.len()));
    if snap.peers.is_empty() {
        ui.colored_label(Color32::rgb(160, 165, 175), "No remote peers connected.");
    } else {
        for peer in &snap.peers {
            let holding_leash = snap.active_leashes.iter().any(|e| {
                e.leashed_peer_id == peer.peer_id
                    && e.anchor == LeashAnchor::Peer(snap.local_peer_id)
            });
            let can_pair_remote = snap.mode != NetMode::Offline
                && !snap.local_arms_bound
                && peer.peer_id != snap.local_peer_id;
            let is_paired = valid_paired_pid == Some(peer.peer_id);
            draw_peer_row(ui, peer, holding_leash, can_pair_remote, is_paired);
        }
        if snap.mode != NetMode::Offline && ui.button("Reset Physics") {
            crate::send_command(MpCommand::ResetAvatarPhysics);
        }
    }

    ui.separator();

    let mut suppress_ai = snap.suppress_client_ai;
    if ui.checkbox("Suppress Client AI (Host-only AI)", &mut suppress_ai) {
        crate::send_command(MpCommand::SetSuppressClientAi(suppress_ai));
    }
}
