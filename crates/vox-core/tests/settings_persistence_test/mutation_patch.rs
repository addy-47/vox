use super::*;

/// PURPOSE:  Every live settings domain must accept its documented keys; a
///           key that silently stops resolving leaves the user unable to
///           change that setting from the UI.
/// SCENARIO: Apply one mutation per domain through the production
///           `apply_setting_mutation` entry point.
/// ASSERTS:  Every mutation returns `Ok(true)` for the live domains.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Remove the `"vad" => "threshold"` arm from
///           `apply_setting_mutation` — the VAD assertion would fail.
#[test]
fn setting_mutation_recognises_every_live_domain_key() {
    let _guard = TempPathsGuard::new();
    let mut settings = VoxSettings::default();

    // Appearance
    assert!(
        apply_setting_mutation(
            &mut settings,
            "appearance",
            "theme",
            &serde_json::json!("dark")
        )
        .expect("appearance.theme mutation failed"),
        "appearance.theme should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "appearance",
            "dark_accent",
            &serde_json::json!("#8B5CF6")
        )
        .expect("appearance.dark_accent mutation failed"),
        "appearance.dark_accent should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "appearance",
            "light_accent",
            &serde_json::json!("#0E7490")
        )
        .expect("appearance.light_accent mutation failed"),
        "appearance.light_accent should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "appearance",
            "dark_bg",
            &serde_json::json!("#131315")
        )
        .expect("appearance.dark_bg mutation failed"),
        "appearance.dark_bg should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "appearance",
            "light_bg",
            &serde_json::json!("#F7F6F2")
        )
        .expect("appearance.light_bg mutation failed"),
        "appearance.light_bg should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "appearance",
            "preset",
            &serde_json::json!("tokyo_night")
        )
        .expect("appearance.preset mutation failed"),
        "appearance.preset should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "appearance",
            "dark_accent",
            &serde_json::json!("invalid_color")
        )
        .is_err(),
        "invalid hex string must be rejected"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "appearance",
            "dark_bg",
            &serde_json::json!("#123")
        )
        .is_err(),
        "short hex string must be rejected"
    );

    // VAD
    assert!(
        apply_setting_mutation(&mut settings, "vad", "threshold", &serde_json::json!(0.72))
            .expect("vad.threshold mutation failed"),
        "vad.threshold should be recognized"
    );
    assert!(
        !apply_setting_mutation(
            &mut settings,
            "vad",
            "ptt_noise_gate",
            &serde_json::json!(0.04)
        )
        .expect("legacy vad.ptt_noise_gate mutation must resolve as unknown"),
        "vad.ptt_noise_gate was removed under ZBC and must be rejected"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "vad",
            "vad_backend",
            &serde_json::json!("earshot")
        )
        .expect("vad.vad_backend mutation failed"),
        "vad.vad_backend should be recognized"
    );

    // STT
    assert!(
        apply_setting_mutation(
            &mut settings,
            "stt",
            "active",
            &serde_json::json!({
                "category": "cloud",
                "provider": "deepgram",
                "model": "nova-3"
            })
        )
        .expect("stt.active mutation failed"),
        "stt.active should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "stt",
            "transliterate_enabled",
            &serde_json::json!(false)
        )
        .expect("stt.transliterate_enabled mutation failed"),
        "stt.transliterate_enabled should be recognized"
    );

    // LLM
    assert!(
        apply_setting_mutation(
            &mut settings,
            "llm",
            "active",
            &serde_json::json!({
                "category": "server",
                "provider": "ollama",
                "model": "qwen3.5:9b"
            })
        )
        .expect("llm.active mutation failed"),
        "llm.active should be recognized"
    );

    // TTS
    assert!(
        apply_setting_mutation(
            &mut settings,
            "tts",
            "active",
            &serde_json::json!({
                "category": "embedded",
                "model": "supertonic"
            })
        )
        .expect("tts.active mutation failed"),
        "tts.active should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "tts",
            "active_voice_id",
            &serde_json::json!("aria")
        )
        .expect("tts.active_voice_id mutation failed"),
        "tts.active_voice_id should be recognized"
    );

    // Interaction & Dictation
    assert!(
        apply_setting_mutation(
            &mut settings,
            "interaction",
            "pipeline_mode",
            &serde_json::json!("realtime")
        )
        .expect("interaction.pipeline_mode mutation failed"),
        "interaction.pipeline_mode should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "dictation",
            "enabled",
            &serde_json::json!(true)
        )
        .expect("dictation.enabled mutation failed"),
        "dictation.enabled should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "dictation",
            "output_mode",
            &serde_json::json!("tray")
        )
        .expect("dictation.output_mode mutation failed"),
        "dictation.output_mode should be recognized"
    );

    // Memory (merged scope)
    assert!(
        apply_setting_mutation(
            &mut settings,
            "memory",
            "private_mode",
            &serde_json::json!(true)
        )
        .expect("memory.private_mode mutation failed"),
        "memory.private_mode should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "memory",
            "max_context_share",
            &serde_json::json!(0.4)
        )
        .expect("memory.max_context_share mutation failed"),
        "memory.max_context_share should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "memory",
            "context_retrieval_enabled",
            &serde_json::json!(false)
        )
        .expect("memory.context_retrieval_enabled mutation failed"),
        "memory.context_retrieval_enabled should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "memory",
            "top_k_facts",
            &serde_json::json!(15)
        )
        .expect("memory.top_k_facts mutation failed"),
        "memory.top_k_facts should be recognized"
    );
    assert!(
        apply_setting_mutation(
            &mut settings,
            "memory",
            "semantic_similarity_cutoff",
            &serde_json::json!(0.55)
        )
        .expect("memory.semantic_similarity_cutoff mutation failed"),
        "memory.semantic_similarity_cutoff should be recognized"
    );

    // Interaction: web search toggle lives in the interaction scope.
    assert!(
        apply_setting_mutation(
            &mut settings,
            "interaction",
            "web_search_enabled",
            &serde_json::json!(false)
        )
        .expect("interaction.web_search_enabled mutation failed"),
        "interaction.web_search_enabled should be recognized"
    );
}

