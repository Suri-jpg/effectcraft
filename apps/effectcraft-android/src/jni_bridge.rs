//! JNI bridge between `EffectCraftActivity` (Java) and the Rust Android tablet shell.

use std::sync::{Mutex, OnceLock};

use jni::JNIEnv;
use jni::JavaVM;
use jni::objects::{GlobalRef, JClass, JFloatArray, JObject, JObjectArray, JString, JValue};
use jni::sys::{jboolean, jfloat, jint, jlong};
use winit::platform::android::activity::AndroidApp;

use crate::shell;
use crate::stylus::{MotionBatch, unpack_samples};

struct ActivityHandle {
    vm: JavaVM,
    activity: GlobalRef,
}

static ACTIVITY: OnceLock<Mutex<Option<ActivityHandle>>> = OnceLock::new();

fn activity_slot() -> &'static Mutex<Option<ActivityHandle>> {
    ACTIVITY.get_or_init(|| Mutex::new(None))
}

fn with_activity<R, F>(f: F) -> Result<R, String>
where
    F: FnOnce(&mut JNIEnv<'_>, &JObject<'_>) -> Result<R, String>,
{
    let guard = activity_slot().lock().unwrap_or_else(|e| e.into_inner());
    let handle = guard.as_ref().ok_or_else(|| "EffectCraftActivity not registered".to_string())?;
    let mut env = handle.vm.attach_current_thread().map_err(|e| e.to_string())?;
    let obj = handle.activity.as_obj();
    f(&mut env, obj)
}

pub fn get_files_dir() -> Option<String> {
    with_activity(|env, act| {
        let val = env.call_method(act, "getAppFilesDir", "()Ljava/lang/String;", &[]).map_err(|e| e.to_string())?;
        let obj = val.l().map_err(|e| e.to_string())?;
        if obj.is_null() {
            return Ok(None);
        }
        let jstr = JString::from(obj);
        let text: String = env.get_string(&jstr).map_err(|e| e.to_string())?.into();
        Ok(Some(text))
    })
    .ok()
    .flatten()
}

pub fn set_soft_keyboard_visible(visible: bool) {
    let _ = with_activity(|env, act| {
        env.call_method(act, "setSoftKeyboardVisible", "(Z)V", &[JValue::Bool(jboolean::from(visible))]).map_err(|e| e.to_string())?;
        Ok(())
    });
}

pub fn perform_haptic(kind: i32) {
    let _ = with_activity(|env, act| {
        env.call_method(act, "performHaptic", "(I)V", &[JValue::Int(kind)]).map_err(|e| e.to_string())?;
        Ok(())
    });
}

pub fn set_keep_screen_on(keep_on: bool) {
    let _ = with_activity(|env, act| {
        env.call_method(act, "setKeepScreenOn", "(Z)V", &[JValue::Bool(jboolean::from(keep_on))]).map_err(|e| e.to_string())?;
        Ok(())
    });
}

pub fn handle_link_action(action: i32) {
    let _ = with_activity(|env, act| {
        env.call_method(act, "handleLinkAction", "(I)V", &[jni::objects::JValue::Int(action)]).map_err(|e| e.to_string())?;
        Ok(())
    });
}

pub fn open_shared_fonts_picker() {
    let _ = with_activity(|env, act| {
        env.call_method(act, "openSharedFontsPicker", "()V", &[]).map_err(|e| e.to_string())?;
        Ok(())
    });
}

pub fn set_clipboard_text(text: &str) -> Result<(), String> {
    with_activity(|env, act| {
        let s = env.new_string(text).map_err(|e| e.to_string())?;
        let obj = JObject::from(s);
        env.call_method(act, "setClipboardText", "(Ljava/lang/String;)V", &[JValue::Object(&obj)]).map_err(|e| e.to_string())?;
        Ok(())
    })
}

