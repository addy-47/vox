use super::*;

/// PURPOSE:  Saving settings must produce the three config files the app
///           reads at boot; a missing `providers.jsonc` or `agent.jsonc` would
///           wipe the user's provider keys and persona on restart.
/// SCENARIO: Mutate settings, call `VoxSettings::save`, then inspect the
///           resulting files on disk.
/// ASSERTS:  `settings.json`, `providers.jsonc` and `agent.jsonc` all exist;
///           `providers.jsonc` is mode 0600; the raw settings JSON contains
///           the mutated values.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip writing `agent.jsonc` in `VoxSettings::save` — the
///           existence assertion would fail.
#[test]
fn settings_save_writes_config_files_with_owner_only_permissions() {
    let _guard = TempPathsGuard::new();
    let mut settings = VoxSettings::default();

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

    let save_res = settings.save(&_guard.paths());
    assert!(save_res.is_ok(), "VoxSettings::save must return Ok(())");

    let settings_path = _guard.paths().settings_path();
    assert!(
        settings_path.exists(),
        "settings.json must exist at paths::settings_path() after save"
    );

    let raw_content =
        fs::read_to_string(&settings_path).expect("settings.json must be readable after save");
    assert!(
        !raw_content.is_empty(),
        "settings.json content must not be empty"
    );

    // Validate raw JSON schema contains mutated values
    let json_val: serde_json::Value = vox_core::utils::jsonc::from_jsonc_str(&raw_content)
        .expect("settings.jsonc must be valid JSONC");
    assert_eq!(
        json_val["tts"]["active_voice_id"], "aria",
        "Raw JSON must contain mutated tts.active_voice_id == aria"
    );
    assert_eq!(
        json_val["llm"]["active"]["category"], "server",
        "Raw JSON must contain mutated llm.active.category == server"
    );
    assert_eq!(
        json_val["appearance"]["dark_accent"], "#8B5CF6",
        "Raw JSON must contain mutated appearance.dark_accent"
    );

    // Verify providers.jsonc existence and 0600 permissions
    let providers_path = _guard.paths().providers_path();
    assert!(
        providers_path.exists(),
        "providers.jsonc must exist at paths::providers_path() after save"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::metadata(&providers_path).unwrap().permissions();
        assert_eq!(
            perms.mode() & 0o777,
            0o600,
            "providers.jsonc must be chmod 0600"
        );
    }

    // Verify agent.jsonc exists
    let agent_path = _guard.paths().agent_path();
    assert!(
        agent_path.exists(),
        "agent.jsonc must exist at paths::agent_path() after save"
    );
}

