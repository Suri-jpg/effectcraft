# EffectCraft for Android Tablets (ARM64)

Native Android tablet build of **EffectCraft** (`ai.storyteller.effectcraft.tablet`), powered by Rust + `eframe` (`wgpu` Vulkan/GLES), Android `AudioTrack` preview playback, edge-to-edge safe-area insets, and Storage Access Framework (SAF) file dialogs.

## Requirements
- Android 8.0+ (API 26+) ARM64 (`arm64-v8a`) tablet
- Vulkan 1.1 or OpenGL ES 3.0 GPU
- 16 KB page-size aligned (Android 15+ compatible)

## Installation
1. Download `effectcraft-android-tablet-arm64.apk` from this Release.
2. Open the APK on your Android tablet and allow installation from unknown sources if prompted.
3. If upgrading from a previous build signed with an ephemeral CI key, uninstall the previous build first before installing the new APK.
