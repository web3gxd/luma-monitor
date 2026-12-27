package dev.luma.monitor;

import android.app.Instrumentation;
import android.app.Presentation;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.PixelFormat;
import android.graphics.Typeface;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.Image;
import android.media.ImageReader;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.view.Display;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.webkit.JavascriptInterface;
import android.webkit.WebView;
import android.widget.FrameLayout;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import static dev.luma.monitor.NativeDisplay.*;

/** Exercises only the private, non-mirrored display created by this test APK. */
public final class DisplayTrial extends Instrumentation {
    private static final int WIDTH = 1024, HEIGHT = 576;
    private final Object lock = new Object();
    private final AtomicInteger arrivals = new AtomicInteger();
    private final long[] received = new long[4096];
    private final CountDownLatch webReady = new CountDownLatch(1);
    private final CountDownLatch webDone = new CountDownLatch(1);
    private volatile String problem;
    private volatile boolean hasPicture;
    private volatile int submitted, charts;
    private boolean wave;
    private String mode;
    private int frames;
    private Presentation window;
    private FrameLayout content;
    private WebView web;
    private VirtualDisplay display;
    private ImageReader sink;
    private Surface source;

    @Override public void onCreate(Bundle args) {
        super.onCreate(args);
        mode = args.getString("mode", "native");
        frames = Integer.parseInt(args.getString("frames", "60"));
        wave = mode.endsWith("-wave");
        start();
    }

    private static void check(boolean okay, String message) {
        if (!okay) throw new AssertionError(message);
    }

    private byte[] asset(String file) throws Exception {
        try (InputStream stream = getTargetContext().getAssets().open(file)) {
            return stream.readAllBytes();
        }
    }

    private void open() {
        Context context = getTargetContext();
        sink = ImageReader.newInstance(WIDTH, HEIGHT, PixelFormat.RGBA_8888, 3);
        sink.setOnImageAvailableListener(reader -> {
            try (Image image = reader.acquireLatestImage()) {
                if (image == null) return;
                int n = arrivals.get();
                if (n < received.length) received[n] = SystemClock.elapsedRealtimeNanos();
                arrivals.incrementAndGet();
                // Only sample the test's own virtual display. Never copy a system screen.
                if (!hasPicture) {
                    Image.Plane plane = image.getPlanes()[0];
                    ByteBuffer pixels = plane.getBuffer();
                    int low = 255, high = 0;
                    for (int y = 50; y < HEIGHT; y += 80) {
                        for (int x = 70; x < WIDTH; x += 87) {
                            int p = pixels.get(y * plane.getRowStride() + x * 4 + 1) & 255;
                            low = Math.min(low, p);
                            high = Math.max(high, p);
                        }
                    }
                    hasPicture = high - low > 30;
                }
            }
        }, new Handler(Looper.getMainLooper()));
        DisplayManager manager = context.getSystemService(DisplayManager.class);
        display = manager.createVirtualDisplay("LUMA isolated replay", WIDTH, HEIGHT, 160, sink.getSurface(),
            DisplayManager.VIRTUAL_DISPLAY_FLAG_OWN_CONTENT_ONLY | DisplayManager.VIRTUAL_DISPLAY_FLAG_PRESENTATION);
        check(display != null, "Private display unavailable");
        Display d = display.getDisplay();
        check(d.getDisplayId() != Display.DEFAULT_DISPLAY && (d.getFlags() & Display.FLAG_PRIVATE) != 0,
            "Expected a private virtual display");
        window = new Presentation(context, d, android.R.style.Theme_Material_NoActionBar_Fullscreen);
        content = new FrameLayout(window.getContext());
        window.setContentView(content);
        window.show();
        window.getWindow().setDecorFitsSystemWindows(false);
        window.getWindow().setLayout(WIDTH, HEIGHT);
    }

    private void close() {
        if (content != null) content.removeAllViews();
        if (web != null) web.destroy();
        if (window != null) window.dismiss();
        if (display != null) display.release();
        if (sink != null) {
            sink.setOnImageAvailableListener(null, null);
            sink.close();
        }
    }

