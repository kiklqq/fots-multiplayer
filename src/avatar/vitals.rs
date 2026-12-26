//! Phase A: `Proto.CharacterModel` vitals/traits/emotions/statuses sampling and remote clone
//! application (breathing, skin gloss/heat tint, nipple layer, unconscious state, and skin splats).

use crate::avatar::carry::has_active_carrier_attachment;
use crate::avatar::clone_traits::{
    OFFSET_CHARACTER_MODEL_ALLOW_CHANGING_SKIN_MATERIALS, OFFSET_TRAIT_VALUE,
    set_trait_rested_and_frozen,
};
use crate::avatar::expressions::{RemoteExpressionPlayer, TYPE_FACIAL_FULL};
use crate::avatar::leash::character_has_worn_collar;
use crate::avatar::pose::assert_clone_animated_base_layers;
use crate::avatar::puppet::{
    is_puppet_master_live_and_safe, read_character_puppet_master, read_character_ragdoll,
};
use crate::avatar::reactions::play_remote_speech_on_clone;
use crate::plugin::log_warn_host;
use crate::protocol::{
    CharacterSpeechData, CharacterVitalsData, PeerId, character_attitude, character_status,
    dequantize_signed_i8, dequantize_unit_u8, quantize_signed_f32, quantize_unit_f32,
};
use crate::suppress::{SuppressCategory, SuppressGuard};
use fots_modloader_il2cpp::{Il2CppObject, Il2CppString as RawIl2CppString};
use fots_modloader_sdk::generated::{TypeMeta, offsets, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, Il2CppArray, Il2CppList, Il2CppString, read_field, read_il2cpp_string,
    write_value_field,
};
use fots_modloader_sdk::unity::{Component, is_unity_object_alive};

/// Verified `Proto.CharacterModel` offsets (`dump.cs` TypeDefIndex 2067).
pub const OFFSET_CHARACTER_MODEL_HEALTH: usize = 0x50;
pub const OFFSET_CHARACTER_MODEL_WILLPOWER: usize = 0x68;
pub const OFFSET_CHARACTER_MODEL_COMFORT: usize = 0x70;
pub const OFFSET_CHARACTER_MODEL_STAMINA: usize = 0x88;
pub const OFFSET_CHARACTER_MODEL_FOCUS: usize = 0xA0;
pub const OFFSET_CHARACTER_MODEL_DESIRE: usize = 0xD0;
pub const OFFSET_CHARACTER_MODEL_PLEASURE: usize = 0xD8;
pub const OFFSET_CHARACTER_MODEL_ORGASM: usize = 0xE0;
pub const OFFSET_CHARACTER_MODEL_AFTERGLOW: usize = 0xE8;
pub const OFFSET_CHARACTER_MODEL_TEMPERATURE: usize = 0xF0;
pub const OFFSET_CHARACTER_MODEL_BALANCE: usize = 0xF8;
pub const OFFSET_CHARACTER_MODEL_WETNESS: usize = 0x100;
pub const OFFSET_CHARACTER_MODEL_OIL: usize = 0x108;
pub const OFFSET_CHARACTER_MODEL_SWEAT: usize = 0x110;
pub const OFFSET_CHARACTER_MODEL_CONTENTMENT: usize = 0x118;
pub const OFFSET_CHARACTER_MODEL_EXCITATION: usize = 0x120;
pub const OFFSET_CHARACTER_MODEL_MOTIVATION: usize = 0x128;
pub const OFFSET_CHARACTER_MODEL_SPLATS: usize = 0x130;
pub const OFFSET_CHARACTER_MODEL_TEMPLATE_SET: usize = 0x200;

/// Verified `Proto.Emotion.value` offset (`dump.cs` TypeDefIndex 2142).
pub const OFFSET_EMOTION_VALUE: usize = 0x18;

/// Verified non-ICF RVAs for Phase A vitals, skin visuals, unconscious state, and splats.
pub const RVA_CHARACTER_UPDATE_SKIN_SHINE: usize = 0x7666A0;
pub const RVA_CHARACTER_UPDATE_NIPPLES: usize = 0x766520;
pub const RVA_CHARACTER_UPDATE_SPLATS: usize = 0x766DE0;
pub const RVA_CHARACTER_SET_EYE_AND_HEAD_ANIMATOR_WEIGHT: usize = 0x759350;
pub const RVA_CHARACTER_IS_GAGGED: usize = 0x738B20;
pub const RVA_CHARACTER_IS_BLINDFOLDED: usize = 0x738100;
pub const RVA_CHARACTER_IS_BOUND_ARMS: usize = 0x7381F0;
pub const RVA_CHARACTER_IS_BOUND_LEGS: usize = 0x738310;
pub const RVA_CHARACTER_IS_CONSCIOUS: usize = 0x7384B0;
pub const RVA_CHARACTER_IS_IN_PAIN: usize = 0x739120;
pub const RVA_CHARACTER_IS_HOPPING: usize = 0x738DE0;
pub const RVA_CHARACTER_SET_HOP: usize = 0x759590;
pub const RVA_CHARACTER_IS_SUBMISSIVE: usize = 0x73A540;
pub const RVA_CHARACTER_SET_SUB: usize = 0x75A690;
/// Verified `Proto.Item` & `Proto.Character` attitude / body-override offsets (`dump.cs`, `#430`/`#464`/`#530`).
pub const OFFSET_ITEM_CONTAINED_ATTACHMENTS: usize = 0x448;
pub const OFFSET_CHARACTER_BODY_OVERRIDE_ATTACHMENTS: usize = 0x450;
pub const OFFSET_CHARACTER_ATTITUDE: usize = 0x668;
pub const OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT: usize = 0xBF8;
pub const OFFSET_CHARACTER_CURRENT_ATTITUDE_ATTACHMENT: usize = 0xC00;
const BODY_OVERRIDE_ZONE_ARMS: usize = 3;
pub const RVA_CHARACTER_SET_ATTITUDE: usize = 0x756FB0;
pub const RVA_ITEM_UPDATE_BODY_OVERRIDE_REFERENCES: usize = 0x7F5590;
pub const RVA_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT: usize = 0x7F5380;
pub const RVA_CHARACTER_MODEL_SERIALIZE_SPLATS: usize = 0x77AA10;
pub const RVA_CHARACTER_MODEL_DESERIALIZE_SPLATS: usize = 0x776950;
pub const RVA_CHARACTER_MODEL_REMOVE_ALL_SPLATS: usize = 0x77A5B0;
pub const RVA_RAGDOLL_SET_UPRIGHT: usize = 0x8AEF30;
pub const RVA_RAGDOLL_UPDATE_MUSCLE_VALUES: usize = 0x8B0BA0;

