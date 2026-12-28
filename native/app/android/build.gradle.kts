plugins {
    id("com.android.application") version "8.9.3"
}

android {
    namespace = "dev.luma.monitor"
    compileSdk = 35
    buildFeatures { buildConfig = true }
    defaultConfig {
        applicationId = "dev.luma.monitor.nativeapp"
        minSdk = 30
        targetSdk = 35
        versionCode = 10000
        versionName = "1.0.0"
        manifestPlaceholders["appLabel"] = "LUMA Native"
        ndk { abiFilters += "arm64-v8a" }
    }
    sourceSets["main"].apply {
        java.srcDir("../../media/platform")
        res.srcDir("../../../android/src/main/res")
        assets.srcDir("../../../build/one-apk/assets")
    }
    sourceSets["debug"].jniLibs.srcDir("../../../build/one-apk/qa/jniLibs")
    sourceSets["release"].jniLibs.srcDir("../../../build/one-apk/release/jniLibs")
    // Cargo already strips native symbols. Avoid a second NDK strip step.
    packaging.jniLibs.keepDebugSymbols += "**/libluma_monitor.so"
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    buildTypes {
        debug {
            applicationIdSuffix = ".qa"
            versionNameSuffix = "-qa"
            manifestPlaceholders["appLabel"] = "LUMA Native QA"
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"),"proguard-rules.pro")
            // Local test certificate only. Never distribute a signed build.
            signingConfig = signingConfigs.getByName("debug")
        }
    }
}

for ((variant, flavor) in listOf("Debug" to "qa", "Release" to "release")) {
    tasks.matching { it.name == "merge${variant}JniLibFolders" }.configureEach {
        doFirst {
            check(project.file("../../../build/one-apk/$flavor/jniLibs/arm64-v8a/libluma_monitor.so").isFile) {
                "Run build.ps1 -AndroidOnly from the repository root to build the Rust library first."
            }
        }
    }
}
