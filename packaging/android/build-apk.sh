#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-/usr/local/lib/android/sdk}}"
NDK="${ANDROID_NDK_HOME:-$SDK/ndk/27.2.12479018}"
BUILD_TOOLS="${ANDROID_BUILD_TOOLS:-$SDK/build-tools/35.0.0}"
PLATFORM_JAR="$SDK/platforms/android-35/android.jar"

AAPT2="$BUILD_TOOLS/aapt2"
D8="$BUILD_TOOLS/d8"
ZIPALIGN="$BUILD_TOOLS/zipalign"
APKSIGNER="$BUILD_TOOLS/apksigner"

WORK_DIR="$ROOT_DIR/target/android-apk"
OUT_DIR="$ROOT_DIR/dist/android"
APK_OUT="$OUT_DIR/effectcraft-android-tablet-arm64.apk"

rm -rf "$WORK_DIR"
mkdir -p "$WORK_DIR/res" "$WORK_DIR/classes" "$WORK_DIR/dex" "$WORK_DIR/stage/lib/arm64-v8a" "$OUT_DIR"

echo "==> 1/7 Building libeffectcraft_android.so (arm64-v8a, 16KB ELF page alignment)"
export ANDROID_NDK_HOME="$NDK"
export ANDROID_NDK_ROOT="$NDK"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"

cargo ndk -t arm64-v8a --platform 26 build --release -p effectcraft-android --lib

SO_SRC="$ROOT_DIR/target/aarch64-linux-android/release/libeffectcraft_android.so"
cp "$SO_SRC" "$WORK_DIR/stage/lib/arm64-v8a/libeffectcraft_android.so"
LLVM_STRIP="$(find "${ANDROID_NDK_HOME:-$SDK/ndk}" -name llvm-strip -type f 2>/dev/null | head -n 1 || true)"
if [[ -n "$LLVM_STRIP" ]]; then
  echo "Stripping debug symbols with $LLVM_STRIP"
  "$LLVM_STRIP" --strip-unneeded "$WORK_DIR/stage/lib/arm64-v8a/libeffectcraft_android.so"
fi

echo "==> 2/7 Verifying 16KB ELF PT_LOAD alignment"
READELF="$(find "$NDK/toolchains/llvm/prebuilt" -name llvm-readelf -type f | head -n 1)"
if [[ -n "$READELF" ]]; then
  "$READELF" -l "$WORK_DIR/stage/lib/arm64-v8a/libeffectcraft_android.so" | grep -E "LOAD|Align" | head -n 12
fi

echo "==> 3/7 Packaging launcher icons"
declare -A ICON_MAP=(
  ["mipmap-mdpi"]="48x48"
  ["mipmap-hdpi"]="64x64"
  ["mipmap-xhdpi"]="128x128"
  ["mipmap-xxhdpi"]="256x256"
  ["mipmap-xxxhdpi"]="512x512"
)
for bucket in "${!ICON_MAP[@]}"; do
  size="${ICON_MAP[$bucket]}"
  mkdir -p "$WORK_DIR/res/$bucket"
  cp "$ROOT_DIR/assets/app-icon/hicolor/$size/apps/ai.storyteller.effectcraft.png" \
     "$WORK_DIR/res/$bucket/ic_launcher.png"
done

echo "==> 4/7 Compiling Java EffectCraftActivity & generating classes.dex"
javac --release 11 \
  -classpath "$PLATFORM_JAR" \
  -d "$WORK_DIR/classes" \
  "$ROOT_DIR/packaging/android/java/ai/storyteller/effectcraft/EffectCraftActivity.java" \
  "$ROOT_DIR/packaging/android/java/ai/storyteller/effectcraft/CraftLinkClient.java"

"$D8" --min-api 26 --lib "$PLATFORM_JAR" --output "$WORK_DIR/dex" \
  "$WORK_DIR/classes/ai/storyteller/effectcraft/"*.class