const TYPE_RAGDOLL_CONTROLLER: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "RagdollController",
    typedef_index: 2541,
};

static METHOD_UPDATE_SKIN_SHINE: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"UpdateSkinShine\0",
    0,
    RVA_CHARACTER_UPDATE_SKIN_SHINE,
    "Proto.Character::UpdateSkinShine",
);
static METHOD_UPDATE_NIPPLES: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"UpdateNipples\0",
    0,
    RVA_CHARACTER_UPDATE_NIPPLES,
    "Proto.Character::UpdateNipples",
);
static METHOD_UPDATE_SPLATS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"UpdateSplats\0",
    1,
    RVA_CHARACTER_UPDATE_SPLATS,
    "Proto.Character::UpdateSplats",
);
static METHOD_SET_EYE_AND_HEAD_WEIGHT: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"SetEyeAndHeadAnimatorWeight\0",
    2,
    RVA_CHARACTER_SET_EYE_AND_HEAD_ANIMATOR_WEIGHT,
    "Proto.Character::SetEyeAndHeadAnimatorWeight",
);
static METHOD_IS_GAGGED: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"IsGagged\0",
    0,
    RVA_CHARACTER_IS_GAGGED,
    "Proto.Character::IsGagged",
);
static METHOD_IS_BLINDFOLDED: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"IsBlindfolded\0",
    0,
    RVA_CHARACTER_IS_BLINDFOLDED,
    "Proto.Character::IsBlindfolded",
);
static METHOD_IS_BOUND_ARMS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"IsBoundArms\0",
    0,
    RVA_CHARACTER_IS_BOUND_ARMS,
    "Proto.Character::IsBoundArms",
);
static METHOD_IS_BOUND_LEGS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"IsBoundLegs\0",
    0,
    RVA_CHARACTER_IS_BOUND_LEGS,
    "Proto.Character::IsBoundLegs",
);
static METHOD_IS_CONSCIOUS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"IsConscious\0",
    1,
    RVA_CHARACTER_IS_CONSCIOUS,
    "Proto.Character::IsConscious",
);
static METHOD_IS_IN_PAIN: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"IsInPain\0",
    0,
    RVA_CHARACTER_IS_IN_PAIN,
    "Proto.Character::IsInPain",
);
static METHOD_IS_HOPPING: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"IsHopping\0",
    0,
    RVA_CHARACTER_IS_HOPPING,
    "Proto.Character::IsHopping",
);
static METHOD_SET_HOP: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"SetHop\0",
    1,
    RVA_CHARACTER_SET_HOP,
    "Proto.Character::SetHop",
);
static METHOD_IS_SUBMISSIVE: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"IsSubmissive\0",
    0,
    RVA_CHARACTER_IS_SUBMISSIVE,
    "Proto.Character::IsSubmissive",
);
static METHOD_SET_SUB: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"SetSub\0",
    1,
    RVA_CHARACTER_SET_SUB,
    "Proto.Character::SetSub",
);
static METHOD_SET_ATTITUDE: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"SetAttitude\0",
    1,
    RVA_CHARACTER_SET_ATTITUDE,
    "Proto.Character::SetAttitude",
);

/// Normalize a raw `Proto.Character.Attitude` (`i32`) into one of the 3 verified enum values
/// (`Submissive = 100`, `Casual = 200`, `Dominant = 300`, `#430`).
#[inline]
pub const fn normalize_character_attitude(raw: i32) -> i16 {
    match raw {
        100 => character_attitude::SUBMISSIVE,
        300 => character_attitude::DOMINANT,
        _ => character_attitude::CASUAL,
    }
}

/// Resolve effective character attitude from `Proto.Character.attitude (+0x668)` and
/// `currentSubAttachment (+0xBF8)` so `SubToggle` overrides BOTH `Casual` and `Dominant` (`#530`/`#531`).
#[inline]
pub const fn resolve_effective_character_attitude(
    raw_attitude: i32,
    has_sub_attachment: bool,
) -> i16 {
    if has_sub_attachment {
        character_attitude::SUBMISSIVE
    } else {
        normalize_character_attitude(raw_attitude)
    }
}
static METHOD_UPDATE_BODY_OVERRIDE_REFERENCES: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"UpdateBodyOverrideReferences\0",
    1,
    RVA_ITEM_UPDATE_BODY_OVERRIDE_REFERENCES,
    "Proto.Item::UpdateBodyOverrideReferences",
);
static METHOD_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"UpdateBodyOverrideLayerWeight\0",
    2,
    RVA_ITEM_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT,
    "Proto.Item::UpdateBodyOverrideLayerWeight",
);

/// Synchronously update stance-dependent `BodyOverride` Animator layer weights
/// (`Standing +0x24C`, `Crouching +0x250`, `Prone +0x254`, `Sitting +0x258`) matching vanilla
/// `Character::SetStance` (`0x75A340`, `#530`/`#531`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub(crate) unsafe fn update_character_body_override_layer_weight(
    character: *mut Il2CppObject,
    mut stance: i32,
) {
    unsafe {
        if !is_unity_object_alive(character) {
            return;
        }
        let _guard = SuppressGuard::enter(SuppressCategory::Items);
        let mut duration: f32 = 0.0;
        let _ =
            METHOD_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT.call2(character, &mut stance, &mut duration);
    }
}

