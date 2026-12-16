//! ============================================================================
//! silero_wav_probe_test.rs — Silero VAD WAV probe (dc241bd regression hunt)
//! ============================================================================
//! Category  : Component (production VAD factory -> predict() on real speech)
//! Component : services/vad/{factory,providers/silero_onnx}.rs
//! Binary    : silero_wav_probe_test
//! Prereqs   : silero_vad.onnx under the resolved models root (VOX_MODELS_DIR)
//! Run       : cargo nextest run --test silero_wav_probe_test --release --test-threads=1
//! ============================================================================

mod common;

use vox_core::services::vad::{
    create_vad_instance_from_settings, VadBackend, VadBackendOption, VadEngine, VadSettings,
    VAD_CHUNK_SIZE,
};

/// PURPOSE:  Catch a Silero provider that silently stops classifying real
///           speech as speech (the dc241bd regression class: live mic produced
///           ~26k predict()==false chunks and zero transcripts all boot).
/// SCENARIO: Feed the repo's known-speech 24 kHz mono asset
///           (edgetts_01_en_briefing.wav) through the production VAD factory
///           at 16 kHz in 256-sample chunks, exactly as the VAD actor does;
///           then flush and feed digital silence through the same engine.
/// ASSERTS:  The asset carries real speech energy (RMS > 0.01, native rate
///           24 kHz so the 16 kHz decode path is exercised); the factory
///           returns the Silero backend with no Earshot fallback; predict()
///           flags at least 10% of speech chunks as speech; predict() on
///           silence flags zero chunks.
/// CLASS:    regression
/// REQUIRES: VOX_MODELS_DIR (or ~/.vox/models) with vad/silero_vad.onnx.
/// MUTANT:   In SileroVadEngine::predict, drop the accept_waveform feed
///           (detector never sees audio) so every prediction stays false.
// SCENE:    Known-good speech from a WAV file must be classified as speech
// SEAM:     create_vad_instance_from_settings(SileroVad) -> VadBackend::predict
// ASSERTS:  >=10% of 16 kHz speech chunks predict true; silence predicts none
// MUTANT:   Remove `self.detector.accept_waveform(...)` in silero_onnx.rs predict
#[test]
fn silero_engine_flags_known_speech_and_suppresses_silence() {
    let asset = common::paths::get_asset_path(common::ASSET_EDGETTS_01_EN_FILENAME);
    let (_native, native_rate) = common::audio::decode_wav_to_mono_native(&asset)
        .expect("decode edgetts_01_en_briefing.wav at native rate");
    assert_eq!(
        native_rate, 24_000,
        "probe asset must stay the 24 kHz fixture so the 16 kHz path is exercised"
    );

    let speech = common::audio::decode_wav_to_mono_16k(&asset)
        .expect("decode edgetts_01_en_briefing.wav to 16 kHz mono");
    let speech_rms = common::audio::rms(&speech);
    assert!(
        speech_rms > 0.01,
        "probe asset must carry real speech energy, got RMS {speech_rms}"
    );

    let models_dir = common::paths::resolve_env_paths().models.clone();
    let settings = VadSettings {
        vad_backend: VadBackendOption::SileroVad,
        ..VadSettings::default()
    };
    let mut output = create_vad_instance_from_settings(&settings, &models_dir)
        .expect("production VAD factory must construct the Silero backend");
    assert!(
        output.fallback_from.is_none(),
        "factory fell back instead of returning Silero ({}): {:?}",
        output.fallback_reason.unwrap_or_default(),
        output.fallback_from
    );
    let VadBackend::Silero(_) = &output.backend else {
        panic!("probe requires the Silero backend variant, factory returned another backend");
    };

    let detections = count_speech_chunks(&mut output.backend, &speech);
    let total_chunks = speech.len().div_ceil(VAD_CHUNK_SIZE);
    eprintln!(
        "[silero-probe] asset={} samples16k={} chunks={} detections={} rms={speech_rms:.4}",
        common::ASSET_EDGETTS_01_EN_FILENAME,
        speech.len(),
        total_chunks,
        detections
    );

    output.backend.flush();
    let silence = vec![0.0f32; VAD_CHUNK_SIZE * 100];
    let silence_detections = count_speech_chunks(&mut output.backend, &silence);
    eprintln!(
        "[silero-probe] silence chunks={} detections={silence_detections}",
        silence.len() / VAD_CHUNK_SIZE
    );

    assert!(
        detections * 10 >= total_chunks,
        "Silero blind to known speech: {detections}/{total_chunks} chunks flagged \
         (silence detections={silence_detections}, speech RMS={speech_rms:.4})"
    );
    assert_eq!(
        silence_detections, 0,
        "Silero must flag zero of 100 digital-silence chunks, got {silence_detections}"
    );
}

/// Count predict()==true over 256-sample chunks (final partial chunk
/// zero-padded, mirroring the actor's ring-buffer reads). Stands in for the
/// VAD actor's chunk loop in services/vad/actor.rs.
fn count_speech_chunks(backend: &mut VadBackend, samples: &[f32]) -> usize {
    let mut detections = 0;
    for chunk in samples.chunks(VAD_CHUNK_SIZE) {
        let mut padded = [0.0f32; VAD_CHUNK_SIZE];
        padded[..chunk.len()].copy_from_slice(chunk);
        if backend.predict(&padded) {
            detections += 1;
        }
    }
    detections
}
