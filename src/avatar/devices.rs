//! Scripted Co-Op RP Devices (`#438` / `#447`):
//! - Handheld Remote Controller (`dru_larus_1` / `tape_player_robert_on_sirens`) driving worn
//!   `Proto.ItemEgg` (`egg1`) vibration/inflation and `Proto.ItemZapper` (`zapper` /
//!   `electro_nipple_clamps`) electric shocks on the target's real `localChar`.
//! - Handheld Bio-Injector (`Sci-Fi Handlight` / `drive_spinning_orbit`) applying timed
//!   Sedative, instant Stimulant, and timed Aphrodisiac effects on the target's real `localChar`.
//!
//! Safety invariants:
//! - `Proto.Trait` is a pure managed class (not `UnityEngine.Object`), so `Trait::Modify`
//!   (`0x8F8780`) and `Trait::set_Value` (`0x8F8E80`) use `invoke_managed_instance`.
//! - Every RVA used here is verified non-ICF (`count=1`) in `dump.cs`.

use crate::avatar::clone_traits::{OFFSET_TRAIT_VALUE, RVA_BEHAVIOUR_GET_IS_ACTIVE_AND_ENABLED};
use crate::avatar::reactions::{
    OFFSET_CHARACTER_AUDIO_SOURCE_BODY, OFFSET_SOUND_TEMPLATE_CLIPS,
    OFFSET_SOUND_TEMPLATE_PITCH_RANGE, OFFSET_SOUND_TEMPLATE_VOLUME_RANGE, next_sound_clip_index,
    play_clip_on_audio_source,
};
use crate::avatar::skin::strip_clone_suffix;
use crate::avatar::vitals::{
    OFFSET_CHARACTER_MODEL_COMFORT, OFFSET_CHARACTER_MODEL_FOCUS, OFFSET_CHARACTER_MODEL_STAMINA,
    OFFSET_CHARACTER_MODEL_SWEAT, RVA_CHARACTER_UPDATE_SKIN_SHINE,
};
use crate::game_sync::hooks_anim::{
    OFFSET_CHARACTER_OP_LEFT_HAND, OFFSET_CHARACTER_OP_RIGHT_HAND,
    RVA_CHARACTER_GET_ITEMS_ON_OPERATOR,
};
use crate::plugin::{log_info_host, log_warn_host};
use crate::protocol::{DeviceControlKind, InjectorMode, ShockCommand, VibeCommand};
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::ffi::c_void;
use fots_modloader_il2cpp::Il2CppObject;
use fots_modloader_sdk::generated::{TypeMeta, offsets, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, Il2CppArray, Il2CppList, read_field, read_string_field, resolve_class,
    write_value_field,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    Component, GameObject, is_unity_object_alive, read_unity_object_name,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

/// Lowercase ActionWheel command identifiers for Wave 2 Remote & Bio-Injector ops (`#447`).
pub const MP_CMD_PAIR_REMOTE: &str = "mp_pair_remote";
pub const MP_CMD_INJECT_SEDATIVE: &str = "mp_inject_sedative";
pub const MP_CMD_INJECT_STIMULANT: &str = "mp_inject_stimulant";
pub const MP_CMD_INJECT_APHRODISIAC: &str = "mp_inject_aphrodisiac";

pub const LABEL_MP_PAIR_REMOTE: &str = "Pair Remote";
pub const LABEL_MP_INJECT_SEDATIVE: &str = "Inject Sedative";
pub const LABEL_MP_INJECT_STIMULANT: &str = "Inject Stimulant";
pub const LABEL_MP_INJECT_APHRODISIAC: &str = "Inject Aphrodisiac";

pub const PRIORITY_MP_PAIR_REMOTE: i32 = 17;
pub const PRIORITY_MP_INJECT_SEDATIVE: i32 = 16;
pub const PRIORITY_MP_INJECT_STIMULANT: i32 = 15;
pub const PRIORITY_MP_INJECT_APHRODISIAC: i32 = 14;

/// Verified `Proto.ItemEgg`, `Proto.ItemZapper`, and `Proto.Trait` metadata (`dump.cs`).
pub const TYPE_ITEM_EGG: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "ItemEgg",
    typedef_index: 2268,
};
pub const TYPE_ITEM_ZAPPER: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "ItemZapper",
    typedef_index: 2295,
};
pub const TYPE_PROTO_TRAIT: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "Trait",
    typedef_index: 2783,
};

/// Verified `Proto.ItemEgg`, `Proto.Item`, and `Proto.ItemZapper` instance field offsets (`dump.cs`).
pub const OFFSET_ITEM_EXTENSIONS: usize = 0x438;
pub const OFFSET_ITEM_EGG_VIBRATE_SPEED_FACTOR: usize = 0x68;
pub const OFFSET_ITEM_EGG_VIBRATE_STRENGTH_FACTOR: usize = 0x6C;
pub const OFFSET_ITEM_EGG_VIBRATE_TIME: usize = 0x70;
pub const OFFSET_ITEM_EGG_STIM_INFLATED: usize = 0x74;
pub const OFFSET_ITEM_EGG_STIM_DEFLATED: usize = 0x78;
pub const OFFSET_ITEM_EGG_MAX_PLEASURE: usize = 0xBC;
pub const OFFSET_ITEM_EGG_PATTERNS: usize = 0xC8;
pub const OFFSET_ITEM_EGG_VIBRATE_MASTER_FACTOR: usize = 0xD0;
pub const OFFSET_ITEM_ZAPPER_SHORT_EFFECTS: usize = 0x60;
pub const OFFSET_ITEM_ZAPPER_LONG_EFFECTS: usize = 0x68;
pub const OFFSET_ITEM_ZAPPER_AUDIO_SOURCE: usize = 0x70;
pub const OFFSET_ZAP_EFFECT_SOUND: usize = 0x18;
pub const OFFSET_ZAP_EFFECT_MIN_POWER: usize = 0x2C;