pub fn get_clipboard_text() -> Option<String> {
    with_activity(|env, act| {
        let val = env.call_method(act, "getClipboardText", "()Ljava/lang/String;", &[]).map_err(|e| e.to_string())?;
        let obj = val.l().map_err(|e| e.to_string())?;
        if obj.is_null() {
            return Ok(None);
        }
        let jstr = JString::from(obj);
        let text: String = env.get_string(&jstr).map_err(|e| e.to_string())?.into();
        Ok(Some(text))
    })
    .ok()
    .flatten()
}

pub fn request_saf_dialog(request_id: i32, mode: i32, suggested_name: &str, allow_multiple: bool) -> Result<(), String> {
    with_activity(|env, act| {
        let name = env.new_string(suggested_name).map_err(|e| e.to_string())?;
        let name_obj = JObject::from(name);
        env.call_method(
            act,
            "openSafDialog",
            "(IILjava/lang/String;Z)V",
            &[JValue::Int(request_id), JValue::Int(mode), JValue::Object(&name_obj), JValue::Bool(jboolean::from(allow_multiple))],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })
}

pub fn start_audio_out(sample_rate: u32) -> Result<(), String> {
    let rate = i32::try_from(sample_rate).map_err(|_| "invalid sample rate".to_string())?;
    with_activity(|env, act| {
        let ok = env.call_method(act, "startAudioOut", "(I)Z", &[JValue::Int(rate)]).map_err(|e| e.to_string())?.z().map_err(|e| e.to_string())?;
        if ok { Ok(()) } else { Err("Android AudioTrack open failed".to_string()) }
    })
}

pub fn stop_audio_out() {
    let _ = with_activity(|env, act| {
        env.call_method(act, "stopAudioOut", "()V", &[]).map_err(|e| e.to_string())?;
        Ok(())
    });
}

// SAFETY: `android_activity` looks up the unmangled `android_main` symbol from `libeffectcraft_android.so`.
#[unsafe(no_mangle)]
pub fn android_main(app: AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("EffectCraft"));
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| shell::run_android(app))) {
        Ok(Ok(())) => {}
        Ok(Err(err)) => log::error!("EffectCraft Android failed: {err}"),
        Err(_) => log::error!("EffectCraft Android panicked"),
    }
}

// SAFETY: Called by `EffectCraftActivity` via JNI with a valid `JNIEnv` and `activity` reference.
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_storyteller_effectcraft_EffectCraftActivity_nativeRegisterActivity(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    activity: JObject<'_>,
) {
    let Ok(vm) = env.get_java_vm() else { return };
    let Ok(global) = env.new_global_ref(activity) else { return };
    *activity_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(ActivityHandle { vm, activity: global });
}

// SAFETY: Called by `EffectCraftActivity` via JNI with physical pixel insets.
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_storyteller_effectcraft_EffectCraftActivity_nativeOnSafeAreaInsets(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    left: jfloat,
    top: jfloat,
    right: jfloat,
    bottom: jfloat,
) {
    shell::hub().set_safe_area_insets([left, top, right, bottom]);
}

// SAFETY: Called by `EffectCraftActivity` via JNI when a SAF dialog completes.
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_storyteller_effectcraft_EffectCraftActivity_nativeOnSafResult(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    request_id: jint,
    paths_arr: JObjectArray<'_>,
    error_str: JString<'_>,
) {
    let result = if !error_str.is_null() {
        let msg: String = env.get_string(&error_str).map(Into::into).unwrap_or_else(|_| "SAF dialog error".to_string());
        Err(msg)
    } else if paths_arr.is_null() {
        Ok(Vec::new())
    } else {
        let count = env.get_array_length(&paths_arr).unwrap_or(0);
        let mut out = Vec::new();
        for idx in 0..count {
            if let Ok(elem) = env.get_object_array_element(&paths_arr, idx)
                && !elem.is_null()
                && let Ok(s) = env.get_string(&JString::from(elem))
            {
                out.push(String::from(s));
            }
        }
        Ok(out)
    };
    shell::hub().complete_saf(request_id, result);
}

