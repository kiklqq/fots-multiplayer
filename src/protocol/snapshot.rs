//! World snapshot zlib compression, chunking, and reassembly for join-from-Main-Menu sync.

use crate::protocol::{Packet, PersistentGuid, TargetRef, HOST_PEER_ID};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::collections::HashSet;
use std::io::{Read, Write};

/// A direct item owned/worn/held by Host extracted from a `.sav` world snapshot so the joining
/// Client can attach it onto Host's remote avatar (`TargetRef::PeerBody(HOST_PEER_ID)`) instead
/// of losing Host's clothes and restraints.
#[derive(Debug, Clone, PartialEq)]
pub struct HostWornItemSnapshot {
    pub item_guid: PersistentGuid,
    pub prefab_name: String,
    pub is_instantiated: bool,
    pub attachment_params: Vec<String>,
    pub attachment_level: i32,
    pub locked: Option<bool>,
    pub security: Option<f32>,
    pub quantity: Option<i32>,
}

/// An active `Proto.Tether` involving Host (or Host's worn restraints/items) extracted from a
/// `.sav` world snapshot and remapped onto `TargetRef::PeerBody(HOST_PEER_ID)`.
#[derive(Debug, Clone, PartialEq)]
pub struct HostTetherSnapshot {
    pub tether_guid: PersistentGuid,
    pub source: TargetRef,
    pub target: TargetRef,
    pub tether_data_name: String,
    pub force_ragdoll: bool,
    pub spring_factor: f32,
    pub damper_factor: f32,
    pub min_distance_factor: f32,
    pub max_distance_factor: f32,
}

/// Result of sanitizing a Host `.sav` world snapshot for a joining Client:
/// - `sanitized_sav` detaches Host's direct worn/held items (preserving their scene/GUID records so
///   `Session::RestoreScene` does not destroy them!), resets `controlmode=0` / `iskinematic=false`
///   on the active player character, and neutralizes Host tethers.
/// - `host_worn_items` and `host_tethers` capture Host's exact outfit, restraints, locks, security,
///   and tethers for immediate replay onto `TargetRef::PeerBody(HOST_PEER_ID)` on Client.
#[derive(Debug, Clone, PartialEq)]
pub struct SanitizedSnapshot {
    pub sanitized_sav: String,
    pub host_player_guid: Option<String>,
    pub host_worn_items: Vec<HostWornItemSnapshot>,
    pub host_tethers: Vec<HostTetherSnapshot>,
}

fn extract_raw_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let prefix = format!("{key}=");
    for part in line.split(" ### ") {
        let trimmed = part.trim();
        let tail = if let Some(rest) = trimmed.strip_prefix(&prefix) {
            Some(rest)
        } else if let Some(colon_idx) = trimmed.find(": ") {
            trimmed[colon_idx + 2..].trim().strip_prefix(&prefix)
        } else {
            None
        };
        if let Some(rest) = tail {
            return Some(rest.trim());
        }
    }
    None
}

fn extract_bool_field(line: &str, key: &str) -> Option<bool> {
    match extract_raw_field(line, key)?.to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn extract_i32_field(line: &str, key: &str) -> Option<i32> {
    extract_raw_field(line, key)?.parse::<i32>().ok()
}

fn extract_f32_field(line: &str, key: &str) -> Option<f32> {
    extract_raw_field(line, key)?
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
}

fn extract_string_list_field(line: &str, key: &str) -> Vec<String> {
    let Some(raw) = extract_raw_field(line, key) else {
        return Vec::new();
    };
    let trimmed = raw.trim();
    if let Ok(parsed) = serde_json::from_str::<Vec<String>>(trimmed) {
        return parsed;
    }
    Vec::new()
}

/// Parse a `MovingFloat` save field (`"val/speed/target/current"`, e.g. `"1/0/1/1"`).
fn extract_moving_float_field(line: &str, key: &str, default_val: f32) -> f32 {
    let Some(raw) = extract_quoted_field(line, key) else {
        return default_val;
    };
    let parts: Vec<&str> = raw.split('/').collect();
    let candidate = parts.get(3).or_else(|| parts.first()).copied();
    candidate
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default_val)
}

