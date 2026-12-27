//! Wire protocol payloads and quantization helpers for Phases A, B, and C:
//! character vitals/traits/emotions/statuses, discrete body/facial expressions,
//! skin splats, non-dialogue vocalizations, and spoken dialogue/bark reactions.

use crate::protocol::{NetQuat, NetVec3, PeerId};
use serde::{Deserialize, Serialize};

/// Number of child humanoid bones replicated alongside `Hips` in [`PlayerRagdollPoseData`].
pub const RAGDOLL_CHILD_BONE_COUNT: usize = 16;

/// Pack a unit quaternion into a compact 6-byte smallest-three `[i16; 3]` representation.
///
/// The largest-magnitude component index (`0..=3`) is forced non-negative and packed into the
/// LSBs of slots `0` and `1` (giving 15 signed bits = `[-16383..=16383]` for the first two
/// remaining components and 16 signed bits = `[-32767..=32767]` for the third, ~0.0025 deg precision).
#[inline]
pub fn pack_smallest_three_quat(q: NetQuat) -> [i16; 3] {
    let n = q.normalized();
    let arr = [n.x, n.y, n.z, n.w];
    let mut max_idx = 0usize;
    let mut max_abs = arr[0].abs();
    for (i, &val) in arr.iter().enumerate().skip(1) {
        let a = val.abs();
        if a > max_abs {
            max_abs = a;
            max_idx = i;
        }
    }
    let sign = if arr[max_idx] < 0.0 { -1.0f32 } else { 1.0f32 };
    let mut rem = [0.0f32; 3];
    let mut k = 0usize;
    for (i, &val) in arr.iter().enumerate() {
        if i != max_idx {
            rem[k] = val * sign;
            k += 1;
        }
    }
    let inv_max = core::f32::consts::SQRT_2; // 1.0 / (1/sqrt(2)) = sqrt(2)
    let q0 = (rem[0] * inv_max).clamp(-1.0, 1.0);
    let q1 = (rem[1] * inv_max).clamp(-1.0, 1.0);
    let q2 = (rem[2] * inv_max).clamp(-1.0, 1.0);

    let v0 = (q0 * 16_383.0).round() as i16;
    let v1 = (q1 * 16_383.0).round() as i16;
    let v2 = (q2 * 32_767.0).round() as i16;

    let bit0 = (max_idx & 1) as u16;
    let bit1 = ((max_idx >> 1) & 1) as u16;
    [
        (((v0 << 1) as u16) | bit0) as i16,
        (((v1 << 1) as u16) | bit1) as i16,
        v2,
    ]
}

/// Unpack a 6-byte smallest-three `[i16; 3]` back into a normalized [`NetQuat`].
#[inline]
pub fn unpack_smallest_three_quat(packed: [i16; 3]) -> NetQuat {
    let bit0 = (packed[0] as u16) & 1;
    let bit1 = (packed[1] as u16) & 1;
    let max_idx = (bit0 | (bit1 << 1)) as usize;

    let v0 = (packed[0] >> 1) as f32 / 16_383.0;
    let v1 = (packed[1] >> 1) as f32 / 16_383.0;
    let v2 = packed[2] as f32 / 32_767.0;

    let scale = core::f32::consts::FRAC_1_SQRT_2;
    let rem = [v0 * scale, v1 * scale, v2 * scale];
    let sum_sq = rem[0] * rem[0] + rem[1] * rem[1] + rem[2] * rem[2];
    let missing = (1.0 - sum_sq).max(0.0).sqrt();

    let mut out = [0.0f32; 4];
    let mut k = 0usize;
    for (i, slot) in out.iter_mut().enumerate() {
        if i == max_idx {
            *slot = missing;
        } else {
            *slot = rem[k];
            k += 1;
        }
    }
    NetQuat::from_array(out).normalized()
}

/// Full 16-bone ragdoll & limb-manipulation pose snapshot (`Ch0`, 25 Hz ONLY while `control_mode != 0`).
///
/// Bone order matches `UnityEngine.HumanBodyBones`:
/// `Hips(0)` world pos+rot + 15 child local rotations (`Spine(7)`, `Chest(8)`, `Neck(9)`,
/// `Head(10)`, `LeftUpperArm(13)`, `LeftLowerArm(15)`, `LeftHand(17)`, `RightUpperArm(14)`,
/// `RightLowerArm(16)`, `RightHand(18)`, `LeftUpperLeg(1)`, `LeftLowerLeg(3)`, `LeftFoot(5)`,
/// `RightUpperLeg(2)`, `RightLowerLeg(4)`, `RightFoot(6)`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlayerRagdollPoseData {
    pub peer_id: PeerId,
    pub seq: u16,
    pub hips_pos: NetVec3,
    pub hips_rot: NetQuat,
    pub bone_rots: [[i16; 3]; RAGDOLL_CHILD_BONE_COUNT],
}

