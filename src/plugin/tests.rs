#![allow(unsafe_code)]

use super::ui::{
    CHAT_ACTION_RGB, PluginUiState, SUBTAB_CHARACTER, SUBTAB_CHAT, SUBTAB_CONNECT, SUBTAB_PLAYERS,
    active_disconnect_button_label, draw_multiplayer_tab_inner, format_chat_entry,
    parse_chat_action,
};
use super::*;
use crate::game_sync::GameplayHooks;
use crate::profile::DEFAULT_CHARACTER_PRESETS;
use crate::protocol::{CharacterAppearance, NetVec3};
use crate::ui_state::{LogEntry, LogKind, MpUiSnapshot, NetMode, PeerSnapshot};
use core::ffi::{CStr, c_char, c_void};
use fots_modloader_sdk::hooks::HookManager;
use fots_modloader_sdk::host_log::{attach_global_host_log, detach_global_host_log};
use fots_modloader_sdk::raw::fots_modloader_abi::{
    FOTS_ABI_VERSION, HookApi, PLUGIN_FLAG_RUNTIME_INIT, PluginInfo, UiApi, UiChildFn, UiColumnFn,
};
use fots_modloader_sdk::ui::Ui;
use fots_modloader_sdk::win_str::to_cstring;
use std::sync::atomic::AtomicU64;
use std::sync::{Mutex, OnceLock};

unsafe extern "C" {
    fn fots_plugin_info() -> *const PluginInfo;
}

#[test]
fn plugin_info_metadata_matches_fots_abi() {
    assert_eq!(MultiplayerPlugin::META.name, "multiplayer");
    assert_eq!(MultiplayerPlugin::META.version, "0.1.5");
    assert_eq!(MultiplayerPlugin::META.load_order, 10);
    assert_eq!(MultiplayerPlugin::META.ui_tab, Some("Multiplayer"));
    const {
        assert!(MultiplayerPlugin::META.chat_sink);
    }

    let ptr = unsafe { fots_plugin_info() };
    assert!(!ptr.is_null());
    let info = unsafe { *ptr };
    assert_eq!(info.abi_version, FOTS_ABI_VERSION);
    assert_eq!(info.flags, PLUGIN_FLAG_RUNTIME_INIT);
    assert_eq!(info.load_order, 10);
    let name = unsafe { CStr::from_ptr(info.name) }
        .to_str()
        .expect("valid utf-8 plugin name");
    let version = unsafe { CStr::from_ptr(info.version) }
        .to_str()
        .expect("valid utf-8 plugin version");
    assert_eq!(name, "multiplayer");
    assert_eq!(version, "0.1.5");
}

static MOCK_NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);
static MOCK_CREATED: AtomicU64 = AtomicU64::new(0);
static MOCK_ENABLED: AtomicU64 = AtomicU64::new(0);
static MOCK_DISABLED: AtomicU64 = AtomicU64::new(0);
static MOCK_REMOVED: AtomicU64 = AtomicU64::new(0);
static MOCK_RVAS: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();

fn mock_rvas() -> &'static Mutex<Vec<usize>> {
    MOCK_RVAS.get_or_init(|| Mutex::new(Vec::new()))
}

unsafe extern "C" fn mock_create_raw(
    _target: *mut c_void,
    _detour: *mut c_void,
    _out_orig: *mut *mut c_void,
) -> u64 {
    0
}

unsafe extern "C" fn mock_create_rva(
    rva: usize,
    icf_shared: u8,
    detour: *mut c_void,
    out_orig: *mut *mut c_void,
) -> u64 {
    unsafe {
        assert_ne!(rva, 0);
        assert_eq!(icf_shared, 0);
        assert!(!detour.is_null());
        mock_rvas()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(rva);
        let handle = MOCK_NEXT_HANDLE.fetch_add(1, Ordering::AcqRel);
        if !out_orig.is_null() {
            *out_orig = (0x1000_0000usize + handle as usize * 0x10) as *mut c_void;
        }
        MOCK_CREATED.fetch_add(1, Ordering::AcqRel);
        handle
    }
}

unsafe extern "C" fn mock_enable(handle: u64) -> i32 {
    assert_ne!(handle, 0);
    MOCK_ENABLED.fetch_add(1, Ordering::AcqRel);
    1
}

unsafe extern "C" fn mock_disable(handle: u64) -> i32 {
    assert_ne!(handle, 0);
    MOCK_DISABLED.fetch_add(1, Ordering::AcqRel);
    1
}

unsafe extern "C" fn mock_remove(handle: u64) -> i32 {
    assert_ne!(handle, 0);
    MOCK_REMOVED.fetch_add(1, Ordering::AcqRel);
    1
}

