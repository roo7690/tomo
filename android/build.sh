#!/usr/bin/env bash
# Builds the Android app: the Rust library for each ABI, then the APK.
#   ANDROID_HOME   Android SDK (default ~/Android/Sdk)
#   GRADLE         Gradle binary (default: the ./gradlew wrapper)
#   TOMO_KEYSTORE… release signing, see app/build.gradle.kts
#   ./build.sh [debug|release]
set -euo pipefail
cd "$(dirname "$0")"
MODE="${1:-debug}"
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$(ls -d "$ANDROID_HOME"/ndk/* | sort -V | tail -1)}"
export ANDROID_JAR="${ANDROID_JAR:-$(ls -d "$ANDROID_HOME"/platforms/android-*/android.jar | sort -V | tail -1)}"
GRADLE="${GRADLE:-./gradlew}"
PROFILE=release   # the Rust side is always optimised; debug is far too slow
JNI=app/src/main/jniLibs

echo "sdk.dir=$ANDROID_HOME" > local.properties

# OAuth client ids are built into the app (a phone has no oauth.env). Read
# from the same file as the desktop app; never committed.
OAUTH_ENV="${TOMO_OAUTH_ENV:-$HOME/.config/tomo/oauth.env}"
if [ -f "$OAUTH_ENV" ]; then
    set -a; . "$OAUTH_ENV"; set +a
fi

# ABI → Rust target.
for pair in arm64-v8a:aarch64-linux-android x86_64:x86_64-linux-android; do
    abi="${pair%%:*}"; target="${pair##*:}"
    (cd .. && cargo ndk -t "$abi" -P 26 -- rustc -p tomo-app --lib --crate-type cdylib --profile "$PROFILE")
    mkdir -p "$JNI/$abi"
    cp "../target/$target/$PROFILE/libtomo_app.so" "$JNI/$abi/"
    # Gradle strips too; doing it here keeps jniLibs small on disk.
    "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-strip --strip-unneeded "$JNI/$abi/libtomo_app.so"
done

if [ "$MODE" = release ]; then
    # APK for direct download, AAB for Google Play.
    "$GRADLE" --no-daemon assembleRelease bundleRelease
    find app/build/outputs/bundle -name '*.aab'
else
    "$GRADLE" --no-daemon assembleDebug
fi
find app/build/outputs/apk -name '*.apk'