/// Replicated `Proto.Sittable` posture state driving the remote clone's `"Sit"` Animator layer (`#428`/`#431`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CharacterSitState {
    /// `Proto.SitTemplate.sittingId` (`+0x20`). Non-zero while actively sitting/lying on furniture.
    pub sitting_id: i32,
    /// Effective animation playback speed (`Sittable.Config.speed * Sittable.SpeedFactor`).
    pub speed: f32,
    /// `Sittable.Config.mirror` (`+0x58`).
    pub mirror: bool,
    /// `Sittable.variations` (`+0x3C0`, `float[]`) fed to `Animator::SetFloat(HashSittingVars[i], ...)`.
    pub variations: [f32; 3],
}

/// Verified `Proto.Character.Attitude` enum values (`dump.cs`, `TypeDefIndex: 2015`, `Character.attitude +0x668`).
pub mod character_attitude {
    pub const SUBMISSIVE: i16 = 100;
    pub const CASUAL: i16 = 200;
    pub const DOMINANT: i16 = 300;
}

/// Bitflags for discrete character physiological and restraint statuses.
pub mod character_status {
    pub const CONSCIOUS: u16 = 1 << 0;
    pub const ALIVE: u16 = 1 << 1;
    pub const CUMMING: u16 = 1 << 2;
    pub const IN_PAIN: u16 = 1 << 3;
    pub const GAGGED: u16 = 1 << 4;
    pub const BLINDFOLDED: u16 = 1 << 5;
    pub const BOUND_ARMS: u16 = 1 << 6;
    pub const BOUND_LEGS: u16 = 1 << 7;
    pub const UPRIGHT: u16 = 1 << 8;
    pub const HOPPING: u16 = 1 << 9;
    pub const SUBMISSIVE: u16 = 1 << 10;
    pub const HAS_COLLAR: u16 = 1 << 11;

    /// Default healthy, conscious, upright, unrestrained status mask.
    pub const RESTED_DEFAULT: u16 = CONSCIOUS | ALIVE | UPRIGHT;
}

/// Quantize a normalized `[0.0, 1.0]` `Proto.Trait.value` into `u8` (`0..=255`).
#[inline]
pub fn quantize_unit_f32(v: f32) -> u8 {
    if !v.is_finite() {
        return 0;
    }
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Dequantize a `u8` (`0..=255`) back into `[0.0, 1.0]`.
#[inline]
pub fn dequantize_unit_u8(q: u8) -> f32 {
    f32::from(q) / 255.0
}

/// Quantize a signed `[-1.0, 1.0]` `Proto.Emotion.value` into `i8` (`-127..=127`).
#[inline]
pub fn quantize_signed_f32(v: f32) -> i8 {
    if !v.is_finite() {
        return 0;
    }
    (v.clamp(-1.0, 1.0) * 127.0).round() as i8
}

/// Dequantize an `i8` (`-127..=127`) back into `[-1.0, 1.0]`.
#[inline]
pub fn dequantize_signed_i8(q: i8) -> f32 {
    (f32::from(q) / 127.0).clamp(-1.0, 1.0)
}

/// Compact quantized snapshot of all 14 `Proto.Trait` values, 3 `Proto.Emotion` values,
/// and discrete status flags (~27 bytes serialized with `postcard`).
///
/// Sent on `Ch0` at <= 4 Hz (delta-gated with 2 s heartbeat) and immediately on `Ch1`
/// whenever `status_flags` changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterVitalsData {
    pub peer_id: PeerId,
    pub seq: u16,
    pub status_flags: u16,
    /// `Proto.Character.attitude` (`+0x668`): `100 = Submissive`, `200 = Casual`, `300 = Dominant`.
    pub attitude: i16,
    // All 14 Proto.Trait values quantized [0.0..1.0] -> [0..=255]:
    pub health: u8,
    pub willpower: u8,
    pub comfort: u8,
    pub stamina: u8,
    pub focus: u8,
    pub desire: u8,
    pub pleasure: u8,
    pub orgasm: u8,
    pub afterglow: u8,
    /// `128` corresponds to normal rested temperature (`~0.502`).
    pub temperature: u8,
    pub balance: u8,
    pub wetness: u8,
    pub oil: u8,
    pub sweat: u8,
    // 3 Proto.Emotion values quantized [-1.0..1.0] -> [-127..=127]:
    pub contentment: i8,
    pub excitation: i8,
    pub motivation: i8,
}