/// Synchronously refresh `Proto.Character`'s body-override Animator layer references & weights
/// (`duration = 0.0` skips DOTween and writes `Animator.SetLayerWeight` immediately, `#345`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub(crate) unsafe fn refresh_character_body_overrides(character: *mut Il2CppObject) {
    unsafe {
        if !is_unity_object_alive(character) {
            return;
        }
        let mut phase: i32 = 1;
        let _ = METHOD_UPDATE_BODY_OVERRIDE_REFERENCES.call1(character, &mut phase);
        let mut stance: i32 = read_field(character, offsets::proto::character::instance::STANCE);
        let mut duration: f32 = 0.0;
        let _ =
            METHOD_UPDATE_BODY_OVERRIDE_LAYER_WEIGHT.call2(character, &mut stance, &mut duration);
    }
}
static METHOD_SERIALIZE_SPLATS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER_MODEL,
    b"SerializeSplats\0",
    0,
    RVA_CHARACTER_MODEL_SERIALIZE_SPLATS,
    "Proto.CharacterModel::SerializeSplats",
);
static METHOD_DESERIALIZE_SPLATS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER_MODEL,
    b"DeserializeSplats\0",
    1,
    RVA_CHARACTER_MODEL_DESERIALIZE_SPLATS,
    "Proto.CharacterModel::DeserializeSplats",
);
static METHOD_REMOVE_ALL_SPLATS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER_MODEL,
    b"RemoveAllSplats\0",
    0,
    RVA_CHARACTER_MODEL_REMOVE_ALL_SPLATS,
    "Proto.CharacterModel::RemoveAllSplats",
);
static METHOD_RAGDOLL_SET_UPRIGHT: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_RAGDOLL_CONTROLLER,
    b"SetUpright\0",
    2,
    RVA_RAGDOLL_SET_UPRIGHT,
    "Proto.RagdollController::SetUpright",
);
static METHOD_RAGDOLL_UPDATE_MUSCLE_VALUES: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_RAGDOLL_CONTROLLER,
    b"UpdateMuscleValues\0",
    1,
    RVA_RAGDOLL_UPDATE_MUSCLE_VALUES,
    "Proto.RagdollController::UpdateMuscleValues",
);

/// Minimum interval (seconds) between `Character::UpdateSkinShine` invokes on a remote clone.
const SKIN_SHINE_MIN_INTERVAL_SECS: f32 = 0.5;
/// Interval (seconds) between `Character::UpdateSplats` ticks when a clone has active splats.
const SPLATS_TICK_INTERVAL_SECS: f32 = 1.0;
/// Quantized delta threshold (`~0.8%`) triggering `UpdateSkinShine` / `UpdateNipples`.
const VISUAL_DELTA_THRESHOLD: u8 = 2;

/// Overhead vitals status bubble tuning (`#270`): muted colors, 3.5s duration, 6.0s per-status
/// cooldown, and hysteresis thresholds for stamina & temperature.
pub const STATUS_BUBBLE_DURATION_SECS: f32 = 3.5;
pub const STATUS_BUBBLE_COOLDOWN_SECS: f32 = 6.0;
pub const STATUS_EXHAUSTED_ENTER: f32 = 0.15;
pub const STATUS_EXHAUSTED_REARM: f32 = 0.30;
pub const STATUS_SHIVERING_ENTER: f32 = 0.20;
pub const STATUS_SHIVERING_REARM: f32 = 0.32;

/// Distinct overhead vitals/status notifications emitted strictly on state edge transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum StatusBubbleKind {
    Unconscious = 0,
    WakingUp = 1,
    Overwhelmed = 2,
    InPain = 3,
    Exhausted = 4,
    Shivering = 5,
}

impl StatusBubbleKind {
    pub const COUNT: usize = 6;

    /// Muted, tasteful TMP rich-text overhead label (`#270`).
    #[inline]
    pub const fn rich_text(self) -> &'static str {
        match self {
            Self::Unconscious => "<color=#C98B8B>Unconscious</color>",
            Self::WakingUp => "<color=#9EC4A6>Waking up...</color>",
            Self::Overwhelmed => "<color=#D1A3C4>Overwhelmed</color>",
            Self::InPain => "<color=#D69A7A>In pain</color>",
            Self::Exhausted => "<color=#D4B886>Exhausted</color>",
            Self::Shivering => "<color=#96B8CE>Shivering</color>",
        }
    }
}

/// Per-peer cached vitals, visual-refresh throttle, and overhead status bubble hysteresis state.
#[derive(Debug)]
pub struct RemoteVitalsState {
    pub latest: Option<CharacterVitalsData>,
    pub last_visual_applied: Option<CharacterVitalsData>,
    pub skin_shine_cooldown_secs: f32,
    pub skin_shine_dirty: bool,
    pub splats_tick_secs: f32,
    pub has_splats: bool,
    pub exhausted_armed: bool,
    pub shivering_armed: bool,
    pub status_cooldowns: [f32; StatusBubbleKind::COUNT],
    pub speech_bubble_active_secs: f32,
    pub attitude_null_after_set: Option<i16>,
}

impl Default for RemoteVitalsState {
    fn default() -> Self {
        Self {
            latest: None,
            last_visual_applied: None,
            skin_shine_cooldown_secs: 0.0,
            skin_shine_dirty: false,
            splats_tick_secs: 0.0,
            has_splats: false,
            exhausted_armed: true,
            shivering_armed: true,
            status_cooldowns: [0.0; StatusBubbleKind::COUNT],
            speech_bubble_active_secs: 0.0,
            attitude_null_after_set: None,
        }
    }
}

impl RemoteVitalsState {
    /// Record that an RP chat or voice speech bubble is currently visible above this peer so
    /// status bubbles never overwrite active chat/speech text.
    #[inline]
    pub fn note_speech_bubble_active(&mut self, duration_secs: f32) {
        if duration_secs.is_finite() && duration_secs > 0.0 {
            self.speech_bubble_active_secs = self
                .speech_bubble_active_secs
                .max(duration_secs.clamp(0.5, 15.0));
        }
    }

    /// Advance overhead status cooldowns and active speech-bubble suppression timer by `dt_secs`.
    pub fn advance_status_timers(&mut self, dt_secs: f32) {
        let dt = dt_secs.clamp(0.0, 0.25);
        for cd in &mut self.status_cooldowns {
            if *cd > 0.0 {
                *cd = (*cd - dt).max(0.0);
            }
        }
        if self.speech_bubble_active_secs > 0.0 {
            self.speech_bubble_active_secs = (self.speech_bubble_active_secs - dt).max(0.0);
        }
    }

