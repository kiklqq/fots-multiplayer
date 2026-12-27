//! Phase C: 3D positional vocalizations, universal `DetectableSoundTemplate::Play` replay,
//! speech voice audio, floating world-space subtitles (`UIManager::DisplaySubtitle`), and gag
//! `AudioMixerGroup` muffling.
//!
//! Safety invariants:
//! - Replays remote `DetectableSoundTemplate::Play` (`0x7A2820`) with `spl = -1000.0` +
//!   `lastTimePlayed = 0.0` (saved & restored immediately) so clones use 100% vanilla clip/pitch/
//!   volume/mixer logic without phantom AI guard noise alerts or inhibit collisions.
//! - Never touches `CameraController`, `DialogueViewer`, or `UIManager::DisplayPersonalSubtitle`.
//! - Always rejects `AudioSource` pointer aliasing against `local_char`.
//! - Defensively drops `Util.SpeechType.Thought (2)`.

mod sound_templates;

pub use sound_templates::{
    OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION, OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION_SECONDARY,
    OFFSET_CHARACTER_AUDIO_SOURCE_ARMS, OFFSET_CHARACTER_AUDIO_SOURCE_BODY,
    OFFSET_CHARACTER_AUDIO_SOURCE_BREATHING, OFFSET_CHARACTER_AUDIO_SOURCE_FOOT_LEFT,
    OFFSET_CHARACTER_AUDIO_SOURCE_FOOT_RIGHT, OFFSET_CHARACTER_AUDIO_SOURCE_HAND_LEFT,
    OFFSET_CHARACTER_AUDIO_SOURCE_HAND_RIGHT, OFFSET_CHARACTER_AUDIO_SOURCE_LEGS,
    OFFSET_SOUND_TEMPLATE_LAST_TIME_PLAYED, OFFSET_SOUND_TEMPLATE_SPL, RVA_CHARACTER_IS_BOUND_ARMS,
    RVA_SOUND_TEMPLATE_PLAY_5ARG, audio_slot_field_offset, clear_sound_template_cache,
    play_sound_template_on_source, read_local_arms_bound,
};

use crate::protocol::{CharacterSpeechData, CharacterVocalEvent, audio_slot};
use crate::suppress::{SuppressCategory, SuppressGuard};
use fots_modloader_il2cpp::{Il2CppApi, Il2CppArrayHeader, Il2CppObject};
use fots_modloader_sdk::generated::{TypeMeta, types};
use fots_modloader_sdk::il2cpp::{
    CachedMethod, CachedRvaMethod, Il2CppList, Il2CppString, read_field, resolve_class,
    write_value_field,
};
use fots_modloader_sdk::unity::{
    Component, Transform, get_game_manager_instance, is_unity_object_alive, read_repository,
};
use sound_templates::find_sound_template_by_name;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Verified `Proto.Actor` subtitle & `GameManager` UI offsets (`dump.cs`).
pub const OFFSET_ACTOR_SUBTITLE: usize = 0x1A0;
pub const OFFSET_GAME_MANAGER_DEFAULT_UI_MANAGER: usize = 0x400;
/// Verified `Proto.GameManager.subtitlesActive` (`bool`) offset (`dump.cs`, `#470`/`#471`).
pub const OFFSET_GAME_MANAGER_SUBTITLES_ACTIVE: usize = 0x470;
/// Minimum readability floor for MP text-only RP/status floating bubbles (`#470`/`#471`).
pub const MP_TEXT_BUBBLE_MIN_READABILITY: f32 = 0.45;

/// Verified `Proto.Repository` sound bank offsets (`dump.cs`).
pub const OFFSET_REPOSITORY_BREATHING_SOUNDS: usize = 0x218;
pub const OFFSET_REPOSITORY_HIT_SOUNDS: usize = 0x230;
pub const OFFSET_REPOSITORY_HIT_COMMENT_SOUNDS: usize = 0x238;

/// Verified `Proto.DetectableSoundTemplate` & `Proto.Dialogue.Node.VoiceFile` offsets (`dump.cs`).
pub const OFFSET_SOUND_TEMPLATE_PITCH_RANGE: usize = 0x28;
pub const OFFSET_SOUND_TEMPLATE_VOLUME_RANGE: usize = 0x30;
pub const OFFSET_SOUND_TEMPLATE_CLIPS: usize = 0x60;
pub const OFFSET_VOICE_FILE_CLIP: usize = 0x10;

