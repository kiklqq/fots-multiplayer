//! Persistent client profile (`Mods\data\multiplayer\profile.json`) and host world peer state
//! (`Mods\data\multiplayer\worlds\latest.peers.json`).

use crate::protocol::{NetQuat, NetVec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default selectable compatible human G8F character presets.
pub const DEFAULT_CHARACTER_PRESETS: &[&str] = &[
    "Sandy", "Virginia", "Kate", "Jenny", "Natalie", "Mina", "Laura", "Gail", "Isabelle",
];

/// Default character preset assigned to newly created profiles.
pub const DEFAULT_PRESET: &str = "Isabelle";

/// Default player display name assigned to newly created profiles.
pub const DEFAULT_PLAYER_NAME: &str = "Player";

/// Default Discovery / Relay HTTP base URL (overridable via `FOTS_DISCOVERY_URL` or in-game UI).
pub const DEFAULT_DISCOVERY_URL: &str = "http://127.0.0.1:7780";

/// Default room name pre-filled in the Room Browser host form.
pub const DEFAULT_ROOM_NAME: &str = "Swallow Co-op Room";

/// Default max player capacity for newly created rooms (`2..=8`).
pub const DEFAULT_MAX_PLAYERS: u8 = 4;

fn default_discovery_url_value() -> String {
    std::env::var("FOTS_DISCOVERY_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_DISCOVERY_URL.to_string())
}

fn default_room_name_value() -> String {
    DEFAULT_ROOM_NAME.to_string()
}

fn default_max_players_value() -> u8 {
    DEFAULT_MAX_PLAYERS
}

/// Substrings identifying robot/android or male templates incompatible with Sandy's G8F skeleton.
const INCOMPATIBLE_PRESET_TOKENS: &[&str] = &[
    "7n",
    "robot",
    "android",
    "workerbot",
    "patroller",
    "drone",
    "turret",
    "bart",
    "dave",
    "frank",
    "robert",
    "percy",
    "clark",
    "theodorus",
    "monica",
    "neon",
];

/// Returns `true` when `name` is not an excluded robot/android or male character preset.
pub fn is_compatible_human_preset_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "dal" || lower.starts_with("dal ") || lower.contains(" dal") {
        return false;
    }
    !INCOMPATIBLE_PRESET_TOKENS
        .iter()
        .any(|tok| lower.contains(tok))
}

static UID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Persistent client identity and avatar preference stored in `profile.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerProfile {
    pub player_uid: String,
    pub player_name: String,
    pub preset: String,
    /// `true` once the player explicitly saved a preset or received an auto-assigned preset
    /// persisted from a prior join; `false` for fresh/default profiles.
    #[serde(default)]
    pub preset_explicit: bool,
    /// Discovery / Relay HTTP control-plane URL (e.g. `http://127.0.0.1:7780` or `https://relay.example.com`).
    #[serde(default = "default_discovery_url_value")]
    pub discovery_url: String,
    /// Last room name used when hosting a room on the Relay server.
    #[serde(default = "default_room_name_value")]
    pub room_name: String,
    /// Preferred maximum player count (`2..=8`) when hosting a room.
    #[serde(default = "default_max_players_value")]
    pub max_players: u8,
    /// Last Direct IP / LAN address entered in the Direct Connect panel.
    #[serde(default)]
    pub last_direct_addr: String,
}

impl Default for PlayerProfile {
    fn default() -> Self {
        Self {
            player_uid: generate_player_uid(),
            player_name: DEFAULT_PLAYER_NAME.to_string(),
            preset: DEFAULT_PRESET.to_string(),
            preset_explicit: false,
            discovery_url: default_discovery_url_value(),
            room_name: default_room_name_value(),
            max_players: default_max_players_value(),
            last_direct_addr: String::new(),
        }
    }
}