#[test]
fn gameplay_hooks_install_toggle_and_remove_via_host_api() {
    MOCK_CREATED.store(0, Ordering::Release);
    MOCK_ENABLED.store(0, Ordering::Release);
    MOCK_DISABLED.store(0, Ordering::Release);
    MOCK_REMOVED.store(0, Ordering::Release);
    mock_rvas()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();

    let api = HookApi {
        create_raw: mock_create_raw,
        create_rva: mock_create_rva,
        enable: mock_enable,
        disable: mock_disable,
        remove: mock_remove,
    };

    let mut hooks = unsafe { GameplayHooks::install_via_host(HookManager::from_host(api)) }
        .expect("install_via_host should succeed with mock HookApi");
    assert_eq!(hooks.len(), 53);
    assert!(hooks.is_enabled());
    assert_eq!(MOCK_CREATED.load(Ordering::Acquire), 53);
    assert_eq!(MOCK_ENABLED.load(Ordering::Acquire), 53);

    let recorded = mock_rvas()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    assert!(
        recorded.contains(&0x82B300),
        "ActionManager::GetStandingMovement missing"
    );
    assert!(
        recorded.contains(&0x7631B0),
        "Character::UpdateAnimator missing"
    );
    assert!(
        recorded.contains(&0x87B920),
        "Operable::get_ShortName missing"
    );
    assert!(
        recorded.contains(&0x6D42C0),
        "Actor::get_DisplayName missing"
    );
    assert!(recorded.contains(&0x7F16F0), "Item::SetOwner missing");
    assert!(recorded.contains(&0x815280), "ItemLock::Lock missing");
    assert!(recorded.contains(&0x8F27C0), "Tether::Apply missing");
    assert!(
        recorded.contains(&0x891F80),
        "Persistent::DoDestroy missing"
    );
    assert!(
        recorded.contains(&0x83DF70),
        "GameManager::InstantiateItem(GameObject) missing"
    );
    assert!(recorded.contains(&0x7E0FD0), "Item::Copy(bool) missing");
    assert!(
        recorded.contains(&0x847630),
        "GameManager::Subtitle missing"
    );
    assert!(
        recorded.contains(&0x7A28E0),
        "DetectableSoundTemplate::Play missing"
    );
    assert!(
        recorded.contains(&0x72A7A0),
        "Character::ExecBreathing missing"
    );
    assert!(
        recorded.contains(&0x75BE90),
        "Character::StartBodyExpression missing"
    );
    assert!(
        recorded.contains(&0x75DFD0),
        "Character::StopBodyExpression missing"
    );
    assert!(recorded.contains(&0x75CC30), "Character::Start missing");
    assert!(recorded.contains(&0x766E10), "Character::Update missing");
    assert!(
        recorded.contains(&0x72B570),
        "Character::ExecuteFixedUpdate missing"
    );
    assert!(
        recorded.contains(&0x73AF80),
        "Character::LateUpdate missing"
    );
    assert!(recorded.contains(&0x742590), "Character::OnEnable missing");
    assert!(
        recorded.contains(&0x74F300),
        "Character::RefreshPuppetActivity missing"
    );
    assert!(
        recorded.contains(&0x888690),
        "Operation::PlayAnimation missing"
    );
    assert!(
        recorded.contains(&0x745350),
        "Character::PlayAnimationCoro missing"
    );
    assert!(recorded.contains(&0x720EA0), "Character::AnimEvent missing");
    assert!(
        recorded.contains(&0x90B2B0),
        "OnAnimStateModifyCharacter::OnStateEnter missing"
    );
    assert!(
        recorded.contains(&0x90B390),
        "OnAnimStateModifyCharacter::OnStateExit missing"
    );
    assert!(
        recorded.contains(&0x90B000),
        "OnAnimStateEnter_SetRootMotion::OnStateEnter missing"
    );
    assert!(
        recorded.contains(&0x90B0F0),
        "OnAnimStateExit_EnableCollisions::OnStateExit missing"
    );
    assert!(
        recorded.contains(&0x613E50),
        "PuppetMaster::OnLateUpdate missing"
    );
    assert!(recorded.contains(&0x2B312A0), "Time::set_timeScale missing");
    assert!(
        recorded.contains(&0x85A520),
        "PlayerManager::SetFastForward missing"
    );
    assert!(
        recorded.contains(&0x8293E0),
        "ActionManager::CarryPutdown missing"
    );
    assert!(recorded.contains(&0x7BCC20), "Door::Engage missing");
    assert!(
        recorded.contains(&0x724D40),
        "Character::CalculateListOfOperations missing"
    );
    assert!(
        !recorded.contains(&0x6D4760),
        "Actor::get_Name must NOT be hooked"
    );
    assert!(
        !recorded.contains(&0x4A1B90),
        "Character::SetOwner (icf_shared) must NOT be hooked"
    );

    hooks.set_enabled(false).expect("disable via host");
    assert!(!hooks.is_enabled());
    assert_eq!(MOCK_DISABLED.load(Ordering::Acquire), 53);

    hooks.set_enabled(true).expect("re-enable via host");
    assert!(hooks.is_enabled());
    assert_eq!(MOCK_ENABLED.load(Ordering::Acquire), 106);

    drop(hooks);
    assert_eq!(MOCK_REMOVED.load(Ordering::Acquire), 53);
}

#[derive(Default)]
struct MockUiRecorder {
    headings: Vec<String>,
    labels: Vec<String>,
    colored_labels: Vec<(String, (u8, u8, u8))>,
    buttons: Vec<String>,
    selectable_tabs: Vec<(String, bool)>,
    combo_boxes: Vec<(String, Vec<String>, usize)>,
    text_inputs: Vec<String>,
    sliders: Vec<String>,
    checkboxes: Vec<String>,
    progress_bars: Vec<String>,
    inject_text_input: Option<Vec<u8>>,
}

