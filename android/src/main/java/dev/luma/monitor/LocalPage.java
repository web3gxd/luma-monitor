package dev.luma.monitor;

import android.content.res.AssetManager;
import android.net.Uri;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebView;
import android.webkit.WebViewClient;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Map;
import java.util.function.Consumer;

final class LocalPage extends WebViewClient {
    static final String HOME = "https://app.local/index.html";
    private final Monitor monitor;
    private final AssetManager assets;
    private final Map<String, String> headers = new HashMap<>();

    private final Consumer<WebView> onRendererGone;

    LocalPage(Monitor monitor, AssetManager assets, Consumer<WebView> onRendererGone) {
        this.onRendererGone = onRendererGone;
        this.monitor = monitor;
        this.assets = assets;
        headers.put("Cache-Control", "no-store");
        headers.put("X-Content-Type-Options", "nosniff");
        headers.put("Content-Security-Policy", "default-src 'none'; script-src 'self'; " +
            "style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; " +
            "connect-src 'self' blob:; font-src 'self'; base-uri 'none'; form-action 'none'");
    }

    @Override public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
        onRendererGone.accept(view);
        return true;
    }

    static boolean local(Uri uri) {
        return "https".equals(uri.getScheme()) && "app.local".equals(uri.getEncodedAuthority());
    }

    @Override public boolean shouldOverrideUrlLoading(WebView web, WebResourceRequest request) {
        return true;
    }

    private WebResourceResponse reply(int status, String mime, InputStream input) {
        return new WebResourceResponse(mime, mime.startsWith("image/") ? null : "UTF-8",
            status, status == 200 ? "OK" : status == 204 ? "No Content" : "Not Found", headers, input);
    }

    @Override public WebResourceResponse shouldInterceptRequest(WebView web, WebResourceRequest request) {
        Uri uri = request.getUrl();
        if (local(uri) && "GET".equals(request.getMethod())) {
            String path = uri.getPath();
            if ("/frame".equals(path)) {
                InputStream frame = monitor.frameStream();
                return frame == null ? reply(204, "image/jpeg", null)
                    : reply(200, "image/jpeg", frame);
            }
            if ("/api".equals(path)) {
                String cmd = uri.getQueryParameter("cmd");
                if (cmd != null && cmd.length() <= 512) {
                    String json = monitor.command(cmd);
                    return reply(200, "application/json", new ByteArrayInputStream(json.getBytes(StandardCharsets.UTF_8)));
                }
            } else if (path != null && path.matches("/(?:[A-Za-z0-9_-]+/)*[A-Za-z0-9_.-]+[.][a-z0-9]+")) {
                String mime = switch (path.substring(path.lastIndexOf('.') + 1)) {
                    case "html" -> "text/html";
                    case "js", "mjs" -> "application/javascript";
                    case "css" -> "text/css";
                    case "jpg", "jpeg" -> "image/jpeg";
                    case "png" -> "image/png";
                    case "webp" -> "image/webp";
                    case "svg" -> "image/svg+xml";
                    case "woff2" -> "font/woff2";
                    default -> null;
                };
                if (mime != null) {
                    try {
                        return reply(200, mime, assets.open(path.substring(1)));
                    } catch (IOException ignored) {}
                }
            }
        }
        return reply(404, "text/plain", null);
    }
}
