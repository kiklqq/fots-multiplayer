//! Players subtab, Host Gravity controls (`#431`), Remote Controller (Vibe/Shock), and
//! Co-Op Leash controls (`#455`/`#506`).

use crate::controller::leash_table::DEFAULT_LEASH_LENGTH_M;
use crate::game_sync::{
    DEFAULT_GRAVITY_CHANGE_SPEED, GRAVITY_PRESET_EARTH, GRAVITY_PRESET_SHIP, GRAVITY_PRESET_ZERO,
};
use crate::plugin::to_cstring;
use crate::plugin::ui::{ui_button, ui_colored_label, ui_heading, ui_label};
use crate::protocol::{
    DeviceControlKind, LeashAnchor, LeashEntry, NetVec3, PeerActionKind, ShockCommand, VibeCommand,
};
use crate::ui_state::{MpCommand, MpUiSnapshot, NetMode, PeerSnapshot};
use core::ffi::c_void;
use fots_modloader_abi::UiApi;

struct PeerRowCtx<'a> {
    peer: &'a PeerSnapshot,
    holding_leash: bool,
}

unsafe extern "C" fn draw_peer_row(ui: *mut c_void, api: *const UiApi, user_data: *mut c_void) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let ctx = &*(user_data as *const PeerRowCtx<'_>);
        let peer = ctx.peer;
        let avatar_status = match &peer.bound_avatar_name {
            Some(bound) => format!("Avatar bound: {bound}"),
            None if peer.proxy_bound => format!("Avatar bound: {}", peer.preset),
            None => format!("Unbound (preset: {})", peer.preset),
        };
        let summary = format!(
            "#{} {} | {} | {:.0} ms | ({:.1}, {:.1}, {:.1})",
            peer.peer_id, peer.name, avatar_status, peer.rtt_ms, peer.pos.x, peer.pos.y, peer.pos.z,
        );
        ui_label(ui, api, &summary);
        if ui_button(ui, api, "TP to") {
            crate::send_command(MpCommand::TeleportToPeer(peer.peer_id));
        }
        if ctx.holding_leash {
            if ui_button(ui, api, "Unleash") {
                crate::send_command(MpCommand::LeashAction {
                    target_peer_id: peer.peer_id,
                    action: PeerActionKind::LeashStop,
                });
            }
        } else if ui_button(ui, api, "Leash") {
            crate::send_command(MpCommand::LeashAction {
                target_peer_id: peer.peer_id,
                action: PeerActionKind::LeashStart {
                    max_length_m: DEFAULT_LEASH_LENGTH_M,
                },
            });
        }
    }
}

unsafe extern "C" fn draw_host_gravity_row(
    ui: *mut c_void,
    api: *const UiApi,
    _user_data: *mut c_void,
) {
    unsafe {
        if ui.is_null() || api.is_null() {
            return;
        }
        let api = &*api;
        if ui_button(ui, api, "0G") {
            crate::send_command(MpCommand::SetGravity {
                label: "0G".to_string(),
                gravity: GRAVITY_PRESET_ZERO,
                change_speed: DEFAULT_GRAVITY_CHANGE_SPEED,
            });
        }
        if ui_button(ui, api, "Ship (0.51G)") {
            crate::send_command(MpCommand::SetGravity {
                label: "Ship (0.51G)".to_string(),
                gravity: GRAVITY_PRESET_SHIP,
                change_speed: DEFAULT_GRAVITY_CHANGE_SPEED,
            });
        }
        if ui_button(ui, api, "Earth (1G)") {
            crate::send_command(MpCommand::SetGravity {
                label: "Earth (1G)".to_string(),
                gravity: GRAVITY_PRESET_EARTH,
                change_speed: DEFAULT_GRAVITY_CHANGE_SPEED,
            });
        }
    }
}

unsafe extern "C" fn draw_remote_pair_row(
    ui: *mut c_void,
    api: *const UiApi,
    user_data: *mut c_void,
) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let snap = &*(user_data as *const MpUiSnapshot);
        let label = match (&snap.paired_remote_peer_name, snap.paired_remote_peer_id) {
            (Some(name), Some(pid)) => format!("Paired: {name} (#{pid})"),
            _ => "Not paired — pick a target:".to_string(),
        };
        ui_colored_label(ui, api, (190, 210, 245), &label);
        if snap.paired_remote_peer_id.is_some() && ui_button(ui, api, "Unpair") {
            crate::send_command(MpCommand::PairRemotePeer(None));
        }
        for peer in &snap.peers {
            if snap.paired_remote_peer_id != Some(peer.peer_id)
                && ui_button(ui, api, &format!("Pair {}", peer.name))
            {
                crate::send_command(MpCommand::PairRemotePeer(Some(peer.peer_id)));
            }
        }
    }
}

