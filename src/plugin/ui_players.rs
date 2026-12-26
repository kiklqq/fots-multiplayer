//! Players subtab + Host Gravity preset controls (`0G` / `Ship 0.51G` / `Earth 1G`) (`#428` §4 / `#431` §1).

use crate::game_sync::{
    DEFAULT_GRAVITY_CHANGE_SPEED, GRAVITY_PRESET_EARTH, GRAVITY_PRESET_SHIP, GRAVITY_PRESET_ZERO,
};
use crate::plugin::to_cstring;
use crate::plugin::ui::{ui_button, ui_colored_label, ui_heading, ui_label};
use crate::ui_state::{MpCommand, MpUiSnapshot, NetMode, PeerSnapshot};
use core::ffi::c_void;
use fots_modloader_abi::UiApi;

unsafe extern "C" fn draw_peer_row(ui: *mut c_void, api: *const UiApi, user_data: *mut c_void) {
    if ui.is_null() || api.is_null() || user_data.is_null() {
        return;
    }
    let api = &*api;
    let peer = &*(user_data as *const PeerSnapshot);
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
}

unsafe extern "C" fn draw_host_gravity_row(
    ui: *mut c_void,
    api: *const UiApi,
    _user_data: *mut c_void,
) {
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

pub(crate) unsafe fn draw_players_subtab(ui: *mut c_void, api: &UiApi, snap: &MpUiSnapshot) {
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

    ui_heading(ui, api, &format!("Connected Peers ({})", snap.peers.len()));
    if snap.peers.is_empty() {
        ui_colored_label(ui, api, (160, 165, 175), "No remote peers connected.");
    } else {
        for peer in &snap.peers {
            (api.horizontal_begin)(
                ui,
                draw_peer_row,
                (peer as *const PeerSnapshot) as *mut c_void,
            );
        }
    }

    (api.separator)(ui);

    let mut suppress_ai_u8 = u8::from(snap.suppress_client_ai);
    let suppress_label = to_cstring("Suppress Client AI (Host-only AI)");
    if (api.checkbox)(ui, suppress_label.as_ptr(), &mut suppress_ai_u8 as *mut u8) != 0 {
        crate::send_command(MpCommand::SetSuppressClientAi(suppress_ai_u8 != 0));
    }
}