    private void bind(long generation) throws Exception {
        CountDownLatch ready = new CountDownLatch(1);
        runOnMainSync(() -> {
            SurfaceView view = new SurfaceView(window.getContext());
            view.getHolder().setFixedSize(WIDTH, HEIGHT);
            view.getHolder().addCallback(new SurfaceHolder.Callback() {
                public void surfaceCreated(SurfaceHolder holder) {}
                public void surfaceDestroyed(SurfaceHolder holder) {
                    synchronized (lock) { source = null; }
                }
                public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
                    synchronized (lock) {
                        if (width == WIDTH && height == HEIGHT) {
                            source = holder.getSurface();
                            ready.countDown();
                        }
                    }
                }
            });
            content.addView(view);
        });
        check(ready.await(5, TimeUnit.SECONDS), "SurfaceView unavailable");
        synchronized (lock) { attach(generation, source, WIDTH, HEIGHT); }
    }

    private int show(long generation, ByteBuffer image) {
        synchronized (lock) {
            check(source != null && source.isValid(), "Surface disappeared");
            return draw(generation, image);
        }
    }

    private void hide(long generation, ByteBuffer image) {
        detach(generation);
        runOnMainSync(() -> content.removeAllViews());
        check(draw(generation, image) == SUSPENDED, "Stale surface was reused");
    }

    private byte[] grid() {
        Bitmap image = Bitmap.createBitmap(520, 210, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(image);
        canvas.drawColor(0xff0c0e0f);
        Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        paint.setStrokeWidth(1.3f);
        paint.setColor(0xff323639);
        for (int k = 0; k <= 4; k++) canvas.drawLine(0, 7+49*k, 480, 7+49*k, paint);
        for (int k = 1; k < 6; k++) canvas.drawLine(80*k, 0, 80*k, 210, paint);
        paint.setTypeface(Typeface.MONOSPACE);
        paint.setTextSize(17);
        paint.setColor(0xff859093);
        for (int k = 0; k <= 4; k++) canvas.drawText(String.valueOf(100-k*25), 483, 13+49*k, paint);
        ByteBuffer bytes = ByteBuffer.allocate(520 * 210 * 4);
        image.copyPixelsToBuffer(bytes);
        image.recycle();
        return bytes.array();
    }

    private void runNative(ByteBuffer image) throws Exception {
        NativeDisplay.start(WIDTH, HEIGHT, asset("resolve.rgb"));
        try {
            configure(new int[]{3,61,1,0,101,101,101,0});
            bind(1);
            check(show(1, image) == PRESENTED, "Missing first image");
            SystemClock.sleep(120);
            hide(1, image);
            bind(2);
            check(show(1, image) == SUSPENDED, "Accepted a late frame after replacement");
            if (wave) waveform(2, grid(), new int[]{16,455,260,105}, 5);
            pace(30, image);
        } catch (Throwable failure) {
            NativeDisplay.stop();
            throw failure;
        }
    }

    private void pace(int count, ByteBuffer image) {
        long start = SystemClock.uptimeMillis();
        for (int i = 0; i < count; ++i) {
            long deadline = start + i * 1000L / 30;
            SystemClock.sleep(Math.max(0, deadline - SystemClock.uptimeMillis()));
            int result = show(2, image);
            if (result == PRESENTED) submitted++;
            else check(result == BUSY, "Unexpected display failure " + result);
        }
        SystemClock.sleep(Math.max(0, start + count * 1000L / 30 - SystemClock.uptimeMillis()));
    }

    public final class Reporter {
        @JavascriptInterface public void ready() { webReady.countDown(); }
        @JavascriptInterface public void fail(String error) {
            problem = error;
            webReady.countDown();
            webDone.countDown();
        }
        @JavascriptInterface public void done(int count, int graphs) {
            charts = graphs;
            submitted = count;
            webDone.countDown();
        }
    }

    @SuppressWarnings("SetJavaScriptEnabled")
    private void runWeb() throws Exception {
        String html = new String(asset("trial.html"), StandardCharsets.UTF_8).replace("USE_WAVE", Boolean.toString(wave));
        runOnMainSync(() -> {
            web = new WebView(window.getContext());
            web.getSettings().setBlockNetworkLoads(true);
            web.getSettings().setAllowFileAccess(false);
            web.getSettings().setAllowContentAccess(false);
            web.getSettings().setJavaScriptEnabled(true);
            web.addJavascriptInterface(new Reporter(), "Trial");
            content.addView(web);
            web.loadDataWithBaseURL("https://luma.invalid/", html, "text/html", "UTF-8", null);
        });
        check(webReady.await(12, TimeUnit.SECONDS) && problem == null, "WebView warmup " + problem);
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int code = 0;
        boolean active = false;
        try {
            check(frames >= 30 && frames <= 1020, "Invalid frame count");
            check(mode.matches("(native|web)(-wave)?"), "Unknown mode");
            runOnMainSync(this::open);
            byte[] data = asset("frame.jpg");
            ByteBuffer image = ByteBuffer.allocateDirect(data.length);
            image.put(data).flip();
            if (mode.startsWith("web")) {
                runWeb();
            } else {
                runNative(image);
                active = true;
            }
            check(hasPicture, "No image on private display");
            submitted = 0;
            int previous = active ? updates() : 0;
            int first = arrivals.get();
            Bundle marker = new Bundle();
            marker.putString("phase", "ready");
            sendStatus(1, marker);
            long start = SystemClock.elapsedRealtime();
            if (active) {
                pace(frames, image);
                charts = updates() - previous;
            } else {
                runOnMainSync(() -> web.evaluateJavascript("runTrial(" + frames + ")", null));
                check(webDone.await(8 + frames / 25, TimeUnit.SECONDS) && problem == null,
                    "WebView replay " + problem);
            }
            long elapsed = SystemClock.elapsedRealtime() - start;
            int seen = arrivals.get() - first;
            check(submitted > 0 && seen > 1 && first + seen <= received.length, "Unusable callbacks");
            long[] gaps = new long[seen - 1];
            int over50 = 0;
            for (int i = first + 1; i < first + seen; i++) {
                long us = (received[i] - received[i - 1]) / 1000;
                gaps[i - first - 1] = us;
                if (us > 50000) over50++;
            }
            Arrays.sort(gaps);
            check(wave ? Math.abs(frames / 6 - charts) <= 2 : charts == 0, "Graph updates " + charts);
            if (active) hide(2, image);
            result.putString("report", mode + " submitted=" + submitted + " arrivals=" + seen
                + " elapsed=" + elapsed + " start=" + start
                + " p95=" + gaps[(gaps.length - 1) * 95 / 100]
                + " p99=" + gaps[(gaps.length - 1) * 99 / 100]
                + " over50=" + over50 + " charts=" + charts);
            code = -1;
        } catch (Throwable error) {
            result.putString("failure", error.toString());
        } finally {
            if (active) NativeDisplay.stop();
            runOnMainSync(this::close);
            finish(code, result);
        }
    }
}