impl MockUiRecorder {
    fn render(&mut self, draw: impl FnOnce(&mut Ui<'_>)) {
        let mut ui = unsafe { Ui::from_raw((self as *mut Self).cast::<c_void>(), &MOCK_UI_API) };
        draw(&mut ui);
    }
}

unsafe extern "C" fn ui_rec_heading(ui: *mut c_void, text: *const c_char) {
    unsafe {
        let rec = &mut *(ui as *mut MockUiRecorder);
        rec.headings
            .push(CStr::from_ptr(text).to_string_lossy().into_owned());
    }
}

unsafe extern "C" fn ui_rec_label(ui: *mut c_void, text: *const c_char) {
    unsafe {
        let rec = &mut *(ui as *mut MockUiRecorder);
        rec.labels
            .push(CStr::from_ptr(text).to_string_lossy().into_owned());
    }
}

unsafe extern "C" fn ui_rec_colored_label(
    ui: *mut c_void,
    r: u8,
    g: u8,
    b: u8,
    text: *const c_char,
) {
    unsafe {
        let rec = &mut *(ui as *mut MockUiRecorder);
        let s = CStr::from_ptr(text).to_string_lossy().into_owned();
        rec.labels.push(s.clone());
        rec.colored_labels.push((s, (r, g, b)));
    }
}

unsafe extern "C" fn ui_rec_separator(_ui: *mut c_void) {}

unsafe extern "C" fn ui_rec_button(ui: *mut c_void, text: *const c_char) -> u8 {
    unsafe {
        let rec = &mut *(ui as *mut MockUiRecorder);
        rec.buttons
            .push(CStr::from_ptr(text).to_string_lossy().into_owned());
        0
    }
}

unsafe extern "C" fn ui_rec_checkbox(ui: *mut c_void, text: *const c_char, _value: *mut u8) -> u8 {
    unsafe {
        let rec = &mut *(ui as *mut MockUiRecorder);
        rec.checkboxes
            .push(CStr::from_ptr(text).to_string_lossy().into_owned());
        0
    }
}

unsafe extern "C" fn ui_rec_slider_f32(
    ui: *mut c_void,
    label: *const c_char,
    _value: *mut f32,
    _min: f32,
    _max: f32,
) -> u8 {
    unsafe {
        let rec = &mut *(ui as *mut MockUiRecorder);
        rec.sliders
            .push(CStr::from_ptr(label).to_string_lossy().into_owned());
        0
    }
}

unsafe extern "C" fn ui_rec_slider_i32(
    ui: *mut c_void,
    label: *const c_char,
    _value: *mut i32,
    _min: i32,
    _max: i32,
) -> u8 {
    unsafe {
        let rec = &mut *(ui as *mut MockUiRecorder);
        rec.sliders
            .push(CStr::from_ptr(label).to_string_lossy().into_owned());
        0
    }
}

unsafe extern "C" fn ui_rec_text_input(
    ui: *mut c_void,
    label: *const c_char,
    buf: *mut u8,
    buf_cap: usize,
    len_out: *mut usize,
) -> u8 {
    unsafe {
        let rec = &mut *(ui as *mut MockUiRecorder);
        rec.text_inputs
            .push(CStr::from_ptr(label).to_string_lossy().into_owned());
        if let Some(bytes) = rec.inject_text_input.take() {
            let n = bytes.len().min(buf_cap);
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, n);
            *len_out = n;
            return 1;
        }
        0
    }
}

unsafe extern "C" fn ui_rec_sparkline(
    _ui: *mut c_void,
    _samples: *const f32,
    _count: usize,
    _max_y: f32,
    _height: f32,
) {
}

unsafe extern "C" fn ui_rec_progress_bar(
    ui: *mut c_void,
    _fraction: f32,
    overlay_text: *const c_char,
) {
    unsafe {
        let rec = &mut *(ui as *mut MockUiRecorder);
        rec.progress_bars
            .push(CStr::from_ptr(overlay_text).to_string_lossy().into_owned());
    }
}

unsafe extern "C" fn ui_rec_selectable_tab(
    ui: *mut c_void,
    text: *const c_char,
    selected: u8,
) -> u8 {
    unsafe {
        let rec = &mut *(ui as *mut MockUiRecorder);
        rec.selectable_tabs.push((
            CStr::from_ptr(text).to_string_lossy().into_owned(),
            selected != 0,
        ));
        0
    }
}

unsafe extern "C" fn ui_rec_combo_box(
    ui: *mut c_void,
    id_and_label: *const c_char,
    items: *const *const c_char,
    item_count: usize,
    selected_idx: *mut usize,
) -> u8 {
    unsafe {
        let rec = &mut *(ui as *mut MockUiRecorder);
        let label = CStr::from_ptr(id_and_label).to_string_lossy().into_owned();
        let slice = core::slice::from_raw_parts(items, item_count);
        let names = slice
            .iter()
            .map(|&p| CStr::from_ptr(p).to_string_lossy().into_owned())
            .collect();
        rec.combo_boxes.push((label, names, *selected_idx));
        0
    }
}

unsafe extern "C" fn ui_rec_draw_native_texture(
    _ui: *mut c_void,
    _srv_ptr: *mut c_void,
    _width: f32,
    _height: f32,
    _u0: f32,
    _v0: f32,
    _u1: f32,
    _v1: f32,
) {
}

unsafe extern "C" fn ui_rec_columns(
    ui: *mut c_void,
    count: usize,
    cb: UiColumnFn,
    user_data: *mut c_void,
) {
    unsafe {
        for col in 0..count.clamp(1, 8) {
            cb(ui, &MOCK_UI_API as *const UiApi, col, user_data);
        }
    }
}

unsafe extern "C" fn ui_rec_card_begin(ui: *mut c_void, cb: UiChildFn, user_data: *mut c_void) {
    unsafe {
        cb(ui, &MOCK_UI_API as *const UiApi, user_data);
    }
}

