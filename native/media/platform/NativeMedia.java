package dev.luma.monitor;

import android.Manifest;
import android.content.Context;
import android.content.pm.PackageManager;
import android.graphics.ImageFormat;
import android.graphics.Rect;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.hardware.display.DisplayManager;
import android.media.Image;
import android.media.ImageReader;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaExtractor;
import android.media.MediaFormat;
import android.media.MediaPlayer;
import android.media.MediaRecorder;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.ParcelFileDescriptor;
import android.util.Size;
import android.view.Display;
import android.view.Surface;

import java.io.FileDescriptor;
import java.io.FileInputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.Collections;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * Platform handles only. The Rust worker owns each instance via one global ref.
 * Files are private paths or read-only descriptors supplied by the UI. No
 * permission prompts, URLs, device probing or fallback to a default camera.
 */
@SuppressWarnings({"unused", "deprecation"})
public final class NativeMedia implements AutoCloseable {
    private static volatile Context app;

    public static void init(Context context) {
        app = context.getApplicationContext();
    }

    static String cacheDir() { return app.getCacheDir().getAbsolutePath(); }

    private MediaRecorder recorder;
    private Surface encoderSurface;
    private MediaPlayer player;
    private RawVideo raw;
    private CameraDevice camera;
    private CameraCaptureSession session;
    private Runnable stopRotation;
    private HandlerThread callbacks;
    private Handler handler;
    private ImageReader reader;
    private Image frame;
    private volatile String error;
    private volatile boolean closed, ended, seeking;
    private final Object signal = new Object();
    private boolean available;
    private long seekDeadline;

    // Per-frame read-only views. The Rust worker borrows these only from mapFrame()
    // until releaseFrame(). No pixel arrays are allocated on the Java heap.
    private ByteBuffer y, u, v;
    private int width, height, yStride, uvStride, uvStep, dataSpace;
    private volatile int rotation;

    private NativeMedia() {}

    static NativeMedia record(String path, int w, int h, int fps, boolean mic) throws Exception {
        NativeMedia instance = new NativeMedia();
        try {
            if (mic && app.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED)
                throw new SecurityException("Нет разрешения на микрофон");
            MediaRecorder r = instance.recorder = Build.VERSION.SDK_INT >= 31 ?
                    new MediaRecorder(app) : new MediaRecorder();
            r.setOnErrorListener((unused, what, extra) -> instance.error = "Кодер остановился · " + what + "/" + extra);
            if (mic) r.setAudioSource(MediaRecorder.AudioSource.MIC);
            r.setVideoSource(MediaRecorder.VideoSource.SURFACE);
            r.setOutputFormat(MediaRecorder.OutputFormat.MPEG_4);
            r.setVideoSize(w, h);
            r.setVideoFrameRate(fps);
            r.setVideoEncodingBitRate(6_500_000);
            r.setVideoEncoder(MediaRecorder.VideoEncoder.H264);
            if (mic) {
                r.setAudioChannels(1);
                r.setAudioSamplingRate(48000);
                r.setAudioEncodingBitRate(96000);
                r.setAudioEncoder(MediaRecorder.AudioEncoder.AAC);
            }
            r.setOutputFile(path);
            r.prepare();
            instance.encoderSurface = r.getSurface();
            return instance;
        } catch (Exception e) {
            instance.close();
            throw e;
        }
    }

    void start() { recorder.start(); }
    void finish() { recorder.stop(); }

    void check() throws IOException {
        if (error != null) throw new IOException(error);
    }

    private static void validateSize(int w, int h) throws IOException {
        if (w <= 0 || h <= 0 || w > 8192 || h > 8192 || (long) w * h > 35_000_000L)
            throw new IOException("Недопустимый размер видео");
    }

    private void reader(int w, int h) throws IOException {
        validateSize(w,h);
        callbacks = new HandlerThread("luma-media-callback");
        callbacks.start();
        handler = new Handler(callbacks.getLooper());
        reader = ImageReader.newInstance(w, h, ImageFormat.YUV_420_888, 3);
        reader.setOnImageAvailableListener(unused -> {
            synchronized (signal) {
                available = true;
                signal.notifyAll();
            }
        }, handler);
    }

