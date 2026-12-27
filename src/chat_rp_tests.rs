use super::*;
use crate::protocol::quantize_unit_f32;

#[test]
fn parse_rp_commands_handles_all_variants_and_parenthesis_ooc() {
    assert_eq!(
        parse_rp_command("Hello there!"),
        RpCommand::Say("Hello there!".to_string())
    );
    assert_eq!(
        parse_rp_command("/o brb"),
        RpCommand::Ooc("brb".to_string())
    );
    assert_eq!(
        parse_rp_command("/OOC ((going afk))"),
        RpCommand::Ooc("going afk".to_string())
    );
    assert_eq!(
        parse_rp_command("(testing ooc)"),
        RpCommand::Ooc("testing ooc".to_string())
    );
    assert_eq!(
        parse_rp_command("((double parens))"),
        RpCommand::Ooc("double parens".to_string())
    );
    assert_eq!(
        parse_rp_command("(unclosed ooc"),
        RpCommand::Ooc("unclosed ooc".to_string())
    );
    assert_eq!(
        parse_rp_command("/me nods slowly"),
        RpCommand::Me("nods slowly".to_string())
    );
    assert_eq!(
        parse_rp_command("*waves*"),
        RpCommand::Me("waves".to_string())
    );
    assert_eq!(
        parse_rp_command("/do The air feels cold."),
        RpCommand::Do("The air feels cold.".to_string())
    );
    assert_eq!(
        parse_rp_command("** The lock clicks open."),
        RpCommand::Do("The lock clicks open.".to_string())
    );
    assert_eq!(
        parse_rp_command("**A faint hum fills the room.**"),
        RpCommand::Do("A faint hum fills the room.".to_string())
    );
    assert_eq!(
        parse_rp_command("/w psst"),
        RpCommand::Whisper("psst".to_string())
    );
    assert_eq!(
        parse_rp_command("/whisper quiet"),
        RpCommand::Whisper("quiet".to_string())
    );
    assert_eq!(
        parse_rp_command("/s hey!"),
        RpCommand::Shout("hey!".to_string())
    );
    assert_eq!(
        parse_rp_command("/y stop!"),
        RpCommand::Shout("stop!".to_string())
    );
    assert_eq!(parse_rp_command("/roll"), RpCommand::Roll { max: 100 });
    assert_eq!(parse_rp_command("/roll 20"), RpCommand::Roll { max: 20 });
    assert_eq!(parse_rp_command("/coin"), RpCommand::Coin);
    assert_eq!(parse_rp_command("/help"), RpCommand::Help);
}

#[test]
fn ooc_me_do_and_roll_are_never_distorted_even_when_unconscious_and_heavily_gagged() {
    let extreme = SpeechState {
        conscious: false,
        gagged: true,
        speech_clarity: 0.0,
        cumming: true,
        in_pain: true,
        pleasure: 1.0,
        orgasm: 1.0,
        stamina: 0.0,
        temperature: 0.0,
    };
    assert_eq!(
        format_outgoing_rp_chat("Sandy", "/o brb 1 min", &extreme, 42),
        OutgoingRpChat::Broadcast {
            formatted: "[OOC] Sandy: (( brb 1 min ))".to_string(),
            local_hint: None,
        }
    );
    assert_eq!(
        format_outgoing_rp_chat("Sandy", "(привет OOC)", &extreme, 42),
        OutgoingRpChat::Broadcast {
            formatted: "[OOC] Sandy: (( привет OOC ))".to_string(),
            local_hint: None,
        }
    );
    assert_eq!(
        format_outgoing_rp_chat("Sandy", "/me struggles against the ropes", &extreme, 42),
        OutgoingRpChat::Broadcast {
            formatted: "* Sandy struggles against the ropes".to_string(),
            local_hint: None,
        }
    );
    assert_eq!(
        format_outgoing_rp_chat("Sandy", "/do The ropes creak.", &extreme, 42),
        OutgoingRpChat::Broadcast {
            formatted: "* The ropes creak. (( Sandy ))".to_string(),
            local_hint: None,
        }
    );
    assert_eq!(
        format_outgoing_rp_chat("Sandy", "** The lock clicks open.", &extreme, 42),
        OutgoingRpChat::Broadcast {
            formatted: "* The lock clicks open. (( Sandy ))".to_string(),
            local_hint: None,
        }
    );
    match format_outgoing_rp_chat("Sandy", "/roll 20", &extreme, 42) {
        OutgoingRpChat::Broadcast {
            formatted,
            local_hint,
        } => {
            assert!(formatted.starts_with("* Sandy rolls "));
            assert!(formatted.ends_with("/20"));
            assert!(local_hint.is_none());
        }
        other => panic!("unexpected roll output: {other:?}"),
    }
    match format_outgoing_rp_chat("Sandy", "/coin", &extreme, 42) {
        OutgoingRpChat::Broadcast { formatted, .. } => {
            assert!(
                formatted == "* Sandy flips a coin: Heads"
                    || formatted == "* Sandy flips a coin: Tails"
            );
        }
        other => panic!("unexpected coin output: {other:?}"),
    }
}