    /// Evaluate vitals/status edge transitions (`prev -> next`) with hysteresis and per-status
    /// cooldowns. Returns `Some(kind)` ONLY after initial sync, on a fresh edge transition whose
    /// cooldown has expired, and only while no active RP chat/speech bubble is showing.
    pub fn evaluate_status_bubble(
        &mut self,
        prev: Option<CharacterVitalsData>,
        next: &CharacterVitalsData,
    ) -> Option<StatusBubbleKind> {
        let stamina = dequantize_unit_u8(next.stamina);
        let temp = dequantize_unit_u8(next.temperature);

        let Some(prev) = prev else {
            // Seed hysteresis latches on first sync without emitting join-time status spam.
            self.exhausted_armed = stamina >= STATUS_EXHAUSTED_REARM;
            self.shivering_armed = temp >= STATUS_SHIVERING_REARM;
            return None;
        };

        let was_conscious = (prev.status_flags & character_status::CONSCIOUS) != 0;
        let now_conscious = (next.status_flags & character_status::CONSCIOUS) != 0;
        let was_cumming = (prev.status_flags & character_status::CUMMING) != 0;
        let now_cumming = (next.status_flags & character_status::CUMMING) != 0;
        let was_in_pain = (prev.status_flags & character_status::IN_PAIN) != 0;
        let now_in_pain = (next.status_flags & character_status::IN_PAIN) != 0;

        // Update hysteresis latches unconditionally so they stay accurate even during chat.
        let exhausted_edge = if self.exhausted_armed && stamina < STATUS_EXHAUSTED_ENTER {
            self.exhausted_armed = false;
            true
        } else {
            if !self.exhausted_armed && stamina >= STATUS_EXHAUSTED_REARM {
                self.exhausted_armed = true;
            }
            false
        };
        let shivering_edge = if self.shivering_armed && temp < STATUS_SHIVERING_ENTER {
            self.shivering_armed = false;
            true
        } else {
            if !self.shivering_armed && temp >= STATUS_SHIVERING_REARM {
                self.shivering_armed = true;
            }
            false
        };

        let candidate = if was_conscious && !now_conscious {
            Some(StatusBubbleKind::Unconscious)
        } else if !was_conscious && now_conscious {
            Some(StatusBubbleKind::WakingUp)
        } else if now_conscious && !was_cumming && now_cumming {
            Some(StatusBubbleKind::Overwhelmed)
        } else if now_conscious && !was_in_pain && now_in_pain {
            Some(StatusBubbleKind::InPain)
        } else if now_conscious && exhausted_edge {
            Some(StatusBubbleKind::Exhausted)
        } else if now_conscious && shivering_edge {
            Some(StatusBubbleKind::Shivering)
        } else {
            None
        }?;

        // Never overwrite an active RP chat / voice bubble, and respect per-status 6s cooldown.
        if self.speech_bubble_active_secs > 0.0 {
            return None;
        }
        let slot = candidate as usize;
        if self.status_cooldowns[slot] > 0.0 {
            return None;
        }
        self.status_cooldowns[slot] = STATUS_BUBBLE_COOLDOWN_SECS;
        Some(candidate)
    }
}

#[inline]
unsafe fn read_trait_unit(model: *mut Il2CppObject, field_off: usize, default: f32) -> f32 {
    unsafe {
        let trait_ptr: *mut Il2CppObject = read_field(model, field_off);
        if trait_ptr.is_null() {
            return default;
        }
        let val: f32 = read_field(trait_ptr, OFFSET_TRAIT_VALUE);
        if val.is_finite() {
            val.clamp(0.0, 1.0)
        } else {
            default
        }
    }
}

