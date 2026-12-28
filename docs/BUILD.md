# Build LUMA Monitor

Run `./build.ps1` from the project root in PowerShell 7 on Windows x64. The output goes to `release/`.

## Сборка

Из корня этого репозитория в PowerShell 7 на Windows x64. Нужны JDK 17 с jpackage в PATH, Visual Studio Build Tools с C++ и Windows SDK. Для APK нужен Android SDK 35 с заданным ANDROID_HOME. При первой сборке Gradle скачает зависимости.

```powershell
./build.ps1
```

Флаг `-WindowsOnly` пропускает APK. В `release/` появятся приложение, переносимый архив `LUMA Monitor Windows.zip` и при полной сборке `LUMA Monitor.apk`. Предыдущая сборка остаётся в каталоге, который скрипт печатает при завершении. Тестовая подпись привязана к локальному компьютеру. Для обновления установленного приложения с сохранением данных используй тот же ключ. Не публикуй APK и ключ.

Для сборки только Android с JDK 17 и Android SDK можно выполнить `./gradlew -p android assembleRelease lintDebug`. APK появится в `android/build/outputs/apk/release/`.

[Фото](PHOTO.md) · [Замеры](PERFORMANCE.md) · [Источники](RESEARCH.md)
