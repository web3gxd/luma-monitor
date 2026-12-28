package dev.luma.monitor;

import android.Manifest;
import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.graphics.Rect;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkRequest;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.webkit.PermissionRequest;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.widget.FrameLayout;
import android.widget.Toast;
import android.window.OnBackInvokedDispatcher;

import androidx.webkit.WebViewCompat;
import androidx.webkit.WebViewFeature;

import java.util.Collections;
import java.util.UUID;

public final class MainActivity extends Activity {
    private static final int PICK = 1, AUDIO = 2;
    private WebView web;
    private Monitor monitor;
    private AndroidBridge bridge;
    private ConnectivityManager networks;
    private ValueCallback<Uri[]> chooser;
    private PermissionRequest microphone;
    private boolean backPending;
    private boolean previewPending;
    private boolean started;
    private static long lastRecovery;
    private static final long GRACE_MS = 10_000;
    private final Handler lifecycle = new Handler(Looper.getMainLooper());
    private long expireAt;
    private final Runnable expire = () -> {
        expireAt = 0;
        monitor.expireBackground();
    };

    // A direct camera network has no internet. Android may otherwise prefer mobile data.
    private final ConnectivityManager.NetworkCallback wifi = new ConnectivityManager.NetworkCallback() {
        @Override public void onAvailable(Network network) {
            if (!isDestroyed()) networks.bindProcessToNetwork(network);
        }

        @Override public void onLost(Network network) {
            if (network.equals(networks.getBoundNetworkForProcess())) networks.bindProcessToNetwork(null);
        }
    };

