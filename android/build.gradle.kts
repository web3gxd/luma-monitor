plugins {
    id("com.android.application") version "8.9.3"
}

dependencies {
    implementation("androidx.webkit:webkit:1.18.0")
}

android {
    namespace = "dev.luma.monitor"
    compileSdk = 35

    val surface = providers.gradleProperty("lumaSurface").orNull == "true"
    buildFeatures { buildConfig = true }
    defaultConfig {
        buildConfigField("boolean", "SURFACE", surface.toString())
        applicationId = "dev.luma.monitor"
        val preview = providers.gradleProperty("lumaPreview").orNull == "true"
        if (preview) {
            require(surface)
            applicationIdSuffix = ".vulkan"
            versionNameSuffix = "-preview.7"
        }
        manifestPlaceholders["appLabel"] = if (preview) "LUMA Vulkan" else "LUMA Monitor"
        minSdk = 28
        targetSdk = 35
        versionCode = if (preview) 7 else 6
        versionName = "0.6.0"
    }

    sourceSets["main"].apply {
        java.srcDir("../shared")
        java.srcDir("../native/gpu/examples/android")
        if (surface) {
            require(providers.gradleProperty("lumaNative").orNull == "true")
            val libs = file("../build/surface/jniLibs")
            require(libs.resolve("arm64-v8a/libandroid_surface.so").isFile) { "Build -Gpu -SurfaceProbe -CompactSurface first" }
            jniLibs.srcDir(libs)
        }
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