/// Remote Vibe stimulation multiplier bounds (`#548`: default 4x stronger without pitch distortion).
pub const DEFAULT_VIBE_STIM_MULTIPLIER: f32 = 4.0;
pub const MIN_VIBE_STIM_MULTIPLIER: f32 = 0.5;
pub const MAX_VIBE_STIM_MULTIPLIER: f32 = 8.0;
pub const MIN_VIBE_BASE_STIM: f32 = 0.25;

/// Verified non-ICF (`count=1`) RVAs for Wave 2 device & injector execution (`#438`).
pub const RVA_ITEM_GET_CONTENTS: usize = 0x7E5740;
pub const RVA_ITEM_EGG_SET_VIBRATION_PATTERN: usize = 0x8105F0;
pub const RVA_ITEM_EGG_INFLATE: usize = 0x80F8D0;
pub const RVA_ITEM_ZAPPER_ZAP: usize = 0x84BEA0;
pub const RVA_ITEM_ZAPPER_STOP_ZAP: usize = 0x84BCD0;
pub const RVA_TRAIT_MODIFY: usize = 0x8F8780;
pub const RVA_TRAIT_SET_VALUE: usize = 0x8F8E80;
pub const RVA_CHARACTER_MODEL_STIMULATE: usize = 0x77CB70;

/// Bio-Injector effect durations & per-second rates (`#447`).
pub const SEDATIVE_DURATION_SECS: f32 = 18.0;
pub const APHRODISIAC_DURATION_SECS: f32 = 90.0;
pub const SEDATIVE_STAMINA_RATE: f32 = -0.045;
pub const SEDATIVE_FOCUS_RATE: f32 = -0.065;
pub const SEDATIVE_FOCUS_LIMIT: f32 = -0.35;
pub const APHRODISIAC_STIMULATE_RATE: f32 = 0.015;
pub const APHRODISIAC_MAX_PLEASURE: f32 = 0.92;
pub const APHRODISIAC_SWEAT_RATE: f32 = 0.01;
pub const APHRODISIAC_SWEAT_LIMIT: f32 = 0.85;
pub const INJECTOR_SKIN_SHINE_INTERVAL_SECS: f32 = 1.5;

static METHOD_CHAR_GET_ITEMS_ON_OPERATOR_DEV: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetItemsOnOperator\0",
    1,
    RVA_CHARACTER_GET_ITEMS_ON_OPERATOR,
    "Proto.Character::GetItemsOnOperator(Operator)",
);
static METHOD_ITEM_GET_CONTENTS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"GetContents\0",
    1,
    RVA_ITEM_GET_CONTENTS,
    "Proto.Item::GetContents(bool)",
);
static METHOD_ITEM_EGG_SET_VIBRATION_PATTERN: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_ITEM_EGG,
    b"SetVibrationPattern\0",
    1,
    RVA_ITEM_EGG_SET_VIBRATION_PATTERN,
    "Proto.ItemEgg::SetVibrationPattern",
);
static METHOD_ITEM_EGG_INFLATE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_ITEM_EGG,
    b"Inflate\0",
    2,
    RVA_ITEM_EGG_INFLATE,
    "Proto.ItemEgg::Inflate",
);
static METHOD_ITEM_ZAPPER_ZAP: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_ITEM_ZAPPER,
    b"Zap\0",
    2,
    RVA_ITEM_ZAPPER_ZAP,
    "Proto.ItemZapper::Zap",
);
static METHOD_ITEM_ZAPPER_STOP_ZAP: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_ITEM_ZAPPER,
    b"StopZap\0",
    0,
    RVA_ITEM_ZAPPER_STOP_ZAP,
    "Proto.ItemZapper::StopZap",
);
static METHOD_TRAIT_MODIFY: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_PROTO_TRAIT,
    b"Modify\0",
    2,
    RVA_TRAIT_MODIFY,
    "Proto.Trait::Modify(float, float)",
);
static METHOD_TRAIT_SET_VALUE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_PROTO_TRAIT,
    b"set_Value\0",
    1,
    RVA_TRAIT_SET_VALUE,
    "Proto.Trait::set_Value(float)",
);
static METHOD_MODEL_STIMULATE: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER_MODEL,
    b"Stimulate\0",
    2,
    RVA_CHARACTER_MODEL_STIMULATE,
    "Proto.CharacterModel::Stimulate",
);
static METHOD_CHAR_UPDATE_SKIN_SHINE_DEV: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"UpdateSkinShine\0",
    0,
    RVA_CHARACTER_UPDATE_SKIN_SHINE,
    "Proto.Character::UpdateSkinShine",
);
static METHOD_BEHAVIOUR_IS_ACTIVE_AND_ENABLED_DEV: CachedRvaMethod = CachedRvaMethod::new(
    types::unity_engine::BEHAVIOUR,
    b"get_isActiveAndEnabled\0",
    0,
    RVA_BEHAVIOUR_GET_IS_ACTIVE_AND_ENABLED,
    "UnityEngine.Behaviour::get_isActiveAndEnabled",
);

type EggBaselineMap = HashMap<usize, (f32, f32, f32)>;

/// Per-`ItemEgg` original `(orig_inflated, orig_deflated, current_mult)` baseline so repeated
/// `VibeCommand::Pattern` / `Strength` calls scale cleanly without compounding (`#548`).
static EGG_STIM_BASELINES: OnceLock<Mutex<EggBaselineMap>> = OnceLock::new();

fn egg_stim_baselines() -> &'static Mutex<EggBaselineMap> {
    EGG_STIM_BASELINES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Pure calculation of scaled `(stim_inflated, stim_deflated, pitch_safe_strength)` for `ItemEgg`