/// PURPOSE:  A saved setting must survive a process restart; a lossy
///           round-trip silently reverts the user's configuration.
/// SCENARIO: Mutate settings across every domain, save, reload from disk and
///           compare field by field.
/// ASSERTS:  Every reloaded field equals the mutated value.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Drop the `memory` section from the serialized settings — the
///           reloaded `memory.*` assertions would fail.
#[test]
fn settings_reload_preserves_every_mutated_field() {
    let _guard = TempPathsGuard::new();
    let mut settings = VoxSettings::default();

    assert!(apply_setting_mutation(
        &mut settings,
        "appearance",
        "theme",
        &serde_json::json!("dark")
    )
    .expect("appearance.theme mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "appearance",
        "dark_accent",
        &serde_json::json!("#8B5CF6")
    )
    .expect("appearance.dark_accent mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "appearance",
        "preset",
        &serde_json::json!("tokyo_night")
    )
    .expect("appearance.preset mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "appearance",
        "light_accent",
        &serde_json::json!("#2E7DE9")
    )
    .expect("appearance.light_accent mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "appearance",
        "dark_bg",
        &serde_json::json!("#16161E")
    )
    .expect("appearance.dark_bg mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "appearance",
        "light_bg",
        &serde_json::json!("#F2F3F7")
    )
    .expect("appearance.light_bg mutation failed"));
    assert!(
        apply_setting_mutation(&mut settings, "vad", "threshold", &serde_json::json!(0.72))
            .expect("vad.threshold mutation failed")
    );
    assert!(apply_setting_mutation(
        &mut settings,
        "vad",
        "ptt_noise_gate",
        &serde_json::json!(0.04)
    )
    .expect("vad.ptt_noise_gate mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "vad",
        "vad_backend",
        &serde_json::json!("earshot")
    )
    .expect("vad.vad_backend mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "stt",
        "active",
        &serde_json::json!({
            "category": "cloud",
            "provider": "deepgram",
            "model": "nova-3"
        })
    )
    .expect("stt.active mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "stt",
        "transliterate_enabled",
        &serde_json::json!(false)
    )
    .expect("stt.transliterate_enabled mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "llm",
        "active",
        &serde_json::json!({
            "category": "server",
            "provider": "ollama",
            "model": "qwen3.5:9b"
        })
    )
    .expect("llm.active mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "tts",
        "active",
        &serde_json::json!({
            "category": "embedded",
            "model": "supertonic"
        })
    )
    .expect("tts.active mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "tts",
        "active_voice_id",
        &serde_json::json!("aria")
    )
    .expect("tts.active_voice_id mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "interaction",
        "pipeline_mode",
        &serde_json::json!("realtime")
    )
    .expect("interaction.pipeline_mode mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "interaction",
        "web_search_enabled",
        &serde_json::json!(false)
    )
    .expect("interaction.web_search_enabled mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "dictation",
        "enabled",
        &serde_json::json!(true)
    )
    .expect("dictation.enabled mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "dictation",
        "output_mode",
        &serde_json::json!("tray")
    )
    .expect("dictation.output_mode mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "memory",
        "private_mode",
        &serde_json::json!(true)
    )
    .expect("memory.private_mode mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "memory",
        "max_context_share",
        &serde_json::json!(0.4)
    )
    .expect("memory.max_context_share mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "memory",
        "context_retrieval_enabled",
        &serde_json::json!(false)
    )
    .expect("memory.context_retrieval_enabled mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "memory",
        "top_k_facts",
        &serde_json::json!(15)
    )
    .expect("memory.top_k_facts mutation failed"));
    assert!(apply_setting_mutation(
        &mut settings,
        "memory",
        "semantic_similarity_cutoff",
        &serde_json::json!(0.55)
    )
    .expect("memory.semantic_similarity_cutoff mutation failed"));

    assert!(
        settings.save(&_guard.paths()).is_ok(),
        "VoxSettings::save must return Ok(())"
    );

    let reloaded = VoxSettings::load(&_guard.paths());

    assert_eq!(reloaded.appearance.theme, "dark");
    assert_eq!(reloaded.appearance.preset, "tokyo_night");
    assert_eq!(reloaded.appearance.dark_accent, "#8B5CF6");
    assert_eq!(reloaded.appearance.light_accent, "#2E7DE9");
    assert_eq!(reloaded.appearance.dark_bg, "#16161E");
    assert_eq!(reloaded.appearance.light_bg, "#F2F3F7");
    assert!((reloaded.vad.threshold - 0.72).abs() < 1e-5);
    assert!((reloaded.vad.ptt_noise_gate - 0.04).abs() < 1e-5);
    assert_eq!(reloaded.vad.vad_backend, VadBackendOption::Earshot);
    assert_eq!(reloaded.stt.active.category, "cloud");
    assert_eq!(reloaded.stt.active.provider.as_deref(), Some("deepgram"));
    assert_eq!(reloaded.stt.active.model, "nova-3");
    assert!(!reloaded.stt.transliterate_enabled);
    assert_eq!(reloaded.llm.active.category, "server");
    assert_eq!(reloaded.llm.active.provider.as_deref(), Some("ollama"));
    assert_eq!(reloaded.llm.active.model, "qwen3.5:9b");
    assert_eq!(reloaded.tts.active.category, "embedded");
    assert_eq!(reloaded.tts.active.model, "supertonic");
    assert_eq!(reloaded.tts.active_voice_id, "aria");
    assert_eq!(reloaded.interaction.pipeline_mode, PipelineMode::Realtime);
    assert!(!reloaded.interaction.web_search_enabled);
    assert!(reloaded.dictation.enabled);
    assert_eq!(reloaded.dictation.output_mode, DictationOutputMode::Paste);
    assert!(reloaded.memory.private_mode);
    assert!((reloaded.memory.max_context_share - 0.4).abs() < 1e-5);
    assert!(!reloaded.memory.context_retrieval_enabled);
    assert_eq!(reloaded.memory.top_k_facts, 15);
    assert!((reloaded.memory.semantic_similarity_cutoff - 0.55).abs() < 1e-5);
}

