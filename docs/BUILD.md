# Build LUMA Monitor

## 1.0 Native

Use a Windows x64 machine and PowerShell 7 from the repository root. The default build creates both native packages. Windows requires Visual Studio 2022 Build Tools with C++ and Windows SDK, and Rust for x86_64-pc-windows-msvc (tested with 1.98.1). Cargo compiles libusb from the locked vendored source. The program uses existing USB drivers.

For Android install JDK 17, Android SDK 35, NDK 25.2.9519653 and the ARM64 Rust target. Set `JAVA_HOME` and `ANDROID_HOME`. If the NDK is outside the SDK, set `ANDROID_NDK_ROOT`. Android uses the included Gradle wrapper. For `-Test` use Python 3.13 and the SDK build tools.

```powershell
rustup target add aarch64-linux-android
./build.ps1 -Test
```

- `release/1.0.0/` contains `LUMA Monitor/LUMA Monitor.exe`, the portable ZIP, ARM64 APK and `SHA256SUMS`. The archive includes the Lightroom plugin, the guide and dependency notices.
- `-WindowsOnly` skips Android and does not require Java. `-AndroidOnly` skips the desktop application. A partial build preserves the other platform's existing 1.0 package. Use a full build for a matched pair.
- `-Test` runs desktop CPU tests, Android lint and package checks for the selected platforms before replacing their releases. `-Offline` uses the local Cargo and Gradle caches after the initial build.
- The APK uses a **local test certificate**. Do not publish it or the signing key. Keep the same key to install over the same application ID. `dev.luma.monitor.nativeapp` is separate from previous versions.
- The production executable contains no QA interpreter or bridge. `-QA` builds an instrumented version in `build/one-apk/qa/` on Windows or `native/app/android/build/outputs/apk/debug/` on Android. QA never replaces the release folders. Use it only with trusted generated fixtures.

### Tests without a camera

The basic suite runs the core, GPU helpers, Sony, media, photo and application libraries. The integration checks need an actual DX12 or Vulkan adapter, Python with the dependencies below, FFmpeg and ffprobe on PATH, and a Chromium browser for synthetic Preview 7 WebM files. The tests use temporary folders, a hidden Windows application and simulated traffic. They do not operate Lightroom, a connected phone or a real Sony.

```powershell
./tests/check_native.ps1
python -m pip install -r tests/pixel-requirements.txt
python -m playwright install chromium
./build.ps1 -WindowsOnly -QA
./tests/check_native.ps1 -Integration -Packages
```

`-Packages` also requires a completed two-platform release. Add `-XmpCore <path-to-xmpcore-6.1.11.jar>` with JDK 17 on PATH for the optional Adobe metadata round trip. The plugin test uses a mock Lightroom SDK. For a second supported GPU backend, run `python -B tests/native_window.py --gpu vulkan`. See [measurements](PERFORMANCE.md) for the comparison setup.

### Android instrumentation

Build with `./build.ps1 -AndroidOnly -QA`. With an authorized, unlocked **test** device on the launcher, run `python -B tests/native_monitor.py --serial <adb-serial> --matrix layout reverse portrait tools media record rotation webm resume idle`. The script installs `dev.luma.monitor.nativeapp.qa`, resets only this temporary package between cases and removes it afterwards. It uses a loopback fixture over ADB reverse and generated files. Do not run during a real camera session. The release host and production data are separate.

## Preview 7

```powershell
.\build.ps1 -VulkanPreview
python -B tests/packages.py --release release/0.6.0-preview.7 --vulkan-preview
```

This opt-in build writes both packages under `release/0.6.0-preview.7`. The Android launcher reads **LUMA Vulkan**. Its ID is `dev.luma.monitor.vulkan`, so it keeps a separate pairing and settings. The normal app remains installed. The APK uses a local test certificate. Keep it local.

На ARM64 с Android 11 и новее доступен нативный видеовывод. На Windows в этом комплекте появляется app/viewfinder.exe. Чистый видеовывод для подключённой Sony открывается по кнопке с замком «Блокировка касаний». Для выхода нажми Escape, Tab или щёлкни в кадре. Просмотр фотографий остаётся в прежнем окне. Для сравнения нужны Python с psutil, Playwright, Pillow, установленный Chrome и IPv4 отдельного локального виртуального адаптера.

```powershell
python -B tests/native_desktop.py --bind <IPv4> --release release/0.6.0-preview.7
```

Для возврата открой обычный LUMA Monitor. Тесты, ограничения и способ сравнить оба пути на одном телефоне описаны в [native/README.md](../native/README.md).

## 0.5 · сборка для отката

Из корня этого репозитория в PowerShell 7 на Windows x64. Нужны JDK 17 с jpackage в PATH, Visual Studio Build Tools с C++ и Windows SDK. Понадобится Rust MSVC x64 (проверено на 1.98.1). Для APK нужны Android SDK 35 с заданным ANDROID_HOME, NDK 25.2.9519653 и стандартная библиотека `rustup target add aarch64-linux-android`. Сборка с ядром предназначена для ARM64. При первой сборке Gradle скачает зависимости.

```powershell
./build.ps1 -Legacy
```

Флаг `-WindowsOnly` пропускает APK. В `release/` появятся приложение, переносимый архив `LUMA Monitor Windows.zip` и при полной сборке `LUMA Monitor.apk`. Предыдущая сборка остаётся в каталоге, который скрипт печатает при завершении. Тестовая подпись привязана к локальному компьютеру. Для обновления установленного приложения с сохранением данных используй тот же ключ. Не публикуй APK и ключ.

Чтобы собрать только Android с ядром, сначала запусти `./native/build.ps1`, затем `./gradlew -p android -PlumaNative=true assembleRelease lintDebug`. Для контрольной сборки без Rust убери `-PlumaNative=true`. APK появится в `android/build/outputs/apk/release/`.

[Фото](PHOTO.md) · [Замеры](PERFORMANCE.md) · [Источники](RESEARCH.md)
