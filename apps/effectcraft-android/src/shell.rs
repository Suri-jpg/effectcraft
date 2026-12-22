//! Android `eframe` tablet shell hosting [`EffectcraftApp`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup};
use effectcraft_engine::project::render_queue::RenderStatus;
use effectcraft_ui_egui::{DialogDone, EffectcraftApp, FileDialog};
use egui::{Event, Key};
use serde_json::json;
use winit::platform::android::activity::{AndroidApp, AndroidAppWaker};

use crate::audio;
use crate::jni_bridge;
use crate::keys::{android_key_to_egui, android_meta_to_modifiers, safe_area_from_px};
use crate::stylus::{AndroidPointers, MotionBatch};

const SAF_MODE_OPEN: i32 = 0;
const SAF_MODE_SAVE: i32 = 1;
const SAF_MODE_FOLDER: i32 = 2;

type AppAction = Box<dyn FnOnce(&mut EffectcraftApp) + Send>;

pub struct ShellHub {
    pointers: Mutex<AndroidPointers>,
    ime_events: Mutex<Vec<Event>>,
    actions: Mutex<Vec<AppAction>>,
    safe_area_px: Mutex<[f32; 4]>,
    pending_saf: Mutex<HashMap<i32, DialogDone>>,
    next_saf_id: AtomicI32,
    ctx: Mutex<Option<egui::Context>>,
    waker: Mutex<Option<AndroidAppWaker>>,
    hardware_keyboard: AtomicBool,
    incoming_files: Mutex<Vec<Vec<String>>>,
    pause_flush: AtomicBool,
}

static HUB: OnceLock<Arc<ShellHub>> = OnceLock::new();

pub fn hub() -> Arc<ShellHub> {
    Arc::clone(HUB.get_or_init(|| {
        Arc::new(ShellHub {
            pointers: Mutex::new(AndroidPointers::default()),
            ime_events: Mutex::new(Vec::new()),
            actions: Mutex::new(Vec::new()),
            safe_area_px: Mutex::new([0.0; 4]),
            pending_saf: Mutex::new(HashMap::new()),
            next_saf_id: AtomicI32::new(1),
            ctx: Mutex::new(None),
            waker: Mutex::new(None),
            hardware_keyboard: AtomicBool::new(false),
            incoming_files: Mutex::new(Vec::new()),
            pause_flush: AtomicBool::new(false),
        })
    }))
}

