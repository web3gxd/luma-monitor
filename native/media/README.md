# LUMA media

The Windows app and Android host use the same Rust `luma_media` crate. Recording
uses the ungraded preview. Keep LUTs, exposure warnings, focus peaking, grids
and menus in the display pass. The camera's internal REC command is independent.

## Host integration

Add `luma-media = { path = "../media" }` to the host. No codec executables,
browser runtime, network connection or Java installation are needed on Windows.
Windows uses WIC, Media Foundation and shared-mode WASAPI. A system decoder must
be available for the selected file. On open and seek the Windows player aligns
the first decoded PCM packet to the requested position. It trims earlier
samples and queues any initial gap as WASAPI silence, without allocating a
buffer for the gap. A synthetic delayed AAC marker checks this alignment
without opening audio devices.

Android uses AImageDecoder, Camera2,
MediaPlayer and an EGL input surface for MediaRecorder. For VP8/VP9 the
platform's [Matroska extractor](https://android.googlesource.com/platform/frameworks/av/+/refs/heads/main/media/module/extractors/mkv/MatroskaExtractor.cpp)
can return the preceding keyframe for a paused seek. MediaCodec decodes from
there to the requested presentation time. MediaPlayer handles the soundtrack
when present. For this decoder path the audio waits for the requested image
after a seek, corrects the video clock when drift exceeds 40 ms and stops
at video EOF even if the soundtrack is longer.

