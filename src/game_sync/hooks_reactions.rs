//! Non-ICF gameplay hooks for Phase B & C character reactions:
//! - `Proto.Character::StartBodyExpression` (`0x75BE90`)
//! - `Proto.Character::StopBodyExpression` (`0x75DFD0`)
//! - `Proto.Character::PlayDamageComment` (`0x745430`)
//! - `Proto.Character::PlayDamageSound` (`0x745890`)
//! - `Proto.GameManager::Subtitle` (`0x847630`)
//! - `Proto.Character::ExecBreathing` (`0x72A7A0`)
//!
//! All 6 targets are verified `icf_shared = false` and execute strictly on the Unity main thread.
//! Detours use `extern "C-unwind"` so managed IL2CPP exceptions unwind cleanly across Rust FFI.

use crate::avatar::{are_character_voices_muted, is_protected_avatar_ptr};
use crate::game_sync::hooks::{GameplayHookTarget, is_outbound_sync_enabled, push_local_event};
use crate::game_sync::{LocalGameEvent, read_local_character};
use crate::protocol::{CharacterSpeechData, CharacterVocalEvent, ExpressionAction};
use crate::suppress::{SuppressCategory, is_suppressed};
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppObject, Il2CppString as RawIl2CppString, MethodInfo};
use fots_modloader_sdk::generated::{MethodRva, offsets, rvas, types};
use fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod;
use fots_modloader_sdk::il2cpp::{Il2CppString, read_field};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// `Proto.Util.SpeechType::Thought` — internal monologue stays private to the local player.
pub const SPEECH_TYPE_THOUGHT: i32 = 2;

/// `Proto.BodyExpression.Type::Viseme` — lip-sync visemes are driven locally during speech.
pub const BODY_EXPRESSION_TYPE_VISEME: i32 = 4;

/// Per-type cooldown window for high-frequency hit/pain vocal hooks (150 ms).
pub const VOCAL_COOLDOWN_MS: u64 = 150;

/// Verified non-ICF RVA for `Proto.Character::ExecBreathing(string type_str, string direction_str)`
/// (`dump.cs`, `#412`/`#415`). Suppressed while `are_character_voices_muted()` is true in MP.
pub const RVA_CHAR_EXEC_BREATHING: MethodRva = MethodRva {
    rva: 0x72A7A0,
    arity: 3,
    icf_shared: false,
};

static ORIG_GM_SUBTITLE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_PLAY_DAMAGE_COMMENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_PLAY_DAMAGE_SOUND: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_START_BODY_EXPRESSION: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_STOP_BODY_EXPRESSION: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_EXEC_BREATHING: AtomicUsize = AtomicUsize::new(0);

static METHOD_DIALOGUE_NODE_GET_FULL_NAME: CachedRvaMethod = CachedRvaMethod::new(
    types::proto_dialogue::NODE,
    b"get_FullName\0",
    0,
    rvas::proto_dialogue::node::GET_FULL_NAME.rva,
    "Proto.Dialogue.Node::get_FullName",
);

/// Per-key cooldown filter preventing ragdoll collision bursts from flooding Ch2 vocal events.
#[derive(Debug, Default)]
pub struct VocalCooldownLimiter {
    last_sent: HashMap<String, Instant>,
}

impl VocalCooldownLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if `key` has not been emitted within `cooldown`, recording `now` when allowed.
    pub fn allow_at(&mut self, key: &str, now: Instant, cooldown: Duration) -> bool {
        if let Some(&prev) = self.last_sent.get(key)
            && now.saturating_duration_since(prev) < cooldown
        {
            return false;
        }
        self.last_sent.insert(key.to_string(), now);
        true
    }

    pub fn clear(&mut self) {
        self.last_sent.clear();
    }
}

static VOCAL_COOLDOWN: OnceLock<Mutex<VocalCooldownLimiter>> = OnceLock::new();

fn vocal_cooldown() -> &'static Mutex<VocalCooldownLimiter> {
    VOCAL_COOLDOWN.get_or_init(|| Mutex::new(VocalCooldownLimiter::new()))
}