fn part_has_key(part: &str, key_prefix: &str) -> bool {
    let trimmed = part.trim();
    if trimmed.starts_with(key_prefix) {
        return true;
    }
    if let Some(colon_idx) = trimmed.find(": ") {
        let tail = trimmed[colon_idx + 2..].trim();
        if tail.starts_with(key_prefix) {
            return true;
        }
    }
    false
}

/// Rewrite a direct Host-owned `Proto.Item` line so `Session::RestoreScene` keeps the item alive
/// in `GuidManager` (preventing destruction of scene-resident clothes/restraints), detaches it
/// cleanly from Client's local `SANDY` character (`owner` / `attachmentlevel` / `attachmentparams`
/// stripped), and keeps it kinematic until Host's remote avatar binds and re-equips it.
fn detach_host_item_line(line: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut saw_iskinematic = false;
    let mut saw_active = false;

    for part in line.split(" ### ") {
        if part_has_key(part, "owner=")
            || part_has_key(part, "attachmentlevel=")
            || part_has_key(part, "attachmentparams=")
        {
            // Keep the `<guid>_Proto.Item: ` header if one of these fields were somehow first.
            if let Some(colon_idx) = part.find(": ") {
                let tail = part[colon_idx + 2..].trim();
                if tail.starts_with("owner=")
                    || tail.starts_with("attachmentlevel=")
                    || tail.starts_with("attachmentparams=")
                {
                    parts.push(part[..colon_idx + 2].to_string());
                }
            }
            continue;
        }
        if let Some(rep) = replace_part_field(part, "iskinematic=", "iskinematic=true") {
            parts.push(rep);
            saw_iskinematic = true;
        } else if let Some(rep) = replace_part_field(part, "active=", "active=true") {
            parts.push(rep);
            saw_active = true;
        } else {
            parts.push(part.to_string());
        }
    }
    if !saw_active {
        parts.push("active=true".to_string());
    }
    if !saw_iskinematic {
        parts.push("iskinematic=true".to_string());
    }
    parts.join(" ### ")
}

fn parse_host_worn_item_line(line: &str) -> Option<HostWornItemSnapshot> {
    let guid_str = extract_quoted_field(line, "guid")?;
    let item_guid = PersistentGuid::parse_str(guid_str)?;
    if item_guid.is_empty() {
        return None;
    }
    let prefab_name = extract_quoted_field(line, "prefabname")
        .unwrap_or("")
        .trim()
        .to_string();
    let is_instantiated = extract_bool_field(line, "isinstantiated").unwrap_or(false);
    let attachment_params = extract_string_list_field(line, "attachmentparams");
    let attachment_level = extract_i32_field(line, "attachmentlevel").unwrap_or(0);
    let locked = extract_bool_field(line, "lock");
    let security = extract_f32_field(line, "security");
    let quantity = extract_i32_field(line, "quantity");
    Some(HostWornItemSnapshot {
        item_guid,
        prefab_name,
        is_instantiated,
        attachment_params,
        attachment_level,
        locked,
        security,
        quantity,
    })
}

fn map_tether_endpoint(endpoint_str: Option<&str>, player_guid: &str) -> TargetRef {
    let Some(raw) = endpoint_str.map(str::trim).filter(|s| !s.is_empty()) else {
        return TargetRef::None;
    };
    if raw.eq_ignore_ascii_case(EMPTY_GUID_STR) {
        return TargetRef::None;
    }
    if raw.eq_ignore_ascii_case(player_guid) {
        return TargetRef::PeerBody(HOST_PEER_ID);
    }
    match PersistentGuid::parse_str(raw) {
        Some(g) if !g.is_empty() => TargetRef::WorldGuid(g),
        _ => TargetRef::None,
    }
}