#[inline]
unsafe fn read_emotion_signed(model: *mut Il2CppObject, field_off: usize) -> f32 {
    unsafe {
        let emo_ptr: *mut Il2CppObject = read_field(model, field_off);
        if emo_ptr.is_null() {
            return 0.0;
        }
        let val: f32 = read_field(emo_ptr, OFFSET_EMOTION_VALUE);
        if val.is_finite() {
            val.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    }
}

#[inline]
unsafe fn write_emotion_value(model: *mut Il2CppObject, field_off: usize, value: f32) {
    unsafe {
        let emo_ptr: *mut Il2CppObject = read_field(model, field_off);
        if !emo_ptr.is_null() {
            write_value_field::<f32>(emo_ptr, OFFSET_EMOTION_VALUE, value.clamp(-1.0, 1.0));
        }
    }
}

/// Sample all 14 `Proto.Trait` values, 3 `Proto.Emotion` values, and discrete status flags
/// from `local_char` into a quantized [`CharacterVitalsData`] packet.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn read_local_character_vitals(
    local_char: *mut Il2CppObject,
    peer_id: PeerId,
    seq: u16,
) -> Option<CharacterVitalsData> {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return None;
        }
        let model: *mut Il2CppObject =
            read_field(local_char, offsets::proto::character::instance::MODEL);
        if !is_unity_object_alive(model) {
            return None;
        }

        let health = read_trait_unit(model, OFFSET_CHARACTER_MODEL_HEALTH, 1.0);
        let willpower = read_trait_unit(model, OFFSET_CHARACTER_MODEL_WILLPOWER, 1.0);
        let comfort = read_trait_unit(model, OFFSET_CHARACTER_MODEL_COMFORT, 1.0);
        let stamina = read_trait_unit(model, OFFSET_CHARACTER_MODEL_STAMINA, 1.0);
        let focus = read_trait_unit(model, OFFSET_CHARACTER_MODEL_FOCUS, 1.0);
        let desire = read_trait_unit(model, OFFSET_CHARACTER_MODEL_DESIRE, 0.0);
        let pleasure = read_trait_unit(model, OFFSET_CHARACTER_MODEL_PLEASURE, 0.0);
        let orgasm = read_trait_unit(model, OFFSET_CHARACTER_MODEL_ORGASM, 0.0);
        let afterglow = read_trait_unit(model, OFFSET_CHARACTER_MODEL_AFTERGLOW, 0.0);
        let temperature = read_trait_unit(model, OFFSET_CHARACTER_MODEL_TEMPERATURE, 0.5);
        let balance = read_trait_unit(model, OFFSET_CHARACTER_MODEL_BALANCE, 1.0);
        let wetness = read_trait_unit(model, OFFSET_CHARACTER_MODEL_WETNESS, 0.0);
        let oil = read_trait_unit(model, OFFSET_CHARACTER_MODEL_OIL, 0.0);
        let sweat = read_trait_unit(model, OFFSET_CHARACTER_MODEL_SWEAT, 0.0);

        let contentment = read_emotion_signed(model, OFFSET_CHARACTER_MODEL_CONTENTMENT);
        let excitation = read_emotion_signed(model, OFFSET_CHARACTER_MODEL_EXCITATION);
        let motivation = read_emotion_signed(model, OFFSET_CHARACTER_MODEL_MOTIVATION);

        let mut flags = 0u16;
        let alive = health > 0.0;
        if alive {
            flags |= character_status::ALIVE;
        }
        let mut need_alive: u8 = 1;
        let conscious = METHOD_IS_CONSCIOUS
            .call1_unbox::<u8, _>(local_char, &mut need_alive)
            .map_or(alive && focus > 0.0, |v| v != 0);
        if conscious {
            flags |= character_status::CONSCIOUS;
        }
        if orgasm > 0.0 {
            flags |= character_status::CUMMING;
        }
        if METHOD_IS_IN_PAIN
            .call0_unbox::<u8>(local_char)
            .is_ok_and(|v| v != 0)
        {
            flags |= character_status::IN_PAIN;
        }
        if METHOD_IS_GAGGED
            .call0_unbox::<u8>(local_char)
            .is_ok_and(|v| v != 0)
        {
            flags |= character_status::GAGGED;
        }
        if METHOD_IS_BLINDFOLDED
            .call0_unbox::<u8>(local_char)
            .is_ok_and(|v| v != 0)
        {
            flags |= character_status::BLINDFOLDED;
        }
        if METHOD_IS_BOUND_ARMS
            .call0_unbox::<u8>(local_char)
            .is_ok_and(|v| v != 0)
        {
            flags |= character_status::BOUND_ARMS;
        }
        if METHOD_IS_BOUND_LEGS
            .call0_unbox::<u8>(local_char)
            .is_ok_and(|v| v != 0)
        {
            flags |= character_status::BOUND_LEGS;
        }
        let control_mode: i32 = read_field(
            local_char,
            offsets::proto::character::instance::CONTROL_MODE,
        );
        if conscious && control_mode == 0 {
            flags |= character_status::UPRIGHT;
        }
        if METHOD_IS_HOPPING
            .call0_unbox::<u8>(local_char)
            .is_ok_and(|v| v != 0)
        {
            flags |= character_status::HOPPING;
        }
        let attitude_raw: i32 = read_field(local_char, OFFSET_CHARACTER_ATTITUDE);
        let has_sub_attachment =
            !read_field::<*mut Il2CppObject>(local_char, OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT)
                .is_null();
        let attitude = resolve_effective_character_attitude(attitude_raw, has_sub_attachment);
        if has_sub_attachment
            || attitude == character_attitude::SUBMISSIVE
            || METHOD_IS_SUBMISSIVE
                .call0_unbox::<u8>(local_char)
                .is_ok_and(|v| v != 0)
        {
            flags |= character_status::SUBMISSIVE;
        }
        if character_has_worn_collar(local_char) {
            flags |= character_status::HAS_COLLAR;
        }

        Some(CharacterVitalsData {
            peer_id,
            seq,
            status_flags: flags,
            attitude,
            health: quantize_unit_f32(health),
            willpower: quantize_unit_f32(willpower),
            comfort: quantize_unit_f32(comfort),
            stamina: quantize_unit_f32(stamina),
            focus: quantize_unit_f32(focus),
            desire: quantize_unit_f32(desire),
            pleasure: quantize_unit_f32(pleasure),
            orgasm: quantize_unit_f32(orgasm),
            afterglow: quantize_unit_f32(afterglow),
            temperature: quantize_unit_f32(temperature),
            balance: quantize_unit_f32(balance),
            wetness: quantize_unit_f32(wetness),
            oil: quantize_unit_f32(oil),
            sweat: quantize_unit_f32(sweat),
            contentment: quantize_signed_f32(contentment),
            excitation: quantize_signed_f32(excitation),
            motivation: quantize_signed_f32(motivation),
        })
    }
}

/// Write all 14 synced `Proto.Trait` fields (keeping `frozen = 1`), all 3 `Proto.Emotion` fields,
/// and `allowChangingSkinMaterials (+0x35) = 0` into `clone_model`.
///
/// Refuses all writes when `clone_model` is null or aliases `local_model`.
///
/// # Safety
/// `clone_model` must be null or point to a valid writable `Proto.CharacterModel` (or >= `0x130`
/// aligned test buffer).
pub unsafe fn apply_vitals_to_clone_model(
    clone_model: *mut Il2CppObject,
    local_model: *mut Il2CppObject,
    vitals: &CharacterVitalsData,
) -> usize {
    unsafe {
        if clone_model.is_null() || (!local_model.is_null() && clone_model == local_model) {
            return 0;
        }
        write_value_field::<u8>(
            clone_model,
            OFFSET_CHARACTER_MODEL_ALLOW_CHANGING_SKIN_MATERIALS,
            0,
        );

        let pairs: [(usize, f32); 14] = [
            (
                OFFSET_CHARACTER_MODEL_HEALTH,
                dequantize_unit_u8(vitals.health),
            ),
            (
                OFFSET_CHARACTER_MODEL_WILLPOWER,
                dequantize_unit_u8(vitals.willpower),
            ),
            (
                OFFSET_CHARACTER_MODEL_COMFORT,
                dequantize_unit_u8(vitals.comfort),
            ),
            (
                OFFSET_CHARACTER_MODEL_STAMINA,
                dequantize_unit_u8(vitals.stamina),
            ),
            (
                OFFSET_CHARACTER_MODEL_FOCUS,
                dequantize_unit_u8(vitals.focus),
            ),
            (
                OFFSET_CHARACTER_MODEL_DESIRE,
                dequantize_unit_u8(vitals.desire),
            ),
            (
                OFFSET_CHARACTER_MODEL_PLEASURE,
                dequantize_unit_u8(vitals.pleasure),
            ),
            (
                OFFSET_CHARACTER_MODEL_ORGASM,
                dequantize_unit_u8(vitals.orgasm),
            ),
            (
                OFFSET_CHARACTER_MODEL_AFTERGLOW,
                dequantize_unit_u8(vitals.afterglow),
            ),
            (
                OFFSET_CHARACTER_MODEL_TEMPERATURE,
                dequantize_unit_u8(vitals.temperature),
            ),
            (
                OFFSET_CHARACTER_MODEL_BALANCE,
                dequantize_unit_u8(vitals.balance),
            ),
            (
                OFFSET_CHARACTER_MODEL_WETNESS,
                dequantize_unit_u8(vitals.wetness),
            ),
            (OFFSET_CHARACTER_MODEL_OIL, dequantize_unit_u8(vitals.oil)),
            (
                OFFSET_CHARACTER_MODEL_SWEAT,
                dequantize_unit_u8(vitals.sweat),
            ),
        ];

        let mut updated = 0usize;
        for (off, val) in pairs {
            let trait_ptr: *mut Il2CppObject = read_field(clone_model, off);
            if !trait_ptr.is_null() {
                set_trait_rested_and_frozen(trait_ptr, val);
                updated += 1;
            }
        }

        write_emotion_value(
            clone_model,
            OFFSET_CHARACTER_MODEL_CONTENTMENT,
            dequantize_signed_i8(vitals.contentment),
        );
        write_emotion_value(
            clone_model,
            OFFSET_CHARACTER_MODEL_EXCITATION,
            dequantize_signed_i8(vitals.excitation),
        );
        write_emotion_value(
            clone_model,
            OFFSET_CHARACTER_MODEL_MOTIVATION,
            dequantize_signed_i8(vitals.motivation),
        );

        updated
    }
}

