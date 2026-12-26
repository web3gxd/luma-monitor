plugins {
    id("com.android.application") version "8.9.2"
}

android {
    namespace = "dev.luma.monitor"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.luma.monitor"
        minSdk = 28
        targetSdk = 35
        versionCode = 4
        versionName = "0.4"
    }

    sourceSets["main"].apply {
        java.srcDir("../shared")
        assets.srcDir("../web")
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    buildTypes {
        release {
            // Local test certificate, never publish this build.
            signingConfig = signingConfigs.getByName("debug")
        }
    }
}