#[test]
fn unconscious_character_mumbles_and_receives_ooc_hint() {
    let ko = SpeechState {
        conscious: false,
        ..SpeechState::default()
    };
    assert_eq!(
        format_outgoing_rp_chat("Sandy", "Help me!", &ko, 7),
        OutgoingRpChat::Broadcast {
            formatted: "* Sandy mumbles incoherently in their sleep...".to_string(),
            local_hint: Some(UNCONSCIOUS_OOC_HINT.to_string()),
        }
    );
}

#[test]
fn three_tier_phonetic_gag_garble_scales_from_light_to_medium_to_heavy() {
    let light = SpeechState {
        gagged: true,
        speech_clarity: 0.70,
        ..SpeechState::default()
    };
    let medium = SpeechState {
        gagged: true,
        speech_clarity: 0.40,
        ..SpeechState::default()
    };
    let heavy = SpeechState {
        gagged: true,
        speech_clarity: 0.10,
        ..SpeechState::default()
    };

    let t_light = transform_ic_speech("Please help me!", &light, 1);
    assert_eq!(t_light.gag_tier, GagTier::Light);
    assert!(t_light.text.starts_with("Flease "));
    assert!(t_light.text.ends_with('!'));

    let t_med = transform_ic_speech("Please help me!", &medium, 1);
    assert_eq!(t_med.gag_tier, GagTier::Medium);
    assert_ne!(t_med.text, t_light.text);
    assert!(t_med.text.ends_with('!'));

    let t_heavy = transform_ic_speech("Help me, please!", &heavy, 1);
    assert_eq!(t_heavy.gag_tier, GagTier::Heavy);
    assert!(t_heavy.text.contains(", "));
    assert!(t_heavy.text.ends_with('!'));
    assert!(t_heavy.text.chars().next().unwrap().is_uppercase());
    assert!(!t_heavy.text.to_ascii_lowercase().contains("help"));

    match format_outgoing_rp_chat("Sandy", "Help me!", &heavy, 1) {
        OutgoingRpChat::Broadcast { formatted, .. } => {
            assert!(formatted.starts_with("Sandy mumbles: "));
        }
        other => panic!("expected broadcast, got {other:?}"),
    }
    match format_outgoing_rp_chat("Sandy", "/s Let me go!", &heavy, 1) {
        OutgoingRpChat::Broadcast { formatted, .. } => {
            assert!(formatted.starts_with("Sandy yells muffledly: "));
        }
        other => panic!("expected broadcast, got {other:?}"),
    }
}

#[test]
fn stutter_winded_cold_pain_and_gagged_stutter_pipeline_is_deterministic_and_utf8_safe() {
    let aroused = SpeechState {
        cumming: true,
        orgasm: 0.8,
        pleasure: 0.9,
        stamina: 0.1,
        in_pain: true,
        ..SpeechState::default()
    };
    let a = transform_ic_speech("Please stop touching me right now!", &aroused, 12345);
    let b = transform_ic_speech("Please stop touching me right now!", &aroused, 12345);
    assert_eq!(a, b, "pipeline must be deterministic for a fixed seed");
    assert!(a.text.starts_with("Ow-- "));
    assert!(a.text.contains("*huff*"));
    assert!(
        a.text.contains('-'),
        "high severity must introduce stutters"
    );
    assert!(a.text.ends_with("...ngh...") || a.text.ends_with("...ah..."));

    let gagged_aroused = SpeechState {
        gagged: true,
        speech_clarity: 0.10,
        orgasm: 0.7,
        pleasure: 0.9,
        ..SpeechState::default()
    };
    let g = transform_ic_speech("Please help me right now!", &gagged_aroused, 99);
    assert_eq!(g.gag_tier, GagTier::Heavy);
    assert!(
        g.text.contains('-'),
        "stutter hyphen must survive gag garble"
    );

    for clarity in [1.0, 0.7, 0.4, 0.1] {
        let st = SpeechState {
            gagged: clarity < 0.85,
            speech_clarity: clarity,
            temperature: 0.1,
            stamina: 0.1,
            ..SpeechState::default()
        };
        let out = transform_ic_speech("Привет, помоги мне! 🙂", &st, 7);
        assert!(!out.text.is_empty());
    }

    // Half pleasure bar (`>= 0.50`) must reliably stutter even on short 2-word messages,
    // and full pleasure bar (`>= 0.90`) must reach max severity + breathless gasp.
    let half_pleasure = SpeechState {
        pleasure: 0.50,
        ..SpeechState::default()
    };
    assert_eq!(half_pleasure.stutter_severity(), 1);
    for seed in 0..16u64 {
        let t = transform_ic_speech("hi there", &half_pleasure, seed);
        assert!(
            t.text.contains('-'),
            "half pleasure bar must stutter short message (seed={seed}, text={:?})",
            t.text
        );
    }
    let full_pleasure = SpeechState {
        pleasure: 1.0,
        ..SpeechState::default()
    };
    assert_eq!(full_pleasure.stutter_severity(), 3);
    let tf = transform_ic_speech("okay", &full_pleasure, 3);
    assert!(tf.text.contains('-'));
    assert!(tf.text.ends_with("...ngh...") || tf.text.ends_with("...ah..."));
}

