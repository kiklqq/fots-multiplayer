//! Scripted Co-Op RP Devices (`#438` / `#447` / `#575`):
//! - F9 Remote Control (`F9 -> Multiplayer -> Players`, remote peers only, no physical handheld
//!   item required) driving worn `Proto.ItemEgg` (`egg1`) vibration/inflation and `Proto.ItemZapper`
//!   (`zapper` / `electro_nipple_clamps`) electric shocks on the target's real `localChar`, with
//!   clean unequip detection & silencing.
//! - Handheld Bio-Injector (`Sci-Fi Handlight` / `drive_spinning_orbit`) applying timed
//!   Sedative, instant Stimulant, and timed Aphrodisiac effects on the target's real `localChar`.
//!
//! Safety invariants:
//! - `Proto.Trait` is a pure managed class (not `UnityEngine.Object`), so `Trait::Modify`
//!   (`0x8F8780`) and `Trait::set_Value` (`0x8F8E80`) use `invoke_managed_instance`.
//! - Every RVA used here is verified non-ICF (`count=1`) in `dump.cs`.

use crate::avatar::clone_traits::RVA_BEHAVIOUR_GET_IS_ACTIVE_AND_ENABLED;
pub use crate::avatar::injector::{
    APHRODISIAC_DURATION_SECS, APHRODISIAC_MAX_PLEASURE, APHRODISIAC_STIMULATE_RATE,
    APHRODISIAC_SWEAT_LIMIT, APHRODISIAC_SWEAT_RATE, ActiveInjectorEffects, ActiveLocalShockTimer,
    EggShockDeltas, INJECTOR_SKIN_SHINE_INTERVAL_SECS, InjectorTickOutput,
    RVA_CHARACTER_MODEL_STIMULATE, RVA_CHARACTER_PLAY_DAMAGE_COMMENT,
    RVA_CHARACTER_PLAY_DAMAGE_SOUND, RVA_CHARACTER_START_BODY_EXPRESSION,
    RVA_CHARACTER_STOP_BODY_EXPRESSION, RVA_TRAIT_MODIFY, RVA_TRAIT_SET_VALUE,
    SEDATIVE_DURATION_SECS, SEDATIVE_FOCUS_LIMIT, SEDATIVE_FOCUS_RATE, SEDATIVE_STAMINA_RATE,
    ShockTickOutput, TYPE_PROTO_TRAIT, apply_local_injector_effect, clear_local_injector_effects,
    clear_local_shock_effects, compute_egg_shock_deltas, is_shockable_electro_item_name,
    tick_local_injector_effects, tick_local_shock_effects,
};
use crate::avatar::injector::{
    apply_egg_shock_on_local_char, find_any_loaded_zapper_for_sfx, invoke_zapper_damage_tick,
    register_active_local_shock, remove_active_local_shock_ptr,
};
use crate::avatar::reactions::{
    OFFSET_CHARACTER_AUDIO_SOURCE_BODY, OFFSET_SOUND_TEMPLATE_CLIPS,
    OFFSET_SOUND_TEMPLATE_PITCH_RANGE, OFFSET_SOUND_TEMPLATE_VOLUME_RANGE, RVA_AUDIO_SOURCE_STOP,
    next_sound_clip_index, play_clip_on_audio_source,
};
use crate::avatar::skin::strip_clone_suffix;
use crate::game_sync::hooks_anim::{
    OFFSET_CHARACTER_OP_LEFT_HAND, OFFSET_CHARACTER_OP_RIGHT_HAND,
    RVA_CHARACTER_GET_ITEMS_ON_OPERATOR,
};
use crate::plugin::{log_info_host, log_warn_host};
use crate::protocol::{DeviceControlKind, ShockCommand, VibeCommand};
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::ffi::c_void;
use fots_modloader_il2cpp::Il2CppObject;
use fots_modloader_sdk::generated::{TypeMeta, offsets, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, Il2CppArray, Il2CppList, read_field, read_string_field, resolve_class,
    unbox_value, write_value_field,
};
use fots_modloader_sdk::unity::{
    Component, GameObject, is_unity_object_alive, read_unity_object_name,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

/// Lowercase ActionWheel command identifiers for Wave 2 Bio-Injector ops (`#447`, `#575`).
pub const MP_CMD_INJECT_SEDATIVE: &str = "mp_inject_sedative";
pub const MP_CMD_INJECT_STIMULANT: &str = "mp_inject_stimulant";
pub const MP_CMD_INJECT_APHRODISIAC: &str = "mp_inject_aphrodisiac";

pub const LABEL_MP_INJECT_SEDATIVE: &str = "Inject Sedative";
pub const LABEL_MP_INJECT_STIMULANT: &str = "Inject Stimulant";
pub const LABEL_MP_INJECT_APHRODISIAC: &str = "Inject Aphrodisiac";

pub const PRIORITY_MP_INJECT_SEDATIVE: i32 = 16;
pub const PRIORITY_MP_INJECT_STIMULANT: i32 = 15;
pub const PRIORITY_MP_INJECT_APHRODISIAC: i32 = 14;

/// Verified `Proto.ItemEgg`, `Proto.ItemZapper`, and `Proto.Trait` metadata (`dump.cs`).
pub const TYPE_ITEM_EXTENSION: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "ItemExtension",
    typedef_index: 2260,
};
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
const TYPE_UNITY_AUDIO_SOURCE_DEV: TypeMeta = TypeMeta {
    assembly: "UnityEngine.AudioModule.dll",
    namespace: "UnityEngine",
    name: "AudioSource",
    typedef_index: 0,
};

