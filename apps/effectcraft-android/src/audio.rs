//! Android `AudioTrack` pull device implementing `effectcraft_ui_egui::audio::AudioDevice`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use effectcraft_ui_egui::audio::{AudioDevice, AudioFeed, AudioOutput};

use crate::jni_bridge;

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u64 = 2;
const DEFAULT_LATENCY_FRAMES: u64 = 2048;

struct AudioEngine {
    feed: Mutex<Option<Arc<AudioFeed>>>,
    playing: AtomicBool,
    written_frames: AtomicU64,
    played_head_frames: AtomicU64,
}

static AUDIO: OnceLock<Arc<AudioEngine>> = OnceLock::new();

fn engine() -> &'static Arc<AudioEngine> {
    AUDIO.get_or_init(|| {
        Arc::new(AudioEngine {
            feed: Mutex::new(None),
            playing: AtomicBool::new(false),
            written_frames: AtomicU64::new(0),
            played_head_frames: AtomicU64::new(0),
        })
    })
}

/// Called from `EffectCraftActivity`'s dedicated `AudioTrack` thread via JNI.
pub fn fill_audio_buffer(out: &mut [f32], playback_head_frames: u64) {
    let eng = engine();
    eng.played_head_frames.store(playback_head_frames, Ordering::Relaxed);
    if !eng.playing.load(Ordering::Acquire) {
        out.fill(0.0);
        return;
    }
    let feed = eng.feed.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(feed) = feed {
        feed.pull(out);
        let frames = (out.len() as u64) / CHANNELS;
        eng.written_frames.fetch_add(frames, Ordering::Relaxed);
    } else {
        out.fill(0.0);
    }
}

pub struct AndroidAudioDevice;

pub fn open(_output: &AudioOutput) -> Option<Box<dyn AudioDevice>> {
    Some(Box::new(AndroidAudioDevice))
}

impl AudioDevice for AndroidAudioDevice {
    fn sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }

    fn start(&mut self, feed: Arc<AudioFeed>) -> Result<(), String> {
        self.stop();
        let eng = engine();
        *eng.feed.lock().unwrap_or_else(|e| e.into_inner()) = Some(feed);
        eng.written_frames.store(0, Ordering::Release);
        eng.played_head_frames.store(0, Ordering::Release);
        eng.playing.store(true, Ordering::Release);
        if let Err(err) = jni_bridge::start_audio_out(SAMPLE_RATE) {
            eng.playing.store(false, Ordering::Release);
            *eng.feed.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return Err(err);
        }
        Ok(())
    }

    fn stop(&mut self) {
        let eng = engine();
        eng.playing.store(false, Ordering::Release);
        jni_bridge::stop_audio_out();
        *eng.feed.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn latency_frames(&self) -> u64 {
        let eng = engine();
        let written = eng.written_frames.load(Ordering::Relaxed);
        let head = eng.played_head_frames.load(Ordering::Relaxed);
        if written == 0 {
            DEFAULT_LATENCY_FRAMES
        } else {
            written.saturating_sub(head).clamp(512, 16_384)
        }
    }
}

impl Drop for AndroidAudioDevice {
    fn drop(&mut self) {
        self.stop();
    }
}