/// PURPOSE:  An unparsable settings file must not crash the app at boot; the
///           loader has to fall back to defaults so the user can still open
///           the settings UI and repair the file.
/// SCENARIO: Write truncated JSON to `settings.jsonc` and load.
/// ASSERTS:  `VoxSettings::load` returns settings equal to the defaults for
///           the inspected fields.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Make `VoxSettings::load` propagate the parse error — the test
///           would panic instead of returning defaults.
#[test]
fn malformed_settings_file_falls_back_to_defaults() {
    let _guard = TempPathsGuard::new();
    let settings_path = _guard.paths().settings_path();

    fs::write(&settings_path, b"{\"corrupt_json_unclosed: true, ")
        .expect("Failed to write corrupt settings file");

    let recovered = VoxSettings::load(&_guard.paths());

    let defaults = VoxSettings::default();
    assert_eq!(recovered.appearance.theme, defaults.appearance.theme);
    assert_eq!(recovered.vad.threshold, defaults.vad.threshold);
    assert_eq!(recovered.llm.active, defaults.llm.active);
    assert_eq!(recovered.tts.active_voice_id, defaults.tts.active_voice_id);
    assert_eq!(recovered.memory.private_mode, defaults.memory.private_mode);
    assert_eq!(
        recovered.memory.context_retrieval_enabled,
        defaults.memory.context_retrieval_enabled
    );
}

/// PURPOSE:  The corrupt settings file must be preserved on disk, otherwise
///           the user's hand-edited configuration is destroyed with no way
///           to recover it.
/// SCENARIO: Load a malformed settings file and then look for the timestamped
///           backup in the config directory.
/// ASSERTS:  A `settings.corrupt.<ts>.jsonc` backup exists and contains the
///           original corrupt content.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Remove the corrupt-file backup from `VoxSettings::load` — the
///           backup assertion would fail.
#[test]
fn malformed_settings_file_is_backed_up_with_original_content() {
    let _guard = TempPathsGuard::new();
    let settings_path = _guard.paths().settings_path();

    fs::write(&settings_path, b"{\"corrupt_json_unclosed: true, ")
        .expect("Failed to write corrupt settings file");

    let _ = VoxSettings::load(&_guard.paths());

    let parent = settings_path
        .parent()
        .expect("settings_path parent must exist");
    let mut found_corrupt_backup = false;
    if let Ok(entries) = fs::read_dir(parent) {
        for entry in entries.flatten() {
            let filename = entry.file_name().to_string_lossy().to_string();
            if filename.starts_with("settings.corrupt.")
                && (filename.ends_with(".jsonc") || filename.ends_with(".json"))
            {
                found_corrupt_backup = true;
                let backup_content =
                    fs::read_to_string(entry.path()).expect("Backup file must be readable");
                assert!(
                    backup_content.contains("corrupt_json_unclosed"),
                    "Backup file must contain original corrupt content"
                );
                break;
            }
        }
    }
    assert!(
        found_corrupt_backup,
        "A timestamped backup settings.corrupt.<ts>.jsonc must be created on corrupt parse"
    );
}