impl PlayerProfile {
    /// Ensure all fields contain valid non-empty values, returning `true` if repaired.
    pub fn sanitize(&mut self) -> bool {
        let mut changed = false;
        let uid = self.player_uid.trim();
        if uid.is_empty() {
            self.player_uid = generate_player_uid();
            changed = true;
        } else if uid.len() != self.player_uid.len() {
            self.player_uid = uid.to_string();
            changed = true;
        }

        let name = self.player_name.trim();
        if name.is_empty() {
            self.player_name = DEFAULT_PLAYER_NAME.to_string();
            changed = true;
        } else if name.len() != self.player_name.len() {
            self.player_name = name.to_string();
            changed = true;
        }

        let preset = self.preset.trim();
        if preset.is_empty() || !is_compatible_human_preset_name(preset) {
            self.preset = DEFAULT_PRESET.to_string();
            changed = true;
        } else if preset.len() != self.preset.len() {
            self.preset = preset.to_string();
            changed = true;
        }

        let url = self.discovery_url.trim().trim_end_matches('/');
        if url.is_empty() {
            self.discovery_url = default_discovery_url_value();
            changed = true;
        } else if url != self.discovery_url {
            self.discovery_url = url.to_string();
            changed = true;
        }

        let room = self.room_name.trim();
        if room.is_empty() {
            self.room_name = default_room_name_value();
            changed = true;
        } else if room.len() != self.room_name.len() {
            self.room_name = room.to_string();
            changed = true;
        }

        let clamped_max = self.max_players.clamp(2, 8);
        if clamped_max != self.max_players {
            self.max_players = clamped_max;
            changed = true;
        }

        let direct = self.last_direct_addr.trim();
        if direct.len() != self.last_direct_addr.len() {
            self.last_direct_addr = direct.to_string();
            changed = true;
        }
        changed
    }
}

/// Last known host-side record for a peer identified by `player_uid`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerSaveRecord {
    pub name: String,
    pub preset: String,
    pub last_pos: [f32; 3],
    pub last_rot: [f32; 4],
}

impl PeerSaveRecord {
    pub fn pos(&self) -> NetVec3 {
        NetVec3::from_array(self.last_pos)
    }

    pub fn rot(&self) -> NetQuat {
        NetQuat::from_array(self.last_rot).normalized()
    }
}

/// Host-side per-world peer persistence (`worlds/latest.peers.json`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WorldPeersSave {
    #[serde(default)]
    pub peers: BTreeMap<String, PeerSaveRecord>,
}

impl WorldPeersSave {
    /// Insert or update a peer's last known metadata and transform.
    pub fn upsert(
        &mut self,
        player_uid: &str,
        name: String,
        preset: String,
        pos: NetVec3,
        rot: NetQuat,
    ) {
        let uid = player_uid.trim();
        if uid.is_empty() {
            return;
        }
        self.peers.insert(
            uid.to_string(),
            PeerSaveRecord {
                name,
                preset,
                last_pos: pos.to_array(),
                last_rot: rot.normalized().to_array(),
            },
        );
    }

    /// Look up a peer's saved spawn pose by stable `player_uid`.
    pub fn get(&self, player_uid: &str) -> Option<&PeerSaveRecord> {
        self.peers.get(player_uid.trim())
    }
}