/// Clear the per-type vocal rate-limit table on session disconnect or scene reload.
pub fn clear_vocal_cooldown_cache() {
    if let Ok(mut guard) = vocal_cooldown().lock() {
        guard.clear();
    }
}

fn should_emit_vocal(kind_prefix: &str, type_str: &str) -> bool {
    let key = format!("{kind_prefix}:{type_str}");
    let Ok(mut guard) = vocal_cooldown().lock() else {
        return true;
    };
    guard.allow_at(
        &key,
        Instant::now(),
        Duration::from_millis(VOCAL_COOLDOWN_MS),
    )
}

type FnGameManagerSubtitle = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut Il2CppObject,
    *mut Il2CppObject,
    *mut Il2CppObject,
    *mut i32,
    *mut *mut RawIl2CppString,
    *mut f32,
    *mut f32,
    *mut f32,
    *const MethodInfo,
) -> *mut Il2CppObject;

type FnCharPlayDamageComment = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut RawIl2CppString,
    i32,
    f32,
    f32,
    u8,
    *const MethodInfo,
);

type FnCharPlayDamageSound = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut RawIl2CppString,
    i32,
    f32,
    *const MethodInfo,
);

type FnCharStartBodyExpression = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    i32,
    *mut RawIl2CppString,
    i32,
    f32,
    f32,
    f32,
    f32,
    u8,
    *const MethodInfo,
);

type FnCharStopBodyExpression =
    unsafe extern "C-unwind" fn(*mut Il2CppObject, i32, f32, *const MethodInfo);

type FnCharExecBreathing = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut RawIl2CppString,
    *mut RawIl2CppString,
    *const MethodInfo,
);

/// Read `convo.node (+0x58).get_FullName()` safely (`Proto.Dialogue.Node` is a plain C# class,
/// NOT a `UnityEngine.Object`, so `invoke_managed_instance` is required).
unsafe fn read_dialogue_node_full_name(convo: *mut Il2CppObject) -> Option<String> {
    unsafe {
        if convo.is_null() {
            return None;
        }
        let node: *mut Il2CppObject =
            read_field(convo, offsets::proto::conversation::instance::NODE);
        if node.is_null() {
            return None;
        }
        let raw_str = METHOD_DIALOGUE_NODE_GET_FULL_NAME
            .invoke_managed_instance(node, &mut [])
            .ok()?;
        Il2CppString::from_raw(raw_str as *mut RawIl2CppString)
            .map(|s| s.to_rust_string())
            .filter(|s| !s.trim().is_empty())
    }
}

#[inline]
unsafe fn is_local_player_ptr(actor: *mut Il2CppObject) -> bool {
    unsafe { !actor.is_null() && read_local_character().is_some_and(|local| local == actor) }
}