/// (`#548`): multiplies stimulation up to `8x` while keeping buzz pitch/strength inside `0.8..=1.35`.
pub fn compute_vibe_egg_params(
    orig_inflated: f32,
    orig_deflated: f32,
    mult: f32,
) -> (f32, f32, f32) {
    let m = if mult.is_finite() {
        mult.clamp(MIN_VIBE_STIM_MULTIPLIER, MAX_VIBE_STIM_MULTIPLIER)
    } else {
        DEFAULT_VIBE_STIM_MULTIPLIER
    };
    let base_inf = if orig_inflated.is_finite() {
        orig_inflated.max(MIN_VIBE_BASE_STIM)
    } else {
        MIN_VIBE_BASE_STIM
    };
    let base_def = if orig_deflated.is_finite() {
        orig_deflated.max(MIN_VIBE_BASE_STIM)
    } else {
        MIN_VIBE_BASE_STIM
    };
    let pitch_safe_strength = (0.8 + (m / MAX_VIBE_STIM_MULTIPLIER) * 0.55).clamp(0.8, 1.35);
    (base_inf * m, base_def * m, pitch_safe_strength)
}

/// Pure decision for `ItemZapper::Zap(power, duration)` effective duration (`#547`/`#548`):
/// forces synchronous `0.0` (`shortZapEffects`) whenever the worn `ItemZapper` GameObject is
/// disabled (`!active_and_enabled`) or `longZapEffects` is empty, preventing silent hung zappers.
pub fn resolve_zapper_effective_duration(
    requested_duration: f32,
    active_and_enabled: bool,
    has_long_effects: bool,
) -> f32 {
    if !requested_duration.is_finite() || requested_duration <= 0.0 {
        return 0.0;
    }
    if !active_and_enabled || !has_long_effects {
        return 0.0;
    }
    requested_duration.clamp(0.2, 4.0)
}

fn normalize_device_name(name: &str) -> String {
    strip_clone_suffix(name).trim().to_ascii_lowercase()
}

/// Returns `true` if `name` matches one of the scripted handheld Remote Controller prefabs
/// (`dru_larus_1` / `"Data Recording Unit"` or `tape_player_robert_on_sirens` / `"Tape player"`).
pub fn is_remote_controller_prefab(name: &str) -> bool {
    let n = normalize_device_name(name);
    if n.is_empty() {
        return false;
    }
    n == "dru_larus_1"
        || n.contains("dru_larus_1")
        || n == "data recording unit"
        || n == "tape_player_robert_on_sirens"
        || n.contains("tape_player_robert_on_sirens")
        || n == "tape player"
}

/// Returns `true` if `name` matches one of the scripted handheld Bio-Injector prefabs
/// (`Sci-Fi Handlight` / `Handlight` or `drive_spinning_orbit`).
pub fn is_bio_injector_prefab(name: &str) -> bool {
    let n = normalize_device_name(name);
    if n.is_empty() {
        return false;
    }
    n == "sci-fi handlight"
        || n == "sci_fi_handlight"
        || n.contains("handlight")
        || n == "drive_spinning_orbit"
        || n.contains("drive_spinning_orbit")
}

/// Clamp a requested `ItemEgg` vibration pattern index into `-1..=(pattern_count - 1)`
/// where `-1` means OFF (`#438` / `#447`).
#[inline]
pub const fn clamp_vibe_pattern_index(requested: i32, pattern_count: usize) -> i32 {
    if requested < 0 || pattern_count == 0 {
        return -1;
    }
    let max_idx = (pattern_count - 1) as i32;
    if requested > max_idx {
        max_idx
    } else {
        requested
    }
}

unsafe fn find_held_item_matching<F: Fn(&str) -> bool>(
    local_char: *mut Il2CppObject,
    predicate: F,
) -> Option<*mut Il2CppObject> {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return None;
        }
        for op_offset in [
            OFFSET_CHARACTER_OP_RIGHT_HAND,
            OFFSET_CHARACTER_OP_LEFT_HAND,
        ] {
            let op_ptr: *mut Il2CppObject = read_field(local_char, op_offset);
            if !is_unity_object_alive(op_ptr) {
                continue;
            }
            let mut params: [*mut c_void; 1] = [op_ptr as *mut c_void];
            let Ok(list_ptr) =
                METHOD_CHAR_GET_ITEMS_ON_OPERATOR_DEV.invoke_instance(local_char, &mut params)
            else {
                continue;
            };
            if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) {
                for &item in list.as_slice() {
                    if !is_unity_object_alive(item)
                        || read_field::<u8>(
                            item,
                            offsets::proto::actor::instance::MARKED_FOR_DESTROY,
                        ) != 0
                    {
                        continue;
                    }
                    let prefab =
                        read_string_field(item, offsets::proto::persistent::instance::PREFAB_NAME)
                            .unwrap_or_default();
                    let obj_name = read_unity_object_name(item).unwrap_or_default();
                    if predicate(&prefab) || predicate(&obj_name) {
                        return Some(item);
                    }
                }
            }
        }
        None
    }
}

/// Find a scripted Remote Controller (`dru_larus_1` / `tape_player_robert_on_sirens`) held in
/// `local_char`'s right or left hand (`#447`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn find_held_remote_controller(
    local_char: *mut Il2CppObject,
) -> Option<*mut Il2CppObject> {
    unsafe { find_held_item_matching(local_char, is_remote_controller_prefab) }
}

/// Find a scripted Bio-Injector (`Sci-Fi Handlight` / `drive_spinning_orbit`) held in
/// `local_char`'s right or left hand (`#447`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn find_held_bio_injector(local_char: *mut Il2CppObject) -> Option<*mut Il2CppObject> {
    unsafe { find_held_item_matching(local_char, is_bio_injector_prefab) }
}