/// Verified RVAs for gag muffling, vocal lookup, 3D AudioSource playback, and floating subtitles.
pub const RVA_CHARACTER_RECALCULATE_AUDIO_MIXER_GROUPS: usize = 0x748330;
pub const RVA_CHARACTER_RECALCULATE_OUTERMOST_BREATHING: usize = 0x74A280;
pub const RVA_CHARACTER_GET_HEAD: usize = 0x732F20;
pub const RVA_CHARACTER_GET_SUBTITLE_READABILITY: usize = 0x735210;
pub const RVA_CHARACTER_GET_RACE_FACTION: usize = 0x734700;
pub const RVA_CHARACTER_GET_RACE_TAG: usize = 0x734920;
pub const RVA_CHARACTER_GET_OUTERMOST_BREATHING_TAG: usize = 0x734230;
pub const RVA_ACTOR_GET_VOICE: usize = 0x6CACB0;
pub const RVA_ACTOR_GET_AUDIO_SOURCE_CONVERSATION: usize = 0x6D40D0;
pub const RVA_GAME_MANAGER_GET_DIALOGUE_NODE: usize = 0x837FE0;
pub const RVA_GAME_MANAGER_GET_UI: usize = 0x849B30;
pub const RVA_NODE_CREATE_VOICE_FILE: usize = 0x985DE0;
pub const RVA_REPOSITORY_GET_VOICE_FOLDERS: usize = 0x8BC7D0;
pub const RVA_REPOSITORY_GET_VOICE_PITCH: usize = 0x8BC9A0;
pub const RVA_UTIL_GET_DETECTABLE_SOUND_MATCHING: usize = 0x93D5F0;
pub const RVA_UI_MANAGER_DISPLAY_SUBTITLE: usize = 0x8636A0;
pub const RVA_AUDIO_SOURCE_SET_CLIP: usize = 0x2AE0CD0;
pub const RVA_AUDIO_SOURCE_SET_MUTE: usize = 0x2AE0F00;
pub const RVA_AUDIO_SOURCE_SET_VOLUME: usize = 0x2AE1230;
pub const RVA_AUDIO_SOURCE_PLAY: usize = 0x2AE06A0;
pub const RVA_AUDIO_SOURCE_STOP: usize = 0x2AE07D0;
pub const RVA_AUDIO_SOURCE_SET_SPATIAL_BLEND: usize = 0x2AE10C0;
pub const RVA_AUDIO_SOURCE_SET_PITCH: usize = 0x2AE06E0; // ICF-shared: invoke-only!

/// Maximum distance (meters) at which remote voice audio files are loaded from disk.
const MAX_REMOTE_SPEECH_AUDIO_DIST_M: f32 = 25.0;
/// Maximum queued delayed vocal events per remote peer.
const MAX_PENDING_VOCALS: usize = 8;

const TYPE_PROTO_TAG: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "Tag",
    typedef_index: 2756,
};
const TYPE_PROTO_UTIL: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "Util",
    typedef_index: 2962,
};
const TYPE_PROTO_UI_MANAGER: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "UIManager",
    typedef_index: 2363,
};
const TYPE_PROTO_DIALOGUE_NODE: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto.Dialogue",
    name: "Node",
    typedef_index: 3096,
};
const TYPE_UNITY_AUDIO_SOURCE: TypeMeta = TypeMeta {
    assembly: "UnityEngine.AudioModule.dll",
    namespace: "UnityEngine",
    name: "AudioSource",
    typedef_index: 0,
};