unsafe extern "C" fn ui_rec_horizontal(ui: *mut c_void, cb: UiChildFn, user_data: *mut c_void) {
    unsafe {
        cb(ui, &MOCK_UI_API as *const UiApi, user_data);
    }
}

unsafe extern "C" fn ui_rec_collapsing(
    ui: *mut c_void,
    _title: *const c_char,
    _default_open: u8,
    cb: UiChildFn,
    user_data: *mut c_void,
) {
    unsafe {
        cb(ui, &MOCK_UI_API as *const UiApi, user_data);
    }
}

unsafe extern "C" fn ui_rec_zero_f32() -> f32 {
    0.0
}

static MOCK_UI_API: UiApi = UiApi {
    heading: ui_rec_heading,
    label: ui_rec_label,
    colored_label: ui_rec_colored_label,
    separator: ui_rec_separator,
    button: ui_rec_button,
    checkbox: ui_rec_checkbox,
    slider_f32: ui_rec_slider_f32,
    slider_i32: ui_rec_slider_i32,
    text_input: ui_rec_text_input,
    sparkline: ui_rec_sparkline,
    progress_bar: ui_rec_progress_bar,
    horizontal_begin: ui_rec_horizontal,
    collapsing: ui_rec_collapsing,
    gpu_frame_ms: ui_rec_zero_f32,
    present_frame_ms: ui_rec_zero_f32,
    selectable_tab: ui_rec_selectable_tab,
    combo_box: ui_rec_combo_box,
    draw_native_texture: ui_rec_draw_native_texture,
    columns: ui_rec_columns,
    card_begin: ui_rec_card_begin,
};