    @SuppressLint("SetJavaScriptEnabled")
    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        WindowManager.LayoutParams window = getWindow().getAttributes();
        window.layoutInDisplayCutoutMode = Build.VERSION.SDK_INT >= 30
            ? WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
            : WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
        getWindow().setAttributes(window);
        if (Build.VERSION.SDK_INT >= 30) getWindow().setDecorFitsSystemWindows(false);
        networks = getSystemService(ConnectivityManager.class);
        networks.registerNetworkCallback(new NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI).build(),
            wifi, new Handler(Looper.getMainLooper()));

        SharedPreferences prefs = getPreferences(MODE_PRIVATE);
        String id = prefs.getString("pairing", null);
        if (id == null) {
            id = UUID.randomUUID().toString();
            prefs.edit().putString("pairing", id).apply();
        }
        monitor = new Monitor(() -> AndroidUsb.open(getApplicationContext()), UUID.fromString(id));
        bridge = new AndroidBridge(this);
        web = new WebView(this);
        FrameLayout screen = new FrameLayout(this);
        screen.setBackgroundColor(0xFF000000);
        if (BuildConfig.SURFACE && Build.VERSION.SDK_INT >= 30) {
            bridge.renderer = new VulkanPreview(this);
            screen.addView(bridge.renderer);
        }
        screen.addView(web);
        web.setBackgroundColor(bridge.renderer == null ? 0xFF101112 : 0);
        screen.setOnApplyWindowInsetsListener((view, insets) -> {
            if (Build.VERSION.SDK_INT >= 30)
                view.setPadding(0, 0, 0, insets.getInsets(WindowInsets.Type.ime()).bottom);
            StringBuilder cutouts = new StringBuilder("[");
            if (insets.getDisplayCutout() != null) {
                for (Rect rect : insets.getDisplayCutout().getBoundingRects()) {
                    if (cutouts.length() > 1) cutouts.append(',');
                    cutouts.append('[').append(rect.left).append(',').append(rect.top).append(',')
                        .append(rect.right).append(',').append(rect.bottom).append(']');
                }
            }
            String value = cutouts.append(']').toString();
            int radius = 0;
            int[] radii = new int[4];
            if (Build.VERSION.SDK_INT >= 31) {
                for (int position = 0; position < 4; position++) {
                    android.view.RoundedCorner corner = insets.getRoundedCorner(position);
                    if (corner != null) radii[position] = corner.getRadius();
                    radius = Math.max(radius, radii[position]);
                }
            }
            String corners = java.util.Arrays.toString(radii);
            if (!value.equals(bridge.cutouts()) || !corners.equals(bridge.corners())) {
                bridge.displayCorners = corners;
                bridge.cornerRadius = radius;
                bridge.displayCutouts = value;
                if (web != null) web.evaluateJavascript("window.adjustCutout?.()", null);
            }
            return insets;
        });
        WebSettings settings = web.getSettings();
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        settings.setMediaPlaybackRequiresUserGesture(false);
        settings.setDomStorageEnabled(true);
        settings.setJavaScriptEnabled(true);
        web.setWebViewClient(new LocalPage(monitor, getAssets(), this::rendererGone));
        web.setWebChromeClient(new Chrome());
        web.addJavascriptInterface(bridge, "Android");
        if (WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)
                && WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_ARRAY_BUFFER)) {
            WebViewCompat.addWebMessageListener(web, "JpegPreview", Collections.singleton("https://app.local"),
                (view, message, origin, main, reply) -> {
                    if (!main || !LocalPage.local(origin) || previewPending || view != web || isDestroyed()) return;
                    if (message.getType() != androidx.webkit.WebMessageCompat.TYPE_STRING) return;
                    previewPending = true;
                    String request = message.getData();
                    VulkanPreview renderer = bridge.renderer;
                    boolean nativeFrame = renderer != null && request != null && request.startsWith("vk");
                    if (renderer != null && !nativeFrame) renderer.reset();
                    java.util.function.Consumer<byte[]> send = bytes -> {
                        previewPending = false;
                        if (view != web || isDestroyed()) return;
                        if (WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_ARRAY_BUFFER)) {
                            reply.postMessage(bytes == null ? new byte[0] : bytes);
                        }
                    };
                    long requestedAt = SystemClock.elapsedRealtime();
                    monitor.requestFrame(bytes -> lifecycle.post(() -> {
                        if (nativeFrame && SystemClock.elapsedRealtime() - requestedAt >= 4000) {
                            send.accept(null);
                            return;
                        }
                        if (nativeFrame && bytes != null && view == web && started && !isDestroyed()
                            && request.length()>3 && renderer.prepare(request.substring(3))) {
                            renderer.render(bytes, request.charAt(2)=='1', send);
                        } else send.accept(bytes);
                    }));
                });
        }
        setContentView(screen);
        if (Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                OnBackInvokedDispatcher.PRIORITY_DEFAULT, this::handleBack);
        }
        web.loadUrl(LocalPage.HOME);
    }

    @Override public void onBackPressed() {
        handleBack();
    }

    private void handleBack() {
        if (backPending || web == null || isDestroyed()) return;
        backPending = true;
        web.evaluateJavascript("window.handleBack?.() === true", result -> {
            backPending = false;
            if (web != null && !"true".equals(result) && !isDestroyed() && hasWindowFocus()) moveTaskToBack(true);
        });
    }

    @Override public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (!focused) return;
        if (Build.VERSION.SDK_INT >= 30) {
            WindowInsetsController controller = getWindow().getInsetsController();
            if (controller != null) {
                controller.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                controller.hide(WindowInsets.Type.systemBars());
            }
        } else {
            getWindow().getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY |
                View.SYSTEM_UI_FLAG_LAYOUT_STABLE | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN |
                View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION |
                View.SYSTEM_UI_FLAG_FULLSCREEN | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION);
        }
    }

    private final class Chrome extends WebChromeClient {
        @Override public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback,
                                                   FileChooserParams params) {
            if (chooser != null) chooser.onReceiveValue(null);
            chooser = callback;
            Intent picker = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
                .setType("*/*").putExtra(Intent.EXTRA_LOCAL_ONLY, true);
            try {
                startActivityForResult(picker, PICK);
            } catch (ActivityNotFoundException e) {
                callback.onReceiveValue(null);
                chooser = null;
            }
            return true;
        }

        @Override public void onPermissionRequest(PermissionRequest request) {
            String[] resources = request.getResources();
            if (!LocalPage.local(request.getOrigin()) || microphone != null || resources.length != 1
                    || !PermissionRequest.RESOURCE_AUDIO_CAPTURE.equals(resources[0])) {
                request.deny();
            } else if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
                request.grant(resources);
            } else {
                microphone = request;
                requestPermissions(new String[]{Manifest.permission.RECORD_AUDIO}, AUDIO);
            }
        }

        @Override public void onPermissionRequestCanceled(PermissionRequest request) {
            if (microphone == request) microphone = null;
        }
    }

    @Override public void onRequestPermissionsResult(int code, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(code, permissions, results);
        if (code == AUDIO && microphone != null) {
            if (results.length == 1 && results[0] == PackageManager.PERMISSION_GRANTED)
                microphone.grant(new String[]{PermissionRequest.RESOURCE_AUDIO_CAPTURE});
            else microphone.deny();
            microphone = null;
        }
    }

    @Override protected void onActivityResult(int code, int result, Intent data) {
        super.onActivityResult(code, result, data);
        if (code == PICK && chooser != null) {
            Uri uri = result == RESULT_OK && data != null ? data.getData() : null;
            chooser.onReceiveValue(uri != null && "content".equals(uri.getScheme()) ? new Uri[]{uri} : null);
            chooser = null;
        }
    }

    @Override protected void onStop() {
        super.onStop();
        started = false;
        if (web == null) return;
        monitor.visible(false);
        expireAt = SystemClock.elapsedRealtime() + GRACE_MS;
        lifecycle.postDelayed(expire, GRACE_MS);
    }

    @Override protected void onStart() {
        super.onStart();
        started = true;
        if (web == null) {
            recoverScreen();
            return;
        }
        lifecycle.removeCallbacks(expire);
        // Handler timeouts stop during deep sleep. Don't wake the phone up to age a session.
        if (expireAt != 0 && SystemClock.elapsedRealtime() >= expireAt) expire.run();
        expireAt = 0;
        monitor.visible(true);
    }

    private void rendererGone(WebView lost) {
        if (lost != web) return;
        // Never call a chooser, permission callback or JS interface of a dead renderer.
        chooser = null;
        microphone = null;
        releaseScreen();
        if (started) recoverScreen();
    }

    private void recoverScreen() {
        if (isFinishing() || isDestroyed()) return;
        long now = SystemClock.elapsedRealtime();
        if (lastRecovery != 0 && now - lastRecovery < 30_000) {
            Toast.makeText(getApplicationContext(), "Повторный сбой просмотра. Проверь запись на Sony.",
                Toast.LENGTH_LONG).show();
            finish();
            return;
        }
        lastRecovery = now;
        Toast.makeText(getApplicationContext(), "Сбой просмотра. Проверь запись на Sony и подключись заново.",
            Toast.LENGTH_LONG).show();
        // Start on the demo. No camera or recording commands are replayed.
        recreate();
    }

    private void releaseScreen() {
        lifecycle.removeCallbacks(expire);
        monitor.visible(false);
        if (bridge.renderer != null) {
            bridge.renderer.close();
            bridge.renderer=null;
        }
        WebView old = web;
        web = null;
        if (old.getParent() instanceof FrameLayout parent) parent.removeView(old);
        old.destroy();
        new Thread(() -> {
            bridge.cancel();
            monitor.close();
        }, "Close Sony").start();
    }

    @Override protected void onDestroy() {
        networks.unregisterNetworkCallback(wifi);
        networks.bindProcessToNetwork(null);
        if (web != null) {
            if (chooser != null) chooser.onReceiveValue(null);
            if (microphone != null) microphone.deny();
            web.removeJavascriptInterface("Android");
            releaseScreen();
        }
        super.onDestroy();
    }
}
