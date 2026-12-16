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

use ringbuf::{traits::Split, HeapRb};
use vox_core::services::audio::{
    AecProcessor, AudioResampler, AEC_FRAME_SAMPLES, AEC_REFERENCE_BUFFER_SAMPLES,
    INGESTION_BUFFER_CAPACITY_SAMPLES,
};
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

// ============================================================================
// Stage probe (appended 2026-12-16): upstream stages between the capture
// callback and the VAD actor, measured against the healthy raw baseline
// above (314/453 detections, RMS 0.0888 on this asset). Verdict rule,
// pre-registered before running: a stage is BLINDED if its output RMS
// collapses below 20% of input/reference RMS or Silero flags <10% of
// chunks; BENIGN otherwise. Helpers below are stage_-prefixed and stateless
// so a consolidation pass can lift these fns into their own binary as-is.
//
// Seam gap (confirmed by reading device.rs): the capture-callback downmix
// (dual-mono average vs loudest-channel pick, device.rs:203-236) lives
// inside the private `build_input_stream` closure and is NOT exposed.
// For the two stereo renderings probed here (dual-mono duplication and
// left-only) both production rules reduce to the mono signal itself, so
// the test materializes the stereo interleave and applies that identity;
// the production AudioResampler does the real work on both sides.
// ============================================================================

const STAGE_DEVICE_RATE: u32 = 44_100;
const STAGE_CALLBACK_BLOCK_FRAMES: usize = 512;

/// Fresh production Silero backend per stage measurement (same factory seam
/// the baseline probe above uses). No file-level state.
fn stage_make_silero() -> VadBackend {
    let models_dir = common::paths::resolve_env_paths().models.clone();
    let settings = VadSettings {
        vad_backend: VadBackendOption::SileroVad,
        ..VadSettings::default()
    };
    let output = create_vad_instance_from_settings(&settings, &models_dir)
        .expect("production VAD factory must construct the Silero backend");
    assert!(
        output.fallback_from.is_none(),
        "factory fell back instead of returning Silero ({}): {:?}",
        output.fallback_reason.clone().unwrap_or_default(),
        output.fallback_from
    );
    let VadBackend::Silero(engine) = output.backend else {
        panic!("probe requires the Silero backend variant, factory returned another backend");
    };
    VadBackend::Silero(engine)
}

fn stage_peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()))
}

/// Runs samples through a fresh production Silero backend and reports
/// (detections, total_chunks, rms, peak).
fn stage_measure(backend: &mut VadBackend, samples: &[f32]) -> (usize, usize, f32, f32) {
    (
        count_speech_chunks(backend, samples),
        samples.len().div_ceil(VAD_CHUNK_SIZE),
        common::audio::rms(samples),
        stage_peak(samples),
    )
}

/// Feeds samples through the production AudioResampler in callback-sized
/// blocks. Stands in for the CPAL callback's per-block process_f32_into
/// calls (device.rs:238); constructor chunk_size matches production.
fn stage_resample_blocks(samples: &[f32], from_hz: u32, to_hz: u32) -> Vec<f32> {
    let mut resampler = AudioResampler::new(from_hz, to_hz, INGESTION_BUFFER_CAPACITY_SAMPLES)
        .expect("production AudioResampler must construct");
    let mut out = Vec::new();
    let mut block_out = Vec::new();
    for block in samples.chunks(STAGE_CALLBACK_BLOCK_FRAMES) {
        resampler
            .process_f32_into(block, &mut block_out)
            .expect("production AudioResampler must process callback blocks");
        out.extend_from_slice(&block_out);
    }
    out
}

fn stage_load_speech_16k() -> Vec<f32> {
    let asset = common::paths::get_asset_path(common::ASSET_EDGETTS_01_EN_FILENAME);
    let speech = common::audio::decode_wav_to_mono_16k(&asset)
        .expect("decode edgetts_01_en_briefing.wav to 16 kHz mono");
    let rms_in = common::audio::rms(&speech);
    assert!(
        rms_in > 0.01,
        "probe asset must carry real speech energy, got RMS {rms_in}"
    );
    speech
}