/// Verified `Proto.ItemEgg`, `Proto.Item`, `Proto.Attachment`, `Proto.ItemExtension`, and
/// `Proto.ItemZapper` instance field offsets (`dump.cs`).
pub const OFFSET_ITEM_CURRENT_LOCATION: usize = 0x418;
pub const ITEM_LOCATION_WORN: i32 = 1;
pub const OFFSET_ITEM_EXTENSIONS: usize = 0x438;
pub const OFFSET_ITEM_ATTACHMENT: usize = 0x440;
pub const OFFSET_ATTACHMENT_ACTIVE: usize = 0x10;
pub const OFFSET_ATTACHMENT_FORMS: usize = 0x38;
pub const OFFSET_ITEM_EXTENSION_ITEM: usize = 0x30;
pub const OFFSET_ITEM_EGG_AUDIO_SOURCE_VIBRATE: usize = 0x50;
pub const OFFSET_ITEM_EGG_VIBRATE_SPEED_FACTOR: usize = 0x68;
pub const OFFSET_ITEM_EGG_VIBRATE_STRENGTH_FACTOR: usize = 0x6C;
pub const OFFSET_ITEM_EGG_VIBRATE_TIME: usize = 0x70;
pub const OFFSET_ITEM_EGG_STIM_INFLATED: usize = 0x74;
pub const OFFSET_ITEM_EGG_STIM_DEFLATED: usize = 0x78;
pub const OFFSET_ITEM_EGG_CURRENT_VIBRATION_INDEX: usize = 0x80;
pub const OFFSET_ITEM_EGG_MAX_PLEASURE: usize = 0xBC;
pub const OFFSET_ITEM_EGG_PATTERNS: usize = 0xC8;
pub const OFFSET_ITEM_EGG_VIBRATE_MASTER_FACTOR: usize = 0xD0;
pub const OFFSET_ITEM_ZAPPER_SHORT_EFFECTS: usize = 0x60;
pub const OFFSET_ITEM_ZAPPER_LONG_EFFECTS: usize = 0x68;
pub const OFFSET_ITEM_ZAPPER_AUDIO_SOURCE: usize = 0x70;
pub const OFFSET_ITEM_ZAPPER_PERIOD: usize = 0x78;
pub const OFFSET_ITEM_ZAPPER_IS_ZAPPING: usize = 0xE0;
pub const OFFSET_ZAP_EFFECT_SOUND: usize = 0x18;
pub const OFFSET_ZAP_EFFECT_MIN_POWER: usize = 0x2C;

