use super::*;

/// PURPOSE:  A settings key classified as `WorkerCommand` must have a
///           matching arm in the worker dispatch; without one the setting is
///           accepted but never reaches the worker that owns it.
/// SCENARIO: For every worker-command setting key, look up the reload policy
///           and the dispatch arm.
/// ASSERTS:  Each key has policy `WorkerCommand` and the dispatch has an arm
///           for it.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Remove the `"tts" => "active_voice_id"` arm from
///           `dispatch_worker_command` — the assertion would fail.
#[test]
fn worker_command_policy_keys_have_dispatch_arms() {
    use vox_core::config::{
        dispatch_worker_command_has_arm, get_setting_reload_policy, SettingReloadPolicy,
    };

    let worker_keys = [
        ("tts", "active_voice_id"),
        ("tts", "voice_id"),
        ("tts", "voice"),
        ("vad", "threshold"),
        ("vad", "ptt_noise_gate"),
        ("vad", "silence_duration_ms"),
        ("vad", "speech_onset_ms"),
    ];

    for (domain, key) in worker_keys {
        assert_eq!(
            get_setting_reload_policy(domain, key),
            SettingReloadPolicy::WorkerCommand,
            "{}.{} is expected to have SettingReloadPolicy::WorkerCommand",
            domain,
            key
        );
        assert!(
            dispatch_worker_command_has_arm(domain, key),
            "{}.{} is classified WorkerCommand but dispatch_worker_command has no arm",
            domain,
            key
        );
    }
}

/// PURPOSE:  A setting that has no worker command must keep its declared
///           reload policy; misclassifying it as `WorkerCommand` would make
///           the app cycle the engine (or do nothing) on an unrelated save.
/// SCENARIO: Look up the reload policy for a non-worker VAD key and for the
///           provider API keys.
/// ASSERTS:  `vad.max_speech_duration_s` is not `WorkerCommand` and
///           `llm.cloud_keys` is `Hot`.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Classify `llm.cloud_keys` as `WorkerCommand` — the assertion
///           would fail.
#[test]
fn non_worker_keys_keep_their_reload_policy() {
    use vox_core::config::{get_setting_reload_policy, SettingReloadPolicy};

    assert_ne!(
        get_setting_reload_policy("vad", "max_speech_duration_s"),
        SettingReloadPolicy::WorkerCommand,
        "vad.max_speech_duration_s must not be WorkerCommand until a VadCommand variant exists"
    );
    assert_eq!(
        get_setting_reload_policy("llm", "cloud_keys"),
        SettingReloadPolicy::Hot,
        "llm.cloud_keys must be Hot so saving a key does not cycle the engine"
    );
}

/// PURPOSE:  The `remote` domain must be registered in the settings contract and mutable via the production router.
/// SCENARIO: Query contract for remote domain; check reload policies; mutate keys; verify save/load roundtrip.
/// ASSERTS:  Contract contains accepts_controllers (Hot).
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Remove remote domain from supported_domains list in config/contract.rs.
#[test]
fn remote_domain_in_contract_and_mutable() {
    let _guard = TempPathsGuard::new();
    let domain = "remote";
    let key_accepts = "accepts_controllers";

    // 1. Contract registration
    let contract = build_settings_contract();
    assert!(contract.supported_keys.contains_key(domain));
    let contract_keys = &contract.supported_keys[domain];
    assert!(contract_keys.contains(&key_accepts.to_string()));

    let policies = contract.reload_policies.get(domain).expect("policies");
    assert_eq!(policies.get(key_accepts).map(|s| s.as_str()), Some("hot"));

    assert_eq!(
        classify_known(domain, key_accepts),
        Some(SettingReloadPolicy::Hot)
    );
    assert_eq!(
        get_setting_reload_policy(domain, key_accepts),
        SettingReloadPolicy::Hot
    );

    // 2. Defaults
    let defaults = VoxSettings::default();
    assert!(!defaults.remote.accepts_controllers);

    // 3. Mutation router
    let mut settings = VoxSettings::default();
    assert!(
        apply_setting_mutation(&mut settings, domain, key_accepts, &serde_json::json!(true))
            .unwrap()
    );
    assert!(settings.remote.accepts_controllers);

    // 4. Persistence round-trip
    settings.save(&_guard.paths()).expect("save");
    let reloaded = VoxSettings::load(&_guard.paths());
    assert!(reloaded.remote.accepts_controllers);

    // 5. Missing remote section falls back to defaults
    let settings_path = _guard.paths().settings_path();
    std::fs::write(
        &settings_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "appearance": { "theme": "nordic_frost" }
        }))
        .unwrap(),
    )
    .unwrap();
    let recovered = VoxSettings::load(&_guard.paths());
    assert_eq!(recovered.appearance.theme, "nordic_frost");
    assert!(!recovered.remote.accepts_controllers);
}

// ============================================================================
// Subtest 13: Azure Speech Key Secret Classification & Masking
// ============================================================================

/// PURPOSE:  Azure Speech key must be classified as a secret, masked in logs, and preserved in storage.
/// SCENARIO: Verify secret key registration; run update_setting for azure_tts while capturing logs.
/// ASSERTS:  Secret is registered; logs contain `[redacted]`, not the raw key; state holds the raw key.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Remove azure_tts from secret_keys() allow-list.
#[tokio::test]
async fn azure_speech_key_treated_as_secret_and_masked_in_logs() {
    tokio::time::timeout(Duration::from_secs(30), async {
        assert!(is_secret_key("tts", "azure_tts"));
        assert!(secret_keys()
            .iter()
            .any(|(d, k)| *d == "tts" && *k == "azure_tts"));
        for (d, k) in secret_keys() {
            assert!(supported_keys_for_domain(d).contains(k));
        }

        let _guard = TempPathsGuard::new();
        let (_ports, state) = common::harness::get_test_app_and_state().await;

        common::log_capture::install();
        let _ = common::log_capture::take();

        state
            .restart_runner
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let real_key = "azure-super-secret-key-123";
        let azure = vox_core::services::tts::TtsAzureConfig {
            region_or_endpoint: "eastus".to_string(),
            voice: "en-US-JennyNeural".to_string(),
            key: real_key.to_string(),
            ..Default::default()
        };
        let value = serde_json::to_value(&azure).unwrap();

        let result = vox_core::commands::settings::update_setting(
            &state,
            "tts".to_string(),
            "azure_tts".to_string(),
            value,
        )
        .await
        .unwrap();
        assert!(result.applied);

        let captured = common::log_capture::take_text();
        assert!(!captured.contains(real_key));
        assert!(captured.contains("[redacted]"));

        let stored = state
            .settings
            .read()
            .unwrap()
            .providers
            .tts
            .azure_tts
            .key
            .clone();
        assert_eq!(stored, real_key);

        state
            .restart_runner
            .store(false, std::sync::atomic::Ordering::SeqCst);
    })
    .await
    .expect("timeout");
}
