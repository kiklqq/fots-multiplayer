//! Advanced Roleplay Chat command parsing, Bondage Club / SS13 multi-pass English speech
//! distortion pipeline (unconscious -> stutter/vitals -> 3-tier phonetic gag garble), and
//! RP line classification/color-coding for the F9 Chat tab & `fots-loader` quick-chat HUD.
//!
//! All string transforms operate strictly on Unicode scalar values (`char`), guaranteeing
//! 100% UTF-8 safety with zero byte-slicing panics on Cyrillic or other multi-byte input.

use crate::protocol::{CharacterVitalsData, InjectorMode, character_status, dequantize_unit_u8};

/// Maximum hearing distance (meters) for IC `/w` whispers before fading to an inaudible emote.
pub const WHISPER_MAX_RANGE_M: f32 = 6.5;

/// Maximum hearing/visibility distance (meters) for standard IC RP chat (`says`, `/me`, `/do`,
/// `/roll`, `/coin`) and the outer visibility cutoff for faded whispers (`#309`).
pub const SAY_MAX_RANGE_M: f32 = 22.0;

/// Maximum hearing distance (meters) for IC `/s` shouts (`#309`).
pub const SHOUT_MAX_RANGE_M: f32 = 55.0;

/// Default 3D floating speech bubble duration (seconds) for received IC chat messages.
pub const IC_SPEECH_BUBBLE_DURATION_SECS: f32 = 4.5;

/// Color palette matching `fots-loader/src/overlay/chat.rs` (`#256`/`#259`/`#311`).
pub const RGB_OOC: (u8, u8, u8) = (138, 168, 214);
pub const RGB_DO: (u8, u8, u8) = (198, 168, 232);
pub const RGB_EMOTE: (u8, u8, u8) = (198, 168, 232);
pub const RGB_WHISPER: (u8, u8, u8) = (138, 144, 156);
pub const RGB_SHOUT: (u8, u8, u8) = (248, 196, 118);
pub const RGB_SAY: (u8, u8, u8) = (236, 238, 242);
pub const RGB_SYSTEM: (u8, u8, u8) = (160, 210, 160);

/// Local-only `/help` summary listing all supported RP chat commands.
pub const RP_CHAT_HELP_TEXT: &str = "RP Chat: <text> (say) | /o or (<text>) (OOC) | /me <action> | /do <scene> | /w <whisper> | /s <shout> | /roll [max] | /coin | /help";

/// Local-only hint displayed when an unconscious character tries to speak IC.
pub const UNCONSCIOUS_OOC_HINT: &str =
    "You are unconscious — use /o <text> or (<text>) for out-of-character chat.";

/// Parsed user chat command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpCommand {
    Say(String),
    Ooc(String),
    Me(String),
    Do(String),
    Whisper(String),
    Shout(String),
    Roll { max: u32 },
    Coin,
    Help,
}

/// 3-tier phonetic gag distortion severity driven by character `speech_clarity` (`0.0..=1.0`).
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum GagTier {
    /// Normal clear speech (`clarity >= 0.85` and not gagged).
    None,
    /// Light / ring gag (`0.55 <= clarity < 0.85`): ~70% intelligible.
    Light,
    /// Medium / bit gag (`0.25 <= clarity < 0.55`): ~35% intelligible.
    Medium,
    /// Heavy / ballgag / tape (`clarity < 0.25`): muffled hums preserving word shape & punctuation.
    Heavy,
}

/// Character speech condition snapshot driving the multi-pass IC speech pipeline.
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct SpeechState {
    pub conscious: bool,
    pub gagged: bool,
    /// Speech clarity in `0.0..=1.0` (`1.0` = clear, `0.0` = completely muffled).
    pub speech_clarity: f32,
    pub cumming: bool,
    pub in_pain: bool,
    pub pleasure: f32,
    pub orgasm: f32,
    pub stamina: f32,
    pub temperature: f32,
}

impl Default for SpeechState {
    fn default() -> Self {
        Self {
            conscious: true,
            gagged: false,
            speech_clarity: 1.0,
            cumming: false,
            in_pain: false,
            pleasure: 0.0,
            orgasm: 0.0,
            stamina: 1.0,
            temperature: 0.5,
        }
    }
}

