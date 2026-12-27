//! Non-ICF gameplay hooks for Phase B & C character reactions, mouth/breathing expressions, and
//! universal sound sync:
//! - `Proto.GameManager::Subtitle` (`0x847630`)
//! - `Proto.Character::StartBodyExpression` (`0x75BE90`)
//! - `Proto.Character::StopBodyExpression` (`0x75DFD0`)
//! - `Proto.Character::ExecBreathing` (`0x72A7A0`) — visual `FacialPartial (3)` mouth sync only
//! - `Proto.DetectableSoundTemplate::Play` 7-arg core (`0x7A28E0`) — universal audio sync
//!
//! All 5 targets are verified `icf_shared = false` and execute strictly on the Unity main thread.
//! Detours use `extern "C-unwind"` so managed IL2CPP exceptions unwind cleanly across Rust FFI.

use crate::avatar::reactions::{
    OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION, OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION_SECONDARY,
    OFFSET_CHARACTER_AUDIO_SOURCE_ARMS, OFFSET_CHARACTER_AUDIO_SOURCE_BODY,
    OFFSET_CHARACTER_AUDIO_SOURCE_BREATHING, OFFSET_CHARACTER_AUDIO_SOURCE_FOOT_LEFT,
    OFFSET_CHARACTER_AUDIO_SOURCE_FOOT_RIGHT, OFFSET_CHARACTER_AUDIO_SOURCE_HAND_LEFT,
    OFFSET_CHARACTER_AUDIO_SOURCE_HAND_RIGHT, OFFSET_CHARACTER_AUDIO_SOURCE_LEGS,
};
use crate::avatar::{are_character_voices_muted, is_protected_avatar_ptr};
use crate::game_sync::hooks::{GameplayHookTarget, is_outbound_sync_enabled, push_local_event};
use crate::game_sync::{LocalGameEvent, read_local_character};
use crate::protocol::{CharacterSpeechData, CharacterVocalEvent, ExpressionAction, audio_slot};
use crate::suppress::{SuppressCategory, is_suppressed};
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppObject, Il2CppString as RawIl2CppString, MethodInfo, Vector3};
use fots_modloader_sdk::generated::{MethodRva, offsets, rvas, types};
use fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod;
use fots_modloader_sdk::il2cpp::{Il2CppString, read_field};
use fots_modloader_sdk::unity::read_unity_object_name;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// `Proto.Util.SpeechType::Thought` — internal monologue stays private to the local player.
pub const SPEECH_TYPE_THOUGHT: i32 = 2;

/// `Proto.BodyExpression.Type::Viseme` — lip-sync visemes are driven locally during speech.
pub const BODY_EXPRESSION_TYPE_VISEME: i32 = 4;

/// Per-`(template_name, audio_slot)` cooldown window (60 ms — short enough that rapid orgasm /
/// panting breaths and footsteps never drop, while filtering same-frame bursts).
pub const TEMPLATE_SOUND_COOLDOWN_MS: u64 = 60;

/// Verified non-ICF RVA for `Proto.Character::ExecBreathing(string, string)` (`#605`/`#606`).
pub const RVA_CHAR_EXEC_BREATHING: MethodRva = MethodRva {
    rva: 0x72A7A0,
    arity: 3,
    icf_shared: false,
};

/// Verified non-ICF RVA for `Proto.DetectableSoundTemplate::Play` 7-arg core (`#593`/`#597`).
pub const RVA_SOUND_TEMPLATE_PLAY_CORE: MethodRva = MethodRva {
    rva: 0x7A28E0,
    arity: 8,
    icf_shared: false,
};

static ORIG_GM_SUBTITLE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_START_BODY_EXPRESSION: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_STOP_BODY_EXPRESSION: AtomicUsize = AtomicUsize::new(0);
static ORIG_CHAR_EXEC_BREATHING: AtomicUsize = AtomicUsize::new(0);
static ORIG_SOUND_TEMPLATE_PLAY_CORE: AtomicUsize = AtomicUsize::new(0);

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

fn should_emit_template_sound(template_name: &str, slot: u8) -> bool {
    let key = format!("{slot}:{template_name}");
    let Ok(mut guard) = vocal_cooldown().lock() else {
        return true;
    };
    guard.allow_at(
        &key,
        Instant::now(),
        Duration::from_millis(TEMPLATE_SOUND_COOLDOWN_MS),
    )
}