/// Remote Vibe stimulation multiplier bounds (`#548`: default 4x stronger without pitch distortion).
pub const DEFAULT_VIBE_STIM_MULTIPLIER: f32 = 4.0;
pub const MIN_VIBE_STIM_MULTIPLIER: f32 = 0.5;
pub const MAX_VIBE_STIM_MULTIPLIER: f32 = 8.0;
pub const MIN_VIBE_BASE_STIM: f32 = 0.25;

/// Verified non-ICF (`count=1`) RVAs for Wave 2 device & injector execution (`#438`, `#575`, `#581`).
pub const RVA_ITEM_GET_CONTENTS: usize = 0x7E5740;
pub const RVA_ITEM_IS_WORN: usize = 0x7E94C0;
pub const RVA_ITEM_REGISTER: usize = 0x7EF310;
pub const RVA_ITEM_EXTENSION_GET_WEARER: usize = 0x810D20;
pub const RVA_ITEM_EGG_SET_VIBRATION_PATTERN: usize = 0x8105F0;
pub const RVA_ITEM_EGG_INFLATE: usize = 0x80F8D0;
pub const RVA_ITEM_ZAPPER_GET_EFFECT: usize = 0x84AD80;
pub const RVA_ITEM_ZAPPER_DAMAGE: usize = 0x84A950;
pub const RVA_ITEM_ZAPPER_ZAP: usize = 0x84BEA0;
pub const RVA_ITEM_ZAPPER_STOP_ZAP: usize = 0x84BCD0;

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
static METHOD_ITEM_IS_WORN: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"IsWorn\0",
    1,
    RVA_ITEM_IS_WORN,
    "Proto.Item::IsWorn(Character)",
);
static METHOD_ITEM_REGISTER: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"Register\0",
    1,
    RVA_ITEM_REGISTER,
    "Proto.Item::Register(ItemExtension)",
);
static METHOD_ITEM_EXT_GET_WEARER: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_ITEM_EXTENSION,
    b"GetWearer\0",
    0,
    RVA_ITEM_EXTENSION_GET_WEARER,
    "Proto.ItemExtension::GetWearer",
);
static METHOD_AUDIO_SOURCE_STOP_DEV: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_AUDIO_SOURCE_DEV,
    b"Stop\0",
    0,
    RVA_AUDIO_SOURCE_STOP,
    "UnityEngine.AudioSource::Stop",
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
pub(crate) static METHOD_ITEM_ZAPPER_GET_EFFECT: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_ITEM_ZAPPER,
    b"GetEffect\0",
    2,
    RVA_ITEM_ZAPPER_GET_EFFECT,
    "Proto.ItemZapper::GetEffect",
);
pub(crate) static METHOD_ITEM_ZAPPER_DAMAGE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_ITEM_ZAPPER,
    b"Damage\0",
    4,
    RVA_ITEM_ZAPPER_DAMAGE,
    "Proto.ItemZapper::Damage",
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

/// Pure decision for `VibeCommand::Strength(factor)` (`#577`):
/// - `factor <= 0.05` (or non-finite) -> `(turn_off = true, auto_start_pattern = None, 0.0)`.
/// - `factor > 0.05` while currently off (`current_pattern_idx < 0`) -> auto-starts pattern `0`
///   (`Pat 1`) at the clamped factor so dragging the F9 slider up from `0` activates the egg!
pub fn resolve_vibe_strength_action(
    factor: f32,
    current_pattern_idx: i32,
) -> (bool, Option<i32>, f32) {
    if !factor.is_finite() || factor <= 0.05 {
        return (true, None, 0.0);
    }
    let clamped = factor.clamp(MIN_VIBE_STIM_MULTIPLIER, MAX_VIBE_STIM_MULTIPLIER);
    let auto_start = (current_pattern_idx < 0).then_some(0);
    (false, auto_start, clamped)
}

/// Pure decision for `ItemZapper::Zap(power, duration)` effective duration (`#581`/`#583`):
/// preserves sustained `duration` (`0.2..=4.0s`) whenever `has_long_effects == true` even on
/// deactivated worn `Item` GOs (the skipped coroutine is driven by [`ActiveLocalShockTimer`]).
pub fn resolve_zapper_effective_duration(requested_duration: f32, has_long_effects: bool) -> f32 {
    if !requested_duration.is_finite() || requested_duration <= 0.0 || !has_long_effects {
        return 0.0;
    }
    requested_duration.clamp(0.2, 4.0)
}

