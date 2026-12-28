package dev.luma.monitor;

import java.io.DataOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Base64;
import java.util.concurrent.atomic.AtomicBoolean;

// The camera stays on Monitor's single owner thread. No second Sony session.
final class NativeView {
    private final AtomicBoolean active = new AtomicBoolean();
    private volatile Process child;

    void stop() {
        Process process = child;
        if (process != null) process.destroyForcibly();
    }

    private static byte[] calibration() throws IOException {
        try (InputStream input = Desktop.class.getResourceAsStream("/web/resolve.js")) {
            if (input == null) throw new IOException("Missing calibration");
            String script = new String(input.readAllBytes(), StandardCharsets.US_ASCII);
            int start = script.indexOf("atob('") + 6;
            byte[] data = Base64.getDecoder().decode(script.substring(start, script.indexOf("')", start)));
            if (data.length != 33*33*33*3) throw new IOException("Invalid calibration");
            return data;
        }
    }

    String run(String options, Monitor camera, boolean test) {
        String fallback = "{\"native\":false}";
        if (!options.matches("[0-9]{2,4}:[0-9]{1,4}:[0-3]:[01]:(18|25|30)") ||
                !active.compareAndSet(false,true)) return fallback;
        try {
            Path jar = Path.of(Desktop.class.getProtectionDomain().getCodeSource().getLocation().toURI());
            Path exe = jar.resolveSibling("viewfinder.exe");
            if (!Files.isRegularFile(exe)) return fallback;
            String[] args = options.split(":");
            var builder = new ProcessBuilder(exe.toString(), test ? "test-dx" : "live",
                    args[0],args[1],args[2],args[3],args[4]);
            builder.redirectError(ProcessBuilder.Redirect.DISCARD);
            Process process = builder.start();
            child = process;
            int frames = 0;
            try (var output = new DataOutputStream(process.getOutputStream());
                 var input = process.getInputStream()) {
                output.write(calibration());
                output.flush();
                if (input.read() != 'R') return fallback;
                while (process.isAlive() && (!test || frames < 120)) {
                    try (InputStream frame = camera.frameStream()) {
                        if (frame == null) {
                            Thread.sleep(20);
                            continue;
                        }
                        int n = frame.available();
                        if (n < 5 || n > 8*1024*1024) return fallback;
                        output.writeInt(Integer.reverseBytes(n));
                        if (frame.transferTo(output) != n) return fallback;
                        output.flush();
                    }
                    int status = input.read();
                    if (status == 'X') break;
                    if (status == 'P') frames++;
                    else if (status != 'B') return fallback;
                }
                return "{\"native\":true,\"frames\":" + frames + "}";
            }
        } catch (Exception unavailable) {
            return fallback;
        } finally {
            stop();
            child = null;
            active.set(false);
        }
    }
}