On Android, rotated MP4 tracks also use MediaCodec in raw-buffer mode. Android
can apply [track rotation](https://developer.android.com/reference/android/media/MediaFormat#KEY_ROTATION)
on a Surface. Requesting plain YUV with zero decoder rotation lets Rust rotate
the cropped frame once during conversion to RGBA. The camera sensor orientation
and display rotation only affect live camera input. Run `python -B tests/native_rotation.py`
to check the four synthetic fixtures against FFmpeg before testing a device.

* `Frame { width: u32, height: u32, rgba: Vec<u8> }` is tightly packed top-down
  RGBA8. `decode_image(bytes)` returns a Frame. `decode_into(bytes,w,h,dst)` writes
  to a caller-owned buffer. Keep using the live GPU upload path when CPU access
  is unnecessary.
* `Recorder::start(path,w,h,fps,mic)` creates a **new** MP4. Supply even dimensions
  and a rate from 1 to 120 fps supported by the device encoder. The path must
  point to a writable regular-file location. Route microphone access through an
  explicit user action. Silent mode never opens an audio capture client.
* `Recorder::start_limited(path,w,h,fps,mic,available)` accepts the remaining
  byte budget, typically `TAKE_LIMIT.saturating_sub(pending_bytes)`. Fewer
  than `MIN_TAKE_BYTES` (2 MiB) fail before touching a device or file. The
  default ceiling remains 256 MiB. The worker checks size once per second
  (four times per second in the last 2 MiB). Like Preview 7 the limit is soft
  so the last encoded samples and MP4 index stay intact.
* Call `push_frame(Arc::clone(&frame))` to share decoded pixels with the renderer.
  `push(&rgba)` copies into a pair of reusable slots when the caller can only
  lend a slice. Both calls return `Ok(false)` when the frame is early or both
  slots are in use. Continue displaying the latest frame without retrying a
  stale one. Frame timestamps follow capture time.
* Run start, finish, camera open, file open and export off the UI thread.
  `finished()` detects automatic stops. `finish(self)` waits for finalization and
  returns the file size. Stop on disconnect, backgrounding and source changes.
  The worker also stops after eight seconds without frames or on reaching
  the configured size. A successful first sample keeps the private output even after an
  error. Use `Player::open_paused(path)` before offering to save an interrupted
  take. It starts no playback, returning after decoding the first frame for
  `poll()`. Check the rest separately if full integrity is required. Dropping
  the recorder drains it. Abrupt process termination or power loss can
  interrupt container finalization.
* `Player::open(path)` starts playback. Use `poll()` for the latest frame,
  `playing()`, `set_playing(bool)`, `position()`, `duration()` and `seek(seconds)`.
  Pause on backgrounding. Continue polling after a paused seek until the new
  frame arrives. Drop the player on source changes. The worker creates a
  temporary seek index for live WebM recordings from Preview 7 Chromium
  and FFmpeg (`-live 1` with a padded SeekHead, Tags and finite clusters).
  The index preserves compressed packets and leaves the original untouched.
  Windows omits Lavf's optional video DefaultDuration in this copy so Media
  Foundation follows packet timestamps and retains all 30 fps. The
  scratch file is reclaimed by the OS even if the process exits abruptly.
  Windows uses a read-only delete-on-close handle. Android unlinks the empty
  file before writing and supplies a read-only FD. Indexing uses up to one
  clip's worth of temporary storage and estimates the last frame duration
  from the preceding timestamp interval. A missing codec or insufficient
  cache space can limit playback and seeking.
* On Android, `Player::open_fd_paused(OwnedFd)` accepts a complete, seekable
  read-only file from the document picker. It returns with a decoded frame
  ready for `poll()`. Call `set_playing(true)` only after accepting the open
  result in the foreground. Windows opens the source as an MF byte stream,
  preserving canonical paths and UTF-16 names.
* `Player` and `VideoInput` accept `set_wakeup(move || ...)` after opening.
  Post a short, nonblocking event tagged with the current source generation.
  The callback can run synchronously for an already pending frame or state
  change, or on the reader thread. One signal covers all updates until
  `poll()` acknowledges it. Read `playing()` after polling to detect EOF.
  A slower display can defer that poll to its next allowed update. Always
  poll once on resume if a wakeup was ignored while the UI was suspended.
* `set_max_fps(fps)` on either source limits conversion to RGBA. Pass the
  display budget (18, 25 or 30) or 0 to disable the limit, the default.
  The decoder and audio keep their own clocks. The worker uses consecutive
  source timestamps to select the last image expected before each display
  deadline. It resets on seeks, resume, rate changes and time jumps. Initial,
  scrub and final images bypass the budget. The surface player on Android
  also keeps a short tail so its last image survives a delayed EOF event.
  `conversion_counts()` returns the number converted and the number skipped
  by this limit since opening. Samples dropped earlier by the platform and
  frames superseded in the mailbox are outside these counters.
* On Windows `clock::Clock::new()` creates an optional interruptible
  deadline timer. Share it through `Arc` with a single waiter. A producer
  first sends its command through the usual channel, then calls `wake()`.
  The waiter drains all messages and checks its deadline before calling
  `wait_timeout(duration)`. Signals coalesce and persist across the gap
  between checking the queue and waiting. An unsupported system returns
  `None` at construction, so keep the regular receive timeout as a fallback.
  The clock has no periodic tick and leaves system timer resolution alone.
* `VideoInput::list()` returns stable platform IDs and display names. Only
  `VideoInput::open(&selected.id)` activates a camera. Use `poll()` while live.
  On Freeze or backgrounding call `set_paused(true)` and stop polling. Keep
  the last displayed texture in the renderer. The worker discards queued and
  in-flight samples, closes the selected device and sleeps until signalled.
  Call `set_paused(false)` when foregrounded and unfrozen to reopen the same
  ID and restart polling. A missing device surfaces as an error from `poll()`.
  Drop the input on disconnect. An Android external camera must be exposed
  by the vendor's Camera2 implementation. Built-in Camera2 inputs follow
  180° display changes while active. To switch between landscape and portrait,
  stop recording and reopen the input so its dimensions can change.
* `save_jpeg(path,w,h,rgba)` exports a JPEG at quality 98. `copy_take(src,dst)`
  streams an encoded take unchanged. Neither replaces an existing path.
  Use the host's document picker or MediaStore to publish private Android
  outputs. Keep the private copy and retry action if publication fails.

## Android

Target arm64, API 30 or higher. Include only `native/media/platform` as a Java
source root. Use `NativeMedia.init(this)` once from the Activity. In a Java-called
JNI method run `luma_media::init_android(env)?` before using any media workers.
The global reference caches the application class, and the Java side keeps
only the application context. Each session releases its own platform handles.

Keep the JNI entry points of the host and the following class in the R8 rules.

```proguard
-keep class dev.luma.monitor.NativeMedia { *; }
```

Declare `CAMERA` and `RECORD_AUDIO` in the app manifest. Ask for each permission
only on demand. The QA package below needs neither.

With an Android `AssetFileDescriptor`, verify the grant covers the whole
regular file, starting at offset zero. Check the known file size and that
the descriptor supports seeking. Inside the JNI callback duplicate the
borrowed FD with `try_clone_to_owned()` before Java closes the original.
Move this duplicate into the open task. The worker keeps it until playback
ends. The decoder uses the descriptor directly except for the recognized
live WebM files, which require a temporary indexed copy. A pipe, an unknown size
or a range within a larger file needs a bounded copy from the granted input
stream to private cache. Never expose a raw FD as a path or reinterpret a
content URI as a filename.

## Checks

From the monitor repository root with Rust on PATH, run the following.

```powershell
cargo test --locked --release --manifest-path native/media/Cargo.toml
cargo clippy --locked --all-targets --manifest-path native/media/Cargo.toml -- -D warnings
.\.venv\Scripts\python.exe native/media/qa/compare.py
.\native\media\qa\Run.ps1 -Preview7
```

The optional comparison uses Playwright Chromium, Pillow, a local checkout
containing `6676e74` and ffprobe for independent frame counts. It exercises
Preview 7's original browser handler with generated silent 1280×720 charts.
The tools are for QA only. Output stays under `build/media-native-*`.

The last command builds an isolated, test-only APK with an ephemeral key.
Pass `-Serial <adb-device>` to install, run headless instrumentation and
uninstall **dev.luma.monitor.mediaqa** only. The script refuses to replace
an existing package with that ID. It uses SDK / Build Tools 35, JDK 17,
the NDK and the ARM64 Rust standard library. The Windows test generates the
H.264 + 48 kHz mono AAC fixture from silent PCM without a microphone. The
optional `-Preview7` flag includes two freshly generated Chromium WebMs, one
with a silent Opus track from a synthetic MediaStream destination.
No real camera, microphone, shared photos, display capture or system settings
are used. CPU time refers only to the instrumentation process, excluding the
system media service and GPU.

## Windows comparison, 2026-12-28 UTC

Three 3-second runs requested 90 silent frames each from both implementations.
The pattern changes color halfway through and moves a white stripe each frame.
The table gives medians. ffprobe independently counted frames. Native opened
all six results and an additional silent Opus WebM in paused mode and checked
pixel colors after seeking forward and backward.

| Metric | Preview 7 Chromium VP8 | Native H.264 |
|---|---:|---:|
| Frames per take | 89 | 90 |
| File bytes | 27,695 | 26,496 |
| Time in start call | 1.7 ms | 733.7 ms |
| Time from stop to completion | 13.1 ms | 104.3 ms |

The browser start call submits work asynchronously. Native start waits for
encoder setup, so the host must continue rendering on its own thread. The
median Native submission times were 352 μs for copied frames and 19 μs for
shared frames. These are queue costs. Neither the file sizes of this simple
chart nor the call timings predict visual quality or start-to-first-packet
latency for a camera.

## Windows relay, 2026-12-28 UTC

The optional relay check feeds a silent 10 s, 1024×576, 30 fps H.264 file
from the native player into the native recorder. The last displayed frame
is retained by reference. This measures delivery and recording, excluding
the camera, GPU preview, scopes and window manager. Use fresh output names.
FFmpeg and ffprobe are optional QA tools only.

```powershell
$dir = New-Item -ItemType Directory -Path "build/media-native-relay-$([guid]::NewGuid())"
ffmpeg -v error -f lavfi -i testsrc2=size=1024x576:rate=30 -t 10 -an -c:v libx264 "$dir/in.mp4"
cargo run --locked --release --manifest-path native/media/Cargo.toml --example media_relay -- "$dir/in.mp4" "$dir/event.mp4"
cargo run --locked --release --manifest-path native/media/Cargo.toml --example media_relay -- "$dir/in.mp4" "$dir/timer.mp4" --timer
ffprobe -v error -show_entries stream=duration,avg_frame_rate,nb_frames "$dir/event.mp4"
```

In the original Windows run on a 300-frame synthetic clip, event delivery
with a 30 fps budget and the default condition variable had a 41.71 ms p95
frame interval. With the local interruptible timer, two runs delivered and
encoded 300 of 300 frames with p95 intervals of 36.42 and 35.99 ms. ffprobe
counted 300 frames in both MP4s, each about 10.002 s long. These are sample
timings under concurrent desktop load. The `--timer` option compares fixed
consumer polling with event delivery using the same current decoder clock.

## Conversion limit, Windows, 2026-12-28 UTC

The optional pacing check opens a silent 60 fps fixture paused, consumes on
wakeup, verifies EOF and seeks backwards while still paused. Compare the same
source in alternating order. Run under the same power mode and system load.

```powershell
$dir = New-Item -ItemType Directory -Path "build/media-native-pacing-$([guid]::NewGuid())"
ffmpeg -v error -f lavfi -i testsrc2=size=1024x576:rate=60 -t 4 -an -c:v libx264 -preset ultrafast -threads 1 -pix_fmt yuv420p -n "$dir/in.mp4"
cargo run --locked --release --manifest-path native/media/Cargo.toml --example media_pacing -- "$dir/in.mp4" 0 18 18 0 18 0 0 18 25 30
```

In this sample the uncapped player converted 240 frames and the 18 fps player
converted 74 on all four passes each. The single 25 and 30 fps passes converted
102 and 121. Median process CPU time was 1102 ms uncapped and 946 ms at 18 fps.
The ranges overlapped (813–1250 and 829–1078 ms) under concurrent desktop
load. The result measures decoder work in this process only. GPU, UI, camera,
recording, system media services and phone energy use require separate tests.

## Physical-device sample, 2026-12-28 UTC

The Pixel 9 headless instrumentation run used 1280×720 synthetic patterns.
This tests the media path in isolation, excluding the monitor UI and camera.

| Operation | Measured result |
|---|---|
| YUV420 to RGBA8, scalar / NEON | 5.85 / 2.09 ms median, 48 exact output comparisons |
| JPEG decode into existing RGBA storage | 1.89 ms mean across 30 calls |
| Submit copied / shared recording frame | 1327 / 45 μs median |
| MP4 capture at 30 fps | 66 of 66 frames accepted, 223 ms setup, 392 ms finish |
| MP4 playback after seeking | 61 delivered frames in 2028 ms |
| Preview 7 VP8, silent / with silent Opus | 80 frames in 2739 / 2744 ms after seeking to 250 ms |

Both WebM clips passed color checks at 2.4 s, 0.25 s, the last frame and
the first frame. The test also read a Windows-produced H.264 + AAC MP4,
replayed a local take, exported without overwriting and reopened an interrupted
1024×576 recording. The dedicated `open_paused` recovery and `open_fd_paused`
document paths were added after this device run. The updated test exercises
them on the next run.
No microphone signal, physical camera input, audible lip sync, GPU power or
battery consumption was measured. Device clocks and scheduling affect timings.