#[test]
fn line_classification_colors_and_speech_bubble_extraction_match_loader_hud() {
    assert_eq!(
        classify_rp_line("[OOC] Sandy: (( brb ))"),
        (RpLineKind::Ooc, RGB_OOC)
    );
    assert_eq!(
        classify_rp_line("* The door creaks. (( Sandy ))"),
        (RpLineKind::Do, RGB_DO)
    );
    assert_eq!(RGB_DO, RGB_EMOTE);
    assert_eq!(RGB_DO, (198, 168, 232));
    assert_eq!(
        classify_rp_line("** The door creaks. (( Sandy ))"),
        (RpLineKind::Do, RGB_DO)
    );
    assert_eq!(
        classify_rp_line("* Sandy waves"),
        (RpLineKind::Emote, RGB_EMOTE)
    );
    assert_eq!(
        classify_rp_line("Sandy whispers: psst"),
        (RpLineKind::Whisper, RGB_WHISPER)
    );
    assert_eq!(RGB_WHISPER, (138, 144, 156));
    assert_eq!(
        classify_rp_line("Sandy shouts: Watch out!"),
        (RpLineKind::Shout, RGB_SHOUT)
    );
    assert_eq!(
        classify_rp_line("Sandy says: Hello!"),
        (RpLineKind::Say, RGB_SAY)
    );

    assert_eq!(
        extract_rp_floating_bubble("Sandy says: Hello!", "Sandy"),
        Some(RpFloatingBubble {
            is_whisper: false,
            rich_text: "<color=#ECEEF2>Hello!</color>".to_string(),
        })
    );
    assert_eq!(
        extract_rp_floating_bubble("Sandy whispers: psst", "Sandy"),
        Some(RpFloatingBubble {
            is_whisper: true,
            rich_text: "<color=#8A909C>psst</color>".to_string(),
        })
    );
    assert_eq!(
        extract_rp_floating_bubble("Sandy shouts: Watch out!", "Sandy"),
        Some(RpFloatingBubble {
            is_whisper: false,
            rich_text: "<color=#F8C476>Watch out!</color>".to_string(),
        })
    );
    assert_eq!(
        extract_rp_floating_bubble("* Sandy nods slowly", "Sandy"),
        Some(RpFloatingBubble {
            is_whisper: false,
            rich_text: "<color=#C6A8E8>* nods slowly</color>".to_string(),
        })
    );
    assert_eq!(
        extract_rp_floating_bubble("[OOC] Sandy: (( brb ))", "Sandy"),
        None
    );
    assert_eq!(
        extract_rp_floating_bubble("* Cold air. (( Sandy ))", "Sandy"),
        None
    );
    assert_eq!(
        extract_rp_floating_bubble("** Cold air. (( Sandy ))", "Sandy"),
        None
    );
    assert_eq!(
        extract_rp_floating_bubble("* Sandy rolls 42/100", "Sandy"),
        None
    );
    assert_eq!(
        extract_rp_floating_bubble("* Sandy flips a coin: Heads", "Sandy"),
        None
    );
    assert!(is_preformatted_rp_line("Sandy says: Hello!"));
    assert!(is_preformatted_rp_line("* Cold air. (( Sandy ))"));
    assert!(is_preformatted_rp_line("[OOC] Sandy: (( hi ))"));
    assert!(!is_preformatted_rp_line("plain legacy text"));

    let vitals = CharacterVitalsData {
        status_flags: character_status::CONSCIOUS | character_status::GAGGED,
        pleasure: quantize_unit_f32(0.8),
        stamina: quantize_unit_f32(0.2),
        ..CharacterVitalsData::rested(1)
    };
    let st = SpeechState::from_vitals(Some(vitals), Some(0.15));
    assert!(st.conscious);
    assert!(st.gagged);
    assert_eq!(st.gag_tier(), GagTier::Heavy);
    assert!(st.stutter_severity() >= 2);
}