unsafe fn collect_worn_item_extensions(
    local_char: *mut Il2CppObject,
    ext_meta: TypeMeta,
) -> Vec<*mut Il2CppObject> {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return Vec::new();
        }
        let mut recursive: u8 = 1;
        let Ok(list_ptr) = METHOD_ITEM_GET_CONTENTS.call1(local_char, &mut recursive) else {
            return Vec::new();
        };
        let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) else {
            return Vec::new();
        };
        let target_cls = resolve_class(ext_meta).ok();
        let mut seen: HashSet<usize> = HashSet::new();
        let mut found = Vec::new();
        for &item in list.as_slice() {
            if !is_unity_object_alive(item) {
                continue;
            }
            // Scan `Item.extensions (+0x438)` directly in case attachment forms were reparented (`#547`).
            if let Some(cls) = target_cls {
                let exts_ptr: *mut Il2CppObject = read_field(item, OFFSET_ITEM_EXTENSIONS);
                if let Some(exts) = Il2CppList::<*mut Il2CppObject>::from_raw(exts_ptr) {
                    for &ext in exts.as_slice() {
                        if is_unity_object_alive(ext)
                            && (*ext).klass == cls
                            && seen.insert(ext as usize)
                        {
                            found.push(ext);
                        }
                    }
                }
            }
            if let Some(item_go) = Component::game_object(item) {
                for comp in GameObject::get_components_in_children(item_go, ext_meta, true) {
                    if is_unity_object_alive(comp) && seen.insert(comp as usize) {
                        found.push(comp);
                    }
                }
            }
        }
        found
    }
}

unsafe fn get_or_update_egg_baseline(
    egg: *mut Il2CppObject,
    new_mult: Option<f32>,
) -> (f32, f32, f32) {
    unsafe {
        let key = egg as usize;
        let mut map = egg_stim_baselines()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(key).or_insert_with(|| {
            let orig_inf: f32 = read_field(egg, OFFSET_ITEM_EGG_STIM_INFLATED);
            let orig_def: f32 = read_field(egg, OFFSET_ITEM_EGG_STIM_DEFLATED);
            (orig_inf, orig_def, DEFAULT_VIBE_STIM_MULTIPLIER)
        });
        if let Some(m) = new_mult {
            entry.2 = if m.is_finite() {
                m.clamp(MIN_VIBE_STIM_MULTIPLIER, MAX_VIBE_STIM_MULTIPLIER)
            } else {
                DEFAULT_VIBE_STIM_MULTIPLIER
            };
        }
        *entry
    }
}

unsafe fn ensure_egg_active_stimulation_fields(egg: *mut Il2CppObject, mult_override: Option<f32>) {
    unsafe {
        let (orig_inf, orig_def, mult) = get_or_update_egg_baseline(egg, mult_override);
        let (new_inf, new_def, pitch_safe_strength) =
            compute_vibe_egg_params(orig_inf, orig_def, mult);

        write_value_field::<f32>(egg, OFFSET_ITEM_EGG_STIM_INFLATED, new_inf);
        write_value_field::<f32>(egg, OFFSET_ITEM_EGG_STIM_DEFLATED, new_def);
        write_value_field::<f32>(egg, OFFSET_ITEM_EGG_VIBRATE_TIME, 0.0);

        let cur_master: f32 = read_field(egg, OFFSET_ITEM_EGG_VIBRATE_MASTER_FACTOR);
        if !cur_master.is_finite() || cur_master < 0.99 {
            write_value_field::<f32>(egg, OFFSET_ITEM_EGG_VIBRATE_MASTER_FACTOR, 1.0);
        }
        let cur_max_pleasure: f32 = read_field(egg, OFFSET_ITEM_EGG_MAX_PLEASURE);
        if !cur_max_pleasure.is_finite() || cur_max_pleasure < 10.0 {
            write_value_field::<f32>(egg, OFFSET_ITEM_EGG_MAX_PLEASURE, 10.0);
        }
        if mult_override.is_some() {
            write_value_field::<f32>(
                egg,
                OFFSET_ITEM_EGG_VIBRATE_SPEED_FACTOR,
                pitch_safe_strength,
            );
            write_value_field::<f32>(
                egg,
                OFFSET_ITEM_EGG_VIBRATE_STRENGTH_FACTOR,
                pitch_safe_strength,
            );
        } else {
            let cur_strength: f32 = read_field(egg, OFFSET_ITEM_EGG_VIBRATE_STRENGTH_FACTOR);
            if !cur_strength.is_finite() || cur_strength < 0.99 {
                write_value_field::<f32>(egg, OFFSET_ITEM_EGG_VIBRATE_STRENGTH_FACTOR, 1.0);
            }
        }
    }
}

/// Execute a remote [`VibeCommand`] on every worn `Proto.ItemEgg` (`egg1`) on `local_char` (`#447`/`#548`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn apply_local_vibe_command(local_char: *mut Il2CppObject, cmd: VibeCommand) -> bool {
    unsafe {
        let eggs = collect_worn_item_extensions(local_char, TYPE_ITEM_EGG);
        if eggs.is_empty() {
            return false;
        }
        let mut applied = false;
        for egg in eggs {
            match cmd {
                VibeCommand::Pattern(idx) => {
                    let patterns_ptr: *mut Il2CppObject = read_field(egg, OFFSET_ITEM_EGG_PATTERNS);
                    let count = Il2CppArray::<*mut Il2CppObject>::from_raw(patterns_ptr)
                        .map_or(0, |a| a.len());
                    let mut clamped = clamp_vibe_pattern_index(idx, count);
                    if METHOD_ITEM_EGG_SET_VIBRATION_PATTERN
                        .call1(egg, &mut clamped)
                        .is_ok()
                    {
                        if clamped >= 0 {
                            ensure_egg_active_stimulation_fields(egg, None);
                        }
                        applied = true;
                    }
                }
                VibeCommand::Inflate(inflate) => {
                    let mut infl_flag: u8 = u8::from(inflate);
                    let mut real_flag: u8 = 1;
                    if METHOD_ITEM_EGG_INFLATE
                        .call2(egg, &mut infl_flag, &mut real_flag)
                        .is_ok()
                    {
                        applied = true;
                    }
                }
                VibeCommand::Strength(factor) => {
                    ensure_egg_active_stimulation_fields(egg, Some(factor));
                    applied = true;
                }
            }
        }
        if applied {
            log_info_host(
                "mp-avatar",
                format!(
                    "applied remote VibeCommand::{cmd:?} on char=0x{:X}",
                    local_char as usize
                ),
            );
        }
        applied
    }
}