fn parse_host_tether_line(line: &str, player_guid: &str) -> Option<HostTetherSnapshot> {
    if !extract_bool_field(line, "isactive").unwrap_or(false) {
        return None;
    }
    let tether_guid = PersistentGuid::parse_str(extract_quoted_field(line, "guid")?)?;
    if tether_guid.is_empty() {
        return None;
    }
    let source = map_tether_endpoint(extract_quoted_field(line, "src"), player_guid);
    let target = map_tether_endpoint(extract_quoted_field(line, "tgt"), player_guid);
    if source == TargetRef::None && target == TargetRef::None {
        return None;
    }
    let tether_data_name = extract_quoted_field(line, "data")
        .or_else(|| extract_quoted_field(line, "tetherdata"))
        .unwrap_or("")
        .to_string();
    let force_ragdoll = extract_bool_field(line, "forceragdoll").unwrap_or(false);
    let spring_factor = extract_moving_float_field(line, "spring", 1.0);
    let damper_factor = extract_moving_float_field(line, "damper", 1.0);
    let min_distance_factor = extract_moving_float_field(line, "min", 1.0);
    let max_distance_factor = extract_moving_float_field(line, "max", 2.0);
    Some(HostTetherSnapshot {
        tether_guid,
        source,
        target,
        tether_data_name,
        force_ragdoll,
        spring_factor,
        damper_factor,
        min_distance_factor,
        max_distance_factor,
    })
}

fn extract_quoted_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let prefix = format!("{key}=\"");
    for part in line.split(" ### ") {
        let trimmed = part.trim();
        let tail = if let Some(rest) = trimmed.strip_prefix(&prefix) {
            Some(rest)
        } else if let Some(colon_idx) = trimmed.find(": ") {
            trimmed[colon_idx + 2..].trim().strip_prefix(&prefix)
        } else {
            None
        };
        if let Some(rest) = tail {
            if let Some(end) = rest.find('"') {
                return Some(&rest[..end]);
            }
        }
    }
    None
}

fn has_exact_field(line: &str, expected: &str) -> bool {
    line.split(" ### ").any(|part| {
        let trimmed = part.trim();
        trimmed == expected
            || trimmed
                .find(": ")
                .is_some_and(|idx| trimmed[idx + 2..].trim() == expected)
    })
}

fn is_character_line(line: &str) -> bool {
    line.split_once(": ")
        .is_some_and(|(head, _)| head.ends_with("_Proto.Character"))
}

fn is_item_line(line: &str) -> bool {
    line.split_once(": ")
        .is_some_and(|(head, _)| head.contains("_Proto.Item"))
}

fn is_tether_line(line: &str) -> bool {
    line.split_once(": ")
        .is_some_and(|(head, _)| head.contains("_Proto.Tether"))
}

const EMPTY_GUID_STR: &str = "00000000-0000-0000-0000-000000000000";

fn replace_part_field(part: &str, key_prefix: &str, replacement: &str) -> Option<String> {
    let trimmed = part.trim();
    if trimmed.starts_with(key_prefix) {
        return Some(replacement.to_string());
    }
    if let Some(colon_idx) = trimmed.find(": ") {
        let head = &trimmed[..colon_idx + 2];
        let tail = trimmed[colon_idx + 2..].trim();
        if tail.starts_with(key_prefix) {
            return Some(format!("{head}{replacement}"));
        }
    }
    None
}

fn reset_tether_line(line: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut saw_isactive = false;
    let mut saw_src = false;
    let mut saw_tgt = false;
    let empty_src = format!("src=\"{EMPTY_GUID_STR}\"");
    let empty_tgt = format!("tgt=\"{EMPTY_GUID_STR}\"");

    for part in line.split(" ### ") {
        if let Some(rep) = replace_part_field(part, "isactive=", "isactive=false") {
            parts.push(rep);
            saw_isactive = true;
        } else if let Some(rep) = replace_part_field(part, "src=", &empty_src) {
            parts.push(rep);
            saw_src = true;
        } else if let Some(rep) = replace_part_field(part, "tgt=", &empty_tgt) {
            parts.push(rep);
            saw_tgt = true;
        } else {
            parts.push(part.to_string());
        }
    }
    if !saw_isactive {
        parts.push("isactive=false".to_string());
    }
    if !saw_src {
        parts.push(empty_src);
    }
    if !saw_tgt {
        parts.push(empty_tgt);
    }
    parts.join(" ### ")
}