/// Apply a received [`CharacterVitalsData`] packet directly onto `clone_char` (writing all 14
/// traits + 3 emotions with `allowChangingSkinMaterials = 0`, invoking `UpdateSkinShine` and
/// `UpdateNipples`, and driving unconscious/orgasm visual transitions).
///
/// # Safety
/// Must be called on the Unity main thread with a live `clone_char` distinct from `local_char`.
pub unsafe fn apply_remote_vitals_to_clone(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    vitals: &CharacterVitalsData,
) {
    unsafe {
        let mut state = RemoteVitalsState::default();
        let mut expr = RemoteExpressionPlayer::new();
        apply_remote_vitals_with_state(clone_char, local_char, vitals, &mut state, &mut expr);
    }
}

pub(crate) unsafe fn apply_remote_vitals_with_state(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    vitals: &CharacterVitalsData,
    state: &mut RemoteVitalsState,
    expr_player: &mut RemoteExpressionPlayer,
) {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return;
        }
        let local_model: *mut Il2CppObject = if is_unity_object_alive(local_char) {
            read_field(local_char, offsets::proto::character::instance::MODEL)
        } else {
            core::ptr::null_mut()
        };
        let clone_model: *mut Il2CppObject =
            read_field(clone_char, offsets::proto::character::instance::MODEL);
        if !is_unity_object_alive(clone_model) || clone_model == local_model {
            return;
        }

        let prev = state.last_visual_applied;
        let _ = apply_vitals_to_clone_model(clone_model, local_model, vitals);
        state.latest = Some(*vitals);

        let shine_changed =
            prev.is_none_or(|p| vitals.skin_shine_changed(&p, VISUAL_DELTA_THRESHOLD));
        if shine_changed {
            if state.skin_shine_cooldown_secs <= 0.0 {
                invoke_clone_skin_shine(clone_char, clone_model);
                state.skin_shine_cooldown_secs = SKIN_SHINE_MIN_INTERVAL_SECS;
                state.skin_shine_dirty = false;
            } else {
                state.skin_shine_dirty = true;
            }
        }

        if prev.is_none_or(|p| vitals.nipples_changed(&p, VISUAL_DELTA_THRESHOLD)) {
            let _ = METHOD_UPDATE_NIPPLES.call0(clone_char);
        }

        let prev_flags = prev.map_or(character_status::RESTED_DEFAULT, |p| p.status_flags);
        let was_conscious = (prev_flags & character_status::CONSCIOUS) != 0;
        let now_conscious = (vitals.status_flags & character_status::CONSCIOUS) != 0;
        if was_conscious != now_conscious {
            let mut weight: f32 = if now_conscious { 1.0 } else { 0.0 };
            let mut dur: f32 = 0.25;
            let _ = METHOD_SET_EYE_AND_HEAD_WEIGHT.call2(clone_char, &mut weight, &mut dur);

            if !now_conscious {
                expr_player.start_named(
                    clone_char,
                    TYPE_FACIAL_FULL,
                    "asleep",
                    100,
                    1.0,
                    0.25,
                    -1.0,
                    0.25,
                );
            } else {
                expr_player.stop_slot(TYPE_FACIAL_FULL, 0.25);
            }

            let local_tf = Component::transform(local_char).unwrap_or(core::ptr::null_mut());
            let local_ragdoll = read_character_ragdoll(local_char);
            let local_pm = read_character_puppet_master(local_char);
            let clone_ragdoll = read_character_ragdoll(clone_char);
            if !clone_ragdoll.is_null() && clone_ragdoll != local_ragdoll {
                let clone_pm = read_character_puppet_master(clone_char);
                if is_puppet_master_live_and_safe(clone_pm, local_pm, local_tf) {
                    let mut upright: u8 = u8::from(now_conscious);
                    let mut force_ev: u8 = 0;
                    let _ = METHOD_RAGDOLL_SET_UPRIGHT.call2(
                        clone_ragdoll,
                        &mut upright,
                        &mut force_ev,
                    );
                    if !now_conscious {
                        let mut m_dur: f32 = 0.25;
                        let _ =
                            METHOD_RAGDOLL_UPDATE_MUSCLE_VALUES.call1(clone_ragdoll, &mut m_dur);
                    }
                }
            }
        }

        let was_cumming = (prev_flags & character_status::CUMMING) != 0;
        let now_cumming = (vitals.status_flags & character_status::CUMMING) != 0;
        if now_conscious && was_cumming != now_cumming {
            if now_cumming {
                expr_player.start_named(
                    clone_char,
                    TYPE_FACIAL_FULL,
                    "orgasm1",
                    100,
                    1.0,
                    0.15,
                    -1.0,
                    0.35,
                );
            } else {
                expr_player.stop_slot(TYPE_FACIAL_FULL, 0.35);
            }
        }

        let was_hopping = prev.is_some_and(|p| (p.status_flags & character_status::HOPPING) != 0);
        let now_hopping = (vitals.status_flags & character_status::HOPPING) != 0;
        let prev_att = prev.map_or(character_attitude::CASUAL, |p| {
            normalize_character_attitude(i32::from(p.attitude))
        });
        let now_att = normalize_character_attitude(i32::from(vitals.attitude));
        let attitude_needs_apply = prev.is_none()
            || prev_att != now_att
            || (state.attitude_null_after_set != Some(now_att)
                && !is_clone_attitude_attachment_healthy(clone_char, now_att));
        if was_hopping != now_hopping || attitude_needs_apply {
            let _guard = SuppressGuard::enter(SuppressCategory::Items);
            if was_hopping != now_hopping {
                let mut val: u8 = u8::from(now_hopping);
                let _ = METHOD_SET_HOP.call1(clone_char, &mut val);
            }
            if attitude_needs_apply {
                let has_att = apply_clone_attitude_core(clone_char, now_att);
                state.attitude_null_after_set = (!has_att).then_some(now_att);
            }
            refresh_character_body_overrides(clone_char);
            let local_anim: *mut Il2CppObject = if is_unity_object_alive(local_char) {
                read_field(local_char, offsets::proto::character::instance::ANIMATOR)
            } else {
                core::ptr::null_mut()
            };
            assert_clone_animated_base_layers(clone_char, local_anim);
        }

        if let Some(status_kind) = state.evaluate_status_bubble(prev, vitals) {
            let bubble = CharacterSpeechData {
                peer_id: vitals.peer_id,
                speech_type: 1,
                duration: STATUS_BUBBLE_DURATION_SECS,
                volume: 0.7,
                clarity: 1.0,
                node_full_name: String::new(),
                text: status_kind.rich_text().to_string(),
            };
            let _ = play_remote_speech_on_clone(clone_char, local_char, "", &bubble);
        }

        state.last_visual_applied = Some(*vitals);
    }
}