impl SpeechState {
    /// Construct a [`SpeechState`] from sampled [`CharacterVitalsData`] and optional live
    /// `Character::GetSpeechClarity()` (`0.0..=1.0`).
    pub fn from_vitals(vitals: Option<CharacterVitalsData>, live_clarity: Option<f32>) -> Self {
        let Some(v) = vitals else {
            let mut st = Self::default();
            if let Some(c) = live_clarity.filter(|c| c.is_finite()) {
                st.speech_clarity = c.clamp(0.0, 1.0);
                if st.speech_clarity < 0.90 {
                    st.gagged = true;
                }
            }
            return st;
        };
        let conscious = (v.status_flags & character_status::CONSCIOUS) != 0;
        let gagged = (v.status_flags & character_status::GAGGED) != 0;
        let cumming = (v.status_flags & character_status::CUMMING) != 0;
        let in_pain = (v.status_flags & character_status::IN_PAIN) != 0;
        let clarity = match live_clarity.filter(|c| c.is_finite()) {
            Some(c) => {
                let clamped = c.clamp(0.0, 1.0);
                if gagged && clamped >= 0.90 {
                    // Ensure GAGGED status always applies muffled speech even if clarity
                    // getter momentarily reads >= 0.9 on a transition frame.
                    0.20
                } else {
                    clamped
                }
            }
            None => {
                if gagged {
                    0.15
                } else {
                    1.0
                }
            }
        };
        Self {
            conscious,
            gagged: gagged || clarity < 0.90,
            speech_clarity: clarity,
            cumming,
            in_pain,
            pleasure: dequantize_unit_u8(v.pleasure),
            orgasm: dequantize_unit_u8(v.orgasm),
            stamina: dequantize_unit_u8(v.stamina),
            temperature: dequantize_unit_u8(v.temperature),
        }
    }

    /// Resolve the active [`GagTier`] from `gagged` + `speech_clarity`
    /// (vanilla `Character::IsGagged` triggers at `clarity < 0.9`).
    pub fn gag_tier(&self) -> GagTier {
        if !self.gagged && self.speech_clarity >= 0.90 {
            return GagTier::None;
        }
        let c = self.speech_clarity.clamp(0.0, 1.0);
        if c < 0.25 {
            GagTier::Heavy
        } else if c < 0.55 {
            GagTier::Medium
        } else if c < 0.90 {
            GagTier::Light
        } else if self.gagged {
            GagTier::Heavy
        } else {
            GagTier::None
        }
    }

    /// Compute SS13 / Bondage Club stutter severity (`0..=3`) from arousal, cold, and pain.
    /// Triggers arousal modifiers starting from half the pleasure bar (`pleasure >= 0.50`).
    pub fn stutter_severity(&self) -> u8 {
        let arousal = if self.cumming || self.orgasm > 0.35 || self.pleasure >= 0.90 {
            3u8
        } else if self.orgasm > 0.15 || self.pleasure >= 0.70 {
            2u8
        } else if self.pleasure >= 0.50 {
            1u8
        } else {
            0u8
        };
        let shiver = if self.temperature < 0.12 {
            2u8
        } else if self.temperature < 0.25 {
            1u8
        } else {
            0u8
        };
        let base = arousal.max(shiver);
        if self.in_pain {
            base.saturating_add(1).min(3)
        } else {
            base
        }
    }
}

/// Result of transforming an IC speech utterance through Passes 0 -> 1 -> 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransformedSpeech {
    pub text: String,
    pub suppressed_unconscious: bool,
    pub gag_tier: GagTier,
}

/// Output of formatting a user's outgoing chat command for broadcast or local display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutgoingRpChat {
    /// Local-only system response (e.g. `/help`), never sent over the network.
    LocalSystem(String),
    /// Broadcast formatted line over `Packet::ChatMsg`, with optional local-only hint.
    Broadcast {
        formatted: String,
        local_hint: Option<String>,
    },
    /// Input was empty after stripping command/parentheses; ignore silently.
    Ignore,
}

/// Classification of a rendered chat line for color-coding and 3D speech bubble extraction.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum RpLineKind {
    Ooc,
    Do,
    Emote,
    Whisper,
    Shout,
    Say,
    System,
}

/// Extracted 3D floating speech bubble content (already formatted with TMP `<color=#...>` tag and
/// zero speaker-name prefix) for `play_peer_speech` on `clone_char`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpFloatingBubble {
    pub is_whisper: bool,
    pub rich_text: String,
}

/// Deterministic 64-bit xorshift PRNG (zero external deps, 100% reproducible unit tests).
#[derive(Debug, Clone)]
struct DeterministicRng {
    state: u64,
}

impl DeterministicRng {
    fn from_seed(seed: u64, salt: &str) -> Self {
        let mut h = 0xcbf2_9ce4_8422_2325u64 ^ seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        for &b in salt.as_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x1000_0000_01b3);
        }
        if h == 0 {
            h = 0x517c_c1b7_2722_0a95;
        }
        Self { state: h }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }
}

fn strip_prefix_icase<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

fn strip_ooc_wrappers(raw: &str) -> &str {
    let mut s = raw.trim();
    if let Some(inner) = s.strip_prefix("((") {
        s = inner.strip_suffix("))").unwrap_or(inner).trim();
    } else if let Some(inner) = s.strip_prefix('(') {
        s = inner.strip_suffix(')').unwrap_or(inner).trim();
    }
    s
}