impl CharacterVitalsData {
    /// Healthy, rested baseline vitals matching `CHARACTER_MODEL_RESTED_TRAITS`.
    pub const fn rested(peer_id: PeerId) -> Self {
        Self {
            peer_id,
            seq: 0,
            status_flags: character_status::RESTED_DEFAULT,
            attitude: character_attitude::CASUAL,
            health: 255,
            willpower: 255,
            comfort: 255,
            stamina: 255,
            focus: 255,
            desire: 0,
            pleasure: 0,
            orgasm: 0,
            afterglow: 0,
            temperature: 128,
            balance: 255,
            wetness: 0,
            oil: 0,
            sweat: 0,
            contentment: 0,
            excitation: 0,
            motivation: 0,
        }
    }

    /// Maximum absolute quantized delta across all 14 traits and 3 emotions.
    pub fn max_value_delta(&self, other: &Self) -> u8 {
        let u_deltas = [
            self.health.abs_diff(other.health),
            self.willpower.abs_diff(other.willpower),
            self.comfort.abs_diff(other.comfort),
            self.stamina.abs_diff(other.stamina),
            self.focus.abs_diff(other.focus),
            self.desire.abs_diff(other.desire),
            self.pleasure.abs_diff(other.pleasure),
            self.orgasm.abs_diff(other.orgasm),
            self.afterglow.abs_diff(other.afterglow),
            self.temperature.abs_diff(other.temperature),
            self.balance.abs_diff(other.balance),
            self.wetness.abs_diff(other.wetness),
            self.oil.abs_diff(other.oil),
            self.sweat.abs_diff(other.sweat),
            self.contentment.abs_diff(other.contentment),
            self.excitation.abs_diff(other.excitation),
            self.motivation.abs_diff(other.motivation),
        ];
        u_deltas.into_iter().max().unwrap_or(0)
    }

    /// Returns `true` if any skin-shine/color driver (`sweat`, `wetness`, `oil`, `temperature`)
    /// changed by at least `threshold` quantized units.
    pub fn skin_shine_changed(&self, other: &Self, threshold: u8) -> bool {
        self.sweat.abs_diff(other.sweat) >= threshold
            || self.wetness.abs_diff(other.wetness) >= threshold
            || self.oil.abs_diff(other.oil) >= threshold
            || self.temperature.abs_diff(other.temperature) >= threshold
    }

    /// Returns `true` if any nipple-layer driver (`pleasure`, `orgasm`, `afterglow`, `temperature`)
    /// changed by at least `threshold` quantized units.
    pub fn nipples_changed(&self, other: &Self, threshold: u8) -> bool {
        self.pleasure.abs_diff(other.pleasure) >= threshold
            || self.orgasm.abs_diff(other.orgasm) >= threshold
            || self.afterglow.abs_diff(other.afterglow) >= threshold
            || self.temperature.abs_diff(other.temperature) >= threshold
    }

    /// Whether sending this sample is warranted over `prev` given elapsed seconds since last send.
    /// Returns `(should_send, use_reliable_ch1)`.
    pub fn should_transmit(
        &self,
        prev: Option<&Self>,
        elapsed_since_send_secs: f32,
        delta_threshold: u8,
        heartbeat_secs: f32,
    ) -> (bool, bool) {
        let Some(prev) = prev else {
            return (true, true);
        };
        if self.status_flags != prev.status_flags || self.attitude != prev.attitude {
            return (true, true);
        }
        if self.max_value_delta(prev) >= delta_threshold {
            return (true, false);
        }
        if elapsed_since_send_secs >= heartbeat_secs {
            return (true, false);
        }
        (false, false)
    }
}

/// Discrete body/facial expression event (`Character::StartBodyExpression` / `StopBodyExpression`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ExpressionAction {
    Start {
        /// `Proto.BodyExpression.Type`: `2=FacialFull`, `3=FacialPartial`, `5=Head`, `6=BodyFull`.
        expr_type: u8,
        /// Descriptor name (e.g. `"pain"`, `"pouty"`, `"asleep"`, `"orgasm1"`).
        name: String,
        priority: i32,
        weight: f32,
        fade_in: f32,
        /// `< 0.0` holds indefinitely until explicit `Stop`.
        exec_duration: f32,
        fade_out: f32,
    },
    Stop {
        expr_type: u8,
        /// `< 0.0` uses descriptor default fade-out duration.
        fade_out: f32,
    },
}