unsafe fn extract_zapper_audio_clip(
    zapper: *mut Il2CppObject,
    power: f32,
) -> Option<(*mut Il2CppObject, f32, f32)> {
    unsafe {
        let mut best_sound: *mut Il2CppObject = core::ptr::null_mut();
        let mut best_min_power: f32 = -1.0;
        let mut fallback_sound: *mut Il2CppObject = core::ptr::null_mut();

        for list_off in [
            OFFSET_ITEM_ZAPPER_SHORT_EFFECTS,
            OFFSET_ITEM_ZAPPER_LONG_EFFECTS,
        ] {
            let list_ptr: *mut Il2CppObject = read_field(zapper, list_off);
            let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) else {
                continue;
            };
            for &effect in list.as_slice() {
                if effect.is_null() {
                    continue;
                }
                let sound: *mut Il2CppObject = read_field(effect, OFFSET_ZAP_EFFECT_SOUND);
                if !is_unity_object_alive(sound) {
                    continue;
                }
                if fallback_sound.is_null() {
                    fallback_sound = sound;
                }
                let min_p: f32 = read_field(effect, OFFSET_ZAP_EFFECT_MIN_POWER);
                if min_p.is_finite() && min_p <= power + 1e-4 && min_p >= best_min_power {
                    best_min_power = min_p;
                    best_sound = sound;
                }
            }
        }
        let sound = if is_unity_object_alive(best_sound) {
            best_sound
        } else if is_unity_object_alive(fallback_sound) {
            fallback_sound
        } else {
            return None;
        };

        let clips_ptr: *mut Il2CppObject = read_field(sound, OFFSET_SOUND_TEMPLATE_CLIPS);
        let clips = Il2CppList::<*mut Il2CppObject>::from_raw(clips_ptr)?;
        let live_clips: Vec<*mut Il2CppObject> = clips
            .as_slice()
            .iter()
            .copied()
            .filter(|&c| is_unity_object_alive(c))
            .collect();
        if live_clips.is_empty() {
            return None;
        }
        let clip = live_clips[next_sound_clip_index(live_clips.len())];
        let pitch_min: f32 = read_field(sound, OFFSET_SOUND_TEMPLATE_PITCH_RANGE);
        let pitch_max: f32 = read_field(sound, OFFSET_SOUND_TEMPLATE_PITCH_RANGE + 4);
        let vol_min: f32 = read_field(sound, OFFSET_SOUND_TEMPLATE_VOLUME_RANGE);
        let vol_max: f32 = read_field(sound, OFFSET_SOUND_TEMPLATE_VOLUME_RANGE + 4);
        let pitch = if pitch_min.is_finite() && pitch_max.is_finite() && pitch_max > 0.0 {
            (pitch_min + pitch_max) * 0.5
        } else {
            1.0
        };
        let vol = if vol_min.is_finite() && vol_max.is_finite() && vol_max > 0.0 {
            ((vol_min + vol_max) * 0.5 * power.clamp(0.35, 1.0)).clamp(0.25, 1.0)
        } else {
            power.clamp(0.4, 1.0)
        };
        Some((clip, vol, pitch))
    }
}

unsafe fn play_zapper_sfx_on_character(
    target_char: *mut Il2CppObject,
    local_char_for_alias_guard: *mut Il2CppObject,
    zapper: *mut Il2CppObject,
    power: f32,
) -> bool {
    unsafe {
        let Some((clip, vol, pitch)) = extract_zapper_audio_clip(zapper, power) else {
            return false;
        };
        let target_src: *mut Il2CppObject =
            read_field(target_char, OFFSET_CHARACTER_AUDIO_SOURCE_BODY);
        let alias_src: *mut Il2CppObject = if is_unity_object_alive(local_char_for_alias_guard) {
            read_field(
                local_char_for_alias_guard,
                OFFSET_CHARACTER_AUDIO_SOURCE_BODY,
            )
        } else {
            core::ptr::null_mut()
        };
        play_clip_on_audio_source(target_src, alias_src, clip, vol, pitch)
    }
}

