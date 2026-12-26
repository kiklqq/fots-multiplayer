use super::*;
use fots_modloader_sdk::generated::rvas;

#[test]
fn parse_window_dimensions_parses_valid_and_falls_back_cleanly() {
    assert_eq!(parse_window_dimensions("0,0,960,540"), (960, 540));
    assert_eq!(parse_window_dimensions("960, 0, 1280, 720"), (1280, 720));
    assert_eq!(parse_window_dimensions(""), (960, 540));
    assert_eq!(parse_window_dimensions("bad"), (960, 540));
    assert_eq!(parse_window_dimensions("0,0,100,100"), (960, 540));
}

#[test]
fn parse_spawner_catalog_count_reads_entries_array_length() {
    let sample = r#"{"version":2,"entries":[{"id":"a"},{"id":"b"},{"id":"c"}]}"#;
    assert_eq!(parse_spawner_catalog_count(sample), Some(3));
    assert_eq!(parse_spawner_catalog_count("{}"), None);
    assert_eq!(parse_spawner_catalog_count("not-json"), None);
}

#[test]
fn format_stage_event_jsonl_emits_valid_single_line_schema_with_cyrillic() {
    let line = format_stage_event_jsonl(
        4200,
        AutotestRole::Client,
        "stage_2_spawner_chat_movement",
        "pass",
        1234,
        "Привет кириллица",
        json!({
            "cyrillic_received": true,
            "cursor_visible_after_close": false,
            "character_actions_enabled": true,
        }),
    );
    assert!(!line.contains('\n'));
    let v: Value = serde_json::from_str(&line).expect("valid JSONL");
    assert_eq!(v["ts_ms"], 4200);
    assert_eq!(v["role"], "client");
    assert_eq!(v["slot"], 2);
    assert_eq!(v["pid"], 1234);
    assert_eq!(v["stage"], "stage_2_spawner_chat_movement");
    assert_eq!(v["status"], "pass");
    assert_eq!(v["message"], "Привет кириллица");
    assert_eq!(v["metrics"]["cyrillic_received"], true);
    assert_eq!(v["metrics"]["cursor_visible_after_close"], false);
    assert_eq!(v["metrics"]["character_actions_enabled"], true);
}

#[test]
fn autotest_driver_writes_jsonl_and_advances_on_ack_flag_or_timeout() {
    let dir = std::env::temp_dir().join(format!("fots_autotest_unit_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let cfg = AutotestConfig {
        role: AutotestRole::Host,
        run_dir: dir.clone(),
        port: 17777,
        save_path: PathBuf::from("sandbox_minimal.sav"),
        win_width: 960,
        win_height: 540,
        interactive: false,
    };
    let mut drv = AutotestDriver::new(cfg.clone());
    assert_eq!(drv.phase(), AutotestPhase::Boot);
    assert!(!drv.is_waiting_ack());

    drv.emit_and_wait_ack(
        (500, 1.0),
        "boot",
        "ok",
        "booted",
        json!({"width": 960}),
        AutotestPhase::Stage1Prepare,
    );
    assert!(drv.is_waiting_ack());
    assert!(drv.poll_ack(2.0));
    assert_eq!(drv.phase(), AutotestPhase::Boot);

    let contents = fs::read_to_string(cfg.events_path()).expect("events_host.jsonl written");
    assert!(contents.contains("\"stage\":\"boot\""));
    assert!(contents.contains("\"role\":\"host\""));

    // Write ack_boot.flag -> poll_ack advances immediately to Stage1Prepare.
    fs::write(cfg.ack_path("boot"), "1\n").unwrap();
    assert!(!drv.poll_ack(2.5));
    assert!(!drv.is_waiting_ack());
    assert_eq!(drv.phase(), AutotestPhase::Stage1Prepare);

    // Timeout failsafe advances even if ack file never arrives.
    drv.emit_and_wait_ack(
        (1000, 10.0),
        "stage_1_join_clothes",
        "pass",
        "joined",
        json!({}),
        AutotestPhase::Stage2OpenSpawner,
    );
    assert!(drv.poll_ack(24.9));
    assert!(!drv.poll_ack(25.1));
    assert_eq!(drv.phase(), AutotestPhase::Stage2OpenSpawner);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn autotest_rvas_are_verified_non_icf() {
    assert_eq!(rvas::unity_engine::screen::SET_RESOLUTION_A3.rva, 0x2B04E20);
    assert!(!rvas::unity_engine::screen::SET_RESOLUTION_A3.icf_shared);
    assert_eq!(rvas::unity_engine::application::QUIT_A1.rva, 0x2AE26D0);
    assert!(!rvas::unity_engine::application::QUIT_A1.icf_shared);
    assert_eq!(rvas::proto::character::SET_CONTROL_MODE.rva, 0x7585F0);
    assert!(!rvas::proto::character::SET_CONTROL_MODE.icf_shared);
    assert_eq!(
        rvas::proto::character::SWITCH_TO_ANIMATED_MODE.rva,
        0x75E760
    );
    assert!(!rvas::proto::character::SWITCH_TO_ANIMATED_MODE.icf_shared);
}

#[test]
fn client_framing_pose_places_client_side_by_side_facing_host() {
    let host_pos = NetVec3::new(-15.59, -150.0, 11.96);
    let (pos, rot) = il2cpp_ops::compute_client_framing_pose(host_pos);
    let dist = ((pos.x - host_pos.x).powi(2)
        + (pos.y - host_pos.y).powi(2)
        + (pos.z - host_pos.z).powi(2))
    .sqrt();
    assert!((dist - 0.962).abs() < 0.02, "unexpected distance {dist}");
    assert!((pos.y - host_pos.y).abs() < 1e-4);
    let q_len = (rot.x * rot.x + rot.y * rot.y + rot.z * rot.z + rot.w * rot.w).sqrt();
    assert!((q_len - 1.0).abs() < 1e-4);
}