#[inline]
unsafe fn should_mute_actor_voice(actor: *mut Il2CppObject) -> bool {
    unsafe {
        are_character_voices_muted()
            && !actor.is_null()
            && (is_local_player_ptr(actor) || is_protected_avatar_ptr(actor))
    }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C-unwind" fn detour_gm_subtitle(
    this: *mut Il2CppObject,
    convo: *mut Il2CppObject,
    source: *mut Il2CppObject,
    actor: *mut Il2CppObject,
    speech_type: *mut i32,
    text: *mut *mut RawIl2CppString,
    source_volume: *mut f32,
    source_clarity: *mut f32,
    duration: *mut f32,
    method: *const MethodInfo,
) -> *mut Il2CppObject {
    unsafe {
        if should_mute_actor_voice(actor) {
            return core::ptr::null_mut();
        }
        let orig_addr = ORIG_GM_SUBTITLE.load(Ordering::Acquire);
        let ret = if orig_addr != 0 {
            let orig: FnGameManagerSubtitle = core::mem::transmute(orig_addr);
            orig(
                this,
                convo,
                source,
                actor,
                speech_type,
                text,
                source_volume,
                source_clarity,
                duration,
                method,
            )
        } else {
            core::ptr::null_mut()
        };

        // Post-call capture: `GameManager::Subtitle` has already expanded tokens, applied gag text
        // muffling, and resolved final `speechType` / `sourceVolume` / `sourceClarity` / `duration`.
        if is_outbound_sync_enabled()
            && !is_suppressed(SuppressCategory::Speech)
            && is_local_player_ptr(actor)
        {
            let st_raw = if !speech_type.is_null() {
                *speech_type
            } else {
                0
            };
            if st_raw != SPEECH_TYPE_THOUGHT {
                let final_text = if !text.is_null() {
                    Il2CppString::from_raw(*text)
                        .map(|s| s.to_rust_string())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                if !final_text.trim().is_empty() {
                    let vol = if !source_volume.is_null() && (*source_volume).is_finite() {
                        *source_volume
                    } else {
                        1.0
                    };
                    let clarity = if !source_clarity.is_null() && (*source_clarity).is_finite() {
                        *source_clarity
                    } else {
                        1.0
                    };
                    let dur = if !duration.is_null() && (*duration).is_finite() && *duration > 0.0 {
                        *duration
                    } else {
                        3.0
                    };
                    let node_full_name = read_dialogue_node_full_name(convo).unwrap_or_default();
                    push_local_event(LocalGameEvent::CharacterSpeech(CharacterSpeechData {
                        peer_id: 0,
                        node_full_name,
                        speech_type: st_raw.clamp(0, u8::MAX as i32) as u8,
                        text: final_text,
                        volume: vol,
                        clarity,
                        duration: dur,
                    }));
                }
            }
        }

        ret
    }
}

unsafe extern "C-unwind" fn detour_char_play_damage_comment(
    this: *mut Il2CppObject,
    type_str: *mut RawIl2CppString,
    body_part: i32,
    intensity: f32,
    delay: f32,
    can_interrupt_conversation: u8,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_CHAR_PLAY_DAMAGE_COMMENT.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharPlayDamageComment = core::mem::transmute(orig_addr);
            orig(
                this,
                type_str,
                body_part,
                intensity,
                delay,
                can_interrupt_conversation,
                method,
            );
        }

        if is_outbound_sync_enabled()
            && !is_suppressed(SuppressCategory::Speech)
            && is_local_player_ptr(this)
            && let Some(kind) = Il2CppString::from_raw(type_str)
                .map(|s| s.to_rust_string())
                .filter(|s| !s.trim().is_empty())
            && should_emit_vocal("comment", &kind)
        {
            push_local_event(LocalGameEvent::CharacterVocal(
                CharacterVocalEvent::DamageComment {
                    type_str: kind,
                    body_part,
                    intensity: if intensity.is_finite() {
                        intensity
                    } else {
                        0.5
                    },
                    delay: if delay.is_finite() {
                        delay.max(0.0)
                    } else {
                        0.0
                    },
                    can_interrupt: can_interrupt_conversation != 0,
                },
            ));
        }
    }
}

unsafe extern "C-unwind" fn detour_char_play_damage_sound(
    this: *mut Il2CppObject,
    type_str: *mut RawIl2CppString,
    body_part: i32,
    intensity: f32,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_CHAR_PLAY_DAMAGE_SOUND.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharPlayDamageSound = core::mem::transmute(orig_addr);
            orig(this, type_str, body_part, intensity, method);
        }

        if is_outbound_sync_enabled()
            && !is_suppressed(SuppressCategory::Speech)
            && is_local_player_ptr(this)
            && let Some(kind) = Il2CppString::from_raw(type_str)
                .map(|s| s.to_rust_string())
                .filter(|s| !s.trim().is_empty())
            && should_emit_vocal("sound", &kind)
        {
            push_local_event(LocalGameEvent::CharacterVocal(
                CharacterVocalEvent::DamageSound {
                    type_str: kind,
                    body_part,
                    intensity: if intensity.is_finite() {
                        intensity
                    } else {
                        0.5
                    },
                },
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C-unwind" fn detour_char_start_body_expression(
    this: *mut Il2CppObject,
    expr_type: i32,
    expression_name: *mut RawIl2CppString,
    priority: i32,
    weight: f32,
    fade_in: f32,
    duration: f32,
    fade_out: f32,
    unscaled_time: u8,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_CHAR_START_BODY_EXPRESSION.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharStartBodyExpression = core::mem::transmute(orig_addr);
            orig(
                this,
                expr_type,
                expression_name,
                priority,
                weight,
                fade_in,
                duration,
                fade_out,
                unscaled_time,
                method,
            );
        }

        if is_outbound_sync_enabled()
            && !is_suppressed(SuppressCategory::Vitals)
            && expr_type != BODY_EXPRESSION_TYPE_VISEME
            && is_local_player_ptr(this)
            && let Some(name) = Il2CppString::from_raw(expression_name)
                .map(|s| s.to_rust_string())
                .filter(|s| !s.trim().is_empty())
        {
            push_local_event(LocalGameEvent::BodyExpressionChanged(
                ExpressionAction::Start {
                    expr_type: expr_type.clamp(0, u8::MAX as i32) as u8,
                    name,
                    priority,
                    weight: if weight.is_finite() { weight } else { 1.0 },
                    fade_in: if fade_in.is_finite() {
                        fade_in.max(0.0)
                    } else {
                        0.0
                    },
                    exec_duration: if duration.is_finite() { duration } else { 0.0 },
                    fade_out: if fade_out.is_finite() {
                        fade_out.max(0.0)
                    } else {
                        0.0
                    },
                },
            ));
        }
    }
}