#[test]
fn rp_proximity_ranges_gate_all_ic_commands_while_ooc_stays_room_wide() {
    assert_eq!(rp_line_max_range_m("[OOC] Sandy: (( hello ))"), None);
    assert_eq!(rp_line_max_range_m("[System] Connected"), None);
    assert_eq!(
        rp_line_max_range_m("Sandy whispers: secret"),
        Some(WHISPER_MAX_RANGE_M)
    );
    assert_eq!(rp_line_max_range_m("Sandy says: hi"), Some(SAY_MAX_RANGE_M));
    assert_eq!(rp_line_max_range_m("* Sandy waves"), Some(SAY_MAX_RANGE_M));
    assert_eq!(
        rp_line_max_range_m("* The lock clicks. (( Sandy ))"),
        Some(SAY_MAX_RANGE_M)
    );
    assert_eq!(
        rp_line_max_range_m("* Sandy rolls 18/20"),
        Some(SAY_MAX_RANGE_M)
    );
    assert_eq!(
        rp_line_max_range_m("* Sandy flips a coin: Heads"),
        Some(SAY_MAX_RANGE_M)
    );
    assert_eq!(
        rp_line_max_range_m("Sandy shouts: Hey!"),
        Some(SHOUT_MAX_RANGE_M)
    );

    // OOC is unlimited distance even at 500m.
    assert_eq!(
        filter_incoming_rp_chat("[OOC] Alice: (( brb ))", "Alice", true, Some(500.0)),
        IncomingChatFilter::Deliver("[OOC] Alice: (( brb ))".to_string())
    );
    // Local sender always sees their own line.
    assert_eq!(
        filter_incoming_rp_chat("Alice says: hi", "Alice", false, Some(500.0)),
        IncomingChatFilter::Deliver("Alice says: hi".to_string())
    );
    // Whisper: <= 6.5m verbatim, 6.5..=22m faded emote, > 22m dropped.
    assert_eq!(
        filter_incoming_rp_chat("Alice whispers: psst", "Alice", true, Some(5.0)),
        IncomingChatFilter::Deliver("Alice whispers: psst".to_string())
    );
    assert_eq!(
        filter_incoming_rp_chat("Alice whispers: psst", "Alice", true, Some(12.0)),
        IncomingChatFilter::FadedWhisper(
            "* Alice whispers something too quiet to hear...".to_string()
        )
    );
    assert_eq!(
        filter_incoming_rp_chat("Alice whispers: psst", "Alice", true, Some(30.0)),
        IncomingChatFilter::DropOutOfRange
    );
    // Say / /me / /do / /roll / /coin: delivered at 15m, dropped at 30m.
    for line in [
        "Alice says: Hello!",
        "* Alice waves",
        "* The door clicks. (( Alice ))",
        "* Alice rolls 14/20",
        "* Alice flips a coin: Tails",
    ] {
        assert_eq!(
            filter_incoming_rp_chat(line, "Alice", true, Some(15.0)),
            IncomingChatFilter::Deliver(line.to_string())
        );
        assert_eq!(
            filter_incoming_rp_chat(line, "Alice", true, Some(30.0)),
            IncomingChatFilter::DropOutOfRange
        );
    }
    // Shout: delivered at 40m, dropped at 70m.
    assert_eq!(
        filter_incoming_rp_chat("Alice shouts: Help!", "Alice", true, Some(40.0)),
        IncomingChatFilter::Deliver("Alice shouts: Help!".to_string())
    );
    assert_eq!(
        filter_incoming_rp_chat("Alice shouts: Help!", "Alice", true, Some(70.0)),
        IncomingChatFilter::DropOutOfRange
    );
}