unsafe extern "C" fn draw_vibe_row(ui: *mut c_void, api: *const UiApi, user_data: *mut c_void) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let target_peer_id = *(user_data as *const u32);
        ui_label(ui, api, "Vibe:");
        let buttons = [
            ("Off", VibeCommand::Pattern(-1)),
            ("Pat 1", VibeCommand::Pattern(0)),
            ("Pat 2", VibeCommand::Pattern(1)),
            ("Pat 3", VibeCommand::Pattern(2)),
            ("Inflate", VibeCommand::Inflate(true)),
            ("Deflate", VibeCommand::Inflate(false)),
        ];
        for (lbl, cmd) in buttons {
            if ui_button(ui, api, lbl) {
                crate::send_command(MpCommand::SendDeviceControl {
                    target_peer_id,
                    command: DeviceControlKind::Vibe(cmd),
                });
            }
        }
    }
}

unsafe extern "C" fn draw_vibe_power_row(
    ui: *mut c_void,
    api: *const UiApi,
    user_data: *mut c_void,
) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let target_peer_id = *(user_data as *const u32);
        ui_label(ui, api, "Power:");
        for (lbl, factor) in [("1x", 1.0f32), ("2x", 2.0), ("4x", 4.0), ("6x", 6.0)] {
            if ui_button(ui, api, lbl) {
                crate::send_command(MpCommand::SendDeviceControl {
                    target_peer_id,
                    command: DeviceControlKind::Vibe(VibeCommand::Strength(factor)),
                });
            }
        }
    }
}

unsafe extern "C" fn draw_shock_row(ui: *mut c_void, api: *const UiApi, user_data: *mut c_void) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let target_peer_id = *(user_data as *const u32);
        ui_label(ui, api, "Shock:");
        if ui_button(ui, api, "Zap Low") {
            crate::send_command(MpCommand::SendDeviceControl {
                target_peer_id,
                command: DeviceControlKind::Shock(ShockCommand::Zap {
                    power: 0.35,
                    duration: 0.8,
                }),
            });
        }
        if ui_button(ui, api, "Zap High") {
            crate::send_command(MpCommand::SendDeviceControl {
                target_peer_id,
                command: DeviceControlKind::Shock(ShockCommand::Zap {
                    power: 0.90,
                    duration: 2.0,
                }),
            });
        }
        if ui_button(ui, api, "Stop") {
            crate::send_command(MpCommand::SendDeviceControl {
                target_peer_id,
                command: DeviceControlKind::Shock(ShockCommand::Stop),
            });
        }
    }
}

struct LeashRowCtx<'a> {
    entry: &'a LeashEntry,
    wearer_name: String,
    anchor_desc: String,
    local_peer_id: u32,
}

