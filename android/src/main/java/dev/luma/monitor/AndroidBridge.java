package dev.luma.monitor;

import android.app.Activity;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.provider.MediaStore;
import android.util.Base64;
import android.view.WindowManager;
import android.webkit.JavascriptInterface;

import java.io.File;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.file.Files;

final class AndroidBridge {
    volatile String displayCutouts = "[]";
    volatile int cornerRadius;
    volatile String displayCorners = "[]";
    @JavascriptInterface public String corners() { return displayCorners; }
    @JavascriptInterface public int radius() { return cornerRadius; }
    @JavascriptInterface public String cutouts() { return displayCutouts; }
    private final Activity activity;
    private final ContentResolver resolver;
    private OutputStream output;
    private Uri pending;
    private File legacy;
    private boolean written;
    volatile VulkanPreview renderer;
    @JavascriptInterface public boolean vulkan() { return renderer!=null; }
    @JavascriptInterface public void interruptPreview() {
        VulkanPreview current=renderer;
        if(current!=null) current.interrupt();
    }
    @JavascriptInterface public boolean importCube(String text) {
        VulkanPreview current = renderer;
        if (current == null || text == null) return false;
        current.cube = text.isEmpty() ? null : text;
        return current.cube != null;
    }
    @JavascriptInterface public void releasePreview() {
        VulkanPreview current=renderer;
        if(current!=null) activity.runOnUiThread(current::reset);
    }
    @JavascriptInterface public String snapshot() {
        VulkanPreview current=renderer;
        return current==null?"":current.snapshot();
    }

    AndroidBridge(Activity activity) {
        this.activity = activity;
        resolver = activity.getContentResolver();
    }

    @JavascriptInterface public void previewRate(boolean on) {
        // On earlier releases only the panel's physical refresh rates are valid.
        if (Build.VERSION.SDK_INT < 34) return;
        activity.runOnUiThread(() -> {
            if (activity.isDestroyed()) return;
            WindowManager.LayoutParams params = activity.getWindow().getAttributes();
            float rate = on ? 30f : 0f;
            if (params.preferredRefreshRate == rate) return;
            params.preferredRefreshRate = rate;
            activity.getWindow().setAttributes(params);
        });
    }

    @JavascriptInterface public void bright(boolean on) {
        activity.runOnUiThread(() -> {
            if (activity.isDestroyed()) return;
            WindowManager.LayoutParams params = activity.getWindow().getAttributes();
            params.screenBrightness = on ? WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_FULL
                : WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE;
            activity.getWindow().setAttributes(params);
        });
    }

    @JavascriptInterface public void awake(boolean on) {
        activity.runOnUiThread(() -> {
            if (activity.isDestroyed()) return;
            if (on) activity.getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            else activity.getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        });
    }

    // Stream one user-requested export without buffering a whole movie in Java.
    @JavascriptInterface public synchronized boolean begin(String name, String mime) {
        cancel();
        if (name == null || !name.matches("[A-Za-z0-9_ .()-]{1,100}\\.(jpg|webm|mp4)")) return false;
        String type = name.endsWith(".jpg") ? "image/jpeg" : name.endsWith(".mp4") ? "video/mp4" : "video/webm";
        if (mime == null || !type.equals(mime.split(";", 2)[0])) return false;
        try {
            if (Build.VERSION.SDK_INT >= 29) {
                ContentValues values = new ContentValues();
                values.put(MediaStore.MediaColumns.DISPLAY_NAME, name);
                values.put(MediaStore.MediaColumns.MIME_TYPE, type);
                values.put(MediaStore.MediaColumns.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS + "/LUMA Monitor");
                values.put(MediaStore.MediaColumns.IS_PENDING, 1);
                pending = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
                if (pending == null) return false;
                output = resolver.openOutputStream(pending);
                if (output == null) throw new IOException();
            } else {
                File dir = activity.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS);
                if (dir == null) return false;
                File target = new File(dir, name);
                if (!target.createNewFile()) return false;
                legacy = target;
                output = Files.newOutputStream(target.toPath());
            }
            return true;
        } catch (IOException | RuntimeException e) {
            cancel();
            return false;
        }
    }

    @JavascriptInterface public synchronized boolean chunk(String encoded) {
        if (output == null) return false;
        try {
            if (encoded == null || encoded.isEmpty() || encoded.length() > 524288) throw new IOException();
            output.write(Base64.decode(encoded, Base64.NO_WRAP));
            written = true;
            return true;
        } catch (IOException | RuntimeException e) {
            cancel();
            return false;
        }
    }

    @JavascriptInterface public synchronized boolean finish() {
        try {
            if (!written || output == null) return false;
            output.close();
            if (Build.VERSION.SDK_INT >= 29 && pending != null) {
                ContentValues values = new ContentValues();
                values.put(MediaStore.MediaColumns.IS_PENDING, 0);
                if (resolver.update(pending, values, null, null) != 1) return false;
            }
            pending = null;
            legacy = null;
            return true;
        } catch (IOException | RuntimeException e) {
            return false;
        } finally {
            cancel();
        }
    }

    @JavascriptInterface public synchronized void cancel() {
        try {
            if (output != null) output.close();
        } catch (IOException | RuntimeException ignored) {}
        try {
            if (pending != null) resolver.delete(pending, null, null);
            if (legacy != null) Files.deleteIfExists(legacy.toPath());
        } catch (RuntimeException | IOException ignored) {}
        output = null;
        pending = null;
        legacy = null;
        written = false;
    }
}