static METHOD_RECALC_MIXER_GROUPS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"RecalculateAudioMixerGroups\0",
    0,
    RVA_CHARACTER_RECALCULATE_AUDIO_MIXER_GROUPS,
    "Proto.Character::RecalculateAudioMixerGroups",
);
static METHOD_RECALC_OUTERMOST_BREATHING: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"RecalculateOutermostBreathingAttachment\0",
    0,
    RVA_CHARACTER_RECALCULATE_OUTERMOST_BREATHING,
    "Proto.Character::RecalculateOutermostBreathingAttachment",
);
static METHOD_GET_HEAD: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetHead\0",
    1,
    RVA_CHARACTER_GET_HEAD,
    "Proto.Character::GetHead",
);
static METHOD_GET_SUBTITLE_READABILITY: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetSubtitleReadability\0",
    1,
    RVA_CHARACTER_GET_SUBTITLE_READABILITY,
    "Proto.Character::GetSubtitleReadability",
);
static METHOD_GET_RACE_FACTION: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetRaceFaction\0",
    0,
    RVA_CHARACTER_GET_RACE_FACTION,
    "Proto.Character::GetRaceFaction",
);
static METHOD_GET_RACE_TAG: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetRaceTag\0",
    1,
    RVA_CHARACTER_GET_RACE_TAG,
    "Proto.Character::GetRaceTag",
);
static METHOD_GET_OUTERMOST_BREATHING_TAG: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetOutermostBreathingTag\0",
    0,
    RVA_CHARACTER_GET_OUTERMOST_BREATHING_TAG,
    "Proto.Character::GetOutermostBreathingTag",
);
static METHOD_ACTOR_GET_VOICE: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ACTOR,
    b"GetVoice\0",
    1,
    RVA_ACTOR_GET_VOICE,
    "Proto.Actor::GetVoice",
);
static METHOD_ACTOR_GET_AUDIO_SOURCE_CONV: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ACTOR,
    b"get_AudioSourceConversation\0",
    0,
    RVA_ACTOR_GET_AUDIO_SOURCE_CONVERSATION,
    "Proto.Actor::get_AudioSourceConversation",
);
static METHOD_GM_GET_DIALOGUE_NODE: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::GAME_MANAGER,
    b"GetDialogueNode\0",
    1,
    RVA_GAME_MANAGER_GET_DIALOGUE_NODE,
    "Proto.GameManager::GetDialogueNode",
);
static METHOD_GM_GET_UI: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::GAME_MANAGER,
    b"get_ui\0",
    0,
    RVA_GAME_MANAGER_GET_UI,
    "Proto.GameManager::get_ui",
);
static METHOD_NODE_CREATE_VOICE_FILE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_PROTO_DIALOGUE_NODE,
    b"CreateVoiceFile\0",
    2,
    RVA_NODE_CREATE_VOICE_FILE,
    "Proto.Dialogue.Node::CreateVoiceFile",
);
static METHOD_REPO_GET_VOICE_FOLDERS: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::REPOSITORY,
    b"GetVoiceFolders\0",
    1,
    RVA_REPOSITORY_GET_VOICE_FOLDERS,
    "Proto.Repository::GetVoiceFolders",
);
static METHOD_REPO_GET_VOICE_PITCH: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::REPOSITORY,
    b"GetVoicePitch\0",
    1,
    RVA_REPOSITORY_GET_VOICE_PITCH,
    "Proto.Repository::GetVoicePitch",
);
static METHOD_REPO_STRING_TO_TAG: CachedMethod = CachedMethod::new(
    types::proto::REPOSITORY,
    b"StringToTag\0",
    1,
    "Proto.Repository::StringToTag",
);
static METHOD_UTIL_GET_DETECTABLE_SOUND: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_PROTO_UTIL,
    b"GetDetectableSoundMatching\0",
    3,
    RVA_UTIL_GET_DETECTABLE_SOUND_MATCHING,
    "Proto.Util::GetDetectableSoundMatching",
);
static METHOD_UI_DISPLAY_SUBTITLE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_PROTO_UI_MANAGER,
    b"DisplaySubtitle\0",
    6,
    RVA_UI_MANAGER_DISPLAY_SUBTITLE,
    "Proto.UIManager::DisplaySubtitle",
);
static METHOD_AUDIO_SET_CLIP: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_AUDIO_SOURCE,
    b"set_clip\0",
    1,
    RVA_AUDIO_SOURCE_SET_CLIP,
    "UnityEngine.AudioSource::set_clip",
);
pub(super) static METHOD_AUDIO_SET_MUTE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_AUDIO_SOURCE,
    b"set_mute\0",
    1,
    RVA_AUDIO_SOURCE_SET_MUTE,
    "UnityEngine.AudioSource::set_mute",
);
static METHOD_AUDIO_SET_VOLUME: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_AUDIO_SOURCE,
    b"set_volume\0",
    1,
    RVA_AUDIO_SOURCE_SET_VOLUME,
    "UnityEngine.AudioSource::set_volume",
);
static METHOD_AUDIO_PLAY: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_AUDIO_SOURCE,
    b"Play\0",
    0,
    RVA_AUDIO_SOURCE_PLAY,
    "UnityEngine.AudioSource::Play",
);
static METHOD_AUDIO_STOP: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_AUDIO_SOURCE,
    b"Stop\0",
    0,
    RVA_AUDIO_SOURCE_STOP,
    "UnityEngine.AudioSource::Stop",
);
pub(super) static METHOD_AUDIO_SET_SPATIAL_BLEND: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_UNITY_AUDIO_SOURCE,
    b"set_spatialBlend\0",
    1,
    RVA_AUDIO_SOURCE_SET_SPATIAL_BLEND,
    "UnityEngine.AudioSource::set_spatialBlend",
);
// Note: `AudioSource::set_pitch(float)` shares RVA 0x2AE06E0 with static `SetPitch(AudioSource, float)`
// via ICF on the same class, so resolve strictly by exact name + arity via `CachedMethod::new`.
static METHOD_AUDIO_SET_PITCH: CachedMethod = CachedMethod::new(
    TYPE_UNITY_AUDIO_SOURCE,
    b"set_pitch\0",
    1,
    "UnityEngine.AudioSource::set_pitch",
);

/// Global multiplayer spoken story voice-over mute flag (`#411` / `#412` / `#414` / `#499`):
/// set `true` while `mode != NetMode::Offline` and `false` on disconnect so single-player keeps
/// normal voice-over while MP silences Sandy's spoken story voice-over (`audioSourceConversation`)
/// and leaves natural breathing/panting/gasping (`audioSourceBreathing`) and hit vocalizations audible.
static MP_MUTE_CHARACTER_VOICES: AtomicBool = AtomicBool::new(false);

/// Set whether multiplayer spoken story voice-over is muted (`#411` / `#414` / `#499`).
#[inline]
pub fn set_character_voices_muted(muted: bool) {
    MP_MUTE_CHARACTER_VOICES.store(muted, Ordering::Release);
}

/// Returns `true` when multiplayer spoken story voice-over is muted.
#[inline]
pub fn are_character_voices_muted() -> bool {
    MP_MUTE_CHARACTER_VOICES.load(Ordering::Acquire)
}

/// Pure predicate deciding whether a remote `CharacterSpeechData` payload should be blocked by
/// the MP character voice-over mute: blocks vanilla dialogue voice-over (`node_full_name` non-empty)
/// while preserving text-only MP RP chat & vitals bubbles (`node_full_name` empty).
#[inline]
pub fn should_block_remote_speech_for_voice_mute(voices_muted: bool, node_full_name: &str) -> bool {
    voices_muted && !node_full_name.trim().is_empty()
}

