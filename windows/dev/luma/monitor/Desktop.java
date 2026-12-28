package dev.luma.monitor;

import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;
import java.awt.Desktop.Action;
import java.io.IOException;
import java.io.InputStream;
import java.net.InetSocketAddress;
import java.net.URI;
import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.UUID;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.prefs.Preferences;

public final class Desktop {
    private final String ticket = UUID.randomUUID().toString();
    private final Monitor monitor;
    private final NativeView clean = new NativeView();
    private boolean testServer;
    private final PhotoFolder photos = new PhotoFolder();
    private final HttpServer server;
    private volatile long lastSeen = System.nanoTime();

    Desktop() throws IOException {
        var prefs = Preferences.userNodeForPackage(Desktop.class);
        String id = prefs.get("identity", UUID.randomUUID().toString());
        prefs.put("identity", id);
        monitor = new Monitor(WinUsb::new, UUID.fromString(id));
        HttpServer listener;
        try {
            listener = HttpServer.create(new InetSocketAddress("127.0.0.1", 49664), 8);
        } catch (java.net.BindException occupied) {
            listener = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 8);
        }
        server = listener;
        server.createContext("/", this::handle);
        server.setExecutor(Executors.newFixedThreadPool(5));
    }

    private void handle(HttpExchange exchange) throws IOException {
        try (exchange) {
            String host = "127.0.0.1:" + server.getAddress().getPort();
            if (!host.equals(exchange.getRequestHeaders().getFirst("Host"))
                    || !"GET".equals(exchange.getRequestMethod())) {
                exchange.sendResponseHeaders(403, -1);
                return;
            }
            var headers = exchange.getResponseHeaders();
            headers.set("Content-Security-Policy", "default-src 'self'; style-src 'self' 'unsafe-inline'; " +
                    "img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self' blob:; " +
                    "frame-ancestors 'none'; base-uri 'none'; object-src 'none'; form-action 'none'");
            headers.set("Cache-Control", "no-store");
            headers.set("X-Content-Type-Options", "nosniff");
            headers.set("Referrer-Policy", "no-referrer");
            String path = exchange.getRequestURI().getPath();
            byte[] body;
            String mime;
            if (path.equals("/api") || path.equals("/frame") || path.equals("/photos")) {
                if (!ticket.equals(exchange.getRequestHeaders().getFirst("X-Luma"))) {
                    exchange.sendResponseHeaders(403, -1);
                    return;
                }
                lastSeen = System.nanoTime();
                if (path.equals("/photos")) {
                    String query = exchange.getRequestURI().getRawQuery();
                    if (query == null || !query.matches("choose|end|(?:(?:pull|list)(?::stars)?|image|thumb):[0-9]{1,18}|rate:[0-9]{1,18}(?::[0-5]:-?[01]){2}")) {
                        exchange.sendResponseHeaders(400,-1);
                        return;
                    }
                    try {
                        if (query.startsWith("image:") || query.startsWith("thumb:")) {
                            photos.serve(exchange,query);
                            return;
                        }
                        body = photos.command(query,monitor).getBytes(StandardCharsets.UTF_8);
                    } catch (Exception e) {
                        if (exchange.getResponseCode()!=-1) return;
                        boolean pending = photos.hasPendingWrite();
                        String detail = pending ? "Файл ещё не сохранён. Верни доступ к исходной папке и оставь монитор открытым."
                                : e.getMessage()==null ? "Ошибка передачи. Проверь папку и Sony" : e.getMessage();
                        body = ("{\"pending\":" + pending + ",\"error\":" + PhotoFolder.quote(detail)+"}")
                                .getBytes(StandardCharsets.UTF_8);
                    }
                    mime="application/json";
                } else if (path.equals("/frame")) {
                    headers.set("Content-Type","image/jpeg");
                    try (InputStream jpeg = monitor.frameStream()) {
                        if (jpeg == null) exchange.sendResponseHeaders(204,-1);
                        else {
                            exchange.sendResponseHeaders(200, jpeg.available());
                            jpeg.transferTo(exchange.getResponseBody());
                        }
                    }
                    return;
                } else {
                    String query = exchange.getRequestURI().getRawQuery();
                    if (query == null || !query.startsWith("cmd=") || query.length() > 512) {
                        exchange.sendResponseHeaders(400, -1);
                        return;
                    }
                    String cmd = URLDecoder.decode(query.substring(4), StandardCharsets.UTF_8);
                    if (cmd.equals("disconnect") || cmd.startsWith("wifi:") || cmd.equals("usb")) clean.stop();
                    String answer;
                    if (cmd.startsWith("view:")) answer = clean.run(cmd.substring(5), monitor, testServer);
                    else if (cmd.equals("endView")) { clean.stop(); answer = "{}"; }
                    else answer = cmd.equals("ping") ? "{}" : monitor.command(cmd);
                    body = answer.getBytes(StandardCharsets.UTF_8);
                    mime = "application/json";
                }
            } else {
                if (path.equals("/")) path = "/index.html";
                if (!path.matches("/[a-zA-Z0-9_-]+\\.(js|css|html|jpg|svg)")) {
                    exchange.sendResponseHeaders(404, -1);
                    return;
                }
                try (InputStream asset = getClass().getResourceAsStream("/web" + path)) {
                    if (asset == null) {
                        exchange.sendResponseHeaders(404, -1);
                        return;
                    }
                    body = asset.readAllBytes();
                }
                mime = switch (path.substring(path.lastIndexOf('.') + 1)) {
                    case "html" -> "text/html; charset=utf-8";
                    case "js" -> "text/javascript; charset=utf-8";
                    case "css" -> "text/css; charset=utf-8";
                    case "svg" -> "image/svg+xml";
                    default -> "image/jpeg";
                };
            }
            headers.set("Content-Type", mime);
            exchange.sendResponseHeaders(200, body.length);
            exchange.getResponseBody().write(body);
        }
    }

    static void launch(String url) throws IOException {
        for (String root : new String[]{"ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"}) {
            if (System.getenv(root) == null) continue;
            for (String exe : new String[]{"Microsoft/Edge/Application/msedge.exe",
                    "Google/Chrome/Application/chrome.exe", "BraveSoftware/Brave-Browser/Application/brave.exe"}) {
                Path browser = Path.of(System.getenv(root), exe);
                if (Files.isRegularFile(browser)) {
                    new ProcessBuilder(browser.toString(), "--app=" + url, "--window-size=1360,840").start();
                    return;
                }
            }
        }
        if (java.awt.Desktop.getDesktop().isSupported(Action.BROWSE))
            java.awt.Desktop.getDesktop().browse(URI.create(url));
        else throw new IOException("Для LUMA нужен Chrome, Edge или Brave");
    }

    public static void main(String[] args) throws IOException, InterruptedException {
        var app = new Desktop();
        app.testServer = args.length == 1 && args[0].equals("--test-server");
        app.server.start();
        Runtime.getRuntime().addShutdownHook(new Thread(app.monitor::close));
        String url = "http://127.0.0.1:" + app.server.getAddress().getPort() + "/#" + app.ticket;
        try {
            if (app.testServer) {
                String folder = System.getenv("LUMA_TEST_FOLDER");
                if (folder!=null) app.photos.open(Path.of(folder));
                System.out.println(url);
            }
            else launch(url);
            while (System.nanoTime() - app.lastSeen < TimeUnit.SECONDS.toNanos(100)) Thread.sleep(2000);
        } finally {
            app.clean.stop();
            app.server.stop(0);
            System.exit(0);
        }
    }
}