#[test]
fn draw_multiplayer_tab_renders_all_four_subtabs_via_ui_api() {
    let mut state = PluginUiState::default();
    let snap = MpUiSnapshot {
        mode: NetMode::Host,
        local_peer_id: 1,
        local_uid: "0123456789abcdef0123456789abcdef".to_string(),
        local_name: "Host".to_string(),
        local_preset: "Isabelle".to_string(),
        in_playable_world: true,
        available_presets: DEFAULT_CHARACTER_PRESETS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        hooks_installed: true,
        snapshot_status: "Sending snapshot (2/4)...".to_string(),
        snapshot_progress: Some((2, 4)),
        peers: vec![PeerSnapshot {
            peer_id: 2,
            player_uid: "fedcba9876543210fedcba9876543210".to_string(),
            name: "Guest".to_string(),
            preset: "Virginia".to_string(),
            rtt_ms: 22.0,
            pos: NetVec3::new(1.0, 2.0, 3.0),
            scene_handle: 5,
            proxy_bound: true,
            bound_avatar_name: Some("Virginia".to_string()),
            appearance: CharacterAppearance::default(),
        }],
        recent_log: vec![
            LogEntry {
                timestamp_ms: 100,
                kind: LogKind::Chat,
                sender: Some("Guest".to_string()),
                text: "Hello!".to_string(),
            },
            LogEntry {
                timestamp_ms: 110,
                kind: LogKind::Chat,
                sender: Some("Mina".to_string()),
                text: "/me waves".to_string(),
            },
            LogEntry {
                timestamp_ms: 120,
                kind: LogKind::Chat,
                sender: Some("Kai".to_string()),
                text: "*opens the door*".to_string(),
            },
        ],
        ..MpUiSnapshot::default()
    };

    let mut rec0 = MockUiRecorder::default();
    state.active_subtab = SUBTAB_CONNECT;
    rec0.render(|ui| draw_multiplayer_tab_inner(ui, &snap, &mut state));
    assert!(
        rec0.selectable_tabs
            .iter()
            .any(|(t, sel)| t == "Connect" && *sel)
    );
    assert!(
        rec0.selectable_tabs
            .iter()
            .any(|(t, sel)| t == "Players" && !*sel)
    );
    assert!(rec0.headings.iter().any(|h| h == "Host"));
    assert!(rec0.headings.iter().any(|h| h == "Connect"));
    assert!(rec0.buttons.iter().any(|b| b == "Stop Host"));
    assert!(rec0.buttons.iter().any(|b| b == "Connect"));
    assert!(rec0.buttons.iter().any(|b| b == "Disconnect"));
    assert!(rec0.text_inputs.iter().any(|t| t == "Port"));
    assert!(rec0.text_inputs.iter().any(|t| t == "Server"));
    assert_eq!(rec0.progress_bars.len(), 1);
    assert!(rec0.sliders.iter().any(|s| s == "Max Players:"));
    assert!(rec0.buttons.iter().any(|b| b == "Host Room (Relay)"));
    assert!(rec0.buttons.iter().any(|b| b == "Refresh"));
    assert!(rec0.buttons.iter().any(|b| b == "Save URL"));
    assert!(rec0.text_inputs.iter().any(|t| t == "Discovery URL:"));
    assert!(rec0.text_inputs.iter().any(|t| t == "Room Name:"));

    let mut offline_snap = snap.clone();
    offline_snap.mode = NetMode::Offline;
    let mut rec0_off = MockUiRecorder::default();
    rec0_off.render(|ui| draw_multiplayer_tab_inner(ui, &offline_snap, &mut state));
    assert!(rec0_off.buttons.iter().any(|b| b == "Start Host"));

    // Main Menu state (`in_playable_world == false`): Host buttons are hidden & replaced with a
    // clean hint while Room Browser / Join remains fully usable (`#260`).
    let mut menu_snap = offline_snap.clone();
    menu_snap.in_playable_world = false;
    let mut rec0_menu = MockUiRecorder::default();
    rec0_menu.render(|ui| draw_multiplayer_tab_inner(ui, &menu_snap, &mut state));
    assert!(!rec0_menu.buttons.iter().any(|b| b == "Host Room (Relay)"));
    assert!(!rec0_menu.buttons.iter().any(|b| b == "Start Host"));
    assert!(
        rec0_menu
            .colored_labels
            .iter()
            .any(|(t, _)| t.contains("Load a save / enter a level to host a room."))
    );
    assert!(rec0_menu.buttons.iter().any(|b| b == "Connect"));

    // Room Browser cards: open room, locked room, full room, live ping & player roster.
    use crate::discovery::{RoomPlayerSummary, RoomStatus, RoomSummary};
    let mut browser_snap = offline_snap.clone();
    browser_snap.browser_ping_ms = Some(24.0);
    browser_snap.browser_rooms = vec![
        RoomSummary {
            room_id: 7,
            name: "Night Shift".to_string(),
            status: RoomStatus::Open,
            has_password: true,
            protocol_version: crate::protocol::PROTOCOL_VERSION,
            player_count: 2,
            max_players: 4,
            players: vec![
                RoomPlayerSummary {
                    peer_id: 1,
                    name: "Alice".to_string(),
                    preset: "Sandy".to_string(),
                    is_host: true,
                },
                RoomPlayerSummary {
                    peer_id: 2,
                    name: "Bob".to_string(),
                    preset: "Virginia".to_string(),
                    is_host: false,
                },
            ],
            host_peer_id: 1,
            host_epoch: 1,
            relay_udp_host: "127.0.0.1".to_string(),
            relay_udp_port: 41234,
        },
        RoomSummary {
            room_id: 8,
            name: "Full Squad".to_string(),
            status: RoomStatus::Full,
            has_password: false,
            protocol_version: crate::protocol::PROTOCOL_VERSION,
            player_count: 4,
            max_players: 4,
            players: vec![],
            host_peer_id: 1,
            host_epoch: 1,
            relay_udp_host: "127.0.0.1".to_string(),
            relay_udp_port: 41234,
        },
    ];
    let mut rec_browser = MockUiRecorder::default();
    rec_browser.render(|ui| draw_multiplayer_tab_inner(ui, &browser_snap, &mut state));
    assert!(
        rec_browser
            .headings
            .iter()
            .any(|h| h == "[Locked] Night Shift")
    );
    assert!(rec_browser.headings.iter().any(|h| h == "Full Squad"));
    assert!(
        rec_browser
            .text_inputs
            .iter()
            .any(|t| t == "Join Password:")
    );
    assert!(
        rec_browser
            .labels
            .iter()
            .any(|l| l.contains("Alice [Host], Bob"))
    );
    assert!(
        rec_browser
            .labels
            .iter()
            .any(|l| l.contains("Alice (Sandy) [Host]"))
    );
    assert!(rec_browser.buttons.iter().any(|b| b == "Join##room_7"));
    assert!(!rec_browser.buttons.iter().any(|b| b == "Join##room_8"));

    let mut rec1 = MockUiRecorder::default();
    state.active_subtab = SUBTAB_PLAYERS;
    rec1.render(|ui| draw_multiplayer_tab_inner(ui, &snap, &mut state));
    assert!(
        rec1.selectable_tabs
            .iter()
            .any(|(t, sel)| t == "Players" && *sel)
    );
    assert!(rec1.buttons.iter().any(|b| b == "TP to"));
    assert!(rec1.buttons.iter().any(|b| b == "Leash"));
    assert!(rec1.buttons.iter().any(|b| b == "Reset Physics"));
    assert!(
        rec1.labels
            .iter()
            .any(|l| l.contains("Avatar bound: Virginia"))
    );
    assert_eq!(rec1.checkboxes.len(), 1);
    // Remote Control is F9-only (no held item required) and targets other peers only (#575).
    assert!(
        rec1.headings
            .iter()
            .any(|h| h == "Remote Control (Vibe / Shock)")
    );
    assert!(rec1.buttons.iter().any(|b| b == "Pair Guest"));

    // Paired remote peer exposes continuous Vibe slider (no discrete 1x/2x/4x/6x buttons) + Shock (#577).
    let mut paired_snap = snap.clone();
    paired_snap.paired_remote_peer_id = Some(2);
    paired_snap.paired_remote_peer_name = Some("Guest".to_string());
    let mut rec1_paired = MockUiRecorder::default();
    rec1_paired.render(|ui| draw_multiplayer_tab_inner(ui, &paired_snap, &mut state));
    assert!(rec1_paired.sliders.iter().any(|s| s == "Vibe"));
    assert!(rec1_paired.buttons.iter().any(|b| b == "Off"));
    assert!(rec1_paired.buttons.iter().any(|b| b == "Pat 1"));
    assert!(rec1_paired.buttons.iter().any(|b| b == "Zap Low"));
    assert!(!rec1_paired.buttons.iter().any(|b| b == "1x"));
    assert!(!rec1_paired.buttons.iter().any(|b| b == "4x"));

    // Self-targeted remote pairing must never expose Vibe/Shock buttons for the local player (#575).
    let mut self_pair_snap = snap.clone();
    self_pair_snap.paired_remote_peer_id = Some(self_pair_snap.local_peer_id);
    self_pair_snap.paired_remote_peer_name = Some("Host".to_string());
    let mut rec1_self = MockUiRecorder::default();
    rec1_self.render(|ui| draw_multiplayer_tab_inner(ui, &self_pair_snap, &mut state));
    assert!(!rec1_self.sliders.iter().any(|s| s == "Vibe"));
    assert!(!rec1_self.buttons.iter().any(|b| b == "Zap Low"));
    assert!(!rec1_self.buttons.iter().any(|b| b == "Pat 1"));
    assert!(!rec1_self.buttons.iter().any(|b| b == "Pair Host"));

    // Client also sees Pair buttons for Host on both Remote Control & Connected Peers rows (#597).
    let mut client_snap = snap.clone();
    client_snap.mode = NetMode::Client;
    client_snap.local_peer_id = 2;
    client_snap.local_name = "Guest".to_string();
    client_snap.peers = vec![PeerSnapshot {
        peer_id: 1,
        player_uid: "0123456789abcdef0123456789abcdef".to_string(),
        name: "Host".to_string(),
        preset: "Isabelle".to_string(),
        rtt_ms: 18.0,
        pos: NetVec3::new(0.0, 0.0, 0.0),
        scene_handle: 5,
        proxy_bound: true,
        bound_avatar_name: Some("Isabelle".to_string()),
        appearance: CharacterAppearance::default(),
    }];
    let mut rec1_client = MockUiRecorder::default();
    rec1_client.render(|ui| draw_multiplayer_tab_inner(ui, &client_snap, &mut state));
    assert!(rec1_client.buttons.iter().any(|b| b == "Pair Host"));
    assert!(rec1_client.buttons.iter().any(|b| b == "Pair##peer_pair_1"));

    // Bound hands hide all Remote Control Pair/Vibe/Shock controls and show muted hint (#597).
    let mut bound_snap = paired_snap.clone();
    bound_snap.local_arms_bound = true;
    let mut rec1_bound = MockUiRecorder::default();
    rec1_bound.render(|ui| draw_multiplayer_tab_inner(ui, &bound_snap, &mut state));
    assert!(
        rec1_bound
            .labels
            .iter()
            .any(|l| l == "Hands are bound — cannot use Remote Control")
    );
    assert!(!rec1_bound.sliders.iter().any(|s| s == "Vibe"));
    assert!(!rec1_bound.buttons.iter().any(|b| b == "Zap Low"));
    assert!(!rec1_bound.buttons.iter().any(|b| b == "Pair Guest"));
    assert!(!rec1_bound.buttons.iter().any(|b| b == "Pair##peer_pair_2"));
    assert!(
        !rec1_bound
            .buttons
            .iter()
            .any(|b| b == "Unpair##peer_unpair_2")
    );

    // In-world Character subtab locks preset selection to read-only (#407).
    let mut rec2_world = MockUiRecorder::default();
    state.active_subtab = SUBTAB_CHARACTER;
    rec2_world.render(|ui| draw_multiplayer_tab_inner(ui, &snap, &mut state));
    assert!(
        rec2_world
            .selectable_tabs
            .iter()
            .any(|(t, sel)| t == "Character" && *sel)
    );
    assert!(
        rec2_world.combo_boxes.is_empty(),
        "in-world Character tab must hide preset combo box"
    );
    assert!(
        rec2_world
            .labels
            .iter()
            .any(|l| l == "Character Preset: Isabelle")
    );
    assert!(
        rec2_world
            .colored_labels
            .iter()
            .any(|(l, _)| l.contains("only be changed in the Main Menu"))
    );
    assert!(rec2_world.buttons.iter().any(|b| b == "Save Profile"));

    // Main Menu (!in_playable_world) Character subtab exposes editable preset combo box.
    let mut menu_char_snap = snap.clone();
    menu_char_snap.in_playable_world = false;
    let mut rec2 = MockUiRecorder::default();
    state.active_subtab = SUBTAB_CHARACTER;
    rec2.render(|ui| draw_multiplayer_tab_inner(ui, &menu_char_snap, &mut state));
    assert_eq!(rec2.combo_boxes.len(), 1);
    assert_eq!(rec2.combo_boxes[0].0, "Character Preset:");
    assert!(rec2.combo_boxes[0].1.iter().any(|p| p == "Isabelle"));
    assert!(rec2.combo_boxes[0].1.iter().any(|p| p == "Virginia"));
    assert_eq!(rec2.combo_boxes[0].1[rec2.combo_boxes[0].2], "Isabelle");
    assert!(rec2.buttons.iter().any(|b| b == "Save Profile"));
    assert!(!rec2.buttons.iter().any(|b| b.contains("[Isabelle]")));
    assert!(rec2.text_inputs.iter().any(|t| t == "Player Name:"));
    assert!(
        rec2.labels
            .iter()
            .any(|l| l.contains("Player UID: 0123456789abcdef"))
    );
    assert!(
        rec2.sliders.is_empty(),
        "RGB tint sliders must not be present"
    );

    let mut rec3 = MockUiRecorder::default();
    state.active_subtab = SUBTAB_CHAT;
    rec3.render(|ui| draw_multiplayer_tab_inner(ui, &snap, &mut state));
    assert!(
        rec3.selectable_tabs
            .iter()
            .any(|(t, sel)| t == "Chat" && *sel)
    );
    assert!(rec3.buttons.iter().any(|b| b == "Send"));
    assert!(rec3.text_inputs.iter().any(|t| t == "Message:"));
    assert!(
        rec3.colored_labels
            .iter()
            .any(|(l, rgb)| l == "[Guest] Hello!" && *rgb == crate::chat_rp::RGB_SAY)
    );
    assert!(
        rec3.colored_labels
            .iter()
            .any(|(l, rgb)| l == "* Mina waves" && *rgb == CHAT_ACTION_RGB)
    );
    assert!(
        rec3.colored_labels
            .iter()
            .any(|(l, rgb)| l == "* Kai opens the door" && *rgb == CHAT_ACTION_RGB)
    );
}