/// Replicated discrete expression packet (`Ch2` `ReliableUnordered`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CharacterExpressionData {
    pub peer_id: PeerId,
    pub action: ExpressionAction,
}

/// Replicated `CharacterModel` skin splats snapshot (`Ch1` `ReliableOrdered`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterSplatsData {
    pub peer_id: PeerId,
    /// Native `CharacterModel::SerializeSplats()` string (empty string => `RemoveAllSplats()`).
    pub serialized_splats: String,
}

/// Verified `Proto.Actor` / `Proto.Character` `AudioSource` slot identifiers for universal
/// `DetectableSoundTemplate::Play` replication (`#593`/`#597`).
pub mod audio_slot {
    pub const CONVERSATION: u8 = 0;
    pub const CONVERSATION_SECONDARY: u8 = 1;
    pub const HAND_LEFT: u8 = 2;
    pub const HAND_RIGHT: u8 = 3;
    pub const FOOT_LEFT: u8 = 4;
    pub const FOOT_RIGHT: u8 = 5;
    pub const BODY: u8 = 6;
    pub const BREATHING: u8 = 7;
    pub const ARMS: u8 = 8;
    pub const LEGS: u8 = 9;

    pub const ALL: [u8; 10] = [
        CONVERSATION,
        CONVERSATION_SECONDARY,
        HAND_LEFT,
        HAND_RIGHT,
        FOOT_LEFT,
        FOOT_RIGHT,
        BODY,
        BREATHING,
        ARMS,
        LEGS,
    ];
}

/// Non-dialogue vocalizations, damage cries, impact SFX, breathing cues, and universal
/// `DetectableSoundTemplate::Play` events (`Ch2`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CharacterVocalEvent {
    DamageComment {
        type_str: String,
        body_part: i32,
        intensity: f32,
        delay: f32,
        can_interrupt: bool,
    },
    DamageSound {
        type_str: String,
        body_part: i32,
        intensity: f32,
    },
    Breathing {
        type_str: String,
        direction_str: String,
    },
    /// Universal original-logic sound captured from `Proto.DetectableSoundTemplate::Play` (`0x7A28E0`).
    TemplateSound {
        template_name: String,
        audio_slot: u8,
        volume_factor: f32,
        pitch_factor: f32,
    },
}

/// Replicated character vocalization/impact SFX packet (`Ch2` `ReliableUnordered`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CharacterVocalData {
    pub peer_id: PeerId,
    pub event: CharacterVocalEvent,
}

/// Spoken/emoted TIC dialogue or bark line (`GameManager::Subtitle`, `Ch2` `ReliableUnordered`).
/// `Util.SpeechType.Thought (2)` is filtered out on sender and never transmitted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CharacterSpeechData {
    pub peer_id: PeerId,
    /// `Proto.Dialogue.Node.FullName` for `Node::CreateVoiceFile` audio + lip-sync (empty if text-only).
    pub node_full_name: String,
    /// `Proto.Util.SpeechType`: `0=Speech`, `1=Emote`.
    pub speech_type: u8,
    /// Already token-expanded and gag-substituted by sender.
    pub text: String,
    pub volume: f32,
    pub clarity: f32,
    pub duration: f32,
}

/// Kind of replicated character action or one-shot animation (`#128`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnimEventKind {
    /// `Proto.Operation::PlayAnimation(Operation.Phase)` (`1=Initiating`, `2=Executing`, `3=Terminating`).
    Operation { phase: u8, mirror: bool },
    /// `Proto.Character::PlayAnimationCoro` (`layer_prefix`: `0=Single`, `1=Hit`).
    OneShot { layer_prefix: u8 },
}

/// Replicated discrete action/one-shot animation event (`Ch1` `ReliableOrdered`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterAnimEventData {
    pub peer_id: PeerId,
    pub kind: AnimEventKind,
    /// `Proto.AnimatorLayerSuffix`: `0=FullBody`, `10=LowerBody`, `20=UpperBody`.
    pub layer_suffix: u8,
    /// Resolved state name (`Operation::GetAnimationStateName` or `PlayAnimationCoro` `stateName`).
    pub state_name: String,
    /// Target layer weight quantized `[0.0..=1.0] -> [0..=255]`.
    pub layer_weight: u8,
    pub ease_in_ms: u16,
    pub ease_out_ms: u16,
    /// `PlayAnimation` return duration (for `phase == 3`) or `AnimationClip.length` (for `OneShot`).
    pub duration_ms: u16,
}