/// Mute or unmute ONLY `character`'s spoken story voice-over `AudioSource`
/// (`actor.audioSourceConversation +0x1A8`), calling `AudioSource::Stop()` when muting, while
/// explicitly keeping `character.audioSourceBreathing (+0x938)` UNMUTED (`set_mute(false)`) so
/// natural breathing, panting, gasping, and body/foot SFX always play (`#499`).
///
/// # Safety
/// Must be called on the Unity main thread.
pub unsafe fn sync_character_voice_audio_mute(character: *mut Il2CppObject, muted: bool) -> usize {
    unsafe {
        if !is_unity_object_alive(character) {
            return 0;
        }
        let conv_src: *mut Il2CppObject = {
            let raw: *mut Il2CppObject =
                read_field(character, OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION);
            if is_unity_object_alive(raw) {
                raw
            } else {
                METHOD_ACTOR_GET_AUDIO_SOURCE_CONV
                    .call0(character)
                    .ok()
                    .filter(|&p| is_unity_object_alive(p))
                    .unwrap_or(core::ptr::null_mut())
            }
        };
        let breath_src: *mut Il2CppObject =
            read_field(character, OFFSET_CHARACTER_AUDIO_SOURCE_BREATHING);

        let mut updated = 0usize;
        if is_unity_object_alive(conv_src) {
            let mut mute_flag: u8 = u8::from(muted);
            if METHOD_AUDIO_SET_MUTE
                .call1(conv_src, &mut mute_flag)
                .is_ok()
            {
                updated += 1;
            }
            if muted {
                let _ = METHOD_AUDIO_STOP.call0(conv_src);
            }
        }
        if is_unity_object_alive(breath_src) && breath_src != conv_src {
            let mut unmuted: u8 = 0;
            let _ = METHOD_AUDIO_SET_MUTE.call1(breath_src, &mut unmuted);
        }
        updated
    }
}

/// Pure-Rust timer queue for delayed `DamageComment` vocalizations (avoids Unity coroutines on
/// disabled `clone_char` `MonoBehaviour`).
#[derive(Debug, Default)]
pub struct PendingVocalQueue {
    items: VecDeque<(f32, CharacterVocalEvent)>,
}

impl PendingVocalQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Push a delayed vocal event (`delay_secs` clamped to `[0.0, 5.0]`), bounding queue size.
    pub fn push(&mut self, delay_secs: f32, event: CharacterVocalEvent) {
        if self.items.len() >= MAX_PENDING_VOCALS {
            self.items.pop_front();
        }
        let d = if delay_secs.is_finite() {
            delay_secs.clamp(0.0, 5.0)
        } else {
            0.0
        };
        self.items.push_back((d, event));
    }

    /// Advance timers by `dt_secs` and return all ready events.
    pub fn drain_ready(&mut self, dt_secs: f32) -> Vec<CharacterVocalEvent> {
        let dt = dt_secs.clamp(0.0, 0.25);
        let mut ready = Vec::new();
        let mut remaining = VecDeque::with_capacity(self.items.len());
        while let Some((rem, ev)) = self.items.pop_front() {
            let next = rem - dt;
            if next <= 0.0 {
                ready.push(ev);
            } else {
                remaining.push_back((next, ev));
            }
        }
        self.items = remaining;
        ready
    }
}

/// Format a remote peer's floating subtitle text (`"[Speaker] text"` or raw `text` when
/// `speaker_name` is empty).
pub fn format_remote_subtitle_text(speaker_name: &str, text: &str) -> String {
    format_remote_subtitle_for_peer(speaker_name, None, text)
}

/// Format an overhead floating bubble above a peer's head (`#352`): omits `[speaker_name] `
/// whenever `speaker_name` is empty OR matches `peer_display_name` (case-insensitive), keeping
/// `[Speaker] ` ONLY when the speaker differs from the peer's own display name.
pub fn format_remote_subtitle_for_peer(
    speaker_name: &str,
    peer_display_name: Option<&str>,
    text: &str,
) -> String {
    let trimmed_text = text.trim();
    if trimmed_text.is_empty() {
        return String::new();
    }
    let trimmed_name = speaker_name.trim();
    let matches_peer = peer_display_name
        .map(str::trim)
        .is_some_and(|p| !p.is_empty() && p.eq_ignore_ascii_case(trimmed_name));
    if trimmed_name.is_empty() || matches_peer {
        trimmed_text.to_string()
    } else {
        format!("[{trimmed_name}] {trimmed_text}")
    }
}

/// Refresh `clone_char`'s outermost breathing attachment and `AudioMixerGroup` routing (so gags
/// and masks attached via `PeerBody(peer_id)` automatically muffle remote speech & breathing),
/// and ensure 3D spatialization (`spatialBlend = 1.0`).
///
/// # Safety
/// Must be called on the Unity main thread with a live cloned `Proto.Character`.
pub unsafe fn refresh_clone_audio_muffling(clone_char: *mut Il2CppObject) {
    unsafe {
        if !is_unity_object_alive(clone_char) {
            return;
        }
        let _ = METHOD_RECALC_OUTERMOST_BREATHING.call0(clone_char);
        let _ = METHOD_RECALC_MIXER_GROUPS.call0(clone_char);

        let mut spatial_3d: f32 = 1.0;
        let mut unmuted: u8 = 0;
        for slot in audio_slot::ALL {
            let Some(off) = audio_slot_field_offset(slot) else {
                continue;
            };
            let src: *mut Il2CppObject = read_field(clone_char, off);
            if is_unity_object_alive(src) {
                let _ = METHOD_AUDIO_SET_SPATIAL_BLEND.call1(src, &mut spatial_3d);
                if !are_character_voices_muted() {
                    let _ = METHOD_AUDIO_SET_MUTE.call1(src, &mut unmuted);
                }
            }
        }
    }
}

