# Build LUMA Monitor

1. Install JDK 17, Visual Studio Build Tools with C++ and Windows SDK on Windows x64.
2. For Android, install SDK 35 and set `ANDROID_HOME`. For the native version, install Rust for MSVC x64, Android NDK 25.2.9519653 and the Rust target `aarch64-linux-android`.
3. Run `./build.ps1` from the project root in PowerShell 7. Use `./build.ps1 -WindowsOnly` for Windows alone.
4. Open `release/` to find the APK and Windows ZIP.

## Native preview · Windows x64 + Android ARM64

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

## Сборка

Из корня этого репозитория в PowerShell 7 на Windows x64. Нужны JDK 17 с jpackage в PATH, Visual Studio Build Tools с C++ и Windows SDK. Понадобится Rust MSVC x64 (проверено на 1.98.1). Для APK нужны Android SDK 35 с заданным ANDROID_HOME, NDK 25.2.9519653 и стандартная библиотека `rustup target add aarch64-linux-android`. Сборка с ядром предназначена для ARM64. При первой сборке Gradle скачает зависимости.

```powershell
./build.ps1
```

Флаг `-WindowsOnly` пропускает APK. В `release/` появятся приложение, переносимый архив `LUMA Monitor Windows.zip` и при полной сборке `LUMA Monitor.apk`. Предыдущая сборка остаётся в каталоге, который скрипт печатает при завершении. Тестовая подпись привязана к локальному компьютеру. Для обновления установленного приложения с сохранением данных используй тот же ключ. Не публикуй APK и ключ.

Чтобы собрать только Android с ядром, сначала запусти `./native/build.ps1`, затем `./gradlew -p android -PlumaNative=true assembleRelease lintDebug`. Для контрольной сборки без Rust убери `-PlumaNative=true`. APK появится в `android/build/outputs/apk/release/`.

[Фото](PHOTO.md) · [Замеры](PERFORMANCE.md) · [Источники](RESEARCH.md)