/// Execute a remote [`ShockCommand`] on every worn `Proto.ItemZapper` (`zapper` /
/// `electro_nipple_clamps`) on `local_char` (`#447`/`#547`/`#548`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn apply_local_shock_command(local_char: *mut Il2CppObject, cmd: ShockCommand) -> bool {
    unsafe {
        let zappers = collect_worn_item_extensions(local_char, TYPE_ITEM_ZAPPER);
        if zappers.is_empty() {
            log_warn_host(
                "mp-avatar",
                format!(
                    "apply_local_shock_command: no worn ItemZapper found on char=0x{:X} for {cmd:?}",
                    local_char as usize
                ),
            );
            return false;
        }
        let mut applied = false;
        for zapper in zappers {
            match cmd {
                ShockCommand::Zap { power, duration } => {
                    let mut p = if power.is_finite() {
                        power.clamp(0.1, 1.0)
                    } else {
                        0.5
                    };
                    let active_and_enabled = METHOD_BEHAVIOUR_IS_ACTIVE_AND_ENABLED_DEV
                        .call0_unbox::<u8>(zapper)
                        .is_ok_and(|v| v != 0);
                    let long_ptr: *mut Il2CppObject =
                        read_field(zapper, OFFSET_ITEM_ZAPPER_LONG_EFFECTS);
                    let has_long_effects = Il2CppList::<*mut Il2CppObject>::from_raw(long_ptr)
                        .is_some_and(|l| !l.as_slice().is_empty());
                    let mut d = resolve_zapper_effective_duration(
                        duration,
                        active_and_enabled,
                        has_long_effects,
                    );
                    match METHOD_ITEM_ZAPPER_ZAP.call2(zapper, &mut p, &mut d) {
                        Ok(_) => applied = true,
                        Err(err) => log_warn_host(
                            "mp-avatar",
                            format!(
                                "ItemZapper::Zap(p={p:.2}, d={d:.2}) failed on char=0x{:X}: {err}",
                                local_char as usize
                            ),
                        ),
                    }
                    let zap_src: *mut Il2CppObject =
                        read_field(zapper, OFFSET_ITEM_ZAPPER_AUDIO_SOURCE);
                    let zap_src_active = is_unity_object_alive(zap_src)
                        && METHOD_BEHAVIOUR_IS_ACTIVE_AND_ENABLED_DEV
                            .call0_unbox::<u8>(zap_src)
                            .is_ok_and(|v| v != 0);
                    if !zap_src_active
                        && play_zapper_sfx_on_character(
                            local_char,
                            core::ptr::null_mut(),
                            zapper,
                            p,
                        )
                    {
                        applied = true;
                    }
                }
                ShockCommand::Stop => match METHOD_ITEM_ZAPPER_STOP_ZAP.call0(zapper) {
                    Ok(_) => applied = true,
                    Err(err) => log_warn_host(
                        "mp-avatar",
                        format!(
                            "ItemZapper::StopZap failed on char=0x{:X}: {err}",
                            local_char as usize
                        ),
                    ),
                },
            }
        }
        if applied {
            log_info_host(
                "mp-avatar",
                format!(
                    "applied remote ShockCommand::{cmd:?} on localChar=0x{:X}",
                    local_char as usize
                ),
            );
        }
        applied
    }
}

/// Mirror a Vibe or Shock [`DeviceControlKind`] onto a remote peer's cloned dummy `clone_char`
/// so bystanders and the remote controller holder hear 3D spatial `ItemEgg` buzz / `ItemZapper`
/// zap SFX (`#491`/`#547`/`#548`). Never runs on `local_char`, never invokes `ItemZapper::Zap`
/// on dummy clones (avoids `UpdateMuscleValues` NRE), and suppresses outbound sync hooks.
///
/// # Safety
/// Must be called on the Unity main thread with a live `clone_char` distinct from `local_char`.
pub unsafe fn apply_remote_device_command_on_clone(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    cmd: &DeviceControlKind,
) -> bool {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return false;
        }
        let _items_guard = SuppressGuard::enter(SuppressCategory::Items);
        let _speech_guard = SuppressGuard::enter(SuppressCategory::Speech);
        match cmd {
            DeviceControlKind::Vibe(vibe_cmd) => apply_local_vibe_command(clone_char, *vibe_cmd),
            DeviceControlKind::Shock(ShockCommand::Zap { power, .. }) => {
                let zappers = collect_worn_item_extensions(clone_char, TYPE_ITEM_ZAPPER);
                let p = if power.is_finite() {
                    power.clamp(0.1, 1.0)
                } else {
                    0.5
                };
                let mut played = false;
                for zapper in zappers {
                    if play_zapper_sfx_on_character(clone_char, local_char, zapper, p) {
                        played = true;
                    }
                }
                played
            }
            DeviceControlKind::Shock(ShockCommand::Stop) => true,
            _ => false,
        }
    }
}

/// Active timed Bio-Injector effect timers on `localChar` (`#447`).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ActiveInjectorEffects {
    pub sedative_remaining_secs: f32,
    pub aphrodisiac_remaining_secs: f32,
    pub skin_shine_accum_secs: f32,
}

/// Pure per-tick physiological deltas emitted by [`ActiveInjectorEffects::step`].
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct InjectorTickOutput {
    pub stamina_delta: f32,
    pub focus_delta: f32,
    pub stimulate_amount: f32,
    pub sweat_delta: f32,
    pub update_skin_shine: bool,
}

impl ActiveInjectorEffects {
    pub const fn new() -> Self {
        Self {
            sedative_remaining_secs: 0.0,
            aphrodisiac_remaining_secs: 0.0,
            skin_shine_accum_secs: 0.0,
        }
    }

    pub fn is_active(&self) -> bool {
        self.sedative_remaining_secs > 0.0 || self.aphrodisiac_remaining_secs > 0.0
    }

    pub fn trigger(&mut self, mode: InjectorMode) {
        match mode {
            InjectorMode::Sedative => {
                self.sedative_remaining_secs = SEDATIVE_DURATION_SECS;
            }
            InjectorMode::Stimulant => {
                self.sedative_remaining_secs = 0.0;
            }
            InjectorMode::Aphrodisiac => {
                self.aphrodisiac_remaining_secs = APHRODISIAC_DURATION_SECS;
                self.skin_shine_accum_secs = 0.0;
            }
        }
    }

    pub fn clear(&mut self) {
        *self = Self::new();
    }

    /// Advance active Sedative / Aphrodisiac timers by `dt_secs` and return exact deltas to apply.
    pub fn step(&mut self, dt_secs: f32) -> InjectorTickOutput {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return InjectorTickOutput::default();
        }
        let dt = dt_secs.clamp(0.0, 0.25);
        let mut out = InjectorTickOutput::default();