/// Cycling index for multi-clip `DetectableSoundTemplate` banks so panting/moaning/zap audio
/// varies naturally instead of always replaying `clips[0]` (`#547`/`#548`).
static CLIPS_CYCLE_COUNTER: AtomicUsize = AtomicUsize::new(0);

#[inline]
pub(crate) fn next_sound_clip_index(len: usize) -> usize {
    if len <= 1 {
        0
    } else {
        CLIPS_CYCLE_COUNTER.fetch_add(1, Ordering::Relaxed) % len
    }
}

pub(crate) unsafe fn play_clip_on_audio_source(
    clone_src: *mut Il2CppObject,
    local_src: *mut Il2CppObject,
    clip: *mut Il2CppObject,
    volume: f32,
    pitch: f32,
) -> bool {
    unsafe {
        if !is_unity_object_alive(clone_src) || !is_unity_object_alive(clip) {
            return false;
        }
        if !local_src.is_null() && clone_src == local_src {
            return false;
        }
        let mut unmuted: u8 = 0;
        let mut spatial_3d: f32 = 1.0;
        let mut vol = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.7
        };
        let mut pit = if pitch.is_finite() {
            pitch.clamp(0.25, 2.5)
        } else {
            1.0
        };
        let _ = METHOD_AUDIO_SET_MUTE.call1(clone_src, &mut unmuted);
        let _ = METHOD_AUDIO_SET_SPATIAL_BLEND.call1(clone_src, &mut spatial_3d);
        if METHOD_AUDIO_SET_CLIP.call1(clone_src, clip).is_err() {
            return false;
        }
        let _ = METHOD_AUDIO_SET_VOLUME.call1(clone_src, &mut vol);
        let _ = METHOD_AUDIO_SET_PITCH.call1(clone_src, &mut pit);
        METHOD_AUDIO_PLAY.call0(clone_src).is_ok()
    }
}

unsafe fn build_tag_array(tags: &[*mut Il2CppObject]) -> *mut Il2CppObject {
    unsafe {
        let Some(api) = Il2CppApi::get() else {
            return core::ptr::null_mut();
        };
        let Ok(tag_cls) = resolve_class(TYPE_PROTO_TAG) else {
            return core::ptr::null_mut();
        };
        let arr = (api.il2cpp_array_new)(tag_cls, tags.len());
        if arr.is_null() {
            return core::ptr::null_mut();
        }
        let base = (arr as *mut u8).add(core::mem::size_of::<Il2CppArrayHeader>())
            as *mut *mut core::ffi::c_void;
        for (idx, &t) in tags.iter().enumerate() {
            (api.il2cpp_gc_wbarrier_set_field)(arr, base.add(idx), t as *mut core::ffi::c_void);
        }
        arr
    }
}

unsafe fn resolve_string_tag(repo: *mut Il2CppObject, name: &str) -> *mut Il2CppObject {
    unsafe {
        if !is_unity_object_alive(repo) || name.trim().is_empty() {
            return core::ptr::null_mut();
        }
        let Ok(s) = Il2CppString::new(name.trim()) else {
            return core::ptr::null_mut();
        };
        METHOD_REPO_STRING_TO_TAG
            .call1(repo, s)
            .ok()
            .filter(|&t| is_unity_object_alive(t))
            .unwrap_or(core::ptr::null_mut())
    }
}