fn normalize_device_name(name: &str) -> String {
    strip_clone_suffix(name).trim().to_ascii_lowercase()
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

/// Find a scripted Bio-Injector (`Sci-Fi Handlight` / `drive_spinning_orbit`) held in
/// `local_char`'s right or left hand (`#447`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn find_held_bio_injector(local_char: *mut Il2CppObject) -> Option<*mut Il2CppObject> {
    unsafe { find_held_item_matching(local_char, is_bio_injector_prefab) }
}

unsafe fn is_item_worn_on_character(item: *mut Il2CppObject, character: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(item)
            || !is_unity_object_alive(character)
            || read_field::<u8>(item, offsets::proto::actor::instance::MARKED_FOR_DESTROY) != 0
        {
            return false;
        }
        let mut params: [*mut c_void; 1] = [character as *mut c_void];
        if let Ok(boxed) = METHOD_ITEM_IS_WORN.invoke_instance(item, &mut params)
            && let Some(val) = unbox_value::<u8>(boxed)
        {
            return val != 0;
        }
        read_field::<i32>(item, OFFSET_ITEM_CURRENT_LOCATION) == ITEM_LOCATION_WORN
    }
}

unsafe fn ensure_item_extension_registered(item: *mut Il2CppObject, ext: *mut Il2CppObject) {
    unsafe {
        if !is_unity_object_alive(item) || !is_unity_object_alive(ext) {
            return;
        }
        let owner_item: *mut Il2CppObject = read_field(ext, OFFSET_ITEM_EXTENSION_ITEM);
        if !is_unity_object_alive(owner_item) {
            let mut params: [*mut c_void; 1] = [ext as *mut c_void];
            let _ = METHOD_ITEM_REGISTER.invoke_instance(item, &mut params);
        }
    }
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
            if !is_item_worn_on_character(item, local_char) {
                continue;
            }
            // 1. Scan `Item.extensions (+0x438)` directly in case attachment forms were reparented (`#547`).
            if let Some(cls) = target_cls {
                let exts_ptr: *mut Il2CppObject = read_field(item, OFFSET_ITEM_EXTENSIONS);
                if let Some(exts) = Il2CppList::<*mut Il2CppObject>::from_raw(exts_ptr) {
                    for &ext in exts.as_slice() {
                        if is_unity_object_alive(ext)
                            && (*ext).klass == cls
                            && seen.insert(ext as usize)
                        {
                            ensure_item_extension_registered(item, ext);
                            found.push(ext);
                        }
                    }
                }
            }
            // 2. Scan inactive/active `item.gameObject` children (catches un-started extensions, `#581`).
            if let Some(item_go) = Component::game_object(item) {
                for comp in GameObject::get_components_in_children(item_go, ext_meta, true) {
                    if is_unity_object_alive(comp) && seen.insert(comp as usize) {
                        ensure_item_extension_registered(item, comp);
                        found.push(comp);
                    }
                }
            }
            // 3. Scan `item.attachment (+0x440) -> Attachment.forms (+0x38)` reparented skeleton forms (`#581`).
            let att_ptr: *mut Il2CppObject = read_field(item, OFFSET_ITEM_ATTACHMENT);
            if !att_ptr.is_null() && read_field::<u8>(att_ptr, OFFSET_ATTACHMENT_ACTIVE) != 0 {
                let forms_ptr: *mut Il2CppObject = read_field(att_ptr, OFFSET_ATTACHMENT_FORMS);
                if let Some(forms) = Il2CppList::<*mut Il2CppObject>::from_raw(forms_ptr) {
                    for &form_tf in forms.as_slice() {
                        if is_unity_object_alive(form_tf)
                            && let Some(form_go) = Component::game_object(form_tf)
                        {
                            for comp in
                                GameObject::get_components_in_children(form_go, ext_meta, true)
                            {
                                if is_unity_object_alive(comp) && seen.insert(comp as usize) {
                                    ensure_item_extension_registered(item, comp);
                                    found.push(comp);
                                }
                            }
                        }
                    }
                }
            }
        }
        found
    }
}

