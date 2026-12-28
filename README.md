<img src="web/mark.svg" alt="" width="58">

# LUMA Monitor 1.0 Native

**Use your Android phone or Windows PC as a monitor for the original Sony ZV-E10.** Check focus and exposure live. On Windows, shoot straight to your computer and rate photos for Lightroom.

Android 11+ · ARM64 · Vulkan &nbsp; / &nbsp; Windows x64 · DirectX 12 or Vulkan

[Русский](README.ru.md) · [Build and test](docs/BUILD.md) · [Guide in Russian](docs/NATIVE.md) · [Benchmarks](docs/PERFORMANCE.md)

This branch uses one Rust monitor and interface on both platforms. Windows runs as a standalone executable. Android uses a SurfaceView, system codecs and a small platform bridge. The app opens offline with a demo image. The screenshots use that public image and simulated camera data.

**Hardware check in progress.** The current USB adapters still need a session with the physical camera. Check the first preview, card copy and destination before shooting. Keep [Preview 7](docs/BUILD.md#preview-7) available for rollback.

## Connect your camera

1. After building, install the APK or unzip the Windows folder and run **LUMA Monitor.exe**. Demo mode opens automatically.
2. On the camera, turn off smartphone control. Enable **PC Remote** and choose USB or Wi-Fi.
3. Connect a USB data cable or join the camera’s Wi-Fi network. Tap **SONY** on Android or **Подключить Sony** on Windows and select the same connection.

![Android monitor with a live waveform](docs/android.jpg)

Use focus peaking to check sharpness and the waveform to check exposure. Preview S-Log2 with a LUT without changing the recording.

## Review photos on Windows

Open **Фото** and choose your folder. Check focus at **1:1**, press **P** to keep a photo or **X** to reject it, and use **1–5** for stars. Press **Ctrl+S** to save marks for ARWs in XMP. Apply flags to imported RAW files with the included **LUMA Selection** plugin.

![Windows photo review with histogram and star ratings](docs/windows.jpg)

[GPLv3](LICENSE) · [Credits](docs/CREDITS.md)