#[test]
fn mp_chat_rp_action_parser_handles_me_and_asterisk_variants() {
    assert_eq!(parse_chat_action("/me nods"), Some("nods"));
    assert_eq!(parse_chat_action("/ME  checks map "), Some("checks map"));
    assert_eq!(parse_chat_action("*waves"), Some("waves"));
    assert_eq!(parse_chat_action("*waves*"), Some("waves"));
    assert_eq!(
        parse_chat_action("* opens the door "),
        Some("opens the door")
    );
    assert_eq!(parse_chat_action("*"), None);
    assert_eq!(parse_chat_action("/me   "), None);
    assert_eq!(parse_chat_action("hello"), None);

    let (line, rgb) = format_chat_entry(Some("Mina"), "/me waves");
    assert_eq!(line, "* Mina waves");
    assert_eq!(rgb, (230, 118, 255));

    let (line2, rgb2) = format_chat_entry(Some("Kai"), "*checks panel*");
    assert_eq!(line2, "* Kai checks panel");
    assert_eq!(rgb2, (230, 118, 255));
}

#[test]
fn chat_utf8_cyrillic_roundtrip_and_text_edit_boundary_handling() {
    // Cyrillic normal chat and RP actions must never panic or truncate valid UTF-8.
    assert_eq!(parse_chat_action("Привет мир!"), None);
    assert_eq!(parse_chat_action("пр"), None);
    assert_eq!(parse_chat_action("/me машет рукой"), Some("машет рукой"));
    assert_eq!(
        parse_chat_action("*открывает шлюз*"),
        Some("открывает шлюз")
    );

    let (line, rgb) = format_chat_entry(Some("Игрок"), "Привет, это тест кириллицы!");
    assert_eq!(line, "[Игрок] Привет, это тест кириллицы!");
    assert_eq!(rgb, crate::chat_rp::RGB_SAY);

    let (rp_line, rp_rgb) = format_chat_entry(Some("Игрок"), "/me смеётся");
    assert_eq!(rp_line, "* Игрок смеётся");
    assert_eq!(rp_rgb, CHAT_ACTION_RGB);

    // to_cstring preserves multi-byte UTF-8 and strips interior NULs cleanly.
    let cstr = to_cstring("Привет\0мир");
    assert_eq!(cstr.to_str().expect("valid UTF-8 CString"), "Привет мир");

    // Safe Ui::text_edit preserves valid Cyrillic prefix even if a raw host buffer is cut
    // mid-codepoint (7 bytes of "Привет" -> 3 chars = 6 bytes "При").
    let mut rec = MockUiRecorder {
        inject_text_input: Some("Привет".as_bytes()[..7].to_vec()),
        ..MockUiRecorder::default()
    };
    let mut value = String::new();
    rec.render(|ui| {
        assert!(ui.text_edit("Message:", &mut value));
    });
    assert_eq!(value, "При");
}