echo "==> 5/7 Compiling resources & linking APK with aapt2"
"$AAPT2" compile --dir "$WORK_DIR/res" -o "$WORK_DIR/res.zip"
MANIFEST_PATH="$WORK_DIR/AndroidManifest.xml"
cp "$ROOT_DIR/packaging/android/AndroidManifest.xml" "$MANIFEST_PATH"
VERSION_ARGS=()
if [[ -n "${ANDROID_VERSION_CODE:-}" ]]; then
  sed -i -E "s/android:versionCode=\"[^\"]*\"/android:versionCode=\"${ANDROID_VERSION_CODE}\"/" "$MANIFEST_PATH"
  VERSION_ARGS+=(--version-code "$ANDROID_VERSION_CODE")
fi
if [[ -n "${ANDROID_VERSION_NAME:-}" ]]; then
  sed -i -E "s/android:versionName=\"[^\"]*\"/android:versionName=\"${ANDROID_VERSION_NAME}\"/" "$MANIFEST_PATH"
  VERSION_ARGS+=(--version-name "$ANDROID_VERSION_NAME")
fi
"$AAPT2" link \
  "${VERSION_ARGS[@]+"${VERSION_ARGS[@]}"}" \
  -I "$PLATFORM_JAR" \
  --manifest "$MANIFEST_PATH" \
  -o "$WORK_DIR/unaligned.apk" \
  "$WORK_DIR/res.zip"

cp "$WORK_DIR/dex/classes.dex" "$WORK_DIR/stage/classes.dex"
(
  cd "$WORK_DIR/stage"
  zip -q -u "$WORK_DIR/unaligned.apk" classes.dex
  zip -q -u -0 "$WORK_DIR/unaligned.apk" lib/arm64-v8a/libeffectcraft_android.so
)

echo "==> 6/7 Aligning APK (16KB page alignment) & signing"
"$ZIPALIGN" -f -P 16 4 "$WORK_DIR/unaligned.apk" "$WORK_DIR/aligned.apk"
"$ZIPALIGN" -c -P 16 4 "$WORK_DIR/aligned.apk"

KEYSTORE="$WORK_DIR/signing.keystore"
KEY_ALIAS="${ANDROID_SIGNING_KEY_ALIAS:-androiddebugkey}"
STORE_PASS="${ANDROID_SIGNING_STORE_PASSWORD:-android}"
KEY_PASS="${ANDROID_SIGNING_KEY_PASSWORD:-android}"

if [[ -n "${ANDROID_SIGNING_KEYSTORE_B64:-}" ]]; then
  echo "$ANDROID_SIGNING_KEYSTORE_B64" | base64 -d > "$KEYSTORE"
  echo "Using persistent signing keystore from ANDROID_SIGNING_KEYSTORE_B64"
else
  echo "ANDROID_SIGNING_KEYSTORE_B64 not set; generating debug keystore"
  keytool -genkeypair -v \
    -keystore "$KEYSTORE" \
    -storepass "$STORE_PASS" \
    -alias "$KEY_ALIAS" \
    -keypass "$KEY_PASS" \
    -keyalg RSA -keysize 2048 -validity 10000 \
    -dname "CN=EffectCraft Android Tablet,O=Storytold,C=US" >/dev/null 2>&1
fi

"$APKSIGNER" sign \
  --ks "$KEYSTORE" \
  --ks-pass "pass:$STORE_PASS" \
  --ks-key-alias "$KEY_ALIAS" \
  --key-pass "pass:$KEY_PASS" \
  --v1-signing-enabled true \
  --v2-signing-enabled true \
  --v3-signing-enabled true \
  --out "$APK_OUT" \
  "$WORK_DIR/aligned.apk"

echo "==> 7/7 Verifying signed APK"
"$APKSIGNER" verify --verbose "$APK_OUT"
"$AAPT2" dump badging "$APK_OUT" | head -n 10
ls -lh "$APK_OUT"

if [[ -n "${ANDROID_VERSION_NAME:-}" ]]; then
  "$AAPT2" dump badging "$APK_OUT" | grep -F "versionName='${ANDROID_VERSION_NAME}'"
fi
