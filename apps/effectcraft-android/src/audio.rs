//! Android `AudioTrack` playback implementing `effectcraft_ui_egui::audio::AudioDevice`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use effectcraft_ui_egui::audio::{AudioDevice, AudioFeed, AudioOutput};

use crate::jni_bridge;

const SAMPLE_RATE: u32 = 48_000;
const CHUNK_FRAMES: usize = 1024;
const LATENCY_FRAMES: u64 = 2048;

pub struct AndroidAudioDevice {
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

pub fn open(_output: &AudioOutput) -> Option<Box<dyn AudioDevice>> {
    Some(Box::new(AndroidAudioDevice { running: Arc::new(AtomicBool::new(false)), worker: None }))
}

impl AudioDevice for AndroidAudioDevice {
    fn sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }

    fn start(&mut self, feed: Arc<AudioFeed>) -> Result<(), String> {
        self.stop();
        jni_bridge::audio_open(SAMPLE_RATE)?;
        let running = Arc::clone(&self.running);
        running.store(true, Ordering::Release);
        let handle = thread::Builder::new()
            .name("effectcraft-audio".into())
            .spawn(move || {
                let mut buf = vec![0.0f32; CHUNK_FRAMES * 2];
                while running.load(Ordering::Acquire) {
                    feed.pull(&mut buf);
                    if jni_bridge::audio_write(&buf).is_err() {
                        thread::sleep(Duration::from_millis(10));
                    }
                }
            })
            .map_err(|e| format!("audio thread spawn failed: {e}"))?;
        self.worker = Some(handle);
        Ok(())
    }

    fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        jni_bridge::audio_close();
    }

    fn latency_frames(&self) -> u64 {
        LATENCY_FRAMES
    }
}

impl Drop for AndroidAudioDevice {
    fn drop(&mut self) {
        self.stop();
    }
}