/// Play a replicated damage comment, impact SFX, or breathing vocalization directly on
/// `clone_char`'s 3D `AudioSource` (bypassing `DetectableSoundTemplate::Play` so Clients never
/// trigger phantom AI noise alerts).
///
/// # Safety
/// Must be called on the Unity main thread with a live `clone_char` distinct from `local_char`.
pub unsafe fn play_remote_vocal_on_clone(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    event: &CharacterVocalEvent,
) -> bool {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return false;
        }
        let _guard = SuppressGuard::enter(SuppressCategory::Speech);

        if let CharacterVocalEvent::TemplateSound {
            template_name,
            audio_slot,
            volume_factor,
            pitch_factor,
        } = event
        {
            let Some(tmpl) = find_sound_template_by_name(template_name) else {
                return false;
            };
            let target_off = audio_slot_field_offset(*audio_slot)
                .unwrap_or(OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION);
            let clone_src: *mut Il2CppObject = read_field(clone_char, target_off);
            let local_src: *mut Il2CppObject = if is_unity_object_alive(local_char) {
                read_field(local_char, target_off)
            } else {
                core::ptr::null_mut()
            };
            return play_sound_template_on_source(
                tmpl,
                core::ptr::null_mut(),
                clone_src,
                local_src,
                *volume_factor,
                *pitch_factor,
                true,
            );
        }

        let Some(repo) = read_repository() else {
            return false;
        };

        let race_tag = METHOD_GET_RACE_FACTION
            .call0(clone_char)
            .ok()
            .and_then(|fac| {
                (!fac.is_null())
                    .then(|| METHOD_GET_RACE_TAG.call1(clone_char, fac).ok())
                    .flatten()
            })
            .unwrap_or(core::ptr::null_mut());
        let breath_tag = METHOD_GET_OUTERMOST_BREATHING_TAG
            .call0(clone_char)
            .unwrap_or(core::ptr::null_mut());

        let (entries_off, target_audio_off, tags_vec, volume_mul, use_voice_pitch) = match event {
            CharacterVocalEvent::DamageComment {
                type_str,
                intensity,
                ..
            } => {
                let type_tag = resolve_string_tag(repo, type_str);
                // When spoken story voice-over mutes `audioSourceConversation (+0x1A8)`, play remote
                // hit/pain vocal reactions on unmuted `audioSourceBreathing (+0x938)` (`#499`).
                let audio_off = if are_character_voices_muted() {
                    OFFSET_CHARACTER_AUDIO_SOURCE_BREATHING
                } else {
                    OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION
                };
                (
                    OFFSET_REPOSITORY_HIT_COMMENT_SOUNDS,
                    audio_off,
                    vec![race_tag, type_tag, core::ptr::null_mut(), breath_tag],
                    intensity.clamp(0.25, 1.0),
                    true,
                )
            }
            CharacterVocalEvent::DamageSound {
                type_str,
                intensity,
                ..
            } => {
                let type_tag = resolve_string_tag(repo, type_str);
                (
                    OFFSET_REPOSITORY_HIT_SOUNDS,
                    OFFSET_CHARACTER_AUDIO_SOURCE_BODY,
                    vec![race_tag, type_tag, core::ptr::null_mut()],
                    intensity.clamp(0.25, 1.0),
                    false,
                )
            }
            CharacterVocalEvent::Breathing {
                type_str,
                direction_str,
            } => {
                let type_tag = resolve_string_tag(repo, type_str);
                let dir_tag = resolve_string_tag(repo, direction_str);
                (
                    OFFSET_REPOSITORY_BREATHING_SOUNDS,
                    OFFSET_CHARACTER_AUDIO_SOURCE_BREATHING,
                    vec![race_tag, type_tag, breath_tag, dir_tag],
                    0.7,
                    false,
                )
            }
            CharacterVocalEvent::TemplateSound { .. } => unreachable!(),
        };

        let entries_arr: *mut Il2CppObject = read_field(repo, entries_off);
        if entries_arr.is_null() {
            return false;
        }
        let tags_arr = build_tag_array(&tags_vec);
        if tags_arr.is_null() {
            return false;
        }

        let tmpl = match METHOD_UTIL_GET_DETECTABLE_SOUND.call_static3(
            clone_char,
            entries_arr,
            tags_arr,
        ) {
            Ok(p) if is_unity_object_alive(p) => p,
            _ => return false,
        };

        let clips_ptr: *mut Il2CppObject = read_field(tmpl, OFFSET_SOUND_TEMPLATE_CLIPS);
        let Some(clips) = Il2CppList::<*mut Il2CppObject>::from_raw(clips_ptr) else {
            return false;
        };
        let live_clips: Vec<*mut Il2CppObject> = clips
            .as_slice()
            .iter()
            .copied()
            .filter(|&c| is_unity_object_alive(c))
            .collect();
        if live_clips.is_empty() {
            return false;
        }
        let clip = live_clips[next_sound_clip_index(live_clips.len())];

        let pitch_min: f32 = read_field(tmpl, OFFSET_SOUND_TEMPLATE_PITCH_RANGE);
        let pitch_max: f32 = read_field(tmpl, OFFSET_SOUND_TEMPLATE_PITCH_RANGE + 4);
        let vol_min: f32 = read_field(tmpl, OFFSET_SOUND_TEMPLATE_VOLUME_RANGE);
        let vol_max: f32 = read_field(tmpl, OFFSET_SOUND_TEMPLATE_VOLUME_RANGE + 4);
        let mut pitch = if pitch_min.is_finite() && pitch_max.is_finite() && pitch_max > 0.0 {
            (pitch_min + pitch_max) * 0.5
        } else {
            1.0
        };
        let base_vol = if vol_min.is_finite() && vol_max.is_finite() && vol_max > 0.0 {
            (vol_min + vol_max) * 0.5
        } else {
            0.7
        };

        if use_voice_pitch {
            let mut allow_imitate: u8 = 1;
            if let Ok(voice) = METHOD_ACTOR_GET_VOICE.call1(clone_char, &mut allow_imitate)
                && !voice.is_null()
                && let Ok(vp) = METHOD_REPO_GET_VOICE_PITCH.call1_unbox::<f32, _>(repo, voice)
                && vp.is_finite()
                && vp > 0.0
            {
                pitch *= vp;
            }
        }

        let clone_src: *mut Il2CppObject = read_field(clone_char, target_audio_off);
        let local_src: *mut Il2CppObject = if is_unity_object_alive(local_char) {
            read_field(local_char, target_audio_off)
        } else {
            core::ptr::null_mut()
        };
        play_clip_on_audio_source(clone_src, local_src, clip, base_vol * volume_mul, pitch)
    }
}

/// Compute final floating subtitle readability: MP text-only RP/status bubbles
/// (`node_full_name` empty) keep a `>= 0.45` floor so earplugs/unconsciousness never hide floating
/// chat text, while voiced dialogue nodes still respect local hearing/focus attenuation (`#471`).
pub fn compute_floating_subtitle_readability(
    node_full_name: &str,
    clarity: f32,
    local_readability: f32,
) -> f32 {
    let base = if clarity.is_finite() { clarity } else { 1.0 };
    if node_full_name.trim().is_empty() {
        base.clamp(MP_TEXT_BUBBLE_MIN_READABILITY, 1.0)
    } else {
        let local = if local_readability.is_finite() {
            local_readability
        } else {
            1.0
        };
        base.clamp(0.0, 1.0).min(local.clamp(0.0, 1.0))
    }
}