/// Immediately stop vibration, zero `vibrateStrengthFactor`/`vibrateTime`, stop `audioSourceVibrate`,
/// and restore original stimulation baseline on an `ItemEgg` (`#575`).
unsafe fn force_stop_item_egg(egg: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(egg) {
            return false;
        }
        if let Some((orig_inf, orig_def, _)) = egg_stim_baselines()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(egg as usize))
        {
            if orig_inf.is_finite() {
                write_value_field::<f32>(egg, OFFSET_ITEM_EGG_STIM_INFLATED, orig_inf);
            }
            if orig_def.is_finite() {
                write_value_field::<f32>(egg, OFFSET_ITEM_EGG_STIM_DEFLATED, orig_def);
            }
        }
        let mut off_idx: i32 = -1;
        let ok = METHOD_ITEM_EGG_SET_VIBRATION_PATTERN
            .call1(egg, &mut off_idx)
            .is_ok();
        write_value_field::<f32>(egg, OFFSET_ITEM_EGG_VIBRATE_STRENGTH_FACTOR, 0.0);
        write_value_field::<f32>(egg, OFFSET_ITEM_EGG_VIBRATE_TIME, 0.0);
        let vib_src: *mut Il2CppObject = read_field(egg, OFFSET_ITEM_EGG_AUDIO_SOURCE_VIBRATE);
        if is_unity_object_alive(vib_src) {
            let _ = METHOD_AUDIO_SOURCE_STOP_DEV.call0(vib_src);
        }
        ok
    }
}

/// Immediately stop an active shock and silence `ItemZapper.audioSource` (`#575`).
pub(crate) unsafe fn force_stop_item_zapper(zapper: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(zapper) {
            return false;
        }
        let ok = METHOD_ITEM_ZAPPER_STOP_ZAP.call0(zapper).is_ok();
        let zap_src: *mut Il2CppObject = read_field(zapper, OFFSET_ITEM_ZAPPER_AUDIO_SOURCE);
        if is_unity_object_alive(zap_src) {
            let _ = METHOD_AUDIO_SOURCE_STOP_DEV.call0(zap_src);
        }
        ok
    }
}

/// Snapshot of currently worn `ItemEgg` / `ItemZapper` presence & unequip edges (`#575`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WornDevicePresence {
    pub has_worn_egg: bool,
    pub has_worn_zapper: bool,
    pub egg_removed: bool,
    pub zapper_removed: bool,
}

type WornDeviceCache = HashMap<u32, (HashSet<usize>, HashSet<usize>)>;
static TRACKED_WORN_DEVICES: OnceLock<Mutex<WornDeviceCache>> = OnceLock::new();

fn tracked_worn_devices() -> &'static Mutex<WornDeviceCache> {
    TRACKED_WORN_DEVICES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Clear all tracked worn-device pointers and egg stimulation baselines (disconnect / full reload).
pub fn clear_tracked_worn_devices() {
    tracked_worn_devices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    egg_stim_baselines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// Clear tracked worn-device pointers for a single departed peer.
pub fn clear_tracked_worn_devices_for_peer(peer_id: u32) {
    tracked_worn_devices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&peer_id);
}