/// Parse raw player input into an [`RpCommand`].
pub fn parse_rp_command(raw: &str) -> RpCommand {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("/help") || strip_prefix_icase(trimmed, "/help ").is_some() {
        return RpCommand::Help;
    }
    if trimmed.eq_ignore_ascii_case("/coin")
        || trimmed.eq_ignore_ascii_case("/flip")
        || strip_prefix_icase(trimmed, "/coin ").is_some()
    {
        return RpCommand::Coin;
    }
    if trimmed.eq_ignore_ascii_case("/roll") {
        return RpCommand::Roll { max: 100 };
    }
    if let Some(rest) = strip_prefix_icase(trimmed, "/roll ") {
        let max = rest
            .split_whitespace()
            .next()
            .and_then(|tok| tok.parse::<u32>().ok())
            .unwrap_or(100)
            .clamp(2, 10_000);
        return RpCommand::Roll { max };
    }
    if let Some(rest) =
        strip_prefix_icase(trimmed, "/ooc ").or_else(|| strip_prefix_icase(trimmed, "/o "))
    {
        return RpCommand::Ooc(strip_ooc_wrappers(rest).to_string());
    }
    if trimmed.starts_with('(') {
        return RpCommand::Ooc(strip_ooc_wrappers(trimmed).to_string());
    }
    if let Some(rest) = strip_prefix_icase(trimmed, "/me ") {
        return RpCommand::Me(rest.trim().to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("**") {
        let mut body = rest.trim();
        if let Some(unwrapped) = body.strip_suffix("**") {
            body = unwrapped.trim();
        }
        return RpCommand::Do(body.to_string());
    }
    if let Some(rest) = trimmed.strip_prefix('*') {
        let mut body = rest.trim();
        if let Some(unwrapped) = body.strip_suffix('*') {
            body = unwrapped.trim();
        }
        return RpCommand::Me(body.to_string());
    }
    if let Some(rest) = strip_prefix_icase(trimmed, "/do ") {
        return RpCommand::Do(rest.trim().to_string());
    }
    if let Some(rest) =
        strip_prefix_icase(trimmed, "/whisper ").or_else(|| strip_prefix_icase(trimmed, "/w "))
    {
        return RpCommand::Whisper(rest.trim().to_string());
    }
    if let Some(rest) = strip_prefix_icase(trimmed, "/shout ")
        .or_else(|| strip_prefix_icase(trimmed, "/yell "))
        .or_else(|| strip_prefix_icase(trimmed, "/s "))
        .or_else(|| strip_prefix_icase(trimmed, "/y "))
    {
        return RpCommand::Shout(rest.trim().to_string());
    }
    RpCommand::Say(trimmed.to_string())
}

fn push_matching_case(out: &mut String, template: char, replacement: &str) {
    if template.is_uppercase() {
        let mut chars = replacement.chars();
        if let Some(first) = chars.next() {
            for up in first.to_uppercase() {
                out.push(up);
            }
            for rest in chars {
                out.push(rest);
            }
        }
    } else {
        out.push_str(replacement);
    }
}

/// Pass 1 — SS13 / Bondage Club deterministic stutter & physical-state interjections.
fn apply_stutter_pass(text: &str, state: &SpeechState, rng: &mut DeterministicRng) -> String {
    let severity = state.stutter_severity();
    let prob = match severity {
        0 => 0.0,
        1 => 0.35,
        2 => 0.50,
        _ => 0.70,
    };

    let mut out = String::with_capacity(text.len() + 24);
    if state.in_pain && !text.to_ascii_lowercase().starts_with("ow") {
        out.push_str("Ow-- ");
    }

    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    let mut word_count = 0usize;
    let mut stuttered_any = false;
    let mut eligible_remaining = text
        .split_whitespace()
        .filter(|w| w.chars().filter(|c| c.is_alphabetic()).count() >= 2 && !w.contains('-'))
        .count();
    let total_words = text.split_whitespace().count();
    let huff_after_word = if state.stamina < 0.25 && total_words >= 4 {
        Some(total_words / 2)
    } else {
        None
    };
    let mut inserted_huff = false;

    while i < chars.len() {
        if chars[i].is_whitespace() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        let word = &chars[start..i];
        word_count += 1;

        let alpha_count = word.iter().filter(|c| c.is_alphabetic()).count();
        let has_hyphen = word.contains(&'-');
        let first_alpha_idx = word.iter().position(|c| c.is_alphabetic());

        if severity > 0 && alpha_count >= 2 && !has_hyphen {
            eligible_remaining = eligible_remaining.saturating_sub(1);
            let force_last = !stuttered_any && eligible_remaining == 0;
            if let Some(a_idx) = first_alpha_idx {
                if force_last || rng.next_f32() < prob {
                    stuttered_any = true;
                    for &c in &word[..a_idx] {
                        out.push(c);
                    }
                    let first = word[a_idx];
                    out.push(first);
                    out.push('-');
                    if severity >= 3 && rng.next_f32() < 0.45 {
                        for lc in first.to_lowercase() {
                            out.push(lc);
                        }
                        out.push('-');
                        for lc in first.to_lowercase() {
                            out.push(lc);
                        }
                    } else {
                        out.push(first);
                    }
                    for &c in &word[a_idx + 1..] {
                        out.push(c);
                    }
                } else {
                    for &c in word {
                        out.push(c);
                    }
                }
            } else {
                for &c in word {
                    out.push(c);
                }
            }
        } else {
            for &c in word {
                out.push(c);
            }
        }

        if let Some(target_word) = huff_after_word
            && !inserted_huff
            && word_count == target_word
        {
            out.push_str(" ... *huff* ...");
            inserted_huff = true;
        }
    }

    if state.stamina < 0.25 && !inserted_huff && !out.is_empty() {
        out.push_str(" ... *huff*");
    }
    if (state.cumming || state.orgasm > 0.30 || state.pleasure >= 0.75) && !out.is_empty() {
        let gasp = if rng.next_u64() & 1 == 0 {
            " ...ngh..."
        } else {
            " ...ah..."
        };
        out.push_str(gasp);
    }

    out
}

fn garble_word_light(word: &[char], out: &mut String) {
    for (idx, &ch) in word.iter().enumerate() {
        let lower = ch.to_ascii_lowercase();
        let at_end = idx + 1 == word.len() || !word.get(idx + 1).is_some_and(|c| c.is_alphabetic());
        match lower {
            'p' => push_matching_case(out, ch, "f"),
            'b' => push_matching_case(out, ch, "v"),
            'm' => push_matching_case(out, ch, "n"),
            'c' | 'k' | 'q' => push_matching_case(out, ch, "g"),
            's' if at_end => push_matching_case(out, ch, "sh"),
            'z' => push_matching_case(out, ch, "th"),
            _ => out.push(ch),
        }
    }
}

fn garble_word_medium(word: &[char], out: &mut String) {
    let mut prev_emitted = '\0';
    for (idx, &ch) in word.iter().enumerate() {
        let lower = ch.to_ascii_lowercase();
        let next_is_alpha = word.get(idx + 1).is_some_and(|c| c.is_alphabetic());
        let mapped: Option<&str> = match lower {
            'p' => Some(if next_is_alpha { "ph" } else { "m" }),
            'b' | 'f' | 'v' => Some("m"),
            't' | 'd' => Some("n"),
            's' | 'z' | 'l' => Some("h"),
            'k' | 'g' | 'c' | 'q' => Some(if next_is_alpha { "gh" } else { "h" }),
            _ => None,
        };
        if let Some(rep) = mapped {
            if rep.len() == 1 && rep.starts_with(prev_emitted.to_ascii_lowercase()) {
                continue;
            }
            push_matching_case(out, ch, rep);
            prev_emitted = rep.chars().last().unwrap_or(ch);
        } else {
            out.push(ch);
            prev_emitted = ch;
        }
    }
}

fn garble_word_heavy(word: &[char], out: &mut String) {
    let mut raw = String::with_capacity(word.len() + 2);
    let alpha_len = word.iter().filter(|c| c.is_alphabetic()).count();
    let mut alpha_seen = 0usize;

    for &ch in word {
        if !ch.is_alphabetic() {
            raw.push(ch);
            continue;
        }
        alpha_seen += 1;
        let is_last_alpha = alpha_seen == alpha_len;
        let lower = ch.to_ascii_lowercase();
        let rep = if ch.is_ascii_alphabetic() {
            match lower {
                'b' | 'p' | 'f' | 'v' | 'm' => {
                    if is_last_alpha && alpha_len >= 3 {
                        "ph"
                    } else {
                        "m"
                    }
                }
                't' | 'd' | 'n' | 'l' | 'r' | 's' | 'z' => {
                    if is_last_alpha && alpha_len >= 4 {
                        "mh"
                    } else if alpha_seen == 1 {
                        "n"
                    } else {
                        "h"
                    }
                }
                'k' | 'g' | 'c' | 'q' | 'x' | 'j' => {
                    if is_last_alpha && alpha_len >= 3 {
                        "gh"
                    } else if alpha_seen == 1 {
                        "h"
                    } else {
                        "g"
                    }
                }
                'h' | 'w' | 'y' => "h",
                'a' | 'e' | 'i' | 'o' | 'u' => {
                    if alpha_seen == 1 {
                        "m"
                    } else if alpha_seen.is_multiple_of(3) {
                        "u"
                    } else {
                        "m"
                    }
                }
                _ => "m",
            }
        } else {
            // UTF-8 safe fallback for non-ASCII letters (e.g. Cyrillic) under heavy gag.
            if is_last_alpha && alpha_len >= 3 {
                "ph"
            } else if alpha_seen.is_multiple_of(3) {
                "h"
            } else {
                "m"
            }
        };
        push_matching_case(&mut raw, ch, rep);
    }

    // Collapse runs longer than 3 identical characters (case-insensitive) so output reads cleanly.
    let mut run_char = '\0';
    let mut run_len = 0usize;
    for ch in raw.chars() {
        let key = ch.to_ascii_lowercase();
        if ch.is_alphabetic() && key == run_char {
            run_len += 1;
            if run_len <= 3 {
                out.push(ch);
            }
        } else {
            run_char = if ch.is_alphabetic() { key } else { '\0' };
            run_len = 1;
            out.push(ch);
        }
    }
}

/// Pass 2 — Bondage Club-style 3-tier English phonetic gag garble (runs AFTER stutter pass).
fn apply_gag_garble_pass(text: &str, tier: GagTier) -> String {
    if tier == GagTier::None {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16);
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;

    while i < chars.len() {
        if chars[i].is_whitespace() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        let word = &chars[start..i];
        // Leave stage-direction tokens like `*huff*` ungarbled.
        if word.len() >= 3 && word.first() == Some(&'*') && word.last() == Some(&'*') {
            for &c in word {
                out.push(c);
            }
            continue;
        }
        match tier {
            GagTier::None => {
                for &c in word {
                    out.push(c);
                }
            }
            GagTier::Light => garble_word_light(word, &mut out),
            GagTier::Medium => garble_word_medium(word, &mut out),
            GagTier::Heavy => garble_word_heavy(word, &mut out),
        }
    }
    out
}

/// Run the full multi-pass Bondage Club / SS13 IC speech distortion pipeline:
/// Pass 0 (unconscious) -> Pass 1 (stutter + vitals) -> Pass 2 (3-tier phonetic gag garble).
pub fn transform_ic_speech(text: &str, state: &SpeechState, seed: u64) -> TransformedSpeech {
    if !state.conscious {
        return TransformedSpeech {
            text: String::new(),
            suppressed_unconscious: true,
            gag_tier: GagTier::None,
        };
    }
    let mut rng = DeterministicRng::from_seed(seed, text);
    let after_stutter = apply_stutter_pass(text, state, &mut rng);
    let gag_tier = state.gag_tier();
    let final_text = apply_gag_garble_pass(&after_stutter, gag_tier);
    TransformedSpeech {
        text: final_text,
        suppressed_unconscious: false,
        gag_tier,
    }
}

/// Parse and format a local player's outgoing chat message using their current [`SpeechState`].
pub fn format_outgoing_rp_chat(
    speaker_name: &str,
    raw_input: &str,
    state: &SpeechState,
    seed: u64,
) -> OutgoingRpChat {
    let name = {
        let t = speaker_name.trim();
        if t.is_empty() { "Player" } else { t }
    };

    match parse_rp_command(raw_input) {
        RpCommand::Help => OutgoingRpChat::LocalSystem(RP_CHAT_HELP_TEXT.to_string()),
        RpCommand::Ooc(body) => {
            if body.is_empty() {
                return OutgoingRpChat::Ignore;
            }
            OutgoingRpChat::Broadcast {
                formatted: format!("[OOC] {name}: (( {body} ))"),
                local_hint: None,
            }
        }
        RpCommand::Me(body) => {
            if body.is_empty() {
                return OutgoingRpChat::Ignore;
            }
            OutgoingRpChat::Broadcast {
                formatted: format!("* {name} {body}"),
                local_hint: None,
            }
        }
        RpCommand::Do(body) => {
            if body.is_empty() {
                return OutgoingRpChat::Ignore;
            }
            OutgoingRpChat::Broadcast {
                formatted: format!("* {body} (( {name} ))"),
                local_hint: None,
            }
        }
        RpCommand::Roll { max } => {
            let mut rng = DeterministicRng::from_seed(seed, &format!("roll:{name}:{max}"));
            let rolled = ((rng.next_u64() % u64::from(max)) as u32) + 1;
            OutgoingRpChat::Broadcast {
                formatted: format!("* {name} rolls {rolled}/{max}"),
                local_hint: None,
            }
        }
        RpCommand::Coin => {
            let mut rng = DeterministicRng::from_seed(seed, &format!("coin:{name}"));
            let face = if rng.next_u64() & 1 == 0 {
                "Heads"
            } else {
                "Tails"
            };
            OutgoingRpChat::Broadcast {
                formatted: format!("* {name} flips a coin: {face}"),
                local_hint: None,
            }
        }
        RpCommand::Say(body) => format_ic_line(name, &body, state, seed, "says", "mumbles"),
        RpCommand::Whisper(body) => {
            format_ic_line(name, &body, state, seed, "whispers", "mumbles quietly")
        }
        RpCommand::Shout(body) => {
            format_ic_line(name, &body, state, seed, "shouts", "yells muffledly")
        }
    }
}

fn format_ic_line(
    name: &str,
    body: &str,
    state: &SpeechState,
    seed: u64,
    normal_verb: &str,
    heavy_gag_verb: &str,
) -> OutgoingRpChat {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return OutgoingRpChat::Ignore;
    }
    let transformed = transform_ic_speech(trimmed, state, seed);
    if transformed.suppressed_unconscious {
        return OutgoingRpChat::Broadcast {
            formatted: format!("* {name} mumbles incoherently in their sleep..."),
            local_hint: Some(UNCONSCIOUS_OOC_HINT.to_string()),
        };
    }
    let verb = if transformed.gag_tier == GagTier::Heavy {
        heavy_gag_verb
    } else {
        normal_verb
    };
    OutgoingRpChat::Broadcast {
        formatted: format!("{name} {verb}: {}", transformed.text),
        local_hint: None,
    }
}

/// Returns `true` when `line` is already a complete RP-formatted line (so neither the F9 Chat tab
/// nor `fots-loader`'s HUD should prepend a duplicate `[Sender]` badge).
pub fn is_preformatted_rp_line(line: &str) -> bool {
    let t = line.trim();
    if t.starts_with("[OOC] ") || t.starts_with("** ") || t.starts_with("* ") {
        return true;
    }
    extract_ic_speech_parts(t).is_some()
}

fn extract_ic_speech_parts(line: &str) -> Option<(RpLineKind, &str)> {
    let t = line.trim();
    if t.starts_with("[OOC]") || t.starts_with('*') || t.starts_with("[System]") {
        return None;
    }
    const VERBS: &[(&str, RpLineKind)] = &[
        (" whispers: ", RpLineKind::Whisper),
        (" mumbles quietly: ", RpLineKind::Whisper),
        (" shouts: ", RpLineKind::Shout),
        (" yells muffledly: ", RpLineKind::Shout),
        (" says: ", RpLineKind::Say),
        (" mumbles: ", RpLineKind::Say),
    ];
    for &(verb, kind) in VERBS {
        if let Some(idx) = t.find(verb)
            && idx > 0
        {
            let body = t[idx + verb.len()..].trim();
            if !body.is_empty() {
                return Some((kind, body));
            }
        }
    }
    None
}

/// Returns `true` if `line` is formatted as a `/do` scene description (`* <text> (( <Name> ))`,
/// or legacy `** <text> (( <Name> ))`), matching `fots-loader/src/overlay/chat.rs` (`#309`/`#310`).
#[inline]
pub fn is_do_rp_line(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("** ") || (t.starts_with("* ") && t.ends_with("))") && t.contains("(( "))
}

/// Extract a color-tagged 3D floating bubble (without speaker name!) for BOTH IC speech
/// (`says`/`whispers`/`shouts`/`mumbles`/`yells muffledly`) AND `/me` emotes (`* <Name> <action>`).
/// Returns `None` for `[OOC]`, `/do` (`* <text> (( <Name> ))`), `/roll`, `/coin`, or `[System]`.
pub fn extract_rp_floating_bubble(line: &str, sender_name: &str) -> Option<RpFloatingBubble> {
    let t = line.trim();
    if t.starts_with("[OOC]") || is_do_rp_line(t) || t.starts_with("[System]") {
        return None;
    }
    if let Some((kind, body)) = extract_ic_speech_parts(t) {
        let (hex, is_whisper) = match kind {
            RpLineKind::Whisper => ("#8A909C", true),
            RpLineKind::Shout => ("#F8C476", false),
            _ => ("#ECEEF2", false),
        };
        return Some(RpFloatingBubble {
            is_whisper,
            rich_text: format!("<color={hex}>{body}</color>"),
        });
    }
    if let Some(rest) = t.strip_prefix("* ") {
        let rest = rest.trim();
        let action = {
            let trimmed_sender = sender_name.trim();
            if !trimmed_sender.is_empty() {
                if let Some(after_name) = rest.strip_prefix(trimmed_sender) {
                    if let Some(after_space) = after_name.strip_prefix(' ') {
                        after_space.trim()
                    } else {
                        rest
                    }
                } else {
                    rest
                }
            } else {
                rest
            }
        };
        if action.is_empty() || action.starts_with("rolls ") || action.starts_with("flips a coin:")
        {
            return None;
        }
        return Some(RpFloatingBubble {
            is_whisper: false,
            rich_text: format!("<color=#C6A8E8>* {action}</color>"),
        });
    }
    None
}

/// Classify a rendered chat line into its [`RpLineKind`] and matching HUD/F9 RGB color.
pub fn classify_rp_line(line: &str) -> (RpLineKind, (u8, u8, u8)) {
    let t = line.trim();
    if t.starts_with("[System]") {
        return (RpLineKind::System, RGB_SYSTEM);
    }
    if t.starts_with("[OOC]") {
        return (RpLineKind::Ooc, RGB_OOC);
    }
    if is_do_rp_line(t) {
        return (RpLineKind::Do, RGB_DO);
    }
    if t.starts_with("* ") {
        return (RpLineKind::Emote, RGB_EMOTE);
    }
    if t.contains(" whispers: ") || t.contains(" mumbles quietly: ") {
        return (RpLineKind::Whisper, RGB_WHISPER);
    }
    if t.contains(" shouts: ") || t.contains(" yells muffledly: ") {
        return (RpLineKind::Shout, RGB_SHOUT);
    }
    (RpLineKind::Say, RGB_SAY)
}

/// Maximum hearing/visibility distance (meters) for a rendered RP chat line, or `None` for
/// room-wide messages (`[OOC]` / `[System]`) that ignore proximity (`#309`).
pub fn rp_line_max_range_m(line: &str) -> Option<f32> {
    let (kind, _) = classify_rp_line(line);
    match kind {
        RpLineKind::Ooc | RpLineKind::System => None,
        RpLineKind::Whisper => Some(WHISPER_MAX_RANGE_M),
        RpLineKind::Shout => Some(SHOUT_MAX_RANGE_M),
        RpLineKind::Say | RpLineKind::Emote | RpLineKind::Do => Some(SAY_MAX_RANGE_M),
    }
}

/// Outcome of applying proximity distance filtering to an incoming chat line (`#309`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncomingChatFilter {
    /// Deliver line normally (local sender, OOC, or within proximity range).
    Deliver(String),
    /// Remote whisper beyond `WHISPER_MAX_RANGE_M` (but within `SAY_MAX_RANGE_M`) fades to emote.
    FadedWhisper(String),
    /// Remote IC RP line beyond its maximum range — drop silently.
    DropOutOfRange,
}