unsafe fn display_floating_subtitle_on_character(
    gm_ptr: *mut Il2CppObject,
    target_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    speaker_name: &str,
    speech: &CharacterSpeechData,
) -> bool {
    unsafe {
        let formatted = format_remote_subtitle_text(speaker_name, &speech.text);
        if formatted.is_empty() {
            return false;
        }
        let ui = METHOD_GM_GET_UI
            .call0(gm_ptr)
            .ok()
            .filter(|&p| is_unity_object_alive(p))
            .unwrap_or_else(|| read_field(gm_ptr, OFFSET_GAME_MANAGER_DEFAULT_UI_MANAGER));
        if !is_unity_object_alive(ui) {
            return false;
        }

        // Pass `force_anim = 1` so `Character::GetHead` (`0x732F20`) always returns the live animated
        // Head bone across Standing, Sitting, Ragdoll, and 0G (`#470`/`#471`).
        let mut force_anim: u8 = 1;
        let source_tf = METHOD_GET_HEAD
            .call1(target_char, &mut force_anim)
            .ok()
            .filter(|&t| is_unity_object_alive(t))
            .or_else(|| Component::transform(target_char));
        let (Some(src_tf), Ok(text_il)) = (source_tf, Il2CppString::new(&formatted)) else {
            return false;
        };

        let local_readability = if speech.node_full_name.trim().is_empty() {
            1.0
        } else if is_unity_object_alive(local_char) {
            let mut st_i32 = i32::from(speech.speech_type);
            METHOD_GET_SUBTITLE_READABILITY
                .call1_unbox::<f32, _>(local_char, &mut st_i32)
                .unwrap_or(1.0)
        } else {
            1.0
        };
        let mut vol = speech.volume.clamp(0.1, 1.0);
        let mut dur = speech.duration.clamp(1.0, 15.0);
        let mut readability = compute_floating_subtitle_readability(
            &speech.node_full_name,
            speech.clarity,
            local_readability,
        );

        // `UIManager::DisplaySubtitle` (`0x8636A0`) early-returns if `GameManager.subtitlesActive`
        // (`+0x470`) is 0; temporarily force it to 1 and restore immediately afterward (`#470`/`#471`).
        let prev_subtitles_active: u8 = read_field(gm_ptr, OFFSET_GAME_MANAGER_SUBTITLES_ACTIVE);
        if prev_subtitles_active == 0 {
            write_value_field::<u8>(gm_ptr, OFFSET_GAME_MANAGER_SUBTITLES_ACTIVE, 1);
        }
        let ok = METHOD_UI_DISPLAY_SUBTITLE
            .invoke_instance(
                ui,
                &mut fots_modloader_sdk::il2cpp_args![
                    src_tf,
                    target_char,
                    text_il,
                    &mut vol,
                    &mut dur,
                    &mut readability
                ],
            )
            .is_ok();
        if prev_subtitles_active == 0 {
            write_value_field::<u8>(
                gm_ptr,
                OFFSET_GAME_MANAGER_SUBTITLES_ACTIVE,
                prev_subtitles_active,
            );
        }
        ok
    }
}

/// Display an MP text-only RP/emote floating world-space subtitle above the local player's own
/// head (`local_char`) so 3rd-person senders see their own floating text too (`#471`).
///
/// # Safety
/// Must be called on the Unity main thread with a live local `Proto.Character`.
pub unsafe fn play_local_speech_bubble(
    local_char: *mut Il2CppObject,
    speaker_name: &str,
    speech: &CharacterSpeechData,
) -> bool {
    unsafe {
        if speech.speech_type == 2 || !speech.node_full_name.trim().is_empty() {
            return false;
        }
        if !is_unity_object_alive(local_char) {
            return false;
        }
        let _guard = SuppressGuard::enter(SuppressCategory::Speech);
        let Some(gm) = get_game_manager_instance() else {
            return false;
        };
        display_floating_subtitle_on_character(
            gm.as_ptr(),
            local_char,
            local_char,
            speaker_name,
            speech,
        )
    }
}

