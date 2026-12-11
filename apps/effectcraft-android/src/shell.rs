//! Android `eframe` tablet shell hosting [`EffectcraftApp`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup};
use effectcraft_ui_egui::{DialogDone, EffectcraftApp, FileDialog};
use egui::Event;
use winit::platform::android::activity::{AndroidApp, AndroidAppWaker};

use crate::audio;
use crate::jni_bridge;
use crate::keys::{android_key_to_egui, android_meta_to_modifiers, safe_area_from_px};

const SAF_MODE_OPEN: i32 = 0;
const SAF_MODE_SAVE: i32 = 1;
const SAF_MODE_FOLDER: i32 = 2;

pub struct ShellHub {
    ime_events: Mutex<Vec<Event>>,
    safe_area_px: Mutex<[f32; 4]>,
    pending_saf: Mutex<HashMap<i32, DialogDone>>,
    next_saf_id: AtomicI32,
    ctx: Mutex<Option<egui::Context>>,
    waker: Mutex<Option<AndroidAppWaker>>,
}

static HUB: OnceLock<Arc<ShellHub>> = OnceLock::new();

pub fn hub() -> Arc<ShellHub> {
    Arc::clone(HUB.get_or_init(|| {
        Arc::new(ShellHub {
            ime_events: Mutex::new(Vec::new()),
            safe_area_px: Mutex::new([0.0; 4]),
            pending_saf: Mutex::new(HashMap::new()),
            next_saf_id: AtomicI32::new(1),
            ctx: Mutex::new(None),
            waker: Mutex::new(None),
        })
    }))
}

impl ShellHub {
    fn set_waker(&self, waker: AndroidAppWaker) {
        *self.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(waker);
    }

    fn wake(&self) {
        if let Some(ctx) = self.ctx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            ctx.request_repaint();
        }
        if let Some(waker) = self.waker.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            waker.wake();
        }
    }

    pub fn set_safe_area_insets(&self, insets_px: [f32; 4]) {
        *self.safe_area_px.lock().unwrap_or_else(|e| e.into_inner()) = insets_px;
        self.wake();
    }

    pub fn push_text(&self, text: String) {
        if !text.is_empty() {
            self.ime_events.lock().unwrap_or_else(|e| e.into_inner()).push(Event::Text(text));
            self.wake();
        }
    }

    pub fn push_key(&self, key_code: i32, pressed: bool, meta_state: i32) {
        let Some(key) = android_key_to_egui(key_code) else { return };
        self.ime_events.lock().unwrap_or_else(|e| e.into_inner()).push(Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: android_meta_to_modifiers(meta_state),
        });
        self.wake();
    }

    fn start_saf(&self, dialog: FileDialog, done: DialogDone) {
        let (mode, name, many) = match dialog {
            FileDialog::Open { many, .. } => (SAF_MODE_OPEN, String::new(), many),
            FileDialog::OpenProject => (SAF_MODE_OPEN, String::new(), false),
            FileDialog::Folder | FileDialog::ScriptFolder { .. } => (SAF_MODE_FOLDER, String::new(), false),
            FileDialog::Script { many, .. } => (SAF_MODE_OPEN, String::new(), many),
            FileDialog::Save { default, .. } | FileDialog::ScriptSave { default, .. } => (SAF_MODE_SAVE, default, false),
        };
        let id = self.next_saf_id.fetch_add(1, Ordering::Relaxed);
        self.pending_saf.lock().unwrap_or_else(|e| e.into_inner()).insert(id, done);
        if let Err(err) = jni_bridge::request_saf_dialog(id, mode, &name, many)
            && let Some(cb) = self.pending_saf.lock().unwrap_or_else(|e| e.into_inner()).remove(&id)
        {
            cb(Err(err));
            self.wake();
        }
    }

    pub fn complete_saf(&self, id: i32, result: Result<Vec<String>, String>) {
        if let Some(cb) = self.pending_saf.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
            cb(result);
            self.wake();
        }
    }
}

pub fn run_android(android_app: AndroidApp) -> Result<(), String> {
    let hub = hub();
    hub.set_waker(android_app.create_waker());
    if let Some(dir) = jni_bridge::get_files_dir() {
        let _ = effectcraft_host::app_dirs::set_profile_root(PathBuf::from(dir));
    }
    let mut wgpu_options = WgpuConfiguration::default();
    if let WgpuSetup::CreateNew(create) = &mut wgpu_options.wgpu_setup {
        create.instance_descriptor.backends = eframe::wgpu::Backends::VULKAN | eframe::wgpu::Backends::GL;
    }
    let options = eframe::NativeOptions { android_app: Some(android_app), wgpu_options, ..Default::default() };
    eframe::run_native(
        "EffectCraft",
        options,
        Box::new(move |cc| {
            let ctx = &cc.egui_ctx;
            *hub.ctx.lock().unwrap_or_else(|e| e.into_inner()) = Some(ctx.clone());
            effectcraft_ui_egui::framework::install_headless(ctx);
            EffectcraftApp::install_ime_reset_hooks(ctx);
            let mut session = effectcraft_host::session();
            session.load_settings();
            let mut app = EffectcraftApp::new(session);
            install_hooks(&mut app, Arc::clone(&hub));
            Ok(Box::new(AndroidShell { app, hub: Arc::clone(&hub), ime_open: false }))
        }),
    )
    .map_err(|e| format!("eframe Android error: {e}"))
}

fn install_hooks(app: &mut EffectcraftApp, hub: Arc<ShellHub>) {
    app.hooks.file_dialog_async = Some(Box::new(move |dialog, done| {
        hub.start_saf(dialog, done);
    }));
    app.hooks.audio_device = Some(Box::new(audio::open));
    app.hooks.audio_devices = Some(Box::new(|| vec!["Android AudioTrack".into()]));
    app.hooks.clipboard_text = Some(Box::new(jni_bridge::get_clipboard_text));
}

struct AndroidShell {
    app: EffectcraftApp,
    hub: Arc<ShellHub>,
    ime_open: bool,
}

impl eframe::App for AndroidShell {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let insets_px = *self.hub.safe_area_px.lock().unwrap_or_else(|e| e.into_inner());
        raw.safe_area_insets = Some(safe_area_from_px(insets_px, ctx.pixels_per_point()));
        let mut events = self.hub.ime_events.lock().unwrap_or_else(|e| e.into_inner());
        if !events.is_empty() {
            raw.events.append(&mut events);
        }
        drop(events);
        self.app.raw_input_hook(ctx, raw);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.tick(ctx, frame);
        let wants_kb = ctx.egui_wants_keyboard_input();
        if wants_kb != self.ime_open {
            self.ime_open = wants_kb;
            jni_bridge::set_soft_keyboard_visible(wants_kb);
        }
        self.app.finish_ime_logic(ctx);
        self.app.close_path(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }

    fn on_exit(&mut self) {
        self.app.on_exit();
        effectcraft_host::stop_helpers();
    }
}