/// Resolve the optional overhead floating bubble `[Speaker]` prefix for a peer (`#352`):
/// omits the label (returning `""`) when `speaker` is empty or matches `peer_display_name`
/// (Unicode case-insensitive), keeping it ONLY when the speaker differs from the peer's own name.
pub fn resolve_overhead_bubble_speaker<'a>(speaker: &'a str, peer_display_name: &str) -> &'a str {
    let s = speaker.trim();
    let p = peer_display_name.trim();
    if s.is_empty() || (!p.is_empty() && s.to_lowercase() == p.to_lowercase()) {
        ""
    } else {
        s
    }
}

/// Evaluate proximity filtering for an incoming chat line. Local sender (`!is_remote`), `[OOC]`,
/// `[System]`, and unknown positions (`distance_m == None`) always deliver verbatim.
pub fn filter_incoming_rp_chat(
    line: &str,
    sender_name: &str,
    is_remote: bool,
    distance_m: Option<f32>,
) -> IncomingChatFilter {
    if !is_remote {
        return IncomingChatFilter::Deliver(line.to_string());
    }
    let Some(max_range) = rp_line_max_range_m(line) else {
        return IncomingChatFilter::Deliver(line.to_string());
    };
    let Some(dist) = distance_m.filter(|d| d.is_finite()) else {
        return IncomingChatFilter::Deliver(line.to_string());
    };
    if dist <= max_range {
        return IncomingChatFilter::Deliver(line.to_string());
    }
    let (kind, _) = classify_rp_line(line);
    if kind == RpLineKind::Whisper && dist <= SAY_MAX_RANGE_M {
        IncomingChatFilter::FadedWhisper(format!(
            "* {sender_name} whispers something too quiet to hear..."
        ))
    } else {
        IncomingChatFilter::DropOutOfRange
    }
}