unsafe extern "C-unwind" fn detour_char_stop_body_expression(
    this: *mut Il2CppObject,
    expr_type: i32,
    duration: f32,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_CHAR_STOP_BODY_EXPRESSION.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharStopBodyExpression = core::mem::transmute(orig_addr);
            orig(this, expr_type, duration, method);
        }

        if is_outbound_sync_enabled()
            && !is_suppressed(SuppressCategory::Vitals)
            && expr_type != BODY_EXPRESSION_TYPE_VISEME
            && is_local_player_ptr(this)
        {
            push_local_event(LocalGameEvent::BodyExpressionChanged(
                ExpressionAction::Stop {
                    expr_type: expr_type.clamp(0, u8::MAX as i32) as u8,
                    fade_out: if duration.is_finite() { duration } else { -1.0 },
                },
            ));
        }
    }
}

/// Resolve the effective `Proto.Character::ExecBreathing` sound tag (`#547`/`#548`):
/// - `orgasm > 0.0` -> `"pleasurehigh"`
/// - `pleasure >= 0.25 && pleasure > fatigue` -> `"pleasurelow"`
/// - otherwise `raw_type.trim()` (e.g. `"fast"` or `"soft"`).
pub fn resolve_effective_breathing_type(
    raw_type: &str,
    orgasm: f32,
    pleasure: f32,
    fatigue: f32,
) -> String {
    if orgasm.is_finite() && orgasm > 0.0 {
        "pleasurehigh".to_string()
    } else if pleasure.is_finite() && fatigue.is_finite() && pleasure >= 0.25 && pleasure > fatigue
    {
        "pleasurelow".to_string()
    } else {
        raw_type.trim().to_string()
    }
}

unsafe fn read_model_trait_unit(model: *mut Il2CppObject, field_off: usize, default: f32) -> f32 {
    unsafe {
        let trait_ptr: *mut Il2CppObject = read_field(model, field_off);
        if trait_ptr.is_null() {
            return default;
        }
        let val: f32 = read_field(trait_ptr, crate::avatar::clone_traits::OFFSET_TRAIT_VALUE);
        if val.is_finite() {
            val.clamp(0.0, 1.0)
        } else {
            default
        }
    }
}

unsafe fn read_local_breathing_traits(character: *mut Il2CppObject) -> (f32, f32, f32) {
    unsafe {
        let model: *mut Il2CppObject =
            read_field(character, offsets::proto::character::instance::MODEL);
        if !crate::avatar::is_unity_object_alive(model) {
            return (0.0, 0.0, 0.0);
        }
        let orgasm = read_model_trait_unit(
            model,
            crate::avatar::vitals::OFFSET_CHARACTER_MODEL_ORGASM,
            0.0,
        );
        let pleasure = read_model_trait_unit(
            model,
            crate::avatar::vitals::OFFSET_CHARACTER_MODEL_PLEASURE,
            0.0,
        );
        let stamina = read_model_trait_unit(
            model,
            crate::avatar::vitals::OFFSET_CHARACTER_MODEL_STAMINA,
            1.0,
        );
        (orgasm, pleasure, (1.0 - stamina).clamp(0.0, 1.0))
    }
}