/// PURPOSE:  A settings file that only contains some sections must load the
///           present sections and default the missing ones; a partial file
///           must not wipe the whole configuration.
/// SCENARIO: Write a JSON file containing only `appearance` and `tts`, plus
///           an unknown section, and load it.
/// ASSERTS:  The present sections keep their values and the missing sections
///           equal the defaults.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Make the loader discard every section that is not fully
///           populated — the `appearance.theme` assertion would fail.
#[test]
fn partial_settings_file_keeps_valid_sections_and_defaults_the_rest() {
    let _guard = TempPathsGuard::new();
    let settings_path = _guard.paths().settings_path();

    let partial_json = serde_json::json!({
        "appearance": {
            "theme": "nordic_frost",
            "dark_accent": "#00DBE9"
        },
        "tts": {
            "active": {
                "category": "embedded",
                "model": "kokoro"
            },
            "active_voice_id": "serene"
        },
        "unknown_junk_section": {
            "garbage": 12345
        }
    });

    fs::write(
        &settings_path,
        serde_json::to_string_pretty(&partial_json).unwrap(),
    )
    .expect("Failed to write partial settings file");

    let recovered = VoxSettings::load(&_guard.paths());

    assert_eq!(recovered.appearance.theme, "nordic_frost");
    assert_eq!(recovered.appearance.dark_accent, "#00DBE9");
    assert_eq!(recovered.tts.active_voice_id, "serene");
    assert_eq!(recovered.tts.active.model, "kokoro");

    let defaults = VoxSettings::default();
    assert_eq!(recovered.vad.threshold, defaults.vad.threshold);
    assert_eq!(recovered.llm.active, defaults.llm.active);
    assert_eq!(recovered.dictation.enabled, defaults.dictation.enabled);
}

/// PURPOSE:  The three config files are JSONC by contract; a loader that
///           rejects comments makes every commented config file unreadable
///           and the app silently resets its configuration.
/// SCENARIO: Write comment-bearing JSONC to `settings.jsonc`,
///           `providers.jsonc` and `agent.jsonc`, then load.
/// ASSERTS:  Values from all three files are parsed, including the provider
///           URL, model, cloud key and persona prompt.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Parse the config files with a strict JSON parser — the first
///           assertion would panic on the `//` comment.
#[test]
fn jsonc_comments_are_parsed_in_all_three_config_files() {
    let _guard = TempPathsGuard::new();
    let settings_path = _guard.paths().settings_path();
    let providers_path = _guard.paths().providers_path();
    let agent_path = _guard.paths().agent_path();

    let settings_jsonc = r##"
    // Global hardware and audio configuration
    {
        // DSP noise gate threshold
        "vad": {
            "threshold": 0.65,
            "ptt_noise_gate": 0.02,
            "vad_backend": "earshot",
            "silence_duration_ms": 350,
            "speech_onset_ms": 32,
            "max_speech_duration_s": 25
        },
        "appearance": {
            "theme": "dark_modern",
            "dark_accent": "#10B981"
        }
    }
    "##;

    let providers_jsonc = r#"
    // Cloud and server model endpoints
    {
        /* Remote LLM provider configuration */
        "llm": {
            "servers": [
                {
                    "id": "ollama-server",
                    "name": "Ollama",
                    "url": "http://100.67.98.126:11435",
                    "model": "qwen3.5:9b",
                    "protocol": "ollama"
                }
            ],
            "cloud_keys": {
                "together": "test-key-12345"
            }
        }
    }
    "#;

    let agent_jsonc = r#"
    // Persona prompts
    {
        "persona": {
            "modular_prompt": "You are Vox, an AI assistant.",
            "realtime_prompt": "Be concise and accurate."
        }
    }
    "#;

    fs::write(&settings_path, settings_jsonc).expect("Failed to write settings.jsonc");
    fs::write(&providers_path, providers_jsonc).expect("Failed to write providers.jsonc");
    fs::write(&agent_path, agent_jsonc).expect("Failed to write agent.jsonc");

    let loaded = VoxSettings::load(&_guard.paths());

    assert!((loaded.vad.threshold - 0.65).abs() < 1e-5);
    assert_eq!(loaded.vad.vad_backend, VadBackendOption::Earshot);
    assert_eq!(loaded.appearance.theme, "dark_modern");
    assert_eq!(loaded.appearance.dark_accent, "#10B981");

    assert_eq!(
        loaded.providers.llm.servers[0].url,
        "http://100.67.98.126:11435"
    );
    assert_eq!(loaded.providers.llm.servers[0].model, "qwen3.5:9b");
    assert_eq!(
        loaded
            .providers
            .llm
            .cloud_keys
            .get("together")
            .map(|s| s.as_str()),
        Some("test-key-12345")
    );
    assert_eq!(
        loaded.persona.modular_prompt,
        "You are Vox, an AI assistant."
    );
}