#[test]
fn overhead_bubble_speaker_omits_peer_own_name_and_keeps_distinct_speaker() {
    assert_eq!(resolve_overhead_bubble_speaker("HostAuto", "HostAuto"), "");
    assert_eq!(resolve_overhead_bubble_speaker("hostauto", "HostAuto"), "");
    assert_eq!(resolve_overhead_bubble_speaker("Алиса", "алиса"), "");
    assert_eq!(resolve_overhead_bubble_speaker("   ", "HostAuto"), "");
    assert_eq!(
        resolve_overhead_bubble_speaker("Narrator", "HostAuto"),
        "Narrator"
    );
    assert_eq!(resolve_overhead_bubble_speaker("Intercom", ""), "Intercom");
}

#[test]
fn auto_rp_peer_interactions_clean_item_names_and_format_emote_lines() {
    assert_eq!(clean_rp_item_display_name("Armbinder(Clone)"), "Armbinder");
    assert_eq!(
        clean_rp_item_display_name("BodyHarness_01 (Clone)"),
        "Body Harness"
    );
    assert_eq!(
        clean_rp_item_display_name("Leather_Cuffs_worn"),
        "Leather Cuffs"
    );
    assert_eq!(clean_rp_item_display_name("  "), "an item");

    let cases = [
        (
            AutoRpInteraction::PutOnItem {
                item: "BallGag(Clone)",
                target: "Kate",
            },
            "* Alice puts Ball Gag on Kate.",
        ),
        (
            AutoRpInteraction::RemoveItem {
                item: "Armbinder(Clone)",
                target: "Kate",
            },
            "* Alice removes Armbinder from Kate.",
        ),
        (
            AutoRpInteraction::LockItem {
                item: "Armbinder",
                target: "Kate",
            },
            "* Alice locks Armbinder on Kate.",
        ),
        (
            AutoRpInteraction::UnlockItem {
                item: "Armbinder",
                target: "Kate",
            },
            "* Alice unlocks Armbinder on Kate.",
        ),
        (
            AutoRpInteraction::SearchGear { target: "Kate" },
            "* Alice searches Kate's gear.",
        ),
        (
            AutoRpInteraction::HelpUp { target: "Kate" },
            "* Alice helps Kate up.",
        ),
        (
            AutoRpInteraction::Push { target: "Kate" },
            "* Alice pushes Kate.",
        ),
        (
            AutoRpInteraction::CarryShoulder { target: "Kate" },
            "* Alice lifts Kate onto a shoulder.",
        ),
        (
            AutoRpInteraction::CarryFront { target: "Kate" },
            "* Alice picks Kate up.",
        ),
        (
            AutoRpInteraction::PutDown { target: "Kate" },
            "* Alice puts Kate down.",
        ),
        (
            AutoRpInteraction::AttachTether { target: "Kate" },
            "* Alice attaches a tether to Kate.",
        ),
        (
            AutoRpInteraction::DetachTether { target: "Kate" },
            "* Alice detaches a tether from Kate.",
        ),
        (
            AutoRpInteraction::StrikeWithItem {
                item: "crop_natalie(Clone)",
                target: "Kate",
            },
            "* Alice strikes Kate with crop natalie.",
        ),
        (
            AutoRpInteraction::InjectPeer {
                mode: crate::protocol::InjectorMode::Sedative,
                target: "Kate",
            },
            "* Alice injects Kate with a sedative.",
        ),
        (
            AutoRpInteraction::InjectPeer {
                mode: crate::protocol::InjectorMode::Stimulant,
                target: "Kate",
            },
            "* Alice injects Kate with a stimulant.",
        ),
        (
            AutoRpInteraction::InjectPeer {
                mode: crate::protocol::InjectorMode::Aphrodisiac,
                target: "Kate",
            },
            "* Alice injects Kate with an aphrodisiac.",
        ),
        (
            AutoRpInteraction::PressRemote,
            "* Alice presses a button on the remote.",
        ),
        (
            AutoRpInteraction::LeashClip { target: "Kate" },
            "* Alice clips a leash onto Kate's collar.",
        ),
        (
            AutoRpInteraction::LeashUnclip { target: "Kate" },
            "* Alice unclips the leash from Kate's collar.",
        ),
        (
            AutoRpInteraction::LeashYank { target: "Kate" },
            "* Alice sharply yanks Kate's leash!",
        ),
        (
            AutoRpInteraction::LeashTie { target: "Kate" },
            "* Alice ties Kate's leash to a nearby fixture.",
        ),
    ];
    for (action, expected) in cases {
        let line = format_auto_rp_action("Alice", action);
        assert_eq!(line, expected);
        assert_eq!(classify_rp_line(&line), (RpLineKind::Emote, RGB_EMOTE));
        assert_eq!(rp_line_max_range_m(&line), Some(SAY_MAX_RANGE_M));
        assert!(is_preformatted_rp_line(&line));
    }
}