/// Automatic player-to-player interaction kinds rendered as proximity `/me` RP chat actions (`#415`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoRpInteraction<'a> {
    PutOnItem { item: &'a str, target: &'a str },
    RemoveItem { item: &'a str, target: &'a str },
    LockItem { item: &'a str, target: &'a str },
    UnlockItem { item: &'a str, target: &'a str },
    SearchGear { target: &'a str },
    HelpUp { target: &'a str },
    Push { target: &'a str },
    CarryShoulder { target: &'a str },
    CarryFront { target: &'a str },
    PutDown { target: &'a str },
    AttachTether { target: &'a str },
    DetachTether { target: &'a str },
    StrikeWithItem { item: &'a str, target: &'a str },
    InjectPeer { mode: InjectorMode, target: &'a str },
    PressRemote,
    LeashClip { target: &'a str },
    LeashUnclip { target: &'a str },
    LeashYank { target: &'a str },
    LeashTie { target: &'a str },
}

/// Clean a Unity prefab / object name into a readable RP item label (`#415`), stripping `(Clone)` /
/// `(Instance)` / `_worn` / trailing numeric variant suffixes and splitting `CamelCase` / `_`.
pub fn clean_rp_item_display_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    loop {
        let lower = s.to_ascii_lowercase();
        if let Some(prefix) = lower
            .strip_suffix("(clone)")
            .or_else(|| lower.strip_suffix("(instance)"))
            .or_else(|| lower.strip_suffix("_clone"))
            .or_else(|| lower.strip_suffix(" worn"))
            .or_else(|| lower.strip_suffix("_worn"))
        {
            s.truncate(prefix.len());
            s = s
                .trim_end_matches(|c: char| c.is_whitespace() || c == '_' || c == '-')
                .to_string();
        } else {
            break;
        }
    }
    let replaced = s.replace('_', " ");
    let mut spaced = String::with_capacity(replaced.len() + 8);
    let mut prev: Option<char> = None;
    for ch in replaced.chars() {
        if let Some(p) = prev
            && p.is_ascii_lowercase()
            && ch.is_ascii_uppercase()
        {
            spaced.push(' ');
        }
        spaced.push(ch);
        prev = Some(ch);
    }
    // Trim trailing internal numeric variant tokens like "01" if preceded by a word.
    let mut words: Vec<&str> = spaced.split_whitespace().collect();
    if words.len() > 1
        && words
            .last()
            .is_some_and(|w| w.bytes().all(|b| b.is_ascii_digit()))
    {
        words.pop();
    }
    let cleaned = words.join(" ");
    if cleaned.is_empty() {
        "an item".to_string()
    } else {
        cleaned
    }
}

/// Format an automatic player-to-player interaction as a standard lavender `/me` RP line (`#415`).
pub fn format_auto_rp_action(actor: &str, action: AutoRpInteraction<'_>) -> String {
    let actor_clean = {
        let t = actor.trim();
        if t.is_empty() { "Someone" } else { t }
    };
    fn clean_target(t: &str) -> &str {
        let trimmed = t.trim();
        if trimmed.is_empty() {
            "someone"
        } else {
            trimmed
        }
    }
    match action {
        AutoRpInteraction::PutOnItem { item, target } => {
            let item_name = clean_rp_item_display_name(item);
            format!(
                "* {actor_clean} puts {item_name} on {}.",
                clean_target(target)
            )
        }
        AutoRpInteraction::RemoveItem { item, target } => {
            let item_name = clean_rp_item_display_name(item);
            format!(
                "* {actor_clean} removes {item_name} from {}.",
                clean_target(target)
            )
        }
        AutoRpInteraction::LockItem { item, target } => {
            let item_name = clean_rp_item_display_name(item);
            format!(
                "* {actor_clean} locks {item_name} on {}.",
                clean_target(target)
            )
        }
        AutoRpInteraction::UnlockItem { item, target } => {
            let item_name = clean_rp_item_display_name(item);
            format!(
                "* {actor_clean} unlocks {item_name} on {}.",
                clean_target(target)
            )
        }
        AutoRpInteraction::SearchGear { target } => {
            format!("* {actor_clean} searches {}'s gear.", clean_target(target))
        }
        AutoRpInteraction::HelpUp { target } => {
            format!("* {actor_clean} helps {} up.", clean_target(target))
        }
        AutoRpInteraction::Push { target } => {
            format!("* {actor_clean} pushes {}.", clean_target(target))
        }
        AutoRpInteraction::CarryShoulder { target } => {
            format!(
                "* {actor_clean} lifts {} onto a shoulder.",
                clean_target(target)
            )
        }
        AutoRpInteraction::CarryFront { target } => {
            format!("* {actor_clean} picks {} up.", clean_target(target))
        }
        AutoRpInteraction::PutDown { target } => {
            format!("* {actor_clean} puts {} down.", clean_target(target))
        }
        AutoRpInteraction::AttachTether { target } => {
            format!(
                "* {actor_clean} attaches a tether to {}.",
                clean_target(target)
            )
        }
        AutoRpInteraction::DetachTether { target } => {
            format!(
                "* {actor_clean} detaches a tether from {}.",
                clean_target(target)
            )
        }
        AutoRpInteraction::StrikeWithItem { item, target } => {
            let item_name = clean_rp_item_display_name(item);
            format!(
                "* {actor_clean} strikes {} with {item_name}.",
                clean_target(target)
            )
        }
        AutoRpInteraction::InjectPeer { mode, target } => {
            let article = match mode {
                InjectorMode::Aphrodisiac => "an",
                InjectorMode::Sedative | InjectorMode::Stimulant => "a",
            };
            format!(
                "* {actor_clean} injects {} with {article} {}.",
                clean_target(target),
                mode.label()
            )
        }
        AutoRpInteraction::PressRemote => {
            format!("* {actor_clean} presses a button on the remote.")
        }
        AutoRpInteraction::LeashClip { target } => {
            format!(
                "* {actor_clean} clips a leash onto {}'s collar.",
                clean_target(target)
            )
        }
        AutoRpInteraction::LeashUnclip { target } => {
            format!(
                "* {actor_clean} unclips the leash from {}'s collar.",
                clean_target(target)
            )
        }
        AutoRpInteraction::LeashYank { target } => {
            format!(
                "* {actor_clean} sharply yanks {}'s leash!",
                clean_target(target)
            )
        }
        AutoRpInteraction::LeashTie { target } => {
            format!(
                "* {actor_clean} ties {}'s leash to a nearby fixture.",
                clean_target(target)
            )
        }
    }
}

#[cfg(test)]
#[path = "chat_rp_tests.rs"]
mod tests;