#[test]
fn log_to_host_tagged_forwards_custom_tag_and_utf8_message() {
    static RECORDED_LOGS: OnceLock<Mutex<Vec<(u32, String, String)>>> = OnceLock::new();
    fn recorded_logs() -> &'static Mutex<Vec<(u32, String, String)>> {
        RECORDED_LOGS.get_or_init(|| Mutex::new(Vec::new()))
    }

    unsafe extern "C" fn mock_log(level: u32, tag: *const c_char, msg: *const c_char) {
        unsafe {
            let t = CStr::from_ptr(tag).to_string_lossy().into_owned();
            let m = CStr::from_ptr(msg).to_string_lossy().into_owned();
            recorded_logs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((level, t, m));
        }
    }

    recorded_logs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    set_host_ctx(None);
    attach_global_host_log("multiplayer", mock_log);
    log_info_host("mp-avatar", "bound peer #1 (Кириллица)");
    log_warn_host("mp-items", "fallback clone");
    log_error_host("mp-sync", "test error");
    detach_global_host_log();

    let entries = recorded_logs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    assert!(
        entries.contains(&(
            HOST_LOG_INFO,
            "mp-avatar".to_string(),
            "bound peer #1 (Кириллица)".to_string(),
        )),
        "expected mp-avatar info entry in {entries:?}"
    );
    assert!(
        entries.contains(&(
            HOST_LOG_WARN,
            "mp-items".to_string(),
            "fallback clone".to_string(),
        )),
        "expected mp-items warn entry in {entries:?}"
    );
    assert!(
        entries.contains(&(
            HOST_LOG_ERROR,
            "mp-sync".to_string(),
            "test error".to_string()
        )),
        "expected mp-sync error entry in {entries:?}"
    );
}