/// PURPOSE:  Zero backward compatibility: a retired settings key must not be
///           accepted, or a stale client would re-introduce a removed knob.
/// SCENARIO: Attempt mutations for the retired `tts.quality_steps`,
///           `working_memory.private_mode` and `personal_memory.top_k_facts`
///           keys.
/// ASSERTS:  Each retired key resolves without error but returns `false`.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Re-add a `"tts" => "quality_steps"` arm to
///           `apply_setting_mutation` — the assertion would fail.
#[test]
fn retired_setting_keys_are_rejected() {
    let _guard = TempPathsGuard::new();
    let mut settings = VoxSettings::default();

    // Diffusion steps are a fixed per-provider constant, not a setting.
    // A stale client must not be able to reintroduce the knob.
    assert!(
        !apply_setting_mutation(&mut settings, "tts", "quality_steps", &serde_json::json!(8))
            .expect("tts.quality_steps mutation should not error"),
        "tts.quality_steps must no longer be a recognized setting key"
    );
    assert!(
        !apply_setting_mutation(
            &mut settings,
            "working_memory",
            "private_mode",
            &serde_json::json!(true)
        )
        .expect("working_memory.private_mode must resolve without error"),
        "working_memory.private_mode must not be recognized after the scope merge"
    );
    assert!(
        !apply_setting_mutation(
            &mut settings,
            "personal_memory",
            "top_k_facts",
            &serde_json::json!(15)
        )
        .expect("personal_memory.top_k_facts must resolve without error"),
        "personal_memory.top_k_facts must not be recognized after the scope merge"
    );
}

/// PURPOSE:  A patch tree sent by the frontend on a retired scope must be
///           rejected outright; silently applying half of it would leave the
///           settings in a state the UI never asked for.
/// SCENARIO: Apply a patch tree targeting the retired `working_memory` scope.
/// ASSERTS:  `apply_settings_patch_tree` returns an error.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Make `apply_settings_patch_tree` ignore unknown scopes instead
///           of failing — the assertion would fail.
#[test]
fn patch_tree_rejects_retired_scope() {
    let _guard = TempPathsGuard::new();
    let mut settings = VoxSettings::default();

    assert!(
        apply_settings_patch_tree(
            &mut settings,
            &serde_json::json!({ "working_memory": { "private_mode": true } }),
        )
        .is_err(),
        "a patch on the retired working_memory scope must be rejected"
    );
}

/// PURPOSE:  A patch tree with several keys must apply all of them and report
///           every key it changed; the frontend uses that list to refresh
///           only the affected panels.
/// SCENARIO: Apply a two-domain patch tree and inspect the returned change
///           list and the resulting values.
/// ASSERTS:  Two changes are reported, both `(domain, key)` pairs are present,
///           and both values are applied.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Return only the first changed key from
///           `apply_settings_patch_tree` — the `changed.len()` assertion
///           would fail.
#[test]
fn patch_tree_applies_multiple_keys_atomically() {
    let _guard = TempPathsGuard::new();
    let mut settings = VoxSettings::default();
    let patch = serde_json::json!({
        "appearance": { "theme": "dark" },
        "vad": { "threshold": 0.7 }
    });

    let changed = apply_settings_patch_tree(&mut settings, &patch).expect("patch should apply");

    assert_eq!(changed.len(), 2);
    assert!(changed.contains(&("appearance".to_string(), "theme".to_string())));
    assert!(changed.contains(&("vad".to_string(), "threshold".to_string())));
    assert_eq!(settings.appearance.theme, "dark");
    assert_eq!(settings.vad.threshold, 0.7);
}

/// PURPOSE:  A patch tree containing an unknown key must be rejected and must
///           leave the settings untouched; a partially applied patch would
///           leave the app in a state nobody requested.
/// SCENARIO: Apply a patch tree with an unknown `appearance.nope` key after a
///           successful patch.
/// ASSERTS:  The call errors and the previously applied value is unchanged.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Apply known keys and ignore unknown ones instead of failing — the
///           `is_err()` assertion would fail.
#[test]
fn patch_tree_failure_leaves_settings_untouched() {
    let _guard = TempPathsGuard::new();
    let mut settings = VoxSettings::default();
    let patch = serde_json::json!({
        "appearance": { "theme": "dark" },
        "vad": { "threshold": 0.7 }
    });
    apply_settings_patch_tree(&mut settings, &patch).expect("patch should apply");

    let before = settings.clone();
    let bad = serde_json::json!({ "appearance": { "nope": true } });

    assert!(apply_settings_patch_tree(&mut settings, &bad).is_err());
    assert_eq!(settings.appearance.theme, before.appearance.theme);
}

// ============================================================================
// Subtest 12: Remote Settings Domain Contract & Mutation
// ============================================================================