    static NativeMedia player(String path) throws Exception {
        try (FileInputStream file = new FileInputStream(path)) {
            return openPlayer(file.getFD());
        }
    }

    static NativeMedia playerFd(int fd) throws Exception {
        // fromFd duplicates the borrowed handle. The Rust worker retains its
        // own descriptor until both the extractor and player have closed.
        try (ParcelFileDescriptor file = ParcelFileDescriptor.fromFd(fd)) {
            return openPlayer(file.getFileDescriptor());
        }
    }

    private static NativeMedia openPlayer(FileDescriptor fd) throws Exception {
        NativeMedia instance = new NativeMedia();
        try {
            // Choose the CPU-readable output before prepare. A decoder selected
            // without a surface may refuse to switch to ImageReader afterwards.
            MediaExtractor streams = new MediaExtractor();
            try {
                streams.setDataSource(fd);
                boolean audio = false;
                for (int i = 0; i < streams.getTrackCount(); i++) {
                    MediaFormat format = streams.getTrackFormat(i);
                    String mime = format.getString(MediaFormat.KEY_MIME);
                    if (mime != null && mime.startsWith("audio/")) audio = true;
                    if (mime == null || !mime.startsWith("video/")) continue;
                    if (instance.reader != null || instance.raw != null) continue;
                    int w = format.getInteger(MediaFormat.KEY_WIDTH);
                    int h = format.getInteger(MediaFormat.KEY_HEIGHT);
                    // Surface decoders can apply the track transform. Request unrotated
                    // planes instead, then rotate the cropped pixels once in Rust.
                    instance.rotation = Math.floorMod(format.getInteger(MediaFormat.KEY_ROTATION, 0), 360);
                    if (instance.rotation != 0 || MediaFormat.MIMETYPE_VIDEO_VP8.equals(mime)
                            || MediaFormat.MIMETYPE_VIDEO_VP9.equals(mime)) {
                        validateSize(w,h);
                        format.setInteger(MediaFormat.KEY_ROTATION, 0);
                        instance.raw = instance.new RawVideo(streams, i, format, mime);
                    } else instance.reader(w, h);
                }
                if (instance.raw != null && !audio) return instance;
                if (instance.reader == null && instance.raw == null) throw new IOException("Видео не найдено");
            } finally { if (instance.raw == null) streams.release(); }
            MediaPlayer p = instance.player = new MediaPlayer();
            p.setOnErrorListener((unused, what, extra) -> {
                instance.error = "Плеер остановился · " + what + "/" + extra;
                return true;
            });
            p.setOnCompletionListener(unused -> {
                if (instance.raw == null) instance.ended = true;
                else instance.raw.audioDone = true;
            });
            p.setOnSeekCompleteListener(unused -> instance.seeking = false);
            p.setDataSource(fd);
            if (instance.reader != null) p.setSurface(instance.reader.getSurface());
            p.prepare();
            return instance;
        } catch (Exception e) {
            instance.close();
            throw e;
        }
    }

    int duration() { return raw != null ? raw.duration : Math.max(0, player.getDuration()); }
    int position() { return ended ? duration() : raw != null ? (int) (raw.position() / 1000) : Math.max(0, player.getCurrentPosition()); }

    void play(boolean playing) {
        if (raw != null) {
            raw.play(playing);
            return;
        }
        if (playing) {
            ended = false;
            player.start();
        } else if (player.isPlaying()) {
            player.pause();
        }
    }

    void seek(long ms) {
        ended = false;
        long requestedMs = Math.min(ms, Math.max(0, duration() - 1));
        if (raw != null) {
            raw.seek(requestedMs);
            return;
        }
        seeking = true;
        seekDeadline = System.nanoTime() + 2_000_000_000L;
        try (Image stale = reader.acquireLatestImage()) {
            player.seekTo(requestedMs, MediaPlayer.SEEK_CLOSEST);
        }
    }