fn find_active_player_guid(lines: &[&str], host_player_guid: Option<&str>) -> Option<String> {
    if let Some(explicit) = host_player_guid.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(explicit.to_ascii_lowercase());
    }

    let mut fallback: Option<String> = None;
    for &line in lines {
        if !is_character_line(line) {
            continue;
        }
        if !has_exact_field(line, "sceneindependent=true") || !has_exact_field(line, "active=true")
        {
            continue;
        }
        let Some(guid) = extract_quoted_field(line, "guid") else {
            continue;
        };
        let name = extract_quoted_field(line, "name").unwrap_or("");
        let prefab = extract_quoted_field(line, "prefabname").unwrap_or("");
        if name.eq_ignore_ascii_case("SANDY") || prefab.eq_ignore_ascii_case("sandy") {
            return Some(guid.to_ascii_lowercase());
        }
        if fallback.is_none() && !name.eq_ignore_ascii_case("DAL") {
            fallback = Some(guid.to_ascii_lowercase());
        }
    }
    fallback
}

fn reset_player_character_line(line: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut saw_control_mode = false;
    let mut saw_is_kinematic = false;

    for part in line.split(" ### ") {
        let trimmed = part.trim();
        if trimmed.starts_with("controlmode=") {
            parts.push("controlmode=0".to_string());
            saw_control_mode = true;
        } else if trimmed.starts_with("iskinematic=") {
            parts.push("iskinematic=false".to_string());
            saw_is_kinematic = true;
        } else {
            parts.push(part.to_string());
        }
    }
    if !saw_control_mode {
        parts.push("controlmode=0".to_string());
    }
    if !saw_is_kinematic {
        parts.push("iskinematic=false".to_string());
    }
    parts.join(" ### ")
}

