//! Universal original-logic `Proto.DetectableSoundTemplate::Play` (`0x7A2820`) replay cache,
//! 10-slot `AudioSource` field-offset table, and `Proto.Character::IsBoundArms()` (`0x7381F0`)
//! helper (`#593`/`#595`/`#597`).

use super::{METHOD_AUDIO_SET_MUTE, METHOD_AUDIO_SET_SPATIAL_BLEND};
use crate::protocol::audio_slot;
use fots_modloader_il2cpp::Il2CppObject;
use fots_modloader_sdk::generated::{TypeMeta, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, GcHandle, read_field, unbox_value, write_value_field,
};
use fots_modloader_sdk::unity::{
    is_unity_object_alive, read_unity_object_name, resources_find_objects_of_type_all,
};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Verified `Proto.Actor` / `Proto.Character` `AudioSource` offsets (`dump.cs`, `#593`).
pub const OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION: usize = 0x1A8;
pub const OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION_SECONDARY: usize = 0x1B0;
pub const OFFSET_CHARACTER_AUDIO_SOURCE_HAND_LEFT: usize = 0x910;
pub const OFFSET_CHARACTER_AUDIO_SOURCE_HAND_RIGHT: usize = 0x918;
pub const OFFSET_CHARACTER_AUDIO_SOURCE_FOOT_LEFT: usize = 0x920;
pub const OFFSET_CHARACTER_AUDIO_SOURCE_FOOT_RIGHT: usize = 0x928;
pub const OFFSET_CHARACTER_AUDIO_SOURCE_BODY: usize = 0x930;
pub const OFFSET_CHARACTER_AUDIO_SOURCE_BREATHING: usize = 0x938;
pub const OFFSET_CHARACTER_AUDIO_SOURCE_ARMS: usize = 0x940;
pub const OFFSET_CHARACTER_AUDIO_SOURCE_LEGS: usize = 0x948;

/// Verified `Proto.DetectableSoundTemplate` offsets & RVAs (`dump.cs`, `#593`).
pub const OFFSET_SOUND_TEMPLATE_SPL: usize = 0x20;
pub const OFFSET_SOUND_TEMPLATE_LAST_TIME_PLAYED: usize = 0x6C;
pub const RVA_SOUND_TEMPLATE_PLAY_5ARG: usize = 0x7A2820;

/// Verified non-ICF RVA for `Proto.Character::IsBoundArms()` (`dump.cs`, `#595`).
pub const RVA_CHARACTER_IS_BOUND_ARMS: usize = 0x7381F0;

const TYPE_DETECTABLE_SOUND_TEMPLATE: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "DetectableSoundTemplate",
    typedef_index: 2096,
};

static METHOD_CHARACTER_IS_BOUND_ARMS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"IsBoundArms\0",
    0,
    RVA_CHARACTER_IS_BOUND_ARMS,
    "Proto.Character::IsBoundArms",
);
static METHOD_SOUND_TEMPLATE_PLAY_5ARG: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_DETECTABLE_SOUND_TEMPLATE,
    b"Play\0",
    5,
    RVA_SOUND_TEMPLATE_PLAY_5ARG,
    "Proto.DetectableSoundTemplate::Play(Actor,AudioSource,float,float,float)",
);

/// Map a replicated [`audio_slot`] identifier to its `Proto.Actor`/`Proto.Character` field offset.
#[inline]
pub const fn audio_slot_field_offset(slot: u8) -> Option<usize> {
    match slot {
        audio_slot::CONVERSATION => Some(OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION),
        audio_slot::CONVERSATION_SECONDARY => {
            Some(OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION_SECONDARY)
        }
        audio_slot::HAND_LEFT => Some(OFFSET_CHARACTER_AUDIO_SOURCE_HAND_LEFT),
        audio_slot::HAND_RIGHT => Some(OFFSET_CHARACTER_AUDIO_SOURCE_HAND_RIGHT),
        audio_slot::FOOT_LEFT => Some(OFFSET_CHARACTER_AUDIO_SOURCE_FOOT_LEFT),
        audio_slot::FOOT_RIGHT => Some(OFFSET_CHARACTER_AUDIO_SOURCE_FOOT_RIGHT),
        audio_slot::BODY => Some(OFFSET_CHARACTER_AUDIO_SOURCE_BODY),
        audio_slot::BREATHING => Some(OFFSET_CHARACTER_AUDIO_SOURCE_BREATHING),
        audio_slot::ARMS => Some(OFFSET_CHARACTER_AUDIO_SOURCE_ARMS),
        audio_slot::LEGS => Some(OFFSET_CHARACTER_AUDIO_SOURCE_LEGS),
        _ => None,
    }
}

/// Read `Proto.Character::IsBoundArms()` (`0x7381F0`) on a live character (`#595`/`#597`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn read_local_arms_bound(character: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(character) {
            return false;
        }
        METHOD_CHARACTER_IS_BOUND_ARMS
            .call0(character)
            .ok()
            .and_then(|boxed| unbox_value::<u8>(boxed))
            .is_some_and(|v| v != 0)
    }
}

/// Minimum interval between `Resources::FindObjectsOfTypeAll<DetectableSoundTemplate>` rescans
/// when an unknown template name misses the cache.
const SOUND_TEMPLATE_RESCAN_COOLDOWN: Duration = Duration::from_secs(2);