/// Replay a remote peer's spoken/emoted line on `clone_char` using 3D `AudioSourceConversation`
/// (with gag muffling preserved) and native floating world-space subtitle
/// (`UIManager::DisplaySubtitle` `0x8636A0`). Never touches camera, `DialogueViewer`, or personal
/// HUD subtitles, and defensively ignores `Util.SpeechType.Thought (2)`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `clone_char` distinct from `local_char`.
pub unsafe fn play_remote_speech_on_clone(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    speaker_name: &str,
    speech: &CharacterSpeechData,
) -> bool {
    unsafe {
        if speech.speech_type == 2 {
            return false;
        }
        if should_block_remote_speech_for_voice_mute(
            are_character_voices_muted(),
            &speech.node_full_name,
        ) {
            return false;
        }
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return false;
        }
        let _guard = SuppressGuard::enter(SuppressCategory::Speech);
        let Some(gm) = get_game_manager_instance() else {
            return false;
        };
        let gm_ptr = gm.as_ptr();
        let mut played_any = false;

        // 1. Optional 3D positional voice clip when within 25m and node_full_name resolves.
        let within_audio_range = match (
            Component::transform(clone_char).and_then(|t| Transform::position(t)),
            Component::transform(local_char).and_then(|t| Transform::position(t)),
        ) {
            (Some(a), Some(b)) => {
                let dx = a.x - b.x;
                let dy = a.y - b.y;
                let dz = a.z - b.z;
                dx * dx + dy * dy + dz * dz
                    <= MAX_REMOTE_SPEECH_AUDIO_DIST_M * MAX_REMOTE_SPEECH_AUDIO_DIST_M
            }
            _ => true,
        };

        if !are_character_voices_muted()
            && within_audio_range
            && !speech.node_full_name.trim().is_empty()
            && let (Ok(node_name), Some(repo)) = (
                Il2CppString::new(speech.node_full_name.trim()),
                read_repository(),
            )
            && let Ok(node) = METHOD_GM_GET_DIALOGUE_NODE.call1(gm_ptr, node_name)
            && !node.is_null()
        {
            let mut allow_imitate: u8 = 1;
            if let Ok(voice) = METHOD_ACTOR_GET_VOICE.call1(clone_char, &mut allow_imitate)
                && !voice.is_null()
                && let Ok(folders) = METHOD_REPO_GET_VOICE_FOLDERS.call1(repo, voice)
                && !folders.is_null()
            {
                let mut dur = speech.duration.clamp(0.5, 30.0);
                if let Ok(vf) = METHOD_NODE_CREATE_VOICE_FILE.invoke_managed_instance(
                    node,
                    &mut fots_modloader_sdk::il2cpp_args![folders, &mut dur],
                ) && !vf.is_null()
                {
                    let clip: *mut Il2CppObject = read_field(vf, OFFSET_VOICE_FILE_CLIP);
                    let pitch = METHOD_REPO_GET_VOICE_PITCH
                        .call1_unbox::<f32, _>(repo, voice)
                        .unwrap_or(1.0);
                    let clone_src = METHOD_ACTOR_GET_AUDIO_SOURCE_CONV
                        .call0(clone_char)
                        .unwrap_or_else(|_| {
                            read_field(clone_char, OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION)
                        });
                    let local_src: *mut Il2CppObject = if is_unity_object_alive(local_char) {
                        read_field(local_char, OFFSET_ACTOR_AUDIO_SOURCE_CONVERSATION)
                    } else {
                        core::ptr::null_mut()
                    };
                    if play_clip_on_audio_source(clone_src, local_src, clip, speech.volume, pitch) {
                        played_any = true;
                    }
                }
            }
        }

        // 2. Native 3D floating world-space subtitle above clone_char's head.
        if display_floating_subtitle_on_character(
            gm_ptr,
            clone_char,
            local_char,
            speaker_name,
            speech,
        ) {
            played_any = true;
        }

        played_any
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn audio_slot_offsets_and_sound_template_constants_match_dump() {
        assert_eq!(
            audio_slot_field_offset(audio_slot::CONVERSATION),
            Some(0x1A8)
        );
        assert_eq!(
            audio_slot_field_offset(audio_slot::CONVERSATION_SECONDARY),
            Some(0x1B0)
        );
        assert_eq!(audio_slot_field_offset(audio_slot::HAND_LEFT), Some(0x910));
        assert_eq!(audio_slot_field_offset(audio_slot::HAND_RIGHT), Some(0x918));
        assert_eq!(audio_slot_field_offset(audio_slot::FOOT_LEFT), Some(0x920));
        assert_eq!(audio_slot_field_offset(audio_slot::FOOT_RIGHT), Some(0x928));
        assert_eq!(audio_slot_field_offset(audio_slot::BODY), Some(0x930));
        assert_eq!(audio_slot_field_offset(audio_slot::BREATHING), Some(0x938));
        assert_eq!(audio_slot_field_offset(audio_slot::ARMS), Some(0x940));
        assert_eq!(audio_slot_field_offset(audio_slot::LEGS), Some(0x948));
        assert_eq!(audio_slot_field_offset(99), None);
        assert_eq!(OFFSET_SOUND_TEMPLATE_SPL, 0x20);
        assert_eq!(OFFSET_SOUND_TEMPLATE_LAST_TIME_PLAYED, 0x6C);
        assert_eq!(RVA_SOUND_TEMPLATE_PLAY_5ARG, 0x7A2820);
        assert_eq!(RVA_CHARACTER_IS_BOUND_ARMS, 0x7381F0);
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn floating_subtitle_readability_and_subtitles_active_offset() {
        assert_eq!(OFFSET_GAME_MANAGER_SUBTITLES_ACTIVE, 0x470);
        // Text-only MP RP/status bubbles stay legible even if earplugs drop local_readability to 0.
        assert!((compute_floating_subtitle_readability("", 1.0, 0.0) - 1.0).abs() < 1e-6);
        assert!(
            (compute_floating_subtitle_readability("  ", 0.1, 0.0)
                - MP_TEXT_BUBBLE_MIN_READABILITY)
                .abs()
                < 1e-6
        );
        // Voiced dialogue nodes still attenuate with local hearing/focus readability.
        assert!(
            (compute_floating_subtitle_readability("Intro/Line1", 1.0, 0.25) - 0.25).abs() < 1e-6
        );
        assert!(
            (compute_floating_subtitle_readability("Intro/Line1", 0.2, 0.9) - 0.2).abs() < 1e-6
        );
    }
}
