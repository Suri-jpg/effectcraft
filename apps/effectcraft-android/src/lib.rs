//! EffectCraft native Android tablet shell (`cdylib` loaded by `EffectCraftActivity`).

pub mod keys;
pub mod stylus;

#[cfg(target_os = "android")]
mod audio;
#[cfg(target_os = "android")]
mod jni_bridge;
#[cfg(target_os = "android")]
mod shell;