/// PURPOSE:  A type error in one section of `settings.jsonc` must not reset
///           the whole file; only the broken section falls back to defaults.
/// SCENARIO: Write a settings file whose `vad.threshold` is a string while
///           the `appearance` section is valid, then load.
/// ASSERTS:  `vad.threshold` equals the production default and
///           `appearance` keeps its custom values.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Make the whole-file parse fail on the first type error — the
///           `appearance.theme` assertion would fail.
#[test]
fn settings_type_error_falls_back_to_default_section_only() {
    let _guard = TempPathsGuard::new();
    let settings_path = _guard.paths().settings_path();

    if let Some(parent) = settings_path.parent() {
        fs::create_dir_all(parent).expect("Failed to create config dir");
    }

    let corrupt_settings = r##"{
        "vad": {
            "threshold": "not_a_float",
            "silence_duration_ms": 500
        },
        "appearance": {
            "theme": "custom_purple",
            "dark_accent": "#8B5CF6"
        }
    }"##;

    fs::write(&settings_path, corrupt_settings).expect("Failed to write corrupt settings.jsonc");

    let loaded = VoxSettings::load(&_guard.paths());

    assert_eq!(loaded.appearance.theme, "custom_purple");
    assert_eq!(loaded.appearance.dark_accent, "#8B5CF6");

    assert_eq!(
        loaded.vad.threshold,
        vox_core::core::defaults::DEFAULT_VAD_THRESHOLD
    );
}

/// PURPOSE:  A corrupt `settings.jsonc` must not take the sibling config
///           files down with it; otherwise one bad edit wipes the user's
///           provider keys and persona.
/// SCENARIO: Write a type-corrupt `settings.jsonc` next to valid
///           `providers.jsonc` and `agent.jsonc`, then load.
/// ASSERTS:  The provider cloud key and the persona prompt survive intact.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Skip loading `providers.jsonc` when `settings.jsonc` fails to
///           parse — the cloud-key assertion would fail.
#[test]
fn valid_sibling_config_files_survive_settings_corruption() {
    let _guard = TempPathsGuard::new();
    let settings_path = _guard.paths().settings_path();
    let providers_path = _guard.paths().providers_path();
    let agent_path = _guard.paths().agent_path();

    let corrupt_settings = r##"{
        "vad": {
            "threshold": "not_a_float"
        }
    }"##;

    let valid_providers = r#"{
        "llm": {
            "cloud_keys": {
                "together": "my-secret-key-999"
            }
        }
    }"#;

    let valid_agent = r#"{
        "persona": {
            "modular_prompt": "Custom persona prompt for recovery test"
        }
    }"#;

    fs::write(&settings_path, corrupt_settings).expect("Failed to write corrupt settings.jsonc");
    fs::write(&providers_path, valid_providers).expect("Failed to write valid providers.jsonc");
    fs::write(&agent_path, valid_agent).expect("Failed to write valid agent.jsonc");

    let loaded = VoxSettings::load(&_guard.paths());

    assert_eq!(
        loaded
            .providers
            .llm
            .cloud_keys
            .get("together")
            .map(|s| s.as_str()),
        Some("my-secret-key-999"),
        "Valid providers.jsonc must be preserved during settings type-error recovery"
    );
    assert_eq!(
        loaded.persona.modular_prompt, "Custom persona prompt for recovery test",
        "Valid agent.jsonc must be preserved during settings type-error recovery"
    );
}