/// Returns `true` if `clone_char`'s live `attitude (+0x668)` matches `expected_att` AND its
/// `currentAttitudeAttachment (+0xC00)` is non-null and still present in `containedAttachments (+0x448)`.
unsafe fn is_clone_attitude_attachment_healthy(
    clone_char: *mut Il2CppObject,
    expected_att: i16,
) -> bool {
    unsafe {
        let live_att =
            normalize_character_attitude(read_field::<i32>(clone_char, OFFSET_CHARACTER_ATTITUDE));
        if live_att != expected_att {
            return false;
        }
        let att_ptr: *mut Il2CppObject =
            read_field(clone_char, OFFSET_CHARACTER_CURRENT_ATTITUDE_ATTACHMENT);
        if att_ptr.is_null() {
            return false;
        }
        let list_ptr: *mut Il2CppObject = read_field(clone_char, OFFSET_ITEM_CONTAINED_ATTACHMENTS);
        Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr)
            .is_some_and(|l| l.as_slice().contains(&att_ptr))
    }
}

unsafe fn apply_clone_attitude_core(clone_char: *mut Il2CppObject, target_att: i16) -> bool {
    unsafe {
        let mut att_i32 = i32::from(target_att);
        if let Err(err) = METHOD_SET_ATTITUDE.call1(clone_char, &mut att_i32) {
            log_warn_host(
                "mp-avatar",
                format!(
                    "Character::SetAttitude({att_i32}) failed on clone=0x{:X}: {err}",
                    clone_char as usize
                ),
            );
            // Call `SetSub` BEFORE writing `OFFSET_CHARACTER_ATTITUDE` because `SetSub(true)`
            // early-returns whenever `controlMode == 0 && attitude == 100` (`#530`/`#531`).
            let mut sub_val: u8 = u8::from(target_att == character_attitude::SUBMISSIVE);
            let _ = METHOD_SET_SUB.call1(clone_char, &mut sub_val);
            write_value_field::<i32>(clone_char, OFFSET_CHARACTER_ATTITUDE, att_i32);
        }
        !read_field::<*mut Il2CppObject>(clone_char, OFFSET_CHARACTER_CURRENT_ATTITUDE_ATTACHMENT)
            .is_null()
    }
}

/// Re-apply a peer's active `Attitude` after `apply_dummy_skin_and_appearance` swaps
/// `clone_model.template` so preset swaps never drop Submissive/Casual/Dominant posture (`#531`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `clone_char` distinct from `local_char`.
pub(crate) unsafe fn reapply_clone_attitude_after_appearance(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    state: &mut RemoteVitalsState,
) {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return;
        }
        state.attitude_null_after_set = None;
        let target_att = state.latest.map_or(character_attitude::CASUAL, |v| {
            normalize_character_attitude(i32::from(v.attitude))
        });
        let _guard = SuppressGuard::enter(SuppressCategory::Items);
        let has_att = apply_clone_attitude_core(clone_char, target_att);
        state.attitude_null_after_set = (!has_att).then_some(target_att);
        refresh_character_body_overrides(clone_char);
        let local_anim: *mut Il2CppObject = if is_unity_object_alive(local_char) {
            read_field(local_char, offsets::proto::character::instance::ANIMATOR)
        } else {
            core::ptr::null_mut()
        };
        assert_clone_animated_base_layers(clone_char, local_anim);
    }
}