/// Extract Host's worn clothes, restraints, held items, and active tethers from a Host `.sav`
/// world snapshot AND sanitize the `.sav` text for a joining Client:
///
/// 1. Identifies Host's active player `Proto.Character` GUID (explicit `host_player_guid`, else
///    the `Proto.Character` line with `sceneindependent=true`, `active=true`, and `name="SANDY"`).
/// 2. Extracts all direct `Proto.Item` lines with `owner="<player_guid>"` into `host_worn_items`
///    (preserving exact GUID, prefabname, attachment params/level, lock, security, quantity), and
///    **detaches** them in `sanitized_sav` (removing `owner`/`attachmentlevel`/`attachmentparams`
///    and setting `iskinematic=true`, `active=true`) instead of deleting them! Keeping the lines
///    detached ensures:
///    - Client's local character spawns completely free of Host's restraints/inventory/ragdoll.
///    - `Session::RestoreScene` keeps every scene-resident and dynamic item alive in `GuidManager`
///      so Client immediately re-attaches them onto Host's remote avatar (`PeerBody(1)`).
///    - Nested items inside Host's pockets/containers keep `owner="<container_guid>"` and travel
///      intact with Host's container when it attaches to `PeerBody(1)`.
/// 3. Extracts active `Proto.Tether` lines referencing `player_guid` or Host's owned items into
///    `host_tethers` (remapping `player_guid` -> `TargetRef::PeerBody(HOST_PEER_ID)`) and
///    neutralizes them in `sanitized_sav` so Client's local character is not tethered.
/// 4. Resets `controlmode=0` and `iskinematic=false` on the player `Proto.Character` line.
pub fn extract_and_sanitize_client_snapshot(
    sav_text: &str,
    host_player_guid: Option<&str>,
) -> SanitizedSnapshot {
    let uses_crlf = sav_text.contains("\r\n");
    let had_trailing_newline = sav_text.ends_with('\n');
    let line_sep = if uses_crlf { "\r\n" } else { "\n" };

    let raw_lines: Vec<&str> = sav_text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let content_lines: &[&str] = if had_trailing_newline && raw_lines.last() == Some(&"") {
        &raw_lines[..raw_lines.len() - 1]
    } else {
        &raw_lines
    };

    let Some(player_guid) = find_active_player_guid(content_lines, host_player_guid) else {
        return SanitizedSnapshot {
            sanitized_sav: sav_text.to_string(),
            host_player_guid: None,
            host_worn_items: Vec::new(),
            host_tethers: Vec::new(),
        };
    };

    // Transitive closure of Host-owned GUIDs so tethers referencing Host's worn restraints/collars
    // are also captured for Host's avatar and neutralized on Client's local character.
    let mut host_owned_guids: HashSet<String> = HashSet::new();
    host_owned_guids.insert(player_guid.clone());
    loop {
        let mut added = false;
        for &line in content_lines {
            if !is_item_line(line) {
                continue;
            }
            let Some(owner) = extract_quoted_field(line, "owner") else {
                continue;
            };
            if host_owned_guids.contains(&owner.to_ascii_lowercase()) {
                if let Some(item_guid) = extract_quoted_field(line, "guid") {
                    if host_owned_guids.insert(item_guid.to_ascii_lowercase()) {
                        added = true;
                    }
                }
            }
        }
        if !added {
            break;
        }
    }

    let mut host_worn_items: Vec<HostWornItemSnapshot> = Vec::new();
    let mut host_tethers: Vec<HostTetherSnapshot> = Vec::new();
    let mut out_lines: Vec<String> = Vec::with_capacity(content_lines.len());

    for &line in content_lines {
        if is_item_line(line) {
            if let Some(owner) = extract_quoted_field(line, "owner") {
                if owner.eq_ignore_ascii_case(&player_guid) {
                    if let Some(worn) = parse_host_worn_item_line(line) {
                        host_worn_items.push(worn);
                    }
                    out_lines.push(detach_host_item_line(line));
                    continue;
                }
            }
            out_lines.push(line.to_string());
        } else if is_tether_line(line) {
            let matches_host = extract_quoted_field(line, "src")
                .is_some_and(|s| host_owned_guids.contains(&s.to_ascii_lowercase()))
                || extract_quoted_field(line, "tgt")
                    .is_some_and(|t| host_owned_guids.contains(&t.to_ascii_lowercase()));
            if matches_host {
                if let Some(tether) = parse_host_tether_line(line, &player_guid) {
                    host_tethers.push(tether);
                }
                out_lines.push(reset_tether_line(line));
            } else {
                out_lines.push(line.to_string());
            }
        } else if is_character_line(line)
            && extract_quoted_field(line, "guid")
                .is_some_and(|g| g.eq_ignore_ascii_case(&player_guid))
        {
            out_lines.push(reset_player_character_line(line));
        } else {
            out_lines.push(line.to_string());
        }
    }

    let mut result = out_lines.join(line_sep);
    if had_trailing_newline {
        result.push_str(line_sep);
    }
    SanitizedSnapshot {
        sanitized_sav: result,
        host_player_guid: Some(player_guid),
        host_worn_items,
        host_tethers,
    }
}

/// Sanitize a Host `.sav` world snapshot for a joining Client (returning only the sanitized `.sav`
/// text; see [`extract_and_sanitize_client_snapshot`] for the extracted Host worn items/tethers).
pub fn sanitize_client_snapshot(sav_text: &str, host_player_guid: Option<&str>) -> String {
    extract_and_sanitize_client_snapshot(sav_text, host_player_guid).sanitized_sav
}