// SCENE:    Near-end-only live speech (silent render reference) must survive
//           the production APM chain and still be classified as speech.
// SEAM:     AecProcessor::new(Some(empty render consumer)) -> process_frame
//           -> Silero predict() on the APM output.
// ASSERTS:  APM output RMS >= 20% of input RMS; >=10% of 256-sample chunks
//           predict speech (healthy raw baseline: 314/453 = 69%).
// MUTANT:   In build_apm_config, NoiseSuppressionLevel::Moderate -> High.
// PURPOSE:  Catch the dc241bd APM config (HMM AEC + full-band HPF + NS
//           Moderate + AGC2) silently gating near-end speech before VAD.
// SCENARIO: 16 kHz asset speech through AecProcessor with an empty render
//           queue (production wiring, engine.rs:316), frame by frame.
// ASSERTS:  Output RMS >= 20% of input RMS; >=10% of chunks predict speech.
/// CLASS:    regression
/// REQUIRES: VOX_MODELS_DIR (or ~/.vox/models) with vad/silero_vad.onnx.
/// MUTANT:   build_apm_config: NoiseSuppressionLevel::Moderate -> High.
#[test]
fn apm_near_end_speech_preserves_silero_detections() {
    let speech = stage_load_speech_16k();
    let rms_in = common::audio::rms(&speech);

    // Production near-end-only wiring: render consumer present, queue empty
    // (engine.rs:312-317). drain_render_reference then feeds silence render
    // frames into the APM exactly as it does for a live mic with no playback.
    let ref_rb = HeapRb::<f32>::new(AEC_REFERENCE_BUFFER_SAMPLES);
    let (_ref_prod, ref_cons) = ref_rb.split();
    let mut apm =
        AecProcessor::new(Some(ref_cons)).expect("production AecProcessor must construct");

    let mut cleaned = Vec::with_capacity(speech.len());
    let mut frame_out = [0.0f32; AEC_FRAME_SAMPLES];
    for frame in speech.chunks_exact(AEC_FRAME_SAMPLES) {
        apm.process_frame(frame, &mut frame_out)
            .expect("production AecProcessor must process 160-sample frames");
        cleaned.extend_from_slice(&frame_out);
    }

    let mut backend = stage_make_silero();
    let (detections, total, rms_out, peak_out) = stage_measure(&mut backend, &cleaned);
    eprintln!(
        "[stage-probe] stage=apm variant=near_end_silent_render rms_in={rms_in:.4} \
         rms_out={rms_out:.4} peak_out={peak_out:.4} detections={detections}/{total}"
    );

    assert!(
        rms_out >= 0.2 * rms_in,
        "APM collapsed speech energy: RMS in={rms_in:.4} out={rms_out:.4} \
         detections={detections}/{total}"
    );
    assert!(
        detections * 10 >= total,
        "APM blinded Silero: {detections}/{total} chunks flagged \
         (RMS in={rms_in:.4} out={rms_out:.4})"
    );
}

// SCENE:    Digital silence through the production APM must stay silent and
//           predict no speech (negative control for the APM probe above).
// SEAM:     AecProcessor::new(Some(empty render consumer)) -> process_frame
//           -> Silero predict() on silence output.
// ASSERTS:  Output RMS < 0.001; zero chunks predict speech.
// MUTANT:   AGC2 pumping silence up in build_apm_config (raise fixed_digital
//           gain_db so digital silence amplifies to audible level).
/// PURPOSE:  Prove the APM probe's detections come from preserved speech,
///           not from APM/AGC noise that makes Silero fire on anything.
/// SCENARIO: 100 APM frames of digital silence, silent render reference.
/// ASSERTS:  Output RMS < 0.001 and zero Silero detections.
/// CLASS:    regression
/// REQUIRES: VOX_MODELS_DIR (or ~/.vox/models) with vad/silero_vad.onnx.
/// MUTANT:   build_apm_config: gain_controller2 fixed_digital.gain_db raised.
#[test]
fn apm_digital_silence_produces_no_silero_detections() {
    let ref_rb = HeapRb::<f32>::new(AEC_REFERENCE_BUFFER_SAMPLES);
    let (_ref_prod, ref_cons) = ref_rb.split();
    let mut apm =
        AecProcessor::new(Some(ref_cons)).expect("production AecProcessor must construct");

    let silence_frame = [0.0f32; AEC_FRAME_SAMPLES];
    let mut cleaned = Vec::new();
    let mut frame_out = [0.0f32; AEC_FRAME_SAMPLES];
    for _ in 0..100 {
        apm.process_frame(&silence_frame, &mut frame_out)
            .expect("production AecProcessor must process silence frames");
        cleaned.extend_from_slice(&frame_out);
    }

    let mut backend = stage_make_silero();
    let (detections, total, rms_out, _) = stage_measure(&mut backend, &cleaned);
    eprintln!(
        "[stage-probe] stage=apm variant=silence rms_out={rms_out:.4} detections={detections}/{total}"
    );

    assert!(
        rms_out < 0.001,
        "APM must keep digital silence near-silent, got RMS {rms_out}"
    );
    assert_eq!(
        detections, 0,
        "Silero must flag zero post-APM silence chunks, got {detections}/{total}"
    );
}

/// Renders the native-rate asset at 44.1 kHz through the production
/// resampler (device-side clock), then downsamples through a second
/// production resampler instance exactly as the capture callback does.
/// `left_only` selects the stereo rendering: dual-mono duplication vs
/// left-channel-only (production downmix picks the loudest channel there).
fn stage_resampler_44k1_roundtrip(left_only: bool) -> Vec<f32> {
    let asset = common::paths::get_asset_path(common::ASSET_EDGETTS_01_EN_FILENAME);
    let (native, native_rate) = common::audio::decode_wav_to_mono_native(&asset)
        .expect("decode edgetts_01_en_briefing.wav at native rate");
    assert_eq!(native_rate, 24_000, "probe asset must stay the 24 kHz fixture");

    let at_44k1 = stage_resample_blocks(&native, native_rate, STAGE_DEVICE_RATE);

    // Materialize the stereo interleave a 44.1 kHz device would deliver,
    // then apply the production downmix rule for these two signals. Both
    // rules (device.rs:224-235) reduce to the mono signal here: dual-mono
    // channels average to the same value; left-only picks L (loudest).
    let mut mono_44k1 = Vec::with_capacity(at_44k1.len());
    for &sample in &at_44k1 {
        let (left, right) = if left_only {
            (sample, 0.0)
        } else {
            (sample, sample)
        };
        let stereo_frame = [left, right];
        let downmixed = if left_only {
            stereo_frame[0]
        } else {
            stereo_frame.iter().sum::<f32>() / stereo_frame.len() as f32
        };
        mono_44k1.push(downmixed);
    }

    stage_resample_blocks(&mono_44k1, STAGE_DEVICE_RATE, 16_000)
}

