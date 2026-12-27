plugins {
    id("com.android.application") version "8.9.3"
}

dependencies {
    implementation("androidx.webkit:webkit:1.18.0")
}

android {
    namespace = "dev.luma.monitor"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.luma.monitor"
        minSdk = 28
        targetSdk = 35
        versionCode = 6
        versionName = "0.6.0"
    }

    sourceSets["main"].apply {
        java.srcDir("../shared")
        assets.srcDir("../web")
        if (providers.gradleProperty("lumaNative").orNull == "true") {
            val core = file("../build/native/jniLibs")
            require(core.resolve("arm64-v8a/libluma_core.so").isFile) { "Run native/build.ps1 first" }
            jniLibs.srcDir(core)
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
            // Local test certificate, never publish this build.
            signingConfig = signingConfigs.getByName("debug")
        }
    }
}