        if self.sedative_remaining_secs > 0.0 {
            let step_dt = dt.min(self.sedative_remaining_secs);
            self.sedative_remaining_secs = (self.sedative_remaining_secs - step_dt).max(0.0);
            out.stamina_delta = SEDATIVE_STAMINA_RATE * step_dt;
            out.focus_delta = SEDATIVE_FOCUS_RATE * step_dt;
        }

        if self.aphrodisiac_remaining_secs > 0.0 {
            let step_dt = dt.min(self.aphrodisiac_remaining_secs);
            self.aphrodisiac_remaining_secs = (self.aphrodisiac_remaining_secs - step_dt).max(0.0);
            out.stimulate_amount = APHRODISIAC_STIMULATE_RATE * step_dt;
            out.sweat_delta = APHRODISIAC_SWEAT_RATE * step_dt;
            self.skin_shine_accum_secs += step_dt;
            if self.skin_shine_accum_secs >= INJECTOR_SKIN_SHINE_INTERVAL_SECS
                || self.aphrodisiac_remaining_secs <= 0.0
            {
                self.skin_shine_accum_secs = 0.0;
                out.update_skin_shine = true;
            }
        }
        out
    }
}

static ACTIVE_INJECTOR_EFFECTS: Mutex<ActiveInjectorEffects> =
    Mutex::new(ActiveInjectorEffects::new());

/// Clear all active Bio-Injector effect timers (call on disconnect or full scene reload).
pub fn clear_local_injector_effects() {
    ACTIVE_INJECTOR_EFFECTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

unsafe fn invoke_trait_modify(trait_ptr: *mut Il2CppObject, mut amount: f32, mut limit: f32) {
    unsafe {
        if trait_ptr.is_null() {
            return;
        }
        let _ = METHOD_TRAIT_MODIFY
            .invoke_managed_instance(trait_ptr, &mut il2cpp_args![&mut amount, &mut limit]);
    }
}

unsafe fn invoke_trait_set_value(trait_ptr: *mut Il2CppObject, mut value: f32) {
    unsafe {
        if trait_ptr.is_null() {
            return;
        }
        let _ = METHOD_TRAIT_SET_VALUE
            .invoke_managed_instance(trait_ptr, &mut il2cpp_args![&mut value]);
    }
}

/// Apply an incoming Bio-Injector mode onto `local_char` (`#447`):
/// - `Sedative`: arms 18s stamina + focus drain ramp (naturally triggering knockout at `focus <= 0`).
/// - `Stimulant`: immediately clears any active Sedative, wakes from unconscious (`focus >= 0.80`),
///   and restores `stamina = 1.0`, `comfort = 1.0`.
/// - `Aphrodisiac`: arms 90s gradual stimulation + sweat/skin-shine ramp.
///
/// # Safety
/// Unity main thread only.
pub unsafe fn apply_local_injector_effect(
    local_char: *mut Il2CppObject,
    mode: InjectorMode,
) -> bool {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return false;
        }
        {
            let mut st = ACTIVE_INJECTOR_EFFECTS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.trigger(mode);
        }

        if mode == InjectorMode::Stimulant {
            let model: *mut Il2CppObject =
                read_field(local_char, offsets::proto::character::instance::MODEL);
            if is_unity_object_alive(model) {
                let focus: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_FOCUS);
                if !focus.is_null() {
                    let cur: f32 = read_field(focus, OFFSET_TRAIT_VALUE);
                    let target = if cur.is_finite() { cur.max(0.80) } else { 0.80 };
                    invoke_trait_set_value(focus, target);
                }
                let stamina: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_STAMINA);
                invoke_trait_set_value(stamina, 1.0);
                let comfort: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_COMFORT);
                invoke_trait_set_value(comfort, 1.0);
            }
        }

        log_info_host(
            "mp-avatar",
            format!(
                "applied Bio-Injector mode={mode:?} on localChar=0x{:X}",
                local_char as usize
            ),
        );
        true
    }
}