/// Default world-space impulse (N·s) applied to a pushed peer's ragdoll (`#182`, tuned to `75.0`
/// in `#283` so ragdolls tumble cleanly without chair-clipping snapshot loops).
pub const DEFAULT_PEER_PUSH_IMPULSE: f32 = 75.0;

/// Style of co-op peer carry (`#297`), mapping to vanilla `"CarryingShoulder"` / `"CarryingDouble"`
/// carrier attachments and `"shoulder"` / `"front"` `Character.carriersData` anchors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CarryStyle {
    /// Fireman's shoulder carry (`"CarryingShoulder"`, anchor `"shoulder"`).
    Shoulder,
    /// Front / cradle carry (`"CarryingDouble"`, anchor `"front"`).
    Front,
}

impl CarryStyle {
    /// Human-readable label for logs and UI banners.
    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Shoulder => "Shoulder",
            Self::Front => "Front",
        }
    }
}

/// Custom multiplayer ActionWheel interaction directed at another peer (`#182`/`#184`/`#297`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PeerActionKind {
    /// Knock the target peer into ragdoll along world-space `dir` with `impulse` (N·s).
    Push { dir: NetVec3, impulse: f32 },
    /// Help a downed conscious peer stand back up (bypassing soft arm-tied/balance blockers,
    /// while respecting hard hogtie/tether/unconscious constraints).
    HelpStandUp,
    /// Request to pick up and carry the target peer using `style` (`#297`).
    CarryStart { style: CarryStyle },
    /// Request to put down / release a carried peer (`#297`).
    CarryStop,
    /// One-click riding crop / melee weapon strike delivered to the target peer (`#428`/`#431`).
    MeleeHit,
    /// Clip a leash onto the target peer's worn collar (or take over an existing leash, `#455`).
    LeashStart { max_length_m: f32 },
    /// Unclip the active leash from the target peer's collar (`#455`).
    LeashStop,
    /// Tie the target peer's active leash to a fixed world anchor position (`#455`).
    LeashTieAt { pos: NetVec3 },
    /// Adjust the active leash length (`0.8..=5.0` m) for the target peer (`#455`).
    LeashSetLength { max_length_m: f32 },
    /// Sharply yank the target peer's leash (`#455`).
    LeashYank,
}

/// Anchor endpoint holding one end of an active co-op leash (`#454`/`#455`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum LeashAnchor {
    /// Held in another connected peer's hand.
    Peer(PeerId),
    /// Tied to a fixed world-space fixture/wall/post coordinate.
    WorldPoint(NetVec3),
}

/// Authoritative active co-op leash record (`Ch1`, `#454`/`#455`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LeashEntry {
    pub leashed_peer_id: PeerId,
    pub anchor: LeashAnchor,
    pub max_length_m: f32,
}

/// Remote control command for a worn `Proto.ItemEgg` vibrator (`#447`/`#448`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum VibeCommand {
    /// Pattern index (`-1` = OFF, `0..patterns.len()` = active pattern).
    Pattern(i32),
    /// Inflate or deflate the egg (`ItemEgg::Inflate(inflate, true)`).
    Inflate(bool),
    /// Vibration speed/strength multiplier (clamped `0.2..=2.0`).
    Strength(f32),
}

/// Remote control command for a worn `Proto.ItemZapper` / `electro_nipple_clamps` (`#447`/`#448`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ShockCommand {
    /// Trigger an electric shock pulse (`power` `0.1..=1.0`, `duration` `0.2..=4.0` s).
    Zap { power: f32, duration: f32 },
    /// Immediately stop an active shock (`ItemZapper::StopZap`).
    Stop,
}

/// Bio-Injector pharmacological mode (`#447`/`#448`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InjectorMode {
    Sedative,
    Stimulant,
    Aphrodisiac,
}

impl InjectorMode {
    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sedative => "sedative",
            Self::Stimulant => "stimulant",
            Self::Aphrodisiac => "aphrodisiac",
        }
    }
}

/// Directed multiplayer scripted device / bio-injector command (`Ch1`, `#448`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DeviceControlKind {
    Vibe(VibeCommand),
    Shock(ShockCommand),
    Inject(InjectorMode),
}