/// Pure mapper matching a played `AudioSource` pointer against `local_char`'s 10 `AudioSource`
/// pointers. Falls back to [`audio_slot::CONVERSATION`] when `actor_matches_local` is `true`
/// (handles vanilla's stereo conversation `AudioSource` on `local_char.player -> +0x1A8`, `#593`).
pub fn match_local_audio_slot(
    source_ptr: usize,
    local_slots: &[(u8, usize)],
    actor_matches_local: bool,
) -> Option<u8> {
    if source_ptr != 0
        && let Some(&(slot, _)) = local_slots.iter().find(|&&(_, ptr)| ptr == source_ptr)
    {
        return Some(slot);
    }
    actor_matches_local.then_some(audio_slot::CONVERSATION)
}

unsafe fn resolve_local_audio_slot(
    local_char: *mut Il2CppObject,
    actor: *mut Il2CppObject,
    source: *mut Il2CppObject,
) -> Option<u8> {
    unsafe {
        let slot_ptrs: [(u8, usize); 10] = [
            (
                audio_slot::CONVERSATION,
                read_field::<*mut Il2CppObject>(local_char, OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION)
                    as usize,
            ),
            (
                audio_slot::CONVERSATION_SECONDARY,
                read_field::<*mut Il2CppObject>(
                    local_char,
                    OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION_SECONDARY,
                ) as usize,
            ),
            (
                audio_slot::HAND_LEFT,
                read_field::<*mut Il2CppObject>(local_char, OFFSET_CHARACTER_AUDIO_SOURCE_HAND_LEFT)
                    as usize,
            ),
            (
                audio_slot::HAND_RIGHT,
                read_field::<*mut Il2CppObject>(
                    local_char,
                    OFFSET_CHARACTER_AUDIO_SOURCE_HAND_RIGHT,
                ) as usize,
            ),
            (
                audio_slot::FOOT_LEFT,
                read_field::<*mut Il2CppObject>(local_char, OFFSET_CHARACTER_AUDIO_SOURCE_FOOT_LEFT)
                    as usize,
            ),
            (
                audio_slot::FOOT_RIGHT,
                read_field::<*mut Il2CppObject>(
                    local_char,
                    OFFSET_CHARACTER_AUDIO_SOURCE_FOOT_RIGHT,
                ) as usize,
            ),
            (
                audio_slot::BODY,
                read_field::<*mut Il2CppObject>(local_char, OFFSET_CHARACTER_AUDIO_SOURCE_BODY)
                    as usize,
            ),
            (
                audio_slot::BREATHING,
                read_field::<*mut Il2CppObject>(local_char, OFFSET_CHARACTER_AUDIO_SOURCE_BREATHING)
                    as usize,
            ),
            (
                audio_slot::ARMS,
                read_field::<*mut Il2CppObject>(local_char, OFFSET_CHARACTER_AUDIO_SOURCE_ARMS)
                    as usize,
            ),
            (
                audio_slot::LEGS,
                read_field::<*mut Il2CppObject>(local_char, OFFSET_CHARACTER_AUDIO_SOURCE_LEGS)
                    as usize,
            ),
        ];
        match_local_audio_slot(source as usize, &slot_ptrs, actor == local_char)
    }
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

// Windows x64 MSVC ABI: 12-byte `Vector3` is passed indirectly via pointer at `[rsp+0x40]`.
type FnSoundTemplatePlayCore = unsafe extern "C-unwind" fn(
    *mut Il2CppObject,
    *mut Il2CppObject,
    *mut Il2CppObject,
    f32,
    f32,
    f32,
    u8,
    *const Vector3,
    *const MethodInfo,
) -> *mut Il2CppObject;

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
unsafe fn should_block_story_voiceover_subtitle(actor: *mut Il2CppObject) -> bool {
    unsafe {
        (are_character_voices_muted() || is_outbound_sync_enabled())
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
        // Keep Sandy's spoken dialogue / story voice-over (`GameManager::Subtitle`) suppressed in MP
        // while keeping `audioSourceConversation` unmuted for non-verbal `DetectableSoundTemplate::Play`
        // vocalizations (breathing, moaning, orgasming, vomiting, choking, impacts, restraints).
        if should_block_story_voiceover_subtitle(actor) {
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

/// Build the vanilla `FacialPartial (3)` mouth expression name & amplitude for
/// `Proto.Character::ExecBreathing` (`0x72A7A0` lines 785-811, `#605`/`#606`).
///
/// Returns `None` for quiet/soft breathing when neither pleasure nor orgasm is active, or when
/// `dir` is empty.
pub fn build_breathing_mouth_expression(
    raw_type: &str,
    dir: &str,
    orgasm: f32,
    pleasure: f32,
    stamina: f32,
) -> Option<(String, f32)> {
    let clean_dir = dir.trim();
    if clean_dir.is_empty() {
        return None;
    }
    let org = if orgasm.is_finite() {
        orgasm.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let pleas = if pleasure.is_finite() {
        pleasure.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let stam = if stamina.is_finite() {
        stamina.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let fatigue = (1.0 - stam).clamp(0.0, 1.0);
    let suffix = if org > 0.0 {
        "pleasurehigh"
    } else if pleas >= 0.25 && pleas > fatigue {
        "pleasurelow"
    } else {
        ""
    };
    if !raw_type.trim().eq_ignore_ascii_case("fast") && suffix.is_empty() {
        return None;
    }
    let weight = fatigue.max(pleas).max(org).clamp(0.25, 1.0);
    Some((format!("breath{suffix}{clean_dir}"), weight))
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
            return (0.0, 0.0, 1.0);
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
        (orgasm, pleasure, stamina)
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

        // Visual `FacialPartial (3)` mouth sync only — audio is handled universally by
        // `detour_sound_template_play_core` (`0x7A28E0`).
        if is_outbound_sync_enabled()
            && !is_suppressed(SuppressCategory::Vitals)
            && is_local_player_ptr(this)
        {
            let raw_type = Il2CppString::from_raw(type_str)
                .map(|s| s.to_rust_string())
                .unwrap_or_default();
            let dir = Il2CppString::from_raw(direction_str)
                .map(|s| s.to_rust_string())
                .unwrap_or_default();
            let (orgasm, pleasure, stamina) = read_local_breathing_traits(this);
            if let Some((name, weight)) =
                build_breathing_mouth_expression(&raw_type, &dir, orgasm, pleasure, stamina)
            {
                push_local_event(LocalGameEvent::BodyExpressionChanged(
                    ExpressionAction::Start {
                        expr_type: crate::avatar::expressions::TYPE_FACIAL_PARTIAL,
                        name,
                        priority: 1,
                        weight,
                        fade_in: 0.5,
                        exec_duration: 0.0,
                        fade_out: 0.25,
                    },
                ));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C-unwind" fn detour_sound_template_play_core(
    this: *mut Il2CppObject,
    actor: *mut Il2CppObject,
    source: *mut Il2CppObject,
    volume_factor: f32,
    pitch_factor: f32,
    proba: f32,
    use_custom_position: u8,
    custom_position: *const Vector3,
    method: *const MethodInfo,
) -> *mut Il2CppObject {
    unsafe {
        let orig_addr = ORIG_SOUND_TEMPLATE_PLAY_CORE.load(Ordering::Acquire);
        let ret_clip = if orig_addr != 0 {
            let orig: FnSoundTemplatePlayCore = core::mem::transmute(orig_addr);
            orig(
                this,
                actor,
                source,
                volume_factor,
                pitch_factor,
                proba,
                use_custom_position,
                custom_position,
                method,
            )
        } else {
            core::ptr::null_mut()
        };

        // Post-call capture: only sync sounds that actually played (`ret_clip != null`, i.e., passed
        // vanilla `active`, `inhibitDelay`, `probability`, and `volume > 0` checks) on `local_char`.
        if !ret_clip.is_null()
            && !this.is_null()
            && is_outbound_sync_enabled()
            && !is_suppressed(SuppressCategory::Speech)
            && let Some(local_char) = read_local_character()
            && let Some(slot) = resolve_local_audio_slot(local_char, actor, source)
            && let Some(template_name) = read_unity_object_name(this)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            && should_emit_template_sound(&template_name, slot)
        {
            let vol = if volume_factor.is_finite() {
                volume_factor.clamp(0.0, 4.0)
            } else {
                1.0
            };
            let pitch = if pitch_factor.is_finite() {
                pitch_factor.clamp(-2.0, 4.0)
            } else {
                1.0
            };
            push_local_event(LocalGameEvent::CharacterVocal(
                CharacterVocalEvent::TemplateSound {
                    template_name,
                    audio_slot: slot,
                    volume_factor: vol,
                    pitch_factor: pitch,
                },
            ));
        }

        ret_clip
    }
}

pub(crate) fn reaction_hook_targets() -> [GameplayHookTarget; 5] {
    [
        (
            "Proto.GameManager::Subtitle",
            rvas::proto::game_manager::SUBTITLE,
            detour_gm_subtitle as *const () as *mut c_void,
            &ORIG_GM_SUBTITLE,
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
        (
            "Proto.DetectableSoundTemplate::Play",
            RVA_SOUND_TEMPLATE_PLAY_CORE,
            detour_sound_template_play_core as *const () as *mut c_void,
            &ORIG_SOUND_TEMPLATE_PLAY_CORE,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_local_audio_slot_maps_all_sources_and_stereo_conversation_fallback() {
        let slots: [(u8, usize); 10] = [
            (audio_slot::CONVERSATION, 0x1000),
            (audio_slot::CONVERSATION_SECONDARY, 0x1010),
            (audio_slot::HAND_LEFT, 0x1020),
            (audio_slot::HAND_RIGHT, 0x1030),
            (audio_slot::FOOT_LEFT, 0x1040),
            (audio_slot::FOOT_RIGHT, 0x1050),
            (audio_slot::BODY, 0x1060),
            (audio_slot::BREATHING, 0x1070),
            (audio_slot::ARMS, 0x1080),
            (audio_slot::LEGS, 0x1090),
        ];

        // Exact source pointer matches work even if `actor` is null or an Item (`actor_matches_local = false`).
        for &(expected_slot, ptr) in &slots {
            assert_eq!(
                match_local_audio_slot(ptr, &slots, false),
                Some(expected_slot)
            );
        }

        // Stereo conversation source on `player -> +0x1A8` (different ptr) maps to Conversation when actor == local_char.
        assert_eq!(
            match_local_audio_slot(0x9999, &slots, true),
            Some(audio_slot::CONVERSATION)
        );
        // Unknown source on an unrelated actor (NPC / remote clone) is ignored.
        assert_eq!(match_local_audio_slot(0x9999, &slots, false), None);
        assert_eq!(match_local_audio_slot(0, &slots, false), None);
        assert_eq!(
            RVA_SOUND_TEMPLATE_PLAY_CORE.rva, 0x7A28E0,
            "verified 7-arg core RVA"
        );
        const {
            assert!(!RVA_SOUND_TEMPLATE_PLAY_CORE.icf_shared);
        }
    }

    #[test]
    fn breathing_mouth_expression_builder_matches_vanilla_exec_breathing_rules() {
        // Orgasm -> breathpleasurehigh<dir> even when type is "soft".
        let (n, w) = build_breathing_mouth_expression("soft", "in", 0.6, 0.2, 0.9).unwrap();
        assert_eq!(n, "breathpleasurehighin");
        assert!((w - 0.6).abs() < 1e-6);

        // Pleasure >= 0.25 and > fatigue -> breathpleasurelow<dir>.
        let (n, w) = build_breathing_mouth_expression("soft", "out", 0.0, 0.5, 0.8).unwrap();
        assert_eq!(n, "breathpleasurelowout");
        assert!((w - 0.5).abs() < 1e-6);

        // Fast breathing with high fatigue -> breath<dir> (no pleasure suffix).
        let (n, w) = build_breathing_mouth_expression("fast", "in", 0.0, 0.3, 0.2).unwrap();
        assert_eq!(n, "breathin");
        assert!((w - 0.8).abs() < 1e-6);

        // Soft resting breathing has no mouth animation; empty direction ignored.
        assert!(build_breathing_mouth_expression("soft", "in", 0.0, 0.1, 0.9).is_none());
        assert!(build_breathing_mouth_expression("fast", "  ", 0.8, 0.8, 0.1).is_none());

        // Floor clamp to 0.25 for fast breathing when rested.
        let (n, w) = build_breathing_mouth_expression("fast", "out", 0.0, 0.0, 0.95).unwrap();
        assert_eq!(n, "breathout");
        assert!((w - 0.25).abs() < 1e-6);
    }

    #[test]
    fn vocal_cooldown_limiter_respects_60ms_template_window() {
        let mut lim = VocalCooldownLimiter::new();
        let t0 = Instant::now();
        let cd = Duration::from_millis(TEMPLATE_SOUND_COOLDOWN_MS);
        assert!(lim.allow_at("7:BreathPleasureHigh", t0, cd));
        assert!(!lim.allow_at("7:BreathPleasureHigh", t0 + Duration::from_millis(30), cd));
        assert!(lim.allow_at("6:SpankSound", t0 + Duration::from_millis(30), cd));
        assert!(lim.allow_at("7:BreathPleasureHigh", t0 + Duration::from_millis(60), cd));
    }
}