    // Android's Matroska extractor maps SEEK_CLOSEST to the preceding video
    // keyframe. Older Preview 7 takes can have just one in the entire clip.
    // Feed the system decoder from that keyframe up to the requested PTS.
    private final class RawVideo {
        final MediaExtractor source;
        final MediaCodec codec;
        final MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        final int duration;
        private int pending = -1;
        private long offset, start, lastPts = -1, drainDeadline, syncAt;
        private boolean running, scrub = true, drained, finalSample, audioStarted;
        private volatile boolean audioDone;

        RawVideo(MediaExtractor source, int index, MediaFormat format, String mime) throws IOException {
            this.source = source;
            source.selectTrack(index);
            duration = (int) Math.max(0, format.getLong(MediaFormat.KEY_DURATION, 0) / 1000);
            format.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible);
            codec = MediaCodec.createDecoderByType(mime);
            try {
                codec.configure(format, null, null, 0);
                codec.start();
            } catch (RuntimeException e) {
                codec.release();
                throw e;
            }
        }

        long position() {
            if (!running || scrub) return offset;
            long now = System.nanoTime();
            long local = offset + (now - start) / 1000;
            // Correct decoder drift against the soundtrack without an IPC on every frame.
            if (audioStarted && !audioDone && now >= syncAt) {
                syncAt = now + 500_000_000L;
                if (player.isPlaying()) {
                    long audio = player.getCurrentPosition() * 1000L;
                    if (Math.abs(audio - local) > 40_000) {
                        start = now;
                        offset = audio;
                        return audio;
                    }
                }
            }
            return local;
        }

        private void syncAudio() {
            boolean play = running && !scrub && !ended && !audioDone;
            if (player == null || play == audioStarted) return;
            if (play) {
                player.start();
                syncAt = System.nanoTime() + 250_000_000L;
            } else if (!audioDone) {
                player.pause();
            }
            audioStarted = play;
        }

        private void end() {
            running = false;
            ended = true;
            syncAudio();
        }

        void play(boolean play) {
            offset = position();
            start = System.nanoTime();
            running = play;
            if (play && drained) drainDeadline = start + 3_000_000_000L;
            if (play) ended = false;
            syncAudio();
        }

        void seek(long ms) {
            // Keep the soundtrack paused while decoding from the previous sync sample.
            scrub = true;
            syncAudio();
            audioDone = false;
            if (player != null) player.seekTo(ms, MediaPlayer.SEEK_CLOSEST);
            release();
            // Flushing immediately after start can discard the AVC/HEVC codec configuration.
            if (lastPts >= 0) codec.flush();
            offset = ms * 1000;
            source.seekTo(offset, MediaExtractor.SEEK_TO_PREVIOUS_SYNC);
            lastPts = -1;
            drained = finalSample = false;
        }

        private void feed() throws IOException {
            if (drained) {
                if (System.nanoTime() > drainDeadline) throw new IOException("Не удалось завершить видео");
                return;
            }
            int i = codec.dequeueInputBuffer(0);
            if (i < 0) return;
            ByteBuffer input = codec.getInputBuffer(i);
            int n = source.readSampleData(input, 0);
            if (n < 0) {
                drained = true;
                drainDeadline = System.nanoTime() + 3_000_000_000L;
                codec.queueInputBuffer(i, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM);
            } else {
                long pts = source.getSampleTime();
                codec.queueInputBuffer(i, 0, n, pts, 0);
                // With B-frames the last packet need not contain the last displayed frame.
                lastPts = Math.max(lastPts, pts);
                finalSample = !source.advance();
            }
        }

