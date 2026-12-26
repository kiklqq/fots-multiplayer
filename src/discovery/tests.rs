use super::http::{format_http_error, normalize_base_url};
use super::*;
use crate::transport::relay_socket::{CTRL_PING, CTRL_PONG, RELAY_HEADER_LEN};
use std::io::{Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn start_mock_discovery_server(
    udp_port: u16,
    rooms_hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock HTTP");
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let handle = thread::spawn(move || {
        while !stop.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut req_buf = [0u8; 4096];
                    let n = stream.read(&mut req_buf).unwrap_or(0);
                    let req_text = String::from_utf8_lossy(&req_buf[..n]);
                    let first_line = req_text.lines().next().unwrap_or("");
                    let (status, body) = if first_line.starts_with("GET /v1/health ") {
                        (
                            "200 OK",
                            format!(
                                r#"{{"status":"ok","relay_udp_host":"127.0.0.1","relay_udp_port":{udp_port},"uptime_s":42,"rooms_count":1}}"#
                            ),
                        )
                    } else if first_line.starts_with("GET /v1/rooms ") {
                        rooms_hits.fetch_add(1, Ordering::Relaxed);
                        (
                            "200 OK",
                            format!(
                                r#"{{"rooms":[{{"room_id":3,"name":"Test Co-op","status":"open","has_password":false,"protocol_version":5,"player_count":1,"max_players":4,"players":[{{"peer_id":1,"name":"Host","preset":"Sandy","is_host":true}}],"host_peer_id":1,"host_epoch":1,"relay_udp_host":"127.0.0.1","relay_udp_port":{udp_port}}}]}}"#
                            ),
                        )
                    } else if first_line.starts_with("POST /v1/rooms ") {
                        (
                            "201 Created",
                            format!(
                                r#"{{"room_id":3,"peer_id":1,"host_peer_id":1,"host_epoch":1,"relay_token":"0123456789abcdef0123456789abcdef","relay_udp_host":"127.0.0.1","relay_udp_port":{udp_port}}}"#
                            ),
                        )
                    } else if first_line.starts_with("POST /v1/rooms/3/join ") {
                        (
                            "200 OK",
                            format!(
                                r#"{{"room_id":3,"peer_id":2,"host_peer_id":1,"host_epoch":1,"relay_token":"fedcba9876543210fedcba9876543210","players":[{{"peer_id":1,"name":"Host","preset":"Sandy","is_host":true}},{{"peer_id":2,"name":"Alice","preset":"Virginia","is_host":false}}],"relay_udp_host":"127.0.0.1","relay_udp_port":{udp_port}}}"#
                            ),
                        )
                    } else if first_line.starts_with("POST /v1/rooms/3/heartbeat ")
                        || first_line.starts_with("POST /v1/rooms/3/host-ready ")
                    {
                        (
                            "200 OK",
                            r#"{"ok":true,"host_peer_id":1,"host_epoch":1,"host_ready":true,"players":[]}"#.to_string(),
                        )
                    } else if first_line.starts_with("POST /v1/rooms/3/leave ") {
                        ("204 No Content", String::new())
                    } else {
                        ("404 Not Found", r#"{"error":"not found"}"#.to_string())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    (base_url, handle)
}

#[test]
fn normalize_base_url_handles_http_https_bare_host_and_rejects_invalid() {
    assert_eq!(
        normalize_base_url("http://127.0.0.1:7780/").unwrap(),
        "http://127.0.0.1:7780"
    );
    assert_eq!(
        normalize_base_url("https://relay.fots.example/api/").unwrap(),
        "https://relay.fots.example/api"
    );
    assert_eq!(
        normalize_base_url("192.168.1.50:8080").unwrap(),
        "http://192.168.1.50:8080"
    );

    assert!(normalize_base_url("").is_err());
    assert!(normalize_base_url("http://").is_err());
    assert!(normalize_base_url("ftp://example.com").is_err());
}

#[test]
fn format_http_error_extracts_json_error_field_or_status() {
    assert_eq!(
        format_http_error(
            "POST /v1/rooms/3/join",
            403,
            br#"{"error":"wrong password"}"#
        ),
        "POST /v1/rooms/3/join HTTP 403: wrong password"
    );
    assert_eq!(
        format_http_error("GET /v1/rooms", 502, b""),
        "GET /v1/rooms HTTP 502"
    );
}

#[test]
fn visibility_gate_stops_polling_when_tab_closed() {
    assert!(!is_browser_recently_visible(5000, 0, 1000));
    assert!(is_browser_recently_visible(5000, 4500, 1000));
    assert!(is_browser_recently_visible(5000, 4000, 1000));
    assert!(!is_browser_recently_visible(5001, 4000, 1000));
}

#[test]
fn discovery_http_client_and_visibility_gated_worker_end_to_end() {
    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind mock udp pong");
    let udp_port = udp.local_addr().unwrap().port();
    udp.set_nonblocking(true).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_udp = Arc::clone(&stop);
    let udp_thread = thread::spawn(move || {
        let mut buf = [0u8; 64];
        while !stop_udp.load(Ordering::Acquire) {
            if let Ok((n, from)) = udp.recv_from(&mut buf) {
                if n >= RELAY_HEADER_LEN + 9 && buf[RELAY_HEADER_LEN] == CTRL_PING {
                    buf[RELAY_HEADER_LEN] = CTRL_PONG;
                    let _ = udp.send_to(&buf[..n], from);
                }
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
    });

    let hits = Arc::new(AtomicUsize::new(0));
    let (base_url, http_thread) =
        start_mock_discovery_server(udp_port, Arc::clone(&hits), Arc::clone(&stop));

    // 1. Direct synchronous client covers every OpenAPI endpoint.
    let client = DiscoveryHttpClient::new(&base_url);
    let (health, _) = client.get_health().expect("health");
    assert_eq!(health.status, "ok");
    assert_eq!(health.relay_udp_port, udp_port);

    let created = client
        .create_room(&CreateRoomReq {
            name: "Test Co-op".to_string(),
            password: None,
            max_players: 4,
            protocol_version: 5,
            host: PeerIdentity {
                name: "Host".to_string(),
                preset: "Sandy".to_string(),
                player_uid: "uid-host-1".to_string(),
            },
        })
        .expect("create_room");
    assert_eq!(created.room_id, 3);
    assert_eq!(created.peer_id, 1);

    let joined = client
        .join_room(
            3,
            &JoinRoomReq {
                password: None,
                protocol_version: 5,
                peer: PeerIdentity {
                    name: "Alice".to_string(),
                    preset: "Virginia".to_string(),
                    player_uid: "uid-alice-2".to_string(),
                },
            },
        )
        .expect("join_room");
    assert_eq!(joined.peer_id, 2);
    assert_eq!(joined.players.len(), 2);

    let hb = client
        .heartbeat(
            3,
            &HeartbeatReq {
                peer_id: 2,
                relay_token: joined.relay_token.clone(),
                host_epoch: 1,
                loading_scenes: false,
                is_playing: true,
                scene_handle: 2,
                name: "Alice".to_string(),
                preset: "Virginia".to_string(),
            },
        )
        .expect("heartbeat");
    assert!(hb.ok && hb.host_ready);

    let hr = client
        .host_ready(
            3,
            &HostReadyReq {
                peer_id: 1,
                relay_token: created.relay_token.clone(),
                host_epoch: 1,
            },
        )
        .expect("host_ready");
    assert!(hr.ok);

    client
        .leave_room(
            3,
            &LeaveRoomReq {
                peer_id: 2,
                relay_token: joined.relay_token,
            },
        )
        .expect("leave_room");

    // 2. Visibility-gated background worker: 0 polls while hidden, auto-polls once visible.
    let isolated_vis = Arc::new(AtomicU64::new(0));
    let mut worker = DiscoveryWorker::start_with_options(
        &base_url,
        Duration::from_millis(80),
        Some(Arc::clone(&isolated_vis)),
    )
    .expect("start worker");

    thread::sleep(Duration::from_millis(220));
    assert_eq!(
        hits.load(Ordering::Relaxed),
        0,
        "hidden browser tab must generate ZERO background discovery traffic"
    );

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    isolated_vis.store(now_ms, Ordering::Release);

    let ev = worker
        .receiver()
        .recv_timeout(Duration::from_secs(2))
        .expect("visible browser must auto-poll GET /v1/rooms");
    match ev {
        DiscoveryEvent::RoomsUpdated {
            rooms,
            ping_ms,
            error,
        } => {
            assert!(error.is_none(), "unexpected error: {error:?}");
            assert_eq!(rooms.len(), 1);
            assert_eq!(rooms[0].status, RoomStatus::Open);
            assert!(ping_ms.is_some(), "UDP/HTTP ping_ms must be measured");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    worker.shutdown();
    stop.store(true, Ordering::Release);
    let _ = http_thread.join();
    let _ = udp_thread.join();
}

#[test]
fn resolve_effective_relay_udp_addr_substitutes_discovery_host_when_loopback() {
    // VPS without RELAY_PUBLIC_HOST returns 127.0.0.1 / localhost / 0.0.0.0 / ::1 -> substitute
    assert_eq!(
        resolve_effective_relay_udp_addr("http://144.31.7.86:7780/", "127.0.0.1:53916"),
        "144.31.7.86:53916"
    );
    assert_eq!(
        resolve_effective_relay_udp_addr("http://144.31.7.86:7780", "localhost:53916"),
        "144.31.7.86:53916"
    );
    assert_eq!(
        resolve_effective_relay_udp_addr("https://relay.fots.example/api/", "0.0.0.0:41234"),
        "relay.fots.example:41234"
    );
    assert_eq!(
        resolve_effective_relay_udp_addr("http://144.31.7.86:7780", "[::1]:53916"),
        "144.31.7.86:53916"
    );

    // Explicit non-loopback reported UDP host must ALWAYS be preserved (e.g. split HTTP/UDP hosts)
    assert_eq!(
        resolve_effective_relay_udp_addr("http://144.31.7.86:7780/", "203.0.113.9:53916"),
        "203.0.113.9:53916"
    );

    // Local development (both discovery URL and reported UDP are loopback) keeps loopback
    assert_eq!(
        resolve_effective_relay_udp_addr("http://127.0.0.1:7780/", "127.0.0.1:53916"),
        "127.0.0.1:53916"
    );

    // Response helper uses discovery_url fallback cleanly
    let join_resp = JoinRoomResp {
        room_id: 1,
        peer_id: 2,
        host_peer_id: 1,
        host_epoch: 1,
        relay_token: "0123456789abcdef0123456789abcdef".to_string(),
        players: Vec::new(),
        relay_udp_host: "127.0.0.1".to_string(),
        relay_udp_port: 53916,
    };
    let resolved = join_resp
        .resolve_relay_addr_for("http://144.31.7.86:7780/")
        .expect("fallback IPv4 resolution");
    assert_eq!(resolved.to_string(), "144.31.7.86:53916");
}