// SAFETY: Called by `EffectCraftActivity` via JNI when the soft keyboard commits text.
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_storyteller_effectcraft_EffectCraftActivity_nativeOnImeCommitText(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    text: JString<'_>,
) {
    if text.is_null() {
        return;
    }
    if let Ok(s) = env.get_string(&text) {
        shell::hub().push_text(String::from(s));
    }
}

// SAFETY: Called by `EffectCraftActivity` via JNI on hardware/soft key events.
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_storyteller_effectcraft_EffectCraftActivity_nativeOnKeyEvent(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    key_code: jint,
    pressed: jboolean,
    meta_state: jint,
) {
    shell::hub().push_key(key_code, pressed != 0, meta_state);
}

// SAFETY: Called by `EffectCraftActivity` via JNI when an external hardware keyboard connects or disconnects.
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_storyteller_effectcraft_EffectCraftActivity_nativeOnHardwareKeyboardChanged(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    connected: jboolean,
) {
    shell::hub().set_hardware_keyboard(connected != 0);
}

// SAFETY: Called by `EffectCraftActivity` via JNI when files are shared or opened via Android Intent.
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_storyteller_effectcraft_EffectCraftActivity_nativeOnIncomingFiles(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    paths_arr: JObjectArray<'_>,
) {
    if paths_arr.is_null() {
        return;
    }
    let count = env.get_array_length(&paths_arr).unwrap_or(0);
    let mut out = Vec::new();
    for idx in 0..count {
        if let Ok(elem) = env.get_object_array_element(&paths_arr, idx)
            && !elem.is_null()
            && let Ok(s) = env.get_string(&JString::from(elem))
        {
            out.push(String::from(s));
        }
    }
    if !out.is_empty() {
        shell::hub().push_incoming_files(out);
    }
}

// SAFETY: Called by `EffectCraftActivity` via JNI from `onPause` to flush tablet UI/session state.
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_storyteller_effectcraft_EffectCraftActivity_nativeOnAppPause(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    shell::hub().request_pause_flush();
}

// SAFETY: Called by `EffectCraftActivity` via JNI after shared fonts finish mirroring to disk.
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_storyteller_effectcraft_EffectCraftActivity_nativeOnFontsSynced(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    _paths: JObjectArray<'_>,
) {
    std::thread::spawn(|| {
        let _ = effectcraft_text::fonts::rescan_system();
        shell::hub().push_action(Box::new(|app| {
            app.frames.clear();
        }));
    });
}

// SAFETY: Called by `EffectCraftActivity` via JNI with packed 5-float pointer samples.
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_storyteller_effectcraft_EffectCraftActivity_nativeOnPointerBatch(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    action: jint,
    pointer_id: jint,
    tool_type: jint,
    buttons: jint,
    samples: JFloatArray<'_>,
) {
    let Ok(len) = env.get_array_length(&samples) else { return };
    if len <= 0 {
        return;
    }
    let mut buf = vec![0.0_f32; len as usize];
    if env.get_float_array_region(&samples, 0, &mut buf).is_err() {
        return;
    }
    let unpacked = unpack_samples(&buf);
    if unpacked.is_empty() {
        return;
    }
    shell::hub().push_motion(MotionBatch { action, pointer_id, tool_type, buttons, samples: unpacked });
}

// SAFETY: Called by `EffectCraftActivity`'s audio thread to pull interleaved f32 stereo PCM.
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_storyteller_effectcraft_EffectCraftActivity_nativeAudioFill(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    out_array: JFloatArray<'_>,
    playback_head_frames: jlong,
) {
    let Ok(len) = env.get_array_length(&out_array) else { return };
    if len <= 0 {
        return;
    }
    let mut buf = vec![0.0_f32; len as usize];
    crate::audio::fill_audio_buffer(&mut buf, playback_head_frames.max(0) as u64);
    let _ = env.set_float_array_region(&out_array, 0, &buf);
}