/// Inspect `character`'s currently worn `ItemEgg` / `ItemZapper` components and silence any
/// previously-worn device that has just been unequipped (even if now held in hand, stored, or
/// dropped on the deck). Also ensures freshly put-on eggs start cleanly OFF when `expect_vibe_off`
/// is true (`#575`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn reconcile_character_worn_devices(
    character: *mut Il2CppObject,
    peer_key: u32,
    expect_vibe_off: bool,
) -> WornDevicePresence {
    unsafe {
        let cur_eggs_vec = if is_unity_object_alive(character) {
            collect_worn_item_extensions(character, TYPE_ITEM_EGG)
        } else {
            Vec::new()
        };
        let cur_zappers_vec = if is_unity_object_alive(character) {
            collect_worn_item_extensions(character, TYPE_ITEM_ZAPPER)
        } else {
            Vec::new()
        };
        let cur_eggs: HashSet<usize> = cur_eggs_vec.iter().map(|&p| p as usize).collect();
        let cur_zappers: HashSet<usize> = cur_zappers_vec.iter().map(|&p| p as usize).collect();

        let (prev_eggs, prev_zappers) = {
            let mut cache = tracked_worn_devices()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = cache.entry(peer_key).or_default();
            let old = (entry.0.clone(), entry.1.clone());
            entry.0 = cur_eggs.clone();
            entry.1 = cur_zappers.clone();
            old
        };

        let mut egg_removed = false;
        for old_ptr in prev_eggs.difference(&cur_eggs) {
            egg_removed = true;
            let egg = *old_ptr as *mut Il2CppObject;
            if is_unity_object_alive(egg) {
                let _ = force_stop_item_egg(egg);
            } else {
                egg_stim_baselines()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(old_ptr);
            }
        }

        let mut zapper_removed = false;
        for old_ptr in prev_zappers.difference(&cur_zappers) {
            zapper_removed = true;
            remove_active_local_shock_ptr(*old_ptr);
            let zapper = *old_ptr as *mut Il2CppObject;
            if is_unity_object_alive(zapper) {
                let _ = force_stop_item_zapper(zapper);
            }
        }

        // Freshly re-equipped egg/zapper starts cleanly OFF instead of resuming stale state.
        if expect_vibe_off {
            for &egg in &cur_eggs_vec {
                if !prev_eggs.contains(&(egg as usize)) {
                    let cur_idx: i32 = read_field(egg, OFFSET_ITEM_EGG_CURRENT_VIBRATION_INDEX);
                    let cur_str: f32 = read_field(egg, OFFSET_ITEM_EGG_VIBRATE_STRENGTH_FACTOR);
                    if cur_idx >= 0 || cur_str > 0.01 {
                        let _ = force_stop_item_egg(egg);
                    }
                }
            }
        }
        for &zapper in &cur_zappers_vec {
            if !prev_zappers.contains(&(zapper as usize))
                && read_field::<u8>(zapper, OFFSET_ITEM_ZAPPER_IS_ZAPPING) != 0
            {
                let _ = force_stop_item_zapper(zapper);
            }
        }

        let has_shockable = !cur_zappers.is_empty()
            || !cur_eggs.is_empty()
            || has_worn_shockable_electro_item(character);
        WornDevicePresence {
            has_worn_egg: !cur_eggs.is_empty(),
            has_worn_zapper: has_shockable,
            egg_removed,
            zapper_removed,
        }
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

/// Returns `true` iff `character` is currently wearing at least one `Proto.ItemEgg` (`#577`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn has_worn_item_egg(character: *mut Il2CppObject) -> bool {
    unsafe { !collect_worn_item_extensions(character, TYPE_ITEM_EGG).is_empty() }
}

/// Returns `true` iff `character` is wearing a passive shockable electro item
/// (`electro_nipple_clamps` / `ElectroNippleClamps1`, `#600`).
unsafe fn has_worn_shockable_electro_item(character: *mut Il2CppObject) -> bool {
    unsafe {
        collect_worn_item_names(character)
            .iter()
            .any(|n| is_shockable_electro_item_name(n))
    }
}

/// Returns `true` iff `character` is currently wearing at least one `Proto.ItemZapper`,
/// `electro_nipple_clamps`, or `Proto.ItemEgg` (`#598`/`#600`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn has_worn_zapper_or_egg(character: *mut Il2CppObject) -> bool {
    unsafe {
        !collect_worn_item_extensions(character, TYPE_ITEM_ZAPPER).is_empty()
            || has_worn_shockable_electro_item(character)
            || !collect_worn_item_extensions(character, TYPE_ITEM_EGG).is_empty()
    }
}