#[test]
fn connect_header_and_active_room_card_always_expose_disconnect_action() {
    use crate::discovery::{RoomStatus, RoomSummary};

    let mut snap = MpUiSnapshot::default();
    assert_eq!(active_disconnect_button_label(&snap), None);

    // Relay Client connecting/connected exposes "Leave Room" both in header and on active room card.
    snap.mode = NetMode::Client;
    snap.active_room_id = Some(42);
    snap.browser_rooms = vec![RoomSummary {
        room_id: 42,
        name: "Active Relay Room".to_string(),
        status: RoomStatus::Open,
        has_password: false,
        protocol_version: crate::protocol::PROTOCOL_VERSION,
        player_count: 2,
        max_players: 4,
        players: vec![],
        host_peer_id: 1,
        host_epoch: 1,
        relay_udp_host: "144.31.7.86".to_string(),
        relay_udp_port: 53916,
    }];
    assert_eq!(active_disconnect_button_label(&snap), Some("Leave Room"));

    let mut state = PluginUiState::default();
    let mut rec_client = MockUiRecorder::default();
    rec_client.render(|ui| draw_multiplayer_tab_inner(ui, &snap, &mut state));
    assert!(
        rec_client.buttons.iter().any(|b| b == "Leave Room"),
        "Connect header must show Leave Room for Relay Client"
    );
    assert!(
        rec_client
            .buttons
            .iter()
            .any(|b| b == "Leave Room##room_leave_42"),
        "Active room card must show Leave Room button alongside Connected label"
    );

    // Direct IP Client (no active_room_id) exposes "Disconnect" in header.
    snap.active_room_id = None;
    assert_eq!(active_disconnect_button_label(&snap), Some("Disconnect"));

    // Host exposes "Stop Hosting" in header and on active room card.
    snap.mode = NetMode::Host;
    snap.active_room_id = Some(42);
    assert_eq!(active_disconnect_button_label(&snap), Some("Stop Hosting"));
    let mut rec_host = MockUiRecorder::default();
    rec_host.render(|ui| draw_multiplayer_tab_inner(ui, &snap, &mut state));
    assert!(rec_host.buttons.iter().any(|b| b == "Stop Hosting"));
    assert!(
        rec_host
            .buttons
            .iter()
            .any(|b| b == "Stop Hosting##room_leave_42")
    );
}

#[test]
fn vibe_slider_debounce_settle_off_threshold_and_target_switch() {
    use super::ui_players::{
        VIBE_SLIDER_DEBOUNCE, VIBE_SLIDER_DEFAULT, VibeSliderState, vibe_command_for_slider_value,
    };
    use crate::protocol::VibeCommand;
    use std::time::{Duration, Instant};

    assert_eq!(vibe_command_for_slider_value(0.0), VibeCommand::Pattern(-1));
    assert_eq!(
        vibe_command_for_slider_value(0.05),
        VibeCommand::Pattern(-1)
    );
    assert_eq!(
        vibe_command_for_slider_value(f32::NAN),
        VibeCommand::Pattern(-1)
    );
    assert_eq!(
        vibe_command_for_slider_value(2.5),
        VibeCommand::Strength(2.5)
    );
    assert_eq!(
        vibe_command_for_slider_value(99.0),
        VibeCommand::Strength(6.0)
    );

    let mut slider = VibeSliderState::default();
    assert!((slider.draft_power - VIBE_SLIDER_DEFAULT).abs() < 1e-6);
    slider.sync_target(2);

    let t0 = Instant::now();
    assert_eq!(slider.take_settled_command(t0), None);

    // Continuous drag resets debounce window so zero commands fire while moving.
    slider.on_slider_changed(1.5, t0);
    assert_eq!(
        slider.take_settled_command(t0 + Duration::from_millis(100)),
        None
    );
    slider.on_slider_changed(3.25, t0 + Duration::from_millis(120));
    assert_eq!(
        slider.take_settled_command(t0 + Duration::from_millis(120) + Duration::from_millis(200)),
        None
    );

    // Fires exactly once once settled >= VIBE_SLIDER_DEBOUNCE.
    let settled_at = t0 + Duration::from_millis(120) + VIBE_SLIDER_DEBOUNCE;
    assert_eq!(
        slider.take_settled_command(settled_at),
        Some(VibeCommand::Strength(3.25))
    );
    assert_eq!(
        slider.take_settled_command(settled_at + Duration::from_secs(1)),
        None
    );

    // Dragging down to <= 0.05 settles to Off (`Pattern(-1)`).
    slider.on_slider_changed(0.04, settled_at);
    assert_eq!(
        slider.take_settled_command(settled_at + VIBE_SLIDER_DEBOUNCE),
        Some(VibeCommand::Pattern(-1))
    );

    // Immediate button press syncs draft_power and cancels any pending slider commit.
    slider.on_slider_changed(5.0, settled_at);
    slider.on_immediate_vibe_button(VibeCommand::Pattern(-1));
    assert!((slider.draft_power - 0.0).abs() < 1e-6);
    assert_eq!(
        slider.take_settled_command(settled_at + Duration::from_secs(1)),
        None
    );

    // Clicking Pat 1 from 0.0 restores default power cleanly.
    slider.on_immediate_vibe_button(VibeCommand::Pattern(0));
    assert!((slider.draft_power - VIBE_SLIDER_DEFAULT).abs() < 1e-6);

    // Switching target peer drops any uncommitted drag from the previous peer.
    slider.on_slider_changed(2.2, settled_at);
    slider.sync_target(3);
    assert!((slider.draft_power - VIBE_SLIDER_DEFAULT).abs() < 1e-6);
    assert_eq!(
        slider.take_settled_command(settled_at + Duration::from_secs(1)),
        None
    );
}
