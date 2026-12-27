plugins {
    id("com.android.application") version "8.9.3"
}

android {
    namespace = "dev.luma.monitor"
    compileSdk = 35
    defaultConfig {
        applicationId = "dev.luma.monitor.surfaceqa"
        minSdk = 34
        targetSdk = 35
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}