unsafe fn collect_worn_item_names(character: *mut Il2CppObject) -> Vec<String> {
    unsafe {
        if !is_unity_object_alive(character) {
            return Vec::new();
        }
        let mut recursive: u8 = 1;
        let Ok(list_ptr) = METHOD_ITEM_GET_CONTENTS.call1(character, &mut recursive) else {
            return Vec::new();
        };
        let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) else {
            return Vec::new();
        };
        let mut names = Vec::new();
        for &item in list.as_slice() {
            if !is_item_worn_on_character(item, character) {
                continue;
            }
            let prefab = read_string_field(item, offsets::proto::persistent::instance::PREFAB_NAME)
                .unwrap_or_default();
            let label = if !prefab.trim().is_empty() {
                prefab
            } else {
                read_unity_object_name(item).unwrap_or_default()
            };
            if !label.trim().is_empty() {
                names.push(label);
            }
        }
        names
    }
}

unsafe fn apply_vibe_command_on_character(
    character: *mut Il2CppObject,
    cmd: VibeCommand,
    is_local: bool,
) -> bool {
    unsafe {
        let eggs = collect_worn_item_extensions(character, TYPE_ITEM_EGG);
        if eggs.is_empty() {
            return false;
        }
        let mut applied = false;
        let mut buzz_fx_intensity: Option<f32> = None;
        for egg in eggs {
            match cmd {
                VibeCommand::Pattern(idx) => {
                    let patterns_ptr: *mut Il2CppObject = read_field(egg, OFFSET_ITEM_EGG_PATTERNS);
                    let count = Il2CppArray::<*mut Il2CppObject>::from_raw(patterns_ptr)
                        .map_or(0, |a| a.len());
                    let mut clamped = clamp_vibe_pattern_index(idx, count);
                    if clamped < 0 {
                        if force_stop_item_egg(egg) {
                            applied = true;
                        }
                    } else if METHOD_ITEM_EGG_SET_VIBRATION_PATTERN
                        .call1(egg, &mut clamped)
                        .is_ok()
                    {
                        ensure_egg_active_stimulation_fields(egg, None);
                        let cur_mult = egg_stim_baselines()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&(egg as usize))
                            .map(|e| e.2)
                            .unwrap_or(match clamped {
                                0 => 1.5,
                                1 => 3.0,
                                _ => DEFAULT_VIBE_STIM_MULTIPLIER,
                            });
                        buzz_fx_intensity = Some(cur_mult);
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
                    let cur_idx: i32 = read_field(egg, OFFSET_ITEM_EGG_CURRENT_VIBRATION_INDEX);
                    let (turn_off, auto_start, clamped_factor) =
                        resolve_vibe_strength_action(factor, cur_idx);
                    if turn_off {
                        if force_stop_item_egg(egg) {
                            applied = true;
                        }
                    } else {
                        if let Some(mut start_pat) = auto_start {
                            let _ =
                                METHOD_ITEM_EGG_SET_VIBRATION_PATTERN.call1(egg, &mut start_pat);
                        }
                        ensure_egg_active_stimulation_fields(egg, Some(clamped_factor));
                        buzz_fx_intensity = Some(clamped_factor);
                        applied = true;
                    }
                }
            }
        }
        if applied {
            if let Some(intensity) = buzz_fx_intensity {
                let _ = crate::avatar::buzz_fx::spawn_buzz_fx_for_character(
                    character, is_local, intensity,
                );
            }
            log_info_host(
                "mp-avatar",
                format!(
                    "applied remote VibeCommand::{cmd:?} on char=0x{:X}",
                    character as usize
                ),
            );
        }
        applied
    }
}

/// Execute a remote [`VibeCommand`] on every worn `Proto.ItemEgg` (`egg1`) on `local_char` (`#447`/`#548`/`#577`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn apply_local_vibe_command(local_char: *mut Il2CppObject, cmd: VibeCommand) -> bool {
    unsafe { apply_vibe_command_on_character(local_char, cmd, true) }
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