unsafe extern "C-unwind" fn detour_char_exec_breathing(
    this: *mut Il2CppObject,
    type_str: *mut RawIl2CppString,
    direction_str: *mut RawIl2CppString,
    method: *const MethodInfo,
) {
    unsafe {
        let orig_addr = ORIG_CHAR_EXEC_BREATHING.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: FnCharExecBreathing = core::mem::transmute(orig_addr);
            orig(this, type_str, direction_str, method);
        }

        if is_outbound_sync_enabled()
            && !is_suppressed(SuppressCategory::Speech)
            && is_local_player_ptr(this)
            && read_field::<u8>(this, offsets::proto::actor::instance::IS_SPEAKING) == 0
        {
            let raw_type = Il2CppString::from_raw(type_str)
                .map(|s| s.to_rust_string())
                .unwrap_or_default();
            let dir = Il2CppString::from_raw(direction_str)
                .map(|s| s.to_rust_string().trim().to_string())
                .unwrap_or_default();
            let (orgasm, pleasure, fatigue) = read_local_breathing_traits(this);
            let effective_type =
                resolve_effective_breathing_type(&raw_type, orgasm, pleasure, fatigue);
            if !effective_type.is_empty()
                && should_emit_vocal("breath", &format!("{effective_type}:{dir}"))
            {
                push_local_event(LocalGameEvent::CharacterVocal(
                    CharacterVocalEvent::Breathing {
                        type_str: effective_type,
                        direction_str: dir,
                    },
                ));
            }
        }
    }
}

pub(crate) fn reaction_hook_targets() -> [GameplayHookTarget; 6] {
    [
        (
            "Proto.GameManager::Subtitle",
            rvas::proto::game_manager::SUBTITLE,
            detour_gm_subtitle as *const () as *mut c_void,
            &ORIG_GM_SUBTITLE,
        ),
        (
            "Proto.Character::PlayDamageComment",
            rvas::proto::character::PLAY_DAMAGE_COMMENT,
            detour_char_play_damage_comment as *const () as *mut c_void,
            &ORIG_CHAR_PLAY_DAMAGE_COMMENT,
        ),
        (
            "Proto.Character::PlayDamageSound",
            rvas::proto::character::PLAY_DAMAGE_SOUND,
            detour_char_play_damage_sound as *const () as *mut c_void,
            &ORIG_CHAR_PLAY_DAMAGE_SOUND,
        ),
        (
            "Proto.Character::StartBodyExpression",
            rvas::proto::character::START_BODY_EXPRESSION_A9,
            detour_char_start_body_expression as *const () as *mut c_void,
            &ORIG_CHAR_START_BODY_EXPRESSION,
        ),
        (
            "Proto.Character::StopBodyExpression",
            rvas::proto::character::STOP_BODY_EXPRESSION_A3,
            detour_char_stop_body_expression as *const () as *mut c_void,
            &ORIG_CHAR_STOP_BODY_EXPRESSION,
        ),
        (
            "Proto.Character::ExecBreathing",
            RVA_CHAR_EXEC_BREATHING,
            detour_char_exec_breathing as *const () as *mut c_void,
            &ORIG_CHAR_EXEC_BREATHING,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::resolve_effective_breathing_type;

    #[test]
    fn breathing_type_resolves_orgasm_pleasure_and_fatigue_fallback() {
        assert_eq!(
            resolve_effective_breathing_type("fast", 0.4, 0.1, 0.9),
            "pleasurehigh"
        );
        assert_eq!(
            resolve_effective_breathing_type("soft", 0.0, 0.45, 0.2),
            "pleasurelow"
        );
        assert_eq!(
            resolve_effective_breathing_type("fast", 0.0, 0.45, 0.6),
            "fast"
        );
        assert_eq!(
            resolve_effective_breathing_type(" soft ", 0.0, 0.24, 0.0),
            "soft"
        );
        assert_eq!(
            resolve_effective_breathing_type("fast", f32::NAN, f32::NAN, 0.0),
            "fast"
        );
    }
}