/// Resolve the target `OverrideArms` Animator layer weight: when `has_active_arms_override` is
/// `true` (attitude/carry/restraint), never lower the layer below its current weight during
/// `Shift` release fade-out (`1.0 -> 0.05 -> 0.0`), returning `None` to skip writing (`#530`/`#531`).
pub fn resolve_override_arms_layer_weight(
    requested: f32,
    current_layer_weight: f32,
    has_active_arms_override: bool,
) -> Option<f32> {
    let req = if requested.is_finite() {
        requested.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if !has_active_arms_override {
        return Some(req);
    }
    let cur = if current_layer_weight.is_finite() && current_layer_weight >= 0.0 {
        current_layer_weight.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if req > cur + 1e-3 { Some(req) } else { None }
}

/// Returns `true` when `clone_char` has an active Arms body-override source (carry attachment,
/// `currentSubAttachment (+0xBF8)`, non-Casual `currentAttitudeAttachment (+0xC00)`, or any
/// entry in `bodyOverrideAttachments (+0x450)[Arms=3]`) so `drive_dummy_pose` never clobbers
/// `OverrideArms` back to `0.0` (`#464`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub(crate) unsafe fn clone_has_active_arms_override(clone_char: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(clone_char) {
            return false;
        }
        if has_active_carrier_attachment(clone_char) {
            return true;
        }
        if !read_field::<*mut Il2CppObject>(clone_char, OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT)
            .is_null()
        {
            return true;
        }
        let att_ptr: *mut Il2CppObject =
            read_field(clone_char, OFFSET_CHARACTER_CURRENT_ATTITUDE_ATTACHMENT);
        if !att_ptr.is_null() {
            let att_raw: i32 = read_field(clone_char, OFFSET_CHARACTER_ATTITUDE);
            if normalize_character_attitude(att_raw) != character_attitude::CASUAL {
                return true;
            }
        }
        let overrides_ptr: *mut Il2CppObject =
            read_field(clone_char, OFFSET_CHARACTER_BODY_OVERRIDE_ATTACHMENTS);
        if let Some(zones) = Il2CppArray::<*mut Il2CppObject>::from_raw(overrides_ptr)
            && let Some(&arms_list) = zones.as_slice().get(BODY_OVERRIDE_ZONE_ARMS)
            && Il2CppList::<*mut Il2CppObject>::from_raw(arms_list)
                .is_some_and(|l| !l.as_slice().is_empty())
        {
            return true;
        }
        false
    }
}

#[inline]
unsafe fn invoke_clone_skin_shine(clone_char: *mut Il2CppObject, clone_model: *mut Il2CppObject) {
    unsafe {
        // Re-assert shared-PhysicMaterial protection and ensure templateSet (+0x200) is set.
        write_value_field::<u8>(
            clone_model,
            OFFSET_CHARACTER_MODEL_ALLOW_CHANGING_SKIN_MATERIALS,
            0,
        );
        if read_field::<u8>(clone_model, OFFSET_CHARACTER_MODEL_TEMPLATE_SET) != 0 {
            let _ = METHOD_UPDATE_SKIN_SHINE.call0(clone_char);
        }
    }
}

/// Advance deferred skin-shine / splats timers once per frame inside `drive_dummy_pose`.
pub(crate) unsafe fn tick_remote_vitals_timers(
    clone_char: *mut Il2CppObject,
    clone_model: *mut Il2CppObject,
    state: &mut RemoteVitalsState,
    dt_secs: f32,
) {
    unsafe {
        let dt = dt_secs.clamp(0.0, 0.25);
        state.advance_status_timers(dt);
        if state.skin_shine_cooldown_secs > 0.0 {
            state.skin_shine_cooldown_secs = (state.skin_shine_cooldown_secs - dt).max(0.0);
        }
        if state.skin_shine_dirty && state.skin_shine_cooldown_secs <= 0.0 {
            if is_unity_object_alive(clone_model) {
                invoke_clone_skin_shine(clone_char, clone_model);
            }
            state.skin_shine_cooldown_secs = SKIN_SHINE_MIN_INTERVAL_SECS;
            state.skin_shine_dirty = false;
        }

        if state.has_splats {
            state.splats_tick_secs += dt;
            if state.splats_tick_secs >= SPLATS_TICK_INTERVAL_SECS {
                let mut step = state.splats_tick_secs;
                state.splats_tick_secs = 0.0;
                let _ = METHOD_UPDATE_SPLATS.call1(clone_char, &mut step);
            }
        }
    }
}

/// Serialize `local_char.model`'s active skin splats (`CharacterModel::SerializeSplats` `0x77AA10`),
/// returning `Some("")` when no splats are active.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn read_local_character_splats(local_char: *mut Il2CppObject) -> Option<String> {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return None;
        }
        let model: *mut Il2CppObject =
            read_field(local_char, offsets::proto::character::instance::MODEL);
        if !is_unity_object_alive(model) {
            return None;
        }
        let splats_ptr: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_SPLATS);
        let count = Il2CppList::<*mut Il2CppObject>::from_raw(splats_ptr).map_or(0, |l| l.len());
        if count == 0 {
            return Some(String::new());
        }
        let raw = METHOD_SERIALIZE_SPLATS.call0(model).ok()?;
        Some(read_il2cpp_string(raw as *mut RawIl2CppString).unwrap_or_default())
    }
}

/// Apply a serialized splats snapshot onto `clone_char.model` under `SuppressCategory::Vitals`.
/// Empty string clears all splats via `RemoveAllSplats()` (`0x77A5B0`).
///
/// # Safety
/// Must be called on the Unity main thread with a live cloned `Proto.Character`.
pub unsafe fn apply_remote_splats(clone_char: *mut Il2CppObject, serialized_splats: &str) -> bool {
    unsafe {
        if !is_unity_object_alive(clone_char) {
            return false;
        }
        let model: *mut Il2CppObject =
            read_field(clone_char, offsets::proto::character::instance::MODEL);
        if !is_unity_object_alive(model) {
            return false;
        }
        let _guard = SuppressGuard::enter(SuppressCategory::Vitals);
        let trimmed = serialized_splats.trim();
        let ok = if trimmed.is_empty() {
            METHOD_REMOVE_ALL_SPLATS.call0(model).is_ok()
        } else if let Ok(s) = Il2CppString::new(trimmed) {
            METHOD_DESERIALIZE_SPLATS.call1(model, s).is_ok()
        } else {
            false
        };
        if ok {
            let mut zero_dt: f32 = 0.0;
            let _ = METHOD_UPDATE_SPLATS.call1(clone_char, &mut zero_dt);
        }
        ok
    }
}