unsafe extern "C" fn draw_leash_row(ui: *mut c_void, api: *const UiApi, user_data: *mut c_void) {
    unsafe {
        if ui.is_null() || api.is_null() || user_data.is_null() {
            return;
        }
        let api = &*api;
        let ctx = &*(user_data as *const LeashRowCtx<'_>);
        let target = ctx.entry.leashed_peer_id;
        let is_holder = ctx.entry.anchor == LeashAnchor::Peer(ctx.local_peer_id);
        let is_tied = matches!(ctx.entry.anchor, LeashAnchor::WorldPoint(_));
        let is_wearer = target == ctx.local_peer_id;
        ui_colored_label(
            ui,
            api,
            (215, 195, 245),
            &format!(
                "{} ({}, {:.1}m)",
                ctx.wearer_name, ctx.anchor_desc, ctx.entry.max_length_m
            ),
        );
        if is_holder && ui_button(ui, api, "Tie Here") {
            crate::send_command(MpCommand::LeashAction {
                target_peer_id: target,
                action: PeerActionKind::LeashTieAt { pos: NetVec3::ZERO },
            });
        }
        if is_tied && !is_wearer && ui_button(ui, api, "Take Leash") {
            crate::send_command(MpCommand::LeashAction {
                target_peer_id: target,
                action: PeerActionKind::LeashStart {
                    max_length_m: ctx.entry.max_length_m,
                },
            });
        }
        if is_holder || (is_tied && !is_wearer) {
            for (lbl, len) in [("0.8m", 0.8f32), ("2.0m", 2.0), ("3.5m", 3.5)] {
                if ui_button(ui, api, lbl) {
                    crate::send_command(MpCommand::LeashAction {
                        target_peer_id: target,
                        action: PeerActionKind::LeashSetLength { max_length_m: len },
                    });
                }
            }
        }
        if is_holder && ui_button(ui, api, "Yank") {
            crate::send_command(MpCommand::LeashAction {
                target_peer_id: target,
                action: PeerActionKind::LeashYank,
            });
        }
        if (is_holder || (is_tied && !is_wearer)) && ui_button(ui, api, "Unleash") {
            crate::send_command(MpCommand::LeashAction {
                target_peer_id: target,
                action: PeerActionKind::LeashStop,
            });
        }
    }
}

pub(crate) unsafe fn draw_players_subtab(ui: *mut c_void, api: &UiApi, snap: &MpUiSnapshot) {
    unsafe {
        if let Some(carried_name) = &snap.carrying_peer_name {
            if ui_button(ui, api, &format!("Put Down {carried_name}")) {
                crate::send_command(MpCommand::PutDownCarriedPeer);
            }
            (api.separator)(ui);
        }

        if snap.mode == NetMode::Host && snap.in_playable_world {
            ui_heading(ui, api, "Host Gravity Controls");
            (api.horizontal_begin)(ui, draw_host_gravity_row, core::ptr::null_mut());
            ui_colored_label(
                ui,
                api,
                (160, 175, 195),
                "Chat shortcut: /gravity off | ship | earth",
            );
            (api.separator)(ui);
        }

        if snap.mode != NetMode::Offline
            && (snap.holding_remote_controller || snap.paired_remote_peer_id.is_some())
        {
            ui_heading(ui, api, "Remote Control (Vibe / Shock)");
            (api.horizontal_begin)(
                ui,
                draw_remote_pair_row,
                (snap as *const MpUiSnapshot) as *mut c_void,
            );
            if let Some(target_pid) = snap.paired_remote_peer_id {
                let pid_ref = target_pid;
                (api.horizontal_begin)(ui, draw_vibe_row, (&pid_ref as *const u32) as *mut c_void);
                (api.horizontal_begin)(
                    ui,
                    draw_vibe_power_row,
                    (&pid_ref as *const u32) as *mut c_void,
                );
                (api.horizontal_begin)(ui, draw_shock_row, (&pid_ref as *const u32) as *mut c_void);
            }
            (api.separator)(ui);
        }

        if snap.mode != NetMode::Offline && !snap.active_leashes.is_empty() {
            ui_heading(ui, api, "Co-Op Leashes");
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
                let ctx = LeashRowCtx {
                    entry,
                    wearer_name: name_of(entry.leashed_peer_id),
                    anchor_desc,
                    local_peer_id: snap.local_peer_id,
                };
                (api.horizontal_begin)(
                    ui,
                    draw_leash_row,
                    (&ctx as *const LeashRowCtx<'_>) as *mut c_void,
                );
            }
            (api.separator)(ui);
        }

        ui_heading(ui, api, &format!("Connected Peers ({})", snap.peers.len()));
        if snap.peers.is_empty() {
            ui_colored_label(ui, api, (160, 165, 175), "No remote peers connected.");
        } else {
            for peer in &snap.peers {
                let holding_leash = snap.active_leashes.iter().any(|e| {
                    e.leashed_peer_id == peer.peer_id
                        && e.anchor == LeashAnchor::Peer(snap.local_peer_id)
                });
                let ctx = PeerRowCtx {
                    peer,
                    holding_leash,
                };
                (api.horizontal_begin)(
                    ui,
                    draw_peer_row,
                    (&ctx as *const PeerRowCtx<'_>) as *mut c_void,
                );
            }
            if snap.mode != NetMode::Offline && ui_button(ui, api, "Reset Physics") {
                crate::send_command(MpCommand::ResetAvatarPhysics);
            }
        }

        (api.separator)(ui);

        let mut suppress_ai_u8 = u8::from(snap.suppress_client_ai);
        let suppress_label = to_cstring("Suppress Client AI (Host-only AI)");
        if (api.checkbox)(ui, suppress_label.as_ptr(), &mut suppress_ai_u8 as *mut u8) != 0 {
            crate::send_command(MpCommand::SetSuppressClientAi(suppress_ai_u8 != 0));
        }
    }
}