/// Tick any active Sedative / Aphrodisiac Bio-Injector ramps on `local_char` once per Unity frame.
///
/// # Safety
/// Unity main thread only.
pub unsafe fn tick_local_injector_effects(local_char: *mut Il2CppObject, dt_secs: f32) -> bool {
    unsafe {
        let out = {
            let mut st = ACTIVE_INJECTOR_EFFECTS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !st.is_active() {
                return false;
            }
            st.step(dt_secs)
        };
        if !is_unity_object_alive(local_char) {
            return false;
        }
        let model: *mut Il2CppObject =
            read_field(local_char, offsets::proto::character::instance::MODEL);
        if !is_unity_object_alive(model) {
            return false;
        }

        if out.stamina_delta != 0.0 {
            let stamina: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_STAMINA);
            invoke_trait_modify(stamina, out.stamina_delta, 0.0);
        }
        if out.focus_delta != 0.0 {
            let focus: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_FOCUS);
            invoke_trait_modify(focus, out.focus_delta, SEDATIVE_FOCUS_LIMIT);
        }
        if out.stimulate_amount > 0.0 {
            let mut amt = out.stimulate_amount;
            let mut max_p = APHRODISIAC_MAX_PLEASURE;
            let _ = METHOD_MODEL_STIMULATE.call2(model, &mut amt, &mut max_p);
        }
        if out.sweat_delta > 0.0 {
            let sweat: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_SWEAT);
            invoke_trait_modify(sweat, out.sweat_delta, APHRODISIAC_SWEAT_LIMIT);
        }
        if out.update_skin_shine {
            let _ = METHOD_CHAR_UPDATE_SKIN_SHINE_DEV.call0(local_char);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn devices_prefabs_rvas_vibe_clamping_and_injector_ramps() {
        assert_eq!(TYPE_ITEM_EGG.typedef_index, 2268);
        assert_eq!(TYPE_ITEM_ZAPPER.typedef_index, 2295);
        assert_eq!(TYPE_PROTO_TRAIT.typedef_index, 2783);
        assert_eq!(OFFSET_ITEM_EXTENSIONS, 0x438);
        assert_eq!(OFFSET_ITEM_EGG_VIBRATE_SPEED_FACTOR, 0x68);
        assert_eq!(OFFSET_ITEM_EGG_VIBRATE_STRENGTH_FACTOR, 0x6C);
        assert_eq!(OFFSET_ITEM_EGG_VIBRATE_TIME, 0x70);
        assert_eq!(OFFSET_ITEM_EGG_STIM_INFLATED, 0x74);
        assert_eq!(OFFSET_ITEM_EGG_STIM_DEFLATED, 0x78);
        assert_eq!(OFFSET_ITEM_EGG_MAX_PLEASURE, 0xBC);
        assert_eq!(OFFSET_ITEM_EGG_PATTERNS, 0xC8);
        assert_eq!(OFFSET_ITEM_EGG_VIBRATE_MASTER_FACTOR, 0xD0);
        assert_eq!(OFFSET_ITEM_ZAPPER_SHORT_EFFECTS, 0x60);
        assert_eq!(OFFSET_ITEM_ZAPPER_LONG_EFFECTS, 0x68);
        assert_eq!(OFFSET_ITEM_ZAPPER_AUDIO_SOURCE, 0x70);

        // `#548`: 4x default vibe scaling with 0.25 base floor & pitch-safe 0.8..=1.35 strength.
        let (inf4, def4, str4) = compute_vibe_egg_params(0.5, 0.1, DEFAULT_VIBE_STIM_MULTIPLIER);
        assert!((inf4 - 2.0).abs() < 1e-5);
        assert!((def4 - 1.0).abs() < 1e-5); // 0.1 clamped up to 0.25 base * 4.0
        assert!((0.8..=1.35).contains(&str4));
        let (inf8, _, str8) = compute_vibe_egg_params(1.0, 1.0, 20.0);
        assert!((inf8 - 8.0).abs() < 1e-5);
        assert!((str8 - 1.35).abs() < 1e-5);

        // `#547`/`#548`: disabled worn ItemZapper or empty longZapEffects forces synchronous 0.0.
        assert_eq!(resolve_zapper_effective_duration(1.0, false, true), 0.0);
        assert_eq!(resolve_zapper_effective_duration(1.0, true, false), 0.0);
        assert!((resolve_zapper_effective_duration(1.5, true, true) - 1.5).abs() < 1e-5);
        assert!((resolve_zapper_effective_duration(9.0, true, true) - 4.0).abs() < 1e-5);
        assert_eq!(RVA_ITEM_GET_CONTENTS, 0x7E5740);
        assert_eq!(RVA_ITEM_EGG_SET_VIBRATION_PATTERN, 0x8105F0);
        assert_eq!(RVA_ITEM_EGG_INFLATE, 0x80F8D0);
        assert_eq!(RVA_ITEM_ZAPPER_ZAP, 0x84BEA0);
        assert_eq!(RVA_ITEM_ZAPPER_STOP_ZAP, 0x84BCD0);
        assert_eq!(RVA_TRAIT_MODIFY, 0x8F8780);
        assert_eq!(RVA_TRAIT_SET_VALUE, 0x8F8E80);
        assert_eq!(RVA_CHARACTER_MODEL_STIMULATE, 0x77CB70);

        // Prefab detection (case-insensitive + `(Clone)` stripping).
        assert!(is_remote_controller_prefab("dru_larus_1"));
        assert!(is_remote_controller_prefab("DRU_LARUS_1(Clone)"));
        assert!(is_remote_controller_prefab("tape_player_robert_on_sirens"));
        assert!(!is_remote_controller_prefab("Sci-Fi Handlight"));

        assert!(is_bio_injector_prefab("Sci-Fi Handlight"));
        assert!(is_bio_injector_prefab("sci-fi handlight(Clone)"));
        assert!(is_bio_injector_prefab("drive_spinning_orbit"));
        assert!(!is_bio_injector_prefab("dru_larus_1"));

        // Vibe pattern clamping (`-1` is OFF, upper bound clamps to `len - 1`).
        assert_eq!(clamp_vibe_pattern_index(-1, 4), -1);
        assert_eq!(clamp_vibe_pattern_index(-5, 4), -1);
        assert_eq!(clamp_vibe_pattern_index(0, 0), -1);
        assert_eq!(clamp_vibe_pattern_index(0, 3), 0);
        assert_eq!(clamp_vibe_pattern_index(2, 3), 2);
        assert_eq!(clamp_vibe_pattern_index(9, 3), 2);

        // Injector ramp math & Stimulant cancelling Sedative.
        let mut fx = ActiveInjectorEffects::new();
        assert!(!fx.is_active());
        fx.trigger(InjectorMode::Sedative);
        assert!(fx.is_active());
        let s1 = fx.step(0.2);
        assert!(s1.stamina_delta < 0.0 && s1.focus_delta < 0.0);
        assert_eq!(s1.stimulate_amount, 0.0);

        fx.trigger(InjectorMode::Stimulant);
        assert!(!fx.is_active());

        fx.trigger(InjectorMode::Aphrodisiac);
        let mut shine_fired = false;
        for _ in 0..8 {
            let o = fx.step(0.25);
            assert!(o.stimulate_amount > 0.0 && o.sweat_delta > 0.0);
            if o.update_skin_shine {
                shine_fired = true;
            }
        }
        assert!(shine_fired);
        fx.clear();
        assert!(!fx.is_active());
    }
}