/// Compress raw `.sav` bytes with `flate2` zlib (`miniz_oxide` pure-Rust backend).
pub fn compress_world_snapshot(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(raw)
        .map_err(|e| format!("zlib write failed: {e}"))?;
    encoder
        .finish()
        .map_err(|e| format!("zlib finish failed: {e}"))
}

/// Decompress zlib-compressed world snapshot bytes back into the original `.sav` payload.
pub fn decompress_world_snapshot(compressed: &[u8]) -> Result<Vec<u8>, String> {
    let mut decoder = ZlibDecoder::new(compressed);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|e| format!("zlib decompress failed: {e}"))?;
    Ok(out)
}

/// Split compressed snapshot bytes into `Packet::WorldSnapshotChunk` frames (each `<= max_chunk_bytes`).
pub fn split_snapshot_chunks(
    transfer_id: u32,
    compressed: &[u8],
    max_chunk_bytes: usize,
) -> Vec<Packet> {
    let chunk_cap = max_chunk_bytes.max(1);
    if compressed.is_empty() {
        return vec![Packet::WorldSnapshotChunk {
            transfer_id,
            chunk_index: 0,
            total_chunks: 1,
            data: Vec::new(),
        }];
    }
    let total = compressed.len().div_ceil(chunk_cap) as u32;
    compressed
        .chunks(chunk_cap)
        .enumerate()
        .map(|(idx, slice)| Packet::WorldSnapshotChunk {
            transfer_id,
            chunk_index: idx as u32,
            total_chunks: total,
            data: slice.to_vec(),
        })
        .collect()
}

/// Reassembles incoming `WorldSnapshotChunk` packets and decompresses the completed snapshot.
#[derive(Debug, Default)]
pub struct SnapshotAssembler {
    transfer_id: Option<u32>,
    total_chunks: u32,
    received_count: u32,
    chunks: Vec<Option<Vec<u8>>>,
}

impl SnapshotAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear any in-progress transfer.
    pub fn reset(&mut self) {
        self.transfer_id = None;
        self.total_chunks = 0;
        self.received_count = 0;
        self.chunks.clear();
    }

    /// Current progress `(received_chunks, total_chunks)` if a transfer is in progress.
    pub fn progress(&self) -> Option<(u32, u32)> {
        self.transfer_id
            .map(|_| (self.received_count, self.total_chunks))
    }

    /// Ingest a chunk. Returns `Ok(Some(raw_decompressed_bytes))` once all chunks are received.
    pub fn push_chunk(
        &mut self,
        transfer_id: u32,
        chunk_index: u32,
        total_chunks: u32,
        data: Vec<u8>,
    ) -> Result<Option<Vec<u8>>, String> {
        if total_chunks == 0 || total_chunks > 16_384 {
            return Err(format!("invalid snapshot total_chunks: {total_chunks}"));
        }
        if chunk_index >= total_chunks {
            return Err(format!(
                "snapshot chunk_index {chunk_index} out of bounds for total_chunks {total_chunks}"
            ));
        }

        if self.transfer_id != Some(transfer_id) || self.total_chunks != total_chunks {
            self.transfer_id = Some(transfer_id);
            self.total_chunks = total_chunks;
            self.received_count = 0;
            self.chunks = vec![None; total_chunks as usize];
        }

        let slot = &mut self.chunks[chunk_index as usize];
        if slot.is_none() {
            *slot = Some(data);
            self.received_count += 1;
        }

        if self.received_count == self.total_chunks {
            let total_len: usize = self
                .chunks
                .iter()
                .map(|c| c.as_ref().map_or(0, Vec::len))
                .sum();
            let mut compressed = Vec::with_capacity(total_len);
            for bytes in self.chunks.drain(..).flatten() {
                compressed.extend_from_slice(&bytes);
            }
            self.reset();
            let raw = decompress_world_snapshot(&compressed)?;
            Ok(Some(raw))
        } else {
            Ok(None)
        }
    }
}
