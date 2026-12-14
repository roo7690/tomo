plugins {
    id("com.android.application")
}

android {
    namespace = "app.tomo"
    compileSdk = 36

    defaultConfig {
        // The desktop id is io.github.roo7690.Tomo; Android package names
        // are lower case by convention. Never change it after the first
        // Play release.
        applicationId = "io.github.roo7690.tomo"
        minSdk = 26
        targetSdk = 36
        // CI sets these from the git tag (vX.Y.Z).
        versionCode = (System.getenv("TOMO_VERSION_CODE") ?: "1").toInt()
        versionName = System.getenv("TOMO_VERSION_NAME") ?: "0.1.0"
        ndk {
            abiFilters += listOf("arm64-v8a", "x86_64")
        }
    }

    // Release signing (upload key for Google Play) from the environment, so
    // the key never sits in the repo: TOMO_KEYSTORE (path),
    // TOMO_KEYSTORE_PASSWORD, TOMO_KEY_ALIAS, TOMO_KEY_PASSWORD.
    val keystore = System.getenv("TOMO_KEYSTORE")
    signingConfigs {
        if (keystore != null) {
            create("release") {
                storeFile = file(keystore)
                storePassword = System.getenv("TOMO_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("TOMO_KEY_ALIAS")
                keyPassword = System.getenv("TOMO_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            if (keystore != null) signingConfig = signingConfigs.getByName("release")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    // libtomo_app.so, built by ./build.sh into src/main/jniLibs.
    packaging {
        jniLibs.useLegacyPackaging = false
    }
}

dependencies {
    // Scrollable widget list on Android 8–11 too (RemoteCollectionItems is
    // API 31 only; this backports it).
    implementation("androidx.core:core-remoteviews:1.1.0")
}