        Image take(int timeoutMs) throws Exception {
            long deadline = System.nanoTime() + timeoutMs * 1_000_000L;
            while (System.nanoTime() < deadline && (scrub || running)) {
                if (pending < 0) {
                    feed();
                    pending = codec.dequeueOutputBuffer(info, 1500);
                    if (pending < 0) continue;
                    if (info.size == 0) {
                        release();
                        if ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) == 0) continue;
                        end();
                        return null;
                    }
                }
                if (scrub) {
                    if (info.presentationTimeUs < offset && !(finalSample && info.presentationTimeUs == lastPts)) {
                        release();
                        continue;
                    }
                    scrub = false;
                    start = System.nanoTime();
                } else {
                    long delay = info.presentationTimeUs - position();
                    if (delay > 0) {
                        long wait = Math.min(delay * 1000, deadline - System.nanoTime());
                        if (wait > 0) TimeUnit.NANOSECONDS.sleep(wait);
                        continue;
                    }
                }
                Image image = codec.getOutputImage(pending);
                if (image == null) throw new IOException("Нет кадра видео");
                if ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) {
                    end();
                } else syncAudio();
                return image;
            }
            return null;
        }

        void release() {
            if (pending >= 0) codec.releaseOutputBuffer(pending, false);
            if (drained) drainDeadline = System.nanoTime() + 3_000_000_000L;
            pending = -1;
        }

        void close() {
            codec.release();
            source.release();
        }
    }

    static String[] devices() throws Exception {
        CameraManager manager = app.getSystemService(CameraManager.class);
        ArrayList<String> rows = new ArrayList<>();
        for (String id : manager.getCameraIdList()) {
            CameraCharacteristics caps = manager.getCameraCharacteristics(id);
            StreamConfigurationMap map = caps.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
            if (map == null || map.getOutputSizes(ImageFormat.YUV_420_888) == null) continue;
            Integer lens = caps.get(CameraCharacteristics.LENS_FACING);
            String name = lens == null ? "Камера" :
                    lens == CameraCharacteristics.LENS_FACING_EXTERNAL ? "USB" :
                    lens == CameraCharacteristics.LENS_FACING_FRONT ? "Фронтальная" : "Основная";
            rows.add(id);
            rows.add(name + " · " + id);
        }
        return rows.toArray(new String[0]);
    }

    static NativeMedia camera(String id) throws Exception {
        NativeMedia instance = new NativeMedia();
        try {
            instance.openCamera(id);
            return instance;
        } catch (Exception e) {
            instance.close();
            throw e;
        }
    }

    private void watchRotation(int sensor, boolean front) {
        DisplayManager displays = app.getSystemService(DisplayManager.class);
        Display display = displays == null ? null : displays.getDisplay(Display.DEFAULT_DISPLAY);
        if (display == null) { rotation = sensor; return; }
        int initial = display.getRotation();
        int base = Math.floorMod(sensor + (front ? 90 : -90) * initial, 360);
        rotation = base;
        var listener = new DisplayManager.DisplayListener() {
            @Override public void onDisplayAdded(int id) {}
            @Override public void onDisplayRemoved(int id) {}
            @Override public void onDisplayChanged(int id) {
                if (closed || id != Display.DEFAULT_DISPLAY) return;
                // Half-turns can leave the surface size unchanged. Keep this
                // session's dimensions fixed for an active preview recorder.
                int turns = (display.getRotation() - initial) & 3;
                if ((turns & 1) == 0) rotation = (base + turns * 90) % 360;
            }
        };
        displays.registerDisplayListener(listener, handler);
        stopRotation = () -> displays.unregisterDisplayListener(listener);
        listener.onDisplayChanged(Display.DEFAULT_DISPLAY);
    }

    private void openCamera(String id) throws Exception {
        if (app.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED)
            throw new SecurityException("Нет разрешения на камеру");
        CameraManager manager = app.getSystemService(CameraManager.class);
        CameraCharacteristics caps = manager.getCameraCharacteristics(id);
        StreamConfigurationMap map = caps.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
        Size[] sizes = map == null ? null : map.getOutputSizes(ImageFormat.YUV_420_888);
        if (sizes == null || sizes.length == 0) throw new IOException("Нет видеорежима YUV");
        Size size = Collections.min(java.util.Arrays.asList(sizes), java.util.Comparator.comparingInt(
                s -> Math.abs(s.getWidth() - 1280) + Math.abs(s.getHeight() - 720)));
        Integer angle = caps.get(CameraCharacteristics.SENSOR_ORIENTATION);
        Integer lens = caps.get(CameraCharacteristics.LENS_FACING);
        reader(size.getWidth(), size.getHeight());
        if (angle != null && lens != null && lens != CameraCharacteristics.LENS_FACING_EXTERNAL) {
            watchRotation(angle, lens == CameraCharacteristics.LENS_FACING_FRONT);
        }
        Surface surface = reader.getSurface();
        CountDownLatch ready = new CountDownLatch(1);
        manager.openCamera(id, new CameraDevice.StateCallback() {
            @Override public void onOpened(CameraDevice device) {
                synchronized (NativeMedia.this) {
                    if (closed) { device.close(); return; }
                    camera = device;
                    try {
                        device.createCaptureSession(Collections.singletonList(surface), new CameraCaptureSession.StateCallback() {
                            @Override public void onConfigured(CameraCaptureSession stream) {
                                synchronized (NativeMedia.this) {
                                    if (closed) { stream.close(); return; }
                                    session = stream;
                                    try {
                                        var request = device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
                                        request.addTarget(surface);
                                        stream.setRepeatingRequest(request.build(), null, handler);
                                    } catch (Exception e) { error = e.toString(); }
                                    ready.countDown();
                                }
                            }
                            @Override public void onConfigureFailed(CameraCaptureSession stream) {
                                error = "Камера не поддерживает запрошенный режим";
                                stream.close();
                                ready.countDown();
                            }
                        }, handler);
                    } catch (Exception e) {
                        error = e.toString();
                        ready.countDown();
                    }
                }
            }
            @Override public void onDisconnected(CameraDevice device) {
                error = "Видеовход отключён";
                device.close();
                ready.countDown();
            }
            @Override public void onError(CameraDevice device, int code) {
                error = "Ошибка камеры · " + code;
                device.close();
                ready.countDown();
            }
        }, handler);
        if (!ready.await(6, TimeUnit.SECONDS)) throw new IOException("Нет ответа видеовхода");
        check();
    }

    // Media timestamp in microseconds, -1 if unavailable, -2 for a terminal frame.
    long acquire(int timeoutMs) throws Exception {
        check();
        if (raw != null) {
            frame = raw.take(timeoutMs);
        } else {
            synchronized (signal) {
                if (!available && !ended && timeoutMs > 0) signal.wait(timeoutMs);
                available = false;
            }
            check();
            if (seeking && System.nanoTime() < seekDeadline) return -1;
            seeking = false;
            frame = reader.acquireLatestImage();
        }
        if (frame == null) return -1;
        if (ended || raw != null && raw.finalSample && raw.info.presentationTimeUs == raw.lastPts) return -2;
        return Math.max(0L, raw == null ? frame.getTimestamp() / 1000 : raw.info.presentationTimeUs);
    }

    void mapFrame() {
        Rect crop = frame.getCropRect();
        width = crop.width();
        height = crop.height();
        dataSpace = Build.VERSION.SDK_INT >= 33 ? frame.getDataSpace() : 0;
        Image.Plane[] planes = frame.getPlanes();
        yStride = planes[0].getRowStride();
        uvStride = planes[1].getRowStride();
        uvStep = planes[1].getPixelStride();
        y = slice(planes[0], crop.left, crop.top);
        u = slice(planes[1], crop.left / 2, crop.top / 2);
        v = slice(planes[2], crop.left / 2, crop.top / 2);
    }

    private static ByteBuffer slice(Image.Plane plane, int left, int top) {
        ByteBuffer data = plane.getBuffer();
        if (left == 0 && top == 0 && data.position() == 0 && data.capacity() == data.limit()) return data;
        data.position(data.position() + left * plane.getPixelStride() + top * plane.getRowStride());
        return data.slice();
    }

    void releaseFrame() {
        y = u = v = null;
        if (frame != null) {
            frame.close();
            if (raw != null) raw.release();
        }
        frame = null;
    }

    @Override public synchronized void close() {
        if (closed) return;
        closed = true;
        if (stopRotation != null) stopRotation.run();
        releaseFrame();
        if (raw != null) raw.close();
        if (player != null) player.release();
        if (recorder != null) recorder.release();
        if (encoderSurface != null) encoderSurface.release();
        if (session != null) session.close();
        if (camera != null) camera.close();
        if (reader != null) reader.close();
        if (callbacks != null) callbacks.quitSafely();
    }
}
