package dev.luma.monitor;

import android.Manifest;
import android.app.Activity;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.Rect;
import android.os.Build;
import android.os.Bundle;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.ScaleGestureDetector;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.Toast;
import android.window.OnBackInvokedDispatcher;

import java.io.File;
import java.io.FileOutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Collections;
import java.util.List;
import java.util.UUID;

/** One native drawing surface. Only OS capabilities, lifecycle and input live here. */
@SuppressWarnings("deprecation")
public final class NativeActivity extends Activity implements SurfaceHolder.Callback {
    static { System.loadLibrary("luma_monitor"); }
    private long id;
    private SurfaceView view;
    private boolean started, attached, pinch, rate;
    private CameraAccess access;
    private ScaleGestureDetector scale;
    private NativeFiles files;

    private native long create(String dir, long hi, long lo);
    private static native void screen(long id, Surface surface, float density, int[] metrics, boolean started);
    private static native void signal(long id, int op, int arg);
    private static native void touch(long id, int op, float x, float y, float amount);
    private static native void paste(long id, String address);
    static native void document(long id, long ticket, String file, String error);
    static native boolean video(long id, long ticket, int fd);
    static native void detached(long id, long connection);
    static native boolean prepared(long id, long connection, int fd, int input, int output, String error);

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        if (BuildConfig.DEBUG) {
            // The test Activity requests its own orientation. No device setting is changed.
            try {
                byte[] script = Files.readAllBytes(new File(getFilesDir(), "probe.json").toPath());
                int mode = new org.json.JSONObject(new String(script, StandardCharsets.UTF_8)).optInt("orientation", 0);
                setRequestedOrientation(mode == 1 ? ActivityInfo.SCREEN_ORIENTATION_PORTRAIT :
                        mode == 2 ? ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE :
                        ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE);
            } catch (Exception ignored) { finish(); return; }
        }
        getWindow().setDecorFitsSystemWindows(false);
        var params = getWindow().getAttributes();
        params.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;
        getWindow().setAttributes(params);
        getWindow().setNavigationBarContrastEnforced(false);
        getWindow().setNavigationBarColor(Color.TRANSPARENT);
        getWindow().setStatusBarColor(Color.TRANSPARENT);
        NativeMedia.init(this);
        UUID guid = UUID.randomUUID();
        try {
            id = create(getFilesDir().getAbsolutePath(), guid.getMostSignificantBits(), guid.getLeastSignificantBits());
        } catch (RuntimeException error) {
            Toast.makeText(this, error.getMessage(), Toast.LENGTH_LONG).show();
            finish();
            return;
        }
        access = new CameraAccess(this, id);
        files = new NativeFiles(this, id);
        view = new SurfaceView(this);
        view.getHolder().addCallback(this);
        view.setOnApplyWindowInsetsListener((v, insets) -> {
            if (attached) geometry(null, insets);
            return insets;
        });
        scale = new ScaleGestureDetector(this, new ScaleGestureDetector.SimpleOnScaleGestureListener() {
            @Override public boolean onScale(ScaleGestureDetector d) {
                touch(id, 4, d.getFocusX(), d.getFocusY(), d.getScaleFactor());
                return true;
            }
        });
        scale.setQuickScaleEnabled(false);
        view.setOnTouchListener((v, e) -> {
            int action = e.getActionMasked();
            if (action == MotionEvent.ACTION_DOWN) pinch = false;
            if (e.getPointerCount() > 1 && !pinch) {
                pinch = true;
                signalTouch(MotionEvent.ACTION_CANCEL, e);
            }
            scale.onTouchEvent(e);
            if (!pinch && action <= MotionEvent.ACTION_CANCEL) signalTouch(action, e);
            return true;
        });
        view.setOnGenericMotionListener((v, e) -> {
            if (e.getActionMasked() != MotionEvent.ACTION_SCROLL) return false;
            touch(id, 5, e.getX(), e.getY(), e.getAxisValue(MotionEvent.AXIS_VSCROLL));
            return true;
        });
        setContentView(view);
        if (Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT, () -> signal(id, 3, 0));
        }
        immersive();
    }

    private void signalTouch(int action, MotionEvent e) {
        touch(id, action, e.getX(), e.getY(), 0);
    }
    private void immersive() {
        WindowInsetsController c = getWindow().getInsetsController();
        if (c == null) return;
        c.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
        c.hide(WindowInsets.Type.systemBars());
    }
    @Override public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (focused && view != null) immersive();
    }
    @Override public void onBackPressed() { signal(id, 3, 0); }
    @Override public boolean onKeyDown(int key, KeyEvent e) {
        if (e.isAltPressed() || e.isMetaPressed()) return super.onKeyDown(key, e);
        int digit = key >= KeyEvent.KEYCODE_0 && key <= KeyEvent.KEYCODE_9 ? key - KeyEvent.KEYCODE_0 :
                key >= KeyEvent.KEYCODE_NUMPAD_0 && key <= KeyEvent.KEYCODE_NUMPAD_9 ?
                        key - KeyEvent.KEYCODE_NUMPAD_0 : -1;
        if (digit >= 0 || key == KeyEvent.KEYCODE_PERIOD || key == KeyEvent.KEYCODE_NUMPAD_DOT) {
            if (e.getRepeatCount() == 0 && !e.isCtrlPressed()) {
                if (digit == 1) signal(id, 7, '1');
                signal(id, 9, digit < 0 ? '.' : '0' + digit);
            }
            return true;
        }
        int vk = switch (key) {
            case KeyEvent.KEYCODE_ESCAPE -> 27;
            case KeyEvent.KEYCODE_TAB -> 9;
            case KeyEvent.KEYCODE_SPACE -> 32;
            case KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE -> 179;
            case KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> 13;
            case KeyEvent.KEYCODE_DEL -> 8;
            case KeyEvent.KEYCODE_FORWARD_DEL -> 46;
            case KeyEvent.KEYCODE_MOVE_HOME -> 36;
            case KeyEvent.KEYCODE_MOVE_END -> 35;
            case KeyEvent.KEYCODE_DPAD_LEFT -> 37;
            case KeyEvent.KEYCODE_DPAD_UP -> 38;
            case KeyEvent.KEYCODE_DPAD_RIGHT -> 39;
            case KeyEvent.KEYCODE_DPAD_DOWN -> 40;
            case KeyEvent.KEYCODE_A, KeyEvent.KEYCODE_Z, KeyEvent.KEYCODE_P,
                    KeyEvent.KEYCODE_G, KeyEvent.KEYCODE_F, KeyEvent.KEYCODE_L,
                    KeyEvent.KEYCODE_X, KeyEvent.KEYCODE_I, KeyEvent.KEYCODE_V ->
                    'A' + key - KeyEvent.KEYCODE_A;
            default -> 0;
        };
        if (vk == 0) return super.onKeyDown(key, e);
        if (e.getRepeatCount() == 0) signal(id, 7, vk | (e.isCtrlPressed() ? 65536 : 0));
        return true;
    }
    private long stoppedAt;
    @Override protected void onStart() {
        super.onStart();
        if (access != null) access.trace("foreground");
        if (id != 0 && stoppedAt != 0 && android.os.SystemClock.elapsedRealtime() - stoppedAt >= 10_000) {
            signal(id, 8, 0);
        }
        stoppedAt = 0;
        started = true;
        if (id != 0 && attached) signal(id, 0, 1);
    }
    @Override protected void onResume() {
        super.onResume();
        if (view != null) immersive();
    }
    @Override protected void onStop() {
        stoppedAt = android.os.SystemClock.elapsedRealtime();
        if (access != null) access.trace("background");
        started = false;
        if (id != 0) signal(id, 0, 0);
        super.onStop();
    }
    @Override public void onConfigurationChanged(Configuration config) {
        super.onConfigurationChanged(config);
        if (view != null) {
            view.requestApplyInsets();
            immersive();
        }
    }
    @Override protected void onDestroy() {
        if (id != 0) {
            if (attached) surfaceDestroyed(view.getHolder());
            signal(id, 2, 0);
            id = 0;
        }
        if (access != null) access.retire(isChangingConfigurations());
        if (files != null) files.close();
        super.onDestroy();
    }

    private void geometry(Surface surface, WindowInsets insets) {
        Rect bounds = view.getHolder().getSurfaceFrame();
        if (bounds.isEmpty() || id == 0) return;
        List<Rect> cuts = insets != null && insets.getDisplayCutout() != null ?
                insets.getDisplayCutout().getBoundingRects() : Collections.emptyList();
        int[] metrics = new int[6 + cuts.size() * 4];
        metrics[0] = bounds.width();
        metrics[1] = bounds.height();
        if (Build.VERSION.SDK_INT >= 31 && insets != null) {
            for (int i = 0; i < 4; i++) {
                var corner = insets.getRoundedCorner(i);
                if (corner != null) metrics[2 + i] = corner.getRadius();
            }
        }
        int index = 6;
        for (Rect cut : cuts) {
            metrics[index++] = cut.left;
            metrics[index++] = cut.top;
            metrics[index++] = cut.right;
            metrics[index++] = cut.bottom;
        }
        screen(id, surface, getResources().getDisplayMetrics().density, metrics, started);
    }
    private void setRate(boolean on) {
        rate = on;
        Surface surface = view.getHolder().getSurface();
        if (attached && surface.isValid()) {
            try {
                surface.setFrameRate(on ? 30f : 0f, on ? Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE :
                        Surface.FRAME_RATE_COMPATIBILITY_DEFAULT);
            } catch (IllegalStateException | IllegalArgumentException ignored) { }
        }
    }
    @Override public void surfaceCreated(SurfaceHolder holder) { }
    @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        if (id == 0 || width <= 0 || height <= 0) return;
        Surface surface = holder.getSurface();
        boolean attach = !attached;
        attached = true;
        geometry(attach ? surface : null, view.getRootWindowInsets());
        if (attach) setRate(rate);
    }
    @Override public void surfaceDestroyed(SurfaceHolder holder) {
        if (attached) {
            attached = false;
            signal(id, 1, 0);
        }
    }

    private void ask(boolean mic, int request) {
        String permission = mic ? Manifest.permission.RECORD_AUDIO : Manifest.permission.CAMERA;
        if (!started || !attached) signal(id, 5, request);
        else if (checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED) signal(id, 4, request);
        else requestPermissions(new String[]{permission}, request);
    }
    @Override public void onRequestPermissionsResult(int code, String[] names, int[] grant) {
        super.onRequestPermissionsResult(code, names, grant);
        boolean granted = started && attached && grant.length == 1 && grant[0] == PackageManager.PERMISSION_GRANTED;
        signal(id, granted ? 4 : 5, code);
    }
    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (files != null) files.selected(request, result, data);
    }
    // Render-thread messages are rare state changes, never individual frames.
    private void receive(long owner, int op, long arg, String data) {
        runOnUiThread(() -> {
            // The old Activity still owns its grant while the camera worker
            // drains an in-flight reply. Only release may outlive the UI.
            if (op == 10 && access != null) {
                access.release(owner, arg);
                return;
            }
            if (owner != id || id == 0) return;
            switch (op) {
                case 0 -> finish();
                case 1 -> {
                    if (BuildConfig.DEBUG) trace("ERROR " + data);
                    Toast.makeText(this, data, Toast.LENGTH_LONG).show();
                }
                case 2 -> moveTaskToBack(true);
                case 3 -> {
                    var attrs = getWindow().getAttributes();
                    attrs.screenBrightness = arg == 0 ? WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE : 1f;
                    getWindow().setAttributes(attrs);
                }
                case 4 -> {
                    if (arg == 0) getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                    else getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                }
                case 5 -> setRate(arg != 0);
                case 6 -> files.browse(arg);
                case 14 -> files.cancelImport();
                case 15 -> pasteAddress();
                case 7 -> files.export(new File(data));
                case 8, 9, 17 -> {
                    if (op == 8) android.util.Log.i("LumaUSB", data);
                    access.prepare(arg, op != 9, op == 17);
                }
                case 16 -> access.drain(arg);
                case 11, 12 -> ask(op == 12, (int) arg);
                case 13 -> { if (BuildConfig.DEBUG) trace(data); }
            }
        });
    }
    private void pasteAddress() {
        String address = "";
        try {
            var clip = getSystemService(android.content.ClipboardManager.class).getPrimaryClip();
            if (clip != null && clip.getItemCount() > 0) {
                var text = clip.getItemAt(0).getText();
                if (text != null && text.length() <= 32) {
                    var value = text.toString().trim();
                    if (value.matches("[0-9.]{7,15}")) address = value;
                }
            }
        } catch (RuntimeException ignored) { }
        paste(id, address);
    }
    private void trace(String line) {
        try (FileOutputStream stream = openFileOutput("trace.jsonl", MODE_APPEND)) {
            stream.write((line + "\n").getBytes(StandardCharsets.UTF_8));
        } catch (java.io.IOException ignored) { }
    }
}