impl ShellHub {
    fn reset_for_relaunch(&self, waker: AndroidAppWaker) {
        self.pending_saf.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.actions.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.ime_events.lock().unwrap_or_else(|e| e.into_inner()).clear();
        *self.pointers.lock().unwrap_or_else(|e| e.into_inner()) = AndroidPointers::default();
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

    pub fn push_motion(&self, batch: MotionBatch) {
        self.pointers.lock().unwrap_or_else(|e| e.into_inner()).push_batch(batch);
        self.wake();
    }

    pub fn push_action(&self, action: AppAction) {
        self.actions.lock().unwrap_or_else(|e| e.into_inner()).push(action);
        self.wake();
    }

    pub fn set_safe_area_insets(&self, insets_px: [f32; 4]) {
        *self.safe_area_px.lock().unwrap_or_else(|e| e.into_inner()) = insets_px;
        self.wake();
    }

    pub fn set_hardware_keyboard(&self, connected: bool) {
        self.hardware_keyboard.store(connected, Ordering::Relaxed);
        self.wake();
    }

    pub fn hardware_keyboard(&self) -> bool {
        self.hardware_keyboard.load(Ordering::Relaxed)
    }

    pub fn push_incoming_files(&self, paths: Vec<String>) {
        if !paths.is_empty() {
            self.incoming_files.lock().unwrap_or_else(|e| e.into_inner()).push(paths);
            self.wake();
        }
    }

    pub fn take_incoming_files(&self) -> Vec<Vec<String>> {
        std::mem::take(&mut *self.incoming_files.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn request_pause_flush(&self) {
        self.pause_flush.store(true, Ordering::Relaxed);
        self.wake();
    }

    pub fn take_pause_flush(&self) -> bool {
        self.pause_flush.swap(false, Ordering::Relaxed)
    }

    pub fn push_text(&self, text: String) {
        if !text.is_empty() {
            self.ime_events.lock().unwrap_or_else(|e| e.into_inner()).push(Event::Text(text));
            self.wake();
        }
    }

    pub fn push_key(&self, key_code: i32, pressed: bool, meta_state: i32) {
        let Some(key) = android_key_to_egui(key_code) else { return };
        let modifiers = android_meta_to_modifiers(meta_state);
        if pressed
            && key == Key::V
            && modifiers.ctrl
            && let Some(text) = jni_bridge::get_clipboard_text()
            && !text.is_empty()
        {
            self.ime_events.lock().unwrap_or_else(|e| e.into_inner()).push(Event::Paste(text));
        }
        self.ime_events.lock().unwrap_or_else(|e| e.into_inner()).push(Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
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
    hub.reset_for_relaunch(android_app.create_waker());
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
            let files_dir = jni_bridge::get_files_dir().map(PathBuf::from);
            let prefs_path = files_dir.map(|d| d.join("touch_modifiers.cfg"));
            let mut app = EffectcraftApp::new(session);
            app.ui.touch_mods.visible = true;
            if let Some(ref p) = prefs_path {
                app.ui.touch_mods.load_prefs(p);
            }
            app.ui.touch_mods.set_hardware_keyboard(hub.hardware_keyboard());
            if app.ui.workspace == "Default" {
                app.ui.workspace = "Tablet".into();
                app.ui.dock = effectcraft_ui_egui::dock::Workspace::new(effectcraft_ui_egui::dock::workspace("Tablet"));
            }
            install_hooks(&mut app, Arc::clone(&hub));
            Ok(Box::new(AndroidShell { app, hub: Arc::clone(&hub), ime_open: false, keep_screen_on: false, prefs_path }))
        }),
    )
    .map_err(|e| format!("eframe Android error: {e}"))
}

fn open_or_import(app: &mut EffectcraftApp, paths: Vec<String>) {
    let (projects, media): (Vec<String>, Vec<String>) = paths.into_iter().partition(|p| p.to_ascii_lowercase().ends_with(".ecproj"));
    if let Some(p) = projects.last()
        && let Err(e) = app.session.execute("file.open", json!({"path": p}))
    {
        app.ui.status = e.to_string();
    }
    if !media.is_empty() {
        match app.session.execute("file.import", json!({"paths": media})) {
            Ok(r) => {
                if let Some(errs) = r["errors"].as_array().filter(|e| !e.is_empty()) {
                    app.ui.status = errs.iter().filter_map(|e| e.as_str()).collect::<Vec<_>>().join("; ");
                }
            }
            Err(e) => app.ui.status = e.to_string(),
        }
    }
}

fn apply_save_path(app: &mut EffectcraftApp, default_name: &str, path: String) {
    let item_id = app
        .session
        .project
        .render_queue
        .iter()
        .find(|it| !default_name.is_empty() && (it.output.output == default_name || default_name.ends_with(&it.output.output)))
        .or_else(|| app.session.project.render_queue.iter().find(|it| matches!(it.status, RenderStatus::Queued)))
        .map(|it| it.id);
    if !default_name.to_ascii_lowercase().ends_with(".ecproj")
        && let Some(id) = item_id
    {
        if let Err(e) = app.session.execute("renderQueue.setOutput", json!({"item": id, "path": path})) {
            app.ui.status = e.to_string();
        }
        return;
    }
    if let Err(e) = app.session.execute("file.saveAs", json!({"path": path})) {
        app.ui.status = e.to_string();
    }
}

fn install_hooks(app: &mut EffectcraftApp, hub: Arc<ShellHub>) {
    let h_async = Arc::clone(&hub);
    app.hooks.file_dialog_async = Some(Box::new(move |dialog, done| h_async.start_saf(dialog, done)));

    let h_files = Arc::clone(&hub);
    app.hooks.pick_files = Some(Box::new(move |exts: &[&str]| {
        let h = Arc::clone(&h_files);
        let owned: Vec<String> = exts.iter().map(|e| (*e).to_string()).collect();
        h_files.start_saf(
            FileDialog::Open { exts: owned, many: true },
            Box::new(move |res| match res {
                Ok(paths) if !paths.is_empty() => h.push_action(Box::new(move |app| open_or_import(app, paths))),
                Err(err) => h.push_action(Box::new(move |app| app.ui.status = err)),
                _ => {}
            }),
        );
        Vec::new()
    }));

    let h_proj = Arc::clone(&hub);
    app.hooks.pick_open_project = Some(Box::new(move || {
        let h = Arc::clone(&h_proj);
        h_proj.start_saf(
            FileDialog::OpenProject,
            Box::new(move |res| match res {
                Ok(paths) if !paths.is_empty() => h.push_action(Box::new(move |app| open_or_import(app, paths))),
                Err(err) => h.push_action(Box::new(move |app| app.ui.status = err)),
                _ => {}
            }),
        );
        None
    }));

    let h_save = Arc::clone(&hub);
    app.hooks.pick_save = Some(Box::new(move |default_name: &str| {
        spawn_async_save(&h_save, default_name);
        None
    }));

    let h_save_file = Arc::clone(&hub);
    app.hooks.pick_save_file = Some(Box::new(move |default_name: &str, _ext: &str| {
        spawn_async_save(&h_save_file, default_name);
        None
    }));

    let h_folder = Arc::clone(&hub);
    app.hooks.pick_folder = Some(Box::new(move || {
        let h = Arc::clone(&h_folder);
        h_folder.start_saf(
            FileDialog::Folder,
            Box::new(move |res| match res {
                Ok(paths) if !paths.is_empty() => {
                    let folder = paths[0].clone();
                    h.push_action(Box::new(move |app| {
                        let ids: Vec<u64> = app
                            .session
                            .project
                            .render_queue
                            .iter()
                            .filter(|it| matches!(it.status, RenderStatus::Queued))
                            .map(|it| it.id)
                            .collect();
                        if !ids.is_empty() {
                            let _ = app.session.execute("renderQueue.setOutput", json!({"items": ids, "folder": folder}));
                        }
                        app.ui.status = format!("Folder: {folder}");
                    }));
                }
                Err(err) => h.push_action(Box::new(move |app| app.ui.status = err)),
                _ => {}
            }),
        );
        None
    }));

    app.hooks.audio_device = Some(Box::new(audio::open));
    app.hooks.audio_devices = Some(Box::new(|| vec!["Android AudioTrack".into()]));
    app.hooks.clipboard_text = Some(Box::new(jni_bridge::get_clipboard_text));
}

fn spawn_async_save(hub: &Arc<ShellHub>, default_name: &str) {
    let h = Arc::clone(hub);
    let def = default_name.to_string();
    hub.start_saf(
        FileDialog::save(default_name),
        Box::new(move |res| match res {
            Ok(paths) if !paths.is_empty() => {
                let chosen = paths[0].clone();
                h.push_action(Box::new(move |app| apply_save_path(app, &def, chosen)));
            }
            Err(err) => h.push_action(Box::new(move |app| app.ui.status = err)),
            _ => {}
        }),
    );
}

struct AndroidShell {
    app: EffectcraftApp,
    hub: Arc<ShellHub>,
    ime_open: bool,
    keep_screen_on: bool,
    prefs_path: Option<PathBuf>,
}

impl eframe::App for AndroidShell {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let insets_px = *self.hub.safe_area_px.lock().unwrap_or_else(|e| e.into_inner());
        raw.safe_area_insets = Some(safe_area_from_px(insets_px, ctx.pixels_per_point()));
        let (mut ptr_events, radial_pos, ptr_haptics) = {
            let mut p = self.hub.pointers.lock().unwrap_or_else(|e| e.into_inner());
            let evs = p.drain_events(ctx.pixels_per_point());
            let rad = p.take_radial_trigger();
            let haps = p.take_haptics();
            (evs, rad, haps)
        };
        raw.events.append(&mut ptr_events);
        if let Some(pos) = radial_pos {
            self.app.ui.touch_mods.toggle_radial(pos);
        }
        for kind in ptr_haptics {
            jni_bridge::perform_haptic(kind);
        }
        let mut events = self.hub.ime_events.lock().unwrap_or_else(|e| e.into_inner());
        if !events.is_empty() {
            raw.events.append(&mut events);
        }
        drop(events);
        self.app.ui.touch_mods.set_hardware_keyboard(self.hub.hardware_keyboard());
        self.app.raw_input_hook(ctx, raw);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let actions = std::mem::take(&mut *self.hub.actions.lock().unwrap_or_else(|e| e.into_inner()));
        for action in actions {
            action(&mut self.app);
        }
        for paths in self.hub.take_incoming_files() {
            open_or_import(&mut self.app, paths);
        }
        if self.hub.take_pause_flush()
            && let Some(ref p) = self.prefs_path
        {
            self.app.ui.touch_mods.save_prefs(p);
        }
        let rendering = self.app.session.is_rendering();
        if rendering != self.keep_screen_on {
            self.keep_screen_on = rendering;
            jni_bridge::set_keep_screen_on(rendering);
        }
        self.app.tick(ctx, frame);
        self.app.finish_ime_logic(ctx);
        self.app.close_path(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        apply_tablet_ergonomics(ui.ctx(), &mut self.app.ui.touch_mods);
        self.app.ui(ui, frame);
        for kind in self.app.ui.touch_mods.take_haptics() {
            jni_bridge::perform_haptic(kind);
        }
        if self.app.ui.touch_mods.font_folder_requested {
            self.app.ui.touch_mods.font_folder_requested = false;
            jni_bridge::open_shared_fonts_picker();
        }
        if let Some(action) = self.app.ui.touch_mods.link_action_requested.take() {
            jni_bridge::handle_link_action(action);
        }
        if self.app.ui.touch_mods.dirty
            && let Some(ref p) = self.prefs_path
        {
            self.app.ui.touch_mods.save_prefs(p);
        }
        let egui_wants_kb = ui.ctx().egui_wants_keyboard_input();
        let hw_kb = self.hub.hardware_keyboard();
        let (wants_ime, copied) = ui.ctx().output(|o| {
            let copied = o.commands.iter().find_map(|cmd| match cmd {
                egui::OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            });
            ((o.ime.is_some() || egui_wants_kb) && !hw_kb, copied)
        });
        if let Some(text) = copied {
            let _ = jni_bridge::set_clipboard_text(&text);
        }
        if wants_ime != self.ime_open {
            self.ime_open = wants_ime;
            jni_bridge::set_soft_keyboard_visible(wants_ime);
        }
        if self.hub.pointers.lock().unwrap_or_else(|e| e.into_inner()).has_pending_timer() {
            ui.ctx().request_repaint_after(Duration::from_millis(20));
        }
    }

    fn on_exit(&mut self) {
        self.app.on_exit();
        effectcraft_host::stop_helpers();
    }
}

fn apply_tablet_ergonomics(ctx: &egui::Context, touch_mods: &mut effectcraft_ui_egui::touch_modifiers::TouchModifiersState) {
    let narrow = ctx.content_rect().width() < 860.0;
    touch_mods.compact = narrow;
    ctx.all_styles_mut(|s| {
        s.interaction.selectable_labels = false;
        s.interaction.resize_grab_radius_side = 12.0;
        s.interaction.resize_grab_radius_corner = 16.0;
        s.spacing.interact_size.y = s.spacing.interact_size.y.max(if narrow { 25.0 } else { 28.0 });
        s.spacing.scroll.bar_width = if narrow { 10.0 } else { 12.0 };
        s.spacing.scroll.floating_width = if narrow { 8.0 } else { 10.0 };
    });
}