pub(crate) unsafe fn play_zapper_sfx_on_character(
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
/// `electro_nipple_clamps`) on `local_char` (`#447`/`#547`/`#581`/`#583`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn apply_local_shock_command(local_char: *mut Il2CppObject, cmd: ShockCommand) -> bool {
    unsafe {
        let zappers = collect_worn_item_extensions(local_char, TYPE_ITEM_ZAPPER);
        if zappers.is_empty() {
            if matches!(cmd, ShockCommand::Stop) {
                clear_local_shock_effects();
            }
            if has_worn_shockable_electro_item(local_char) || has_worn_item_egg(local_char) {
                return apply_egg_shock_on_local_char(local_char, cmd);
            }
            if !matches!(cmd, ShockCommand::Stop) {
                let worn = collect_worn_item_names(local_char);
                log_warn_host(
                    "mp-avatar",
                    format!(
                        "apply_local_shock_command: no worn ItemZapper, electro_nipple_clamps, or ItemEgg found on char=0x{:X} for {cmd:?} (worn=[{}])",
                        local_char as usize,
                        worn.join(", ")
                    ),
                );
            }
            return false;
        }
        let mut applied = false;
        let mut zap_fx_power: Option<f32> = None;
        for zapper in zappers {
            match cmd {
                ShockCommand::Zap { power, duration } => {
                    let wearer_ok = METHOD_ITEM_EXT_GET_WEARER
                        .call0(zapper)
                        .ok()
                        .is_some_and(|w| is_unity_object_alive(w));
                    if !wearer_ok {
                        log_warn_host(
                            "mp-avatar",
                            format!(
                                "ItemZapper::GetWearer returned null after Register on char=0x{:X} (zapper=0x{:X})",
                                local_char as usize, zapper as usize
                            ),
                        );
                        continue;
                    }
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
                    let mut d = resolve_zapper_effective_duration(duration, has_long_effects);
                    match METHOD_ITEM_ZAPPER_ZAP.call2(zapper, &mut p, &mut d) {
                        Ok(_) => {
                            applied = true;
                            zap_fx_power = Some(p);
                        }
                        Err(err) => log_warn_host(
                            "mp-avatar",
                            format!(
                                "ItemZapper::Zap(p={p:.2}, d={d:.2}) failed on char=0x{:X}: {err}",
                                local_char as usize
                            ),
                        ),
                    }
                    if !active_and_enabled && d > 0.0 && has_long_effects {
                        let raw_period: f32 = read_field(zapper, OFFSET_ITEM_ZAPPER_PERIOD);
                        let timer = ActiveLocalShockTimer::new(p, d, raw_period);
                        let _ = invoke_zapper_damage_tick(
                            local_char,
                            zapper,
                            timer.power,
                            timer.period_secs,
                        );
                        register_active_local_shock(zapper, timer);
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
                ShockCommand::Stop => {
                    remove_active_local_shock_ptr(zapper as usize);
                    if force_stop_item_zapper(zapper) {
                        applied = true;
                    } else {
                        log_warn_host(
                            "mp-avatar",
                            format!(
                                "ItemZapper::StopZap failed on char=0x{:X}",
                                local_char as usize
                            ),
                        );
                    }
                }
            }
        }
        if applied {
            if let Some(p) = zap_fx_power {
                let _ = crate::avatar::buzz_fx::spawn_zap_fx_for_character(local_char, true, p);
            }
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
            DeviceControlKind::Vibe(vibe_cmd) => {
                apply_vibe_command_on_character(clone_char, *vibe_cmd, false)
            }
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
                if !played
                    && (has_worn_shockable_electro_item(clone_char)
                        || has_worn_item_egg(clone_char))
                {
                    if let Some(any_zapper) = find_any_loaded_zapper_for_sfx() {
                        let _ = play_zapper_sfx_on_character(clone_char, local_char, any_zapper, p);
                    }
                    played = true;
                }
                if played {
                    let _ =
                        crate::avatar::buzz_fx::spawn_zap_fx_for_character(clone_char, false, p);
                }
                played
            }
            DeviceControlKind::Shock(ShockCommand::Stop) => {
                let zappers = collect_worn_item_extensions(clone_char, TYPE_ITEM_ZAPPER);
                for zapper in zappers {
                    let zap_src: *mut Il2CppObject =
                        read_field(zapper, OFFSET_ITEM_ZAPPER_AUDIO_SOURCE);
                    if is_unity_object_alive(zap_src) {
                        let _ = METHOD_AUDIO_SOURCE_STOP_DEV.call0(zap_src);
                    }
                }
                true
            }
            _ => false,
        }
    }
}
