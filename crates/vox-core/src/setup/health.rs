use crate::{
    services::{
        llm::{QWEN_MODEL_DIR, QWEN_MODEL_FILE},
        memory::{PRIMARY_EMBEDDING_MODEL_DIR, PRIMARY_EMBEDDING_MODEL_FILENAME},
        stt::{MODEL_FILE_ASR_ENCODER, NEMOTRON_MODEL_DIR, QWEN_ASR_MODEL_DIR},
        tts::{CHATTERBOX_MODEL_DIR, KOKORO_MODEL_DIR, SUPERTONIC_MODEL_DIR, ZIPVOICE_MODEL_DIR},
        vad::{MODEL_DIR_VAD, MODEL_FILE_VAD},
    },
    };

/// Dictation-only model readiness: VAD + STT, never LLM/TTS (RULE-CLI-08).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictationModelsCheck {
    Ready,
    MissingVad,
    MissingStt,
    MissingVadAndStt,
}

/// Real VAD+STT disk check for armed dictation (RULE-CLI-08). STT accepts
/// the Nemotron encoder or the Qwen ASR encoder, mirroring
/// `check_setup_health`; LLM/TTS are never required here.
pub fn check_dictation_models(paths: &crate::utils::paths::VoxPaths) -> DictationModelsCheck {
    let p = paths;
    let vad_ok = p.models.join(MODEL_DIR_VAD).join(MODEL_FILE_VAD).exists();
    let stt_ok = p
        .models
        .join(NEMOTRON_MODEL_DIR)
        .join(MODEL_FILE_ASR_ENCODER)
        .exists()
        || p.models
            .join(QWEN_ASR_MODEL_DIR)
            .join(MODEL_FILE_ASR_ENCODER)
            .exists();
    match (vad_ok, stt_ok) {
        (true, true) => DictationModelsCheck::Ready,
        (false, true) => DictationModelsCheck::MissingVad,
        (true, false) => DictationModelsCheck::MissingStt,
        (false, false) => DictationModelsCheck::MissingVadAndStt,
    }
}

pub fn check_setup_health(paths: &crate::utils::paths::VoxPaths) -> bool {
    let p = paths;

    let vad_ok = p.models.join(MODEL_DIR_VAD).join(MODEL_FILE_VAD).exists();
    if !vad_ok {
        return false;
    }

    let stt_ok = p
        .models
        .join(NEMOTRON_MODEL_DIR)
        .join(MODEL_FILE_ASR_ENCODER)
        .exists()
        || p.models
            .join(QWEN_ASR_MODEL_DIR)
            .join(MODEL_FILE_ASR_ENCODER)
            .exists();
    if !stt_ok {
        return false;
    }

    if !p.models.join(QWEN_MODEL_DIR).join(QWEN_MODEL_FILE).exists() {
        return false;
    }

    let tts_ok = [
        SUPERTONIC_MODEL_DIR,
        KOKORO_MODEL_DIR,
        CHATTERBOX_MODEL_DIR,
        ZIPVOICE_MODEL_DIR,
    ]
    .iter()
    .any(|dir| dir_has_files(&p.models.join(dir)));
    if !tts_ok {
        return false;
    }

    let embedder_ok = p
        .models
        .join(PRIMARY_EMBEDDING_MODEL_DIR)
        .join(PRIMARY_EMBEDDING_MODEL_FILENAME)
        .exists();
    if !embedder_ok {
        log::warn!("[Health] Memory embedder model missing on disk");
    }

    log::info!("[Health] All core models verified in {:?}", p.models);
    true
}

/// Reports whether a model directory exists and contains at least one file.
/// Per-entry errors are logged, never silently dropped.
fn dir_has_files(dir: &std::path::Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(item) => {
                        if item.path().is_file() {
                            return true;
                        }
                    }
                    Err(err) => {
                        log::warn!("[Health] Model dir entry unreadable in {:?}: {}", dir, err);
                    }
                }
            }
            false
        }
        Err(_) => false,
    }
}