#[derive(Default)]
struct SoundTemplateCache {
    by_name: HashMap<String, GcHandle<Il2CppObject>>,
    last_scan: Option<Instant>,
}

static SOUND_TEMPLATE_CACHE: OnceLock<Mutex<SoundTemplateCache>> = OnceLock::new();

fn sound_template_cache() -> &'static Mutex<SoundTemplateCache> {
    SOUND_TEMPLATE_CACHE.get_or_init(|| Mutex::new(SoundTemplateCache::default()))
}

/// Clear all cached `DetectableSoundTemplate` GC handles on scene unload or disconnect.
pub fn clear_sound_template_cache() {
    if let Ok(mut guard) = sound_template_cache().lock() {
        guard.by_name.clear();
        guard.last_scan = None;
    }
}

/// Resolve a loaded `Proto.DetectableSoundTemplate` asset by Unity `Object.name` (cached O(1)).
///
/// # Safety
/// Must be called on the Unity main thread.
pub(super) unsafe fn find_sound_template_by_name(name: &str) -> Option<*mut Il2CppObject> {
    unsafe {
        let key = name.trim();
        if key.is_empty() {
            return None;
        }
        let mut guard = sound_template_cache().lock().ok()?;
        if let Some(handle) = guard.by_name.get(key) {
            let ptr = handle.target();
            if is_unity_object_alive(ptr) {
                return Some(ptr);
            }
            guard.by_name.remove(key);
        }

        let now = Instant::now();
        if guard.last_scan.is_some_and(|prev| {
            now.saturating_duration_since(prev) < SOUND_TEMPLATE_RESCAN_COOLDOWN
        }) {
            return None;
        }
        guard.last_scan = Some(now);
        guard.by_name.clear();
        if let Ok(all) = resources_find_objects_of_type_all(TYPE_DETECTABLE_SOUND_TEMPLATE) {
            for obj in all {
                if !is_unity_object_alive(obj) {
                    continue;
                }
                if let Some(obj_name) = read_unity_object_name(obj)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    && !guard.by_name.contains_key(&obj_name)
                    && let Ok(gc) = GcHandle::new(obj, false)
                {
                    guard.by_name.insert(obj_name, gc);
                }
            }
        }
        guard
            .by_name
            .get(key)
            .map(|h| h.target())
            .filter(|&p| is_unity_object_alive(p))
    }
}

/// Invoke the original 5-arg `Proto.DetectableSoundTemplate::Play` (`0x7A2820`) on `source`.
///
/// When `suppress_ai_noise` is `true` (remote clones), temporarily sets `spl (+0x20) = -1000.0`
/// and `lastTimePlayed (+0x6C) = 0.0` and restores both immediately afterward so remote clones
/// inherit 100% of vanilla `RandomDeck`/pitch/volume/mixer behavior with zero phantom AI alerts
/// and zero inhibit collisions against `local_char` (`#593`/`#597`).
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn play_sound_template_on_source(
    tmpl: *mut Il2CppObject,
    actor: *mut Il2CppObject,
    source: *mut Il2CppObject,
    local_source_alias_guard: *mut Il2CppObject,
    volume_factor: f32,
    pitch_factor: f32,
    suppress_ai_noise: bool,
) -> bool {
    unsafe {
        if !is_unity_object_alive(tmpl) || !is_unity_object_alive(source) {
            return false;
        }
        if !local_source_alias_guard.is_null() && source == local_source_alias_guard {
            return false;
        }

        let mut vol = if volume_factor.is_finite() {
            volume_factor.clamp(0.0, 4.0)
        } else {
            1.0
        };
        let mut pitch = if pitch_factor.is_finite() {
            pitch_factor.clamp(-2.0, 4.0)
        } else {
            1.0
        };
        let mut proba: f32 = 1.0;

        let saved_state = if suppress_ai_noise {
            let mut unmuted: u8 = 0;
            let mut spatial_3d: f32 = 1.0;
            let _ = METHOD_AUDIO_SET_MUTE.call1(source, &mut unmuted);
            let _ = METHOD_AUDIO_SET_SPATIAL_BLEND.call1(source, &mut spatial_3d);
            let prev_spl: f32 = read_field(tmpl, OFFSET_SOUND_TEMPLATE_SPL);
            let prev_last_time: f32 = read_field(tmpl, OFFSET_SOUND_TEMPLATE_LAST_TIME_PLAYED);
            write_value_field::<f32>(tmpl, OFFSET_SOUND_TEMPLATE_SPL, -1000.0);
            write_value_field::<f32>(tmpl, OFFSET_SOUND_TEMPLATE_LAST_TIME_PLAYED, 0.0);
            Some((prev_spl, prev_last_time))
        } else {
            None
        };

        let result = METHOD_SOUND_TEMPLATE_PLAY_5ARG.invoke_instance(
            tmpl,
            &mut fots_modloader_sdk::il2cpp_args![actor, source, &mut vol, &mut pitch, &mut proba],
        );

        if let Some((prev_spl, prev_last_time)) = saved_state {
            write_value_field::<f32>(tmpl, OFFSET_SOUND_TEMPLATE_SPL, prev_spl);
            write_value_field::<f32>(tmpl, OFFSET_SOUND_TEMPLATE_LAST_TIME_PLAYED, prev_last_time);
        }

        result.is_ok_and(|clip| !clip.is_null())
    }
}