/// Generate a random 32-character lowercase hex player UID without external RNG crates.
pub fn generate_player_uid() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let pid = std::process::id() as u64;
    let ctr = UID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let stack_probe = (&ctr as *const u64) as u64;

    let mut s1 = splitmix64(
        now.as_nanos() as u64 ^ (pid.wrapping_shl(32)) ^ ctr.wrapping_mul(0x9E37_79B9_7F4A_7C15),
    );
    let mut s2 = splitmix64(s1 ^ stack_probe ^ (now.as_secs().wrapping_mul(0xBF58_476D_1CE4_E5B9)));
    s1 = splitmix64(s1 ^ 0xA076_1D64_78BD_642F);
    s2 = splitmix64(s2 ^ 0xE703_7ED1_A0B4_28DB);

    format!("{s1:016x}{s2:016x}")
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Resolve and create the plugin data directory (`Mods\data\multiplayer\`).
pub fn mod_data_dir() -> Result<PathBuf, String> {
    fots_modloader_sdk::ensure_current_mod_data_dir()
}

/// Profile filename isolated by live game instance slot (`profile.json` for slot 1,
/// `profile-2.json` for slot 2, etc.) so multiple game windows on the same PC never overwrite or
/// share the same `player_uid`, name, or character preset.
pub fn profile_filename_for_slot(slot: u32) -> String {
    if slot <= 1 {
        "profile.json".to_string()
    } else {
        format!("profile-{slot}.json")
    }
}

/// Optional isolated profile path used during `FOTS_AUTOTEST=1` runs so automated E2E never
/// touches or overwrites the user's real `Mods\data\multiplayer\profile*.json`.
pub fn autotest_profile_path_from_vars(
    autotest_flag: Option<&str>,
    autotest_dir: Option<&str>,
    autotest_role: Option<&str>,
) -> Option<PathBuf> {
    if autotest_flag.map(str::trim) != Some("1") {
        return None;
    }
    let dir = autotest_dir.map(str::trim).filter(|s| !s.is_empty())?;
    let role = autotest_role
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "host".to_string());
    Some(PathBuf::from(dir).join(format!("profile_{role}.json")))
}

/// Default profile path (`Mods\data\multiplayer\profile.json` for slot 1, `profile-N.json` for
/// slot N; or `<FOTS_AUTOTEST_DIR>/profile_<role>.json` during `FOTS_AUTOTEST=1` runs).
pub fn default_profile_path() -> Result<PathBuf, String> {
    if let Some(path) = autotest_profile_path_from_vars(
        std::env::var("FOTS_AUTOTEST").ok().as_deref(),
        std::env::var("FOTS_AUTOTEST_DIR").ok().as_deref(),
        std::env::var("FOTS_AUTOTEST_ROLE").ok().as_deref(),
    ) {
        return Ok(path);
    }
    let slot = fots_modloader_sdk::mod_dir::instance_slot();
    Ok(mod_data_dir()?.join(profile_filename_for_slot(slot)))
}

/// Default host world peers save path (`Mods\data\multiplayer\worlds\latest.peers.json`).
pub fn default_world_peers_path() -> Result<PathBuf, String> {
    Ok(mod_data_dir()?.join("worlds").join("latest.peers.json"))
}

/// Default host outgoing snapshot file (`Mods\data\multiplayer\host_sync.sav`).
pub fn default_host_sync_sav_path() -> Result<PathBuf, String> {
    Ok(mod_data_dir()?.join("host_sync.sav"))
}

/// Default client incoming snapshot file (`Mods\data\multiplayer\join_session.sav`).
pub fn default_join_session_sav_path() -> Result<PathBuf, String> {
    Ok(mod_data_dir()?.join("join_session.sav"))
}

/// Load `profile.json` from `path`, or create and persist a fresh default profile if absent.
pub fn load_or_create_profile(path: &Path) -> Result<PlayerProfile, String> {
    if path.exists() {
        if let Ok(raw) = fs::read_to_string(path) {
            if let Ok(mut profile) = serde_json::from_str::<PlayerProfile>(&raw) {
                if profile.sanitize() {
                    let _ = save_profile(path, &profile);
                }
                return Ok(profile);
            }
        }
    }
    let profile = PlayerProfile::default();
    save_profile(path, &profile)?;
    Ok(profile)
}

/// Persist `profile` as pretty-formatted JSON to `path`.
pub fn save_profile(path: &Path, profile: &PlayerProfile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create profile dir {}: {e}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(profile)
        .map_err(|e| format!("failed to serialize profile: {e}"))?;
    fs::write(path, json).map_err(|e| format!("failed to write profile {}: {e}", path.display()))
}

/// Load `worlds/latest.peers.json` from `path`, returning an empty table if absent or unreadable.
pub fn load_world_peers(path: &Path) -> WorldPeersSave {
    if !path.exists() {
        return WorldPeersSave::default();
    }
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<WorldPeersSave>(&raw).ok())
        .unwrap_or_default()
}

/// Persist host world peer state to `path`.
pub fn save_world_peers(path: &Path, save: &WorldPeersSave) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create peers dir {}: {e}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(save)
        .map_err(|e| format!("failed to serialize world peers: {e}"))?;
    fs::write(path, json)
        .map_err(|e| format!("failed to write world peers {}: {e}", path.display()))
}

/// Build the merged preset list (compatible human defaults + discovered human names, deduplicated).
pub fn merge_available_presets(discovered: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(DEFAULT_CHARACTER_PRESETS.len() + discovered.len());
    for &default_name in DEFAULT_CHARACTER_PRESETS {
        out.push(default_name.to_string());
    }
    for name in discovered {
        let trimmed = name.trim();
        if !is_compatible_human_preset_name(trimmed) {
            continue;
        }
        if !out
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// Resolve the character preset a joining client should use given `taken_presets` currently used
/// by Host and other connected peers in `Welcome.peers`.
///
/// - **Priority 1:** If `profile.preset_explicit` is `true`, `profile.preset` is a valid
///   compatible human preset, AND it does **not** collide (case-insensitively) with any preset in
///   `taken_presets`, keep the player's saved preset verbatim (`None`).
/// - **Priority 2:** Otherwise (brand-new profile OR collision with Host/another connected peer),
///   keep an uncustomized non-`"Sandy"` preset when unused, or pick the first unused compatible
///   non-`"Sandy"` preset from `available_presets` (falling back to any unused preset, then a
///   deterministic `(assigned_peer_id as usize) % pool.len()` slot if all presets are taken).
///
/// Returns `Some(chosen_preset)` when the profile preset should change (or be locked in for future
/// joins), or `None` when the existing non-colliding explicit preset is retained unchanged.
pub fn choose_join_preset(
    profile: &PlayerProfile,
    taken_presets: &[String],
    available_presets: &[String],
    assigned_peer_id: u32,
) -> Option<String> {
    let is_taken = |candidate: &str| {
        taken_presets.iter().any(|t| {
            let norm = if t.trim().is_empty() {
                "Sandy"
            } else {
                t.trim()
            };
            norm.eq_ignore_ascii_case(candidate)
        })
    };

    let cur = profile.preset.trim();
    if profile.preset_explicit && is_compatible_human_preset_name(cur) && !is_taken(cur) {
        return None;
    }

    if !profile.preset_explicit
        && is_compatible_human_preset_name(cur)
        && !cur.eq_ignore_ascii_case("Sandy")
        && !is_taken(cur)
    {
        return Some(cur.to_string());
    }

    let fallback_pool: Vec<String>;
    let pool: &[String] = if available_presets.is_empty() {
        fallback_pool = DEFAULT_CHARACTER_PRESETS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        &fallback_pool
    } else {
        available_presets
    };

    if let Some(unused) = pool.iter().find(|p| {
        let trimmed = p.trim();
        is_compatible_human_preset_name(trimmed)
            && !trimmed.eq_ignore_ascii_case("Sandy")
            && !is_taken(trimmed)
    }) {
        return Some(unused.trim().to_string());
    }

    if let Some(unused_any) = pool.iter().find(|p| {
        let trimmed = p.trim();
        is_compatible_human_preset_name(trimmed) && !is_taken(trimmed)
    }) {
        return Some(unused_any.trim().to_string());
    }

    let valid: Vec<&str> = pool
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|p| is_compatible_human_preset_name(p))
        .collect();
    if valid.is_empty() {
        return Some(DEFAULT_PRESET.to_string());
    }
    let idx = (assigned_peer_id as usize) % valid.len();
    Some(valid[idx].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fots_mp_profile_test_{}_{}_{}",
            tag,
            std::process::id(),
            generate_player_uid()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn profile_json_create_load_update_roundtrip() {
        let dir = temp_test_dir("profile");
        let path = dir.join("profile.json");

        let created = load_or_create_profile(&path).expect("create profile");
        assert_eq!(created.player_uid.len(), 32);
        assert!(created.player_uid.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(created.player_name, DEFAULT_PLAYER_NAME);
        assert_eq!(created.preset, DEFAULT_PRESET);
        assert!(path.exists());

        // Reloading must preserve the exact same player_uid.
        let reloaded = load_or_create_profile(&path).expect("reload profile");
        assert_eq!(reloaded, created);

        // Save customized name & preset and verify persistence.
        let updated = PlayerProfile {
            player_uid: created.player_uid.clone(),
            player_name: "Commander".to_string(),
            preset: "Virginia".to_string(),
            preset_explicit: true,
            discovery_url: "https://relay.example.com".to_string(),
            room_name: "Night Shift".to_string(),
            max_players: 6,
            last_direct_addr: "192.168.1.50:44000".to_string(),
        };
        save_profile(&path, &updated).expect("save updated profile");
        let reloaded2 = load_or_create_profile(&path).expect("reload updated profile");
        assert_eq!(reloaded2, updated);

        // Legacy profile JSON without discovery/room fields deserializes cleanly with defaults.
        let legacy_json = r#"{"player_uid":"0123456789abcdef0123456789abcdef","player_name":"Legacy","preset":"Kate","preset_explicit":true}"#;
        fs::write(&path, legacy_json).expect("write legacy profile");
        let legacy = load_or_create_profile(&path).expect("load legacy profile");
        assert_eq!(legacy.player_name, "Legacy");
        assert_eq!(legacy.preset, "Kate");
        assert!(!legacy.discovery_url.is_empty());
        assert_eq!(legacy.max_players, DEFAULT_MAX_PLAYERS);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn choose_join_preset_picks_unused_for_new_clients_and_preserves_explicit_saved() {
        let available = merge_available_presets(&["Kala".to_string()]);

        // (a) New client with default "Sandy" connecting to Sandy Host gets unused non-Sandy preset.
        let new_sandy = PlayerProfile {
            player_uid: "u1".to_string(),
            player_name: "P2".to_string(),
            preset: "Sandy".to_string(),
            preset_explicit: false,
            ..PlayerProfile::default()
        };
        let p2 = choose_join_preset(&new_sandy, &["Sandy".to_string()], &available, 2)
            .expect("should choose unused preset");
        assert!(!p2.eq_ignore_ascii_case("Sandy"));
        assert_eq!(p2, "Virginia");

        // (b) 3rd client with default uncustomized preset avoids both Host ("Sandy") & P2 ("Virginia").
        let new_p3 = PlayerProfile {
            player_uid: "u2".to_string(),
            player_name: "P3".to_string(),
            preset: "Virginia".to_string(),
            preset_explicit: false,
            ..PlayerProfile::default()
        };
        let p3 = choose_join_preset(
            &new_p3,
            &["Sandy".to_string(), "Virginia".to_string()],
            &available,
            3,
        )
        .expect("should choose distinct unused preset");
        assert!(!p3.eq_ignore_ascii_case("Sandy"));
        assert!(!p3.eq_ignore_ascii_case("Virginia"));
        assert_eq!(p3, "Kate");

        // (c) Client with explicit previously saved preset keeps it when NOT taken by another peer.
        let explicit_free = PlayerProfile {
            player_uid: "u3".to_string(),
            player_name: "Veteran".to_string(),
            preset: "Kate".to_string(),
            preset_explicit: true,
            ..PlayerProfile::default()
        };
        assert_eq!(
            choose_join_preset(&explicit_free, &["Sandy".to_string()], &available, 4),
            None
        );

        // (d) Even when preset_explicit == true, colliding with Host/peer auto-picks an unused preset
        // so two players never spawn as identical twins on connect.
        let explicit_colliding = PlayerProfile {
            player_uid: "u4".to_string(),
            player_name: "Twin".to_string(),
            preset: "Sandy".to_string(),
            preset_explicit: true,
            ..PlayerProfile::default()
        };
        let p4 = choose_join_preset(&explicit_colliding, &["sandy".to_string()], &available, 5)
            .expect("colliding explicit preset must pick an unused preset");
        assert!(!p4.eq_ignore_ascii_case("Sandy"));
        assert_eq!(p4, "Virginia");

        // (e) Colliding explicit non-Sandy preset (e.g. both saved Isabelle) also auto-resolves.
        let explicit_isabelle = PlayerProfile {
            player_uid: "u5".to_string(),
            player_name: "Twin2".to_string(),
            preset: "Isabelle".to_string(),
            preset_explicit: true,
            ..PlayerProfile::default()
        };
        let p5 = choose_join_preset(&explicit_isabelle, &["Isabelle".to_string()], &available, 6)
            .expect("colliding Isabelle must pick an unused preset");
        assert!(!p5.eq_ignore_ascii_case("Isabelle"));
        assert!(!p5.eq_ignore_ascii_case("Sandy"));
        assert_eq!(p5, "Virginia");
    }

    #[test]
    fn profile_filename_isolates_instance_slots() {
        assert_eq!(profile_filename_for_slot(0), "profile.json");
        assert_eq!(profile_filename_for_slot(1), "profile.json");
        assert_eq!(profile_filename_for_slot(2), "profile-2.json");
        assert_eq!(profile_filename_for_slot(3), "profile-3.json");
    }

    #[test]
    fn autotest_profile_path_isolates_e2e_from_user_profile() {
        assert_eq!(
            autotest_profile_path_from_vars(None, Some("C:/tmp/run"), Some("host")),
            None
        );
        assert_eq!(
            autotest_profile_path_from_vars(Some("0"), Some("C:/tmp/run"), Some("client")),
            None
        );
        assert_eq!(
            autotest_profile_path_from_vars(Some("1"), Some("C:/tmp/run"), Some("Host")),
            Some(PathBuf::from("C:/tmp/run").join("profile_host.json"))
        );
        assert_eq!(
            autotest_profile_path_from_vars(Some("1"), Some("C:/tmp/run"), Some("Client")),
            Some(PathBuf::from("C:/tmp/run").join("profile_client.json"))
        );
    }

    #[test]
    fn world_peers_json_roundtrip_and_lookup() {
        let dir = temp_test_dir("peers");
        let path = dir.join("worlds").join("latest.peers.json");

        assert!(load_world_peers(&path).peers.is_empty());

        let mut save = WorldPeersSave::default();
        let pos = NetVec3::new(12.5, 3.25, -8.75);
        let rot = NetQuat::new(0.0, 0.70710677, 0.0, 0.70710677);
        save.upsert(
            "deadbeef01234567",
            "Alice".to_string(),
            "Kate".to_string(),
            pos,
            rot,
        );
        save.upsert(
            "cafebabe89abcdef",
            "Bob".to_string(),
            "Dave".to_string(),
            NetVec3::new(-4.0, 0.0, 9.0),
            NetQuat::IDENTITY,
        );

        save_world_peers(&path, &save).expect("save peers");
        assert!(path.exists());

        let loaded = load_world_peers(&path);
        assert_eq!(loaded.peers.len(), 2);
        let alice = loaded.get("deadbeef01234567").expect("alice record");
        assert_eq!(alice.name, "Alice");
        assert_eq!(alice.preset, "Kate");
        assert!((alice.pos().x - 12.5).abs() < 1e-5);
        assert!((alice.pos().y - 3.25).abs() < 1e-5);
        assert!((alice.pos().z - (-8.75)).abs() < 1e-5);
        assert!((alice.rot().y - 0.70710677).abs() < 1e-4);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generated_uids_are_unique_hex() {
        let a = generate_player_uid();
        let b = generate_player_uid();
        assert_eq!(a.len(), 32);
        assert_eq!(b.len(), 32);
        assert_ne!(a, b);
    }
}