// SCENE:    A 44.1 kHz dual-mono device rendering of the asset must survive
//           the production downmix + resampler and still classify as speech.
// SEAM:     AudioResampler(24k->44.1k) -> stereo interleave -> downmix
//           -> AudioResampler(44.1k->16k) -> Silero predict().
// ASSERTS:  Output RMS >= 20% of raw 16 kHz RMS; >=10% chunks predict speech.
// MUTANT:   In AudioResampler::new, invert the ratio (from_hz/to_hz) so the
//           output is garbage at the wrong rate.
/// PURPOSE:  Catch the production resampler path (device.rs:181-241)
///           silently corrupting/dropping 44.1 kHz device audio before VAD.
/// SCENARIO: Native asset rendered at 44.1 kHz dual-mono stereo, downmixed
///           and resampled 44.1k->16k via production AudioResampler.
/// ASSERTS:  Output RMS >= 20% of raw 16 kHz RMS; >=10% chunks predict speech.
/// CLASS:    regression
/// REQUIRES: VOX_MODELS_DIR (or ~/.vox/models) with vad/silero_vad.onnx.
/// MUTANT:   AudioResampler::new: ratio = from_hz/to_hz (inverted).
#[test]
fn resampler_44100_dual_mono_rendering_preserves_silero_detections() {
    let rms_ref = common::audio::rms(&stage_load_speech_16k());
    let out16 = stage_resampler_44k1_roundtrip(false);

    let mut backend = stage_make_silero();
    let (detections, total, rms_out, peak_out) = stage_measure(&mut backend, &out16);
    eprintln!(
        "[stage-probe] stage=resampler variant=44k1_dual_mono rms_ref16k={rms_ref:.4} \
         rms_out={rms_out:.4} peak_out={peak_out:.4} detections={detections}/{total}"
    );

    assert!(
        rms_out >= 0.2 * rms_ref,
        "Resampler collapsed speech energy: RMS ref={rms_ref:.4} out={rms_out:.4} \
         detections={detections}/{total}"
    );
    assert!(
        detections * 10 >= total,
        "Resampler blinded Silero (dual-mono): {detections}/{total} chunks flagged \
         (RMS ref={rms_ref:.4} out={rms_out:.4})"
    );
}

// SCENE:    A 44.1 kHz left-channel-only device rendering (dead right
//           channel, the loudest-pick downmix branch) must survive the
//           production resampler and still classify as speech.
// SEAM:     AudioResampler(24k->44.1k) -> stereo interleave (L only)
//           -> downmix loudest pick -> AudioResampler(44.1k->16k) -> predict().
// ASSERTS:  Output RMS >= 20% of raw 16 kHz RMS; >=10% chunks predict speech.
// MUTANT:   device.rs downmix loudest pick reads the quietest channel index.
/// PURPOSE:  Catch the loudest-channel downmix branch silently selecting
///           the dead channel (or the resampler corrupting L-only audio).
/// SCENARIO: Native asset rendered at 44.1 kHz, right channel digital zero.
/// ASSERTS:  Output RMS >= 20% of raw 16 kHz RMS; >=10% chunks predict speech.
/// CLASS:    regression
/// REQUIRES: VOX_MODELS_DIR (or ~/.vox/models) with vad/silero_vad.onnx.
/// MUTANT:   device.rs: loudest index chosen by min_by instead of max_by.
#[test]
fn resampler_44100_left_only_rendering_preserves_silero_detections() {
    let rms_ref = common::audio::rms(&stage_load_speech_16k());
    let out16 = stage_resampler_44k1_roundtrip(true);

    let mut backend = stage_make_silero();
    let (detections, total, rms_out, peak_out) = stage_measure(&mut backend, &out16);
    eprintln!(
        "[stage-probe] stage=resampler variant=44k1_left_only rms_ref16k={rms_ref:.4} \
         rms_out={rms_out:.4} peak_out={peak_out:.4} detections={detections}/{total}"
    );

    assert!(
        rms_out >= 0.2 * rms_ref,
        "Resampler collapsed speech energy: RMS ref={rms_ref:.4} out={rms_out:.4} \
         detections={detections}/{total}"
    );
    assert!(
        detections * 10 >= total,
        "Resampler blinded Silero (left-only): {detections}/{total} chunks flagged \
         (RMS ref={rms_ref:.4} out={rms_out:.4})"
    );
}
