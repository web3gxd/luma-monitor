package dev.luma.monitor;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.net.InetSocketAddress;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.UUID;

/** Test-only client linked to the saved Preview 7 jar and DLL. No WIA device is opened. */
public final class Preview7 {
    private static final BufferedReader control = new BufferedReader(new InputStreamReader(System.in));

    private static void barrier(String stage) throws Exception {
        System.out.println("SYNC " + stage);
        if (!"go".equals(control.readLine())) throw new AssertionError();
    }

    private static void frame(Monitor camera) throws Exception {
        try (var stream = camera.frameStream()) {
            if (stream.available() != 98304 || stream.read() != 255 || stream.read() != 216)
                throw new AssertionError();
            stream.skipNBytes(98300);
            if (stream.read() != 255 || stream.read() != 217) throw new AssertionError();
        }
    }

    private interface Task { void run() throws Exception; }

    private static final class Replay extends UsbPtp {
        private final byte[] packet;
        private int offset;

        Replay(String name) throws Exception {
            packet = Files.readAllBytes(Path.of("build/sony-compare/" + name + ".bin"));
        }

        @Override void send(byte[] request) {
            System.arraycopy(request, 8, packet, 8, 4);
            System.arraycopy(request, 8, packet, packet.length - 4, 4);
            offset = 0;
        }

        @Override int receive(byte[] dst) {
            int n = Math.min(dst.length, packet.length - offset);
            System.arraycopy(packet, offset, dst, 0, n);
            offset += n;
            return n;
        }

        @Override public void close() {}

        void run(String name, byte[] jpg) throws Exception {
            try (var full = frameStream()) {
                if (!Arrays.equals(jpg, full.readAllBytes())) throw new AssertionError();
            }
            Task frame = () -> {
                try (var input = frameStream()) {
                    if (input.available() != jpg.length || input.read() != 255 || input.read() != 216)
                        throw new AssertionError();
                    input.skipNBytes(jpg.length - 4);
                    if (input.read() != 255 || input.read() != 217) throw new AssertionError();
                }
            };
            for (int i = 0; i < 500; i++) frame.run();
            time(name, 3000, frame);
        }
    }

    private static void time(String name, int count, Task task) throws Exception {
        long[] samples = new long[count];
        for (int i = 0; i < count; i++) {
            long start = System.nanoTime();
            task.run();
            samples[i] = System.nanoTime() - start;
        }
        Arrays.sort(samples);
        System.out.println("TIME " + name + " " + samples[count/2] + " " + samples[count*95/100]);
    }

    private static String command(Monitor camera, String action) {
        String status = camera.command(action);
        if (!status.contains("\"online\":true")) throw new AssertionError(status);
        return status;
    }

    public static void main(String[] args) throws Exception {
        if (!NativeCore.useTransport()) throw new AssertionError("Preview 7 native transport missing");
        var address = new InetSocketAddress("127.0.0.1", Integer.parseInt(System.getenv("LUMA_SONY_PORT")));
        var guid = new UUID(0x4d4d4d4d4d4d4d4dL, 0x4d4d4d4d4d4d4d4dL);
        try (var camera = new Monitor(() -> new Wifi(address, guid), guid)) {
            command(camera, "usb"); // Inject the loopback Wifi transport, never WinUsb.
            for (int i = 0; i < 100; i++) frame(camera);
            for (int i = 0; i < 20; i++) command(camera, "status");
            barrier("ready");
            time("frame", 1000, () -> frame(camera));
            time("status", 200, () -> {
                if (!command(camera, "status").contains("\"battery\":84")) throw new AssertionError();
            });
            barrier("preview");
            for (String action : new String[]{"set:iso:100","tap:639:479","cancel","start","stop","photo"})
                command(camera, action);
            String status = command(camera, "status");
            for (String field : new String[]{"\"iso\":{\"value\":100,", "\"rec\":0,", "\"photos\":741,", "\"tracking\":0,"})
                if (!status.contains(field)) throw new AssertionError(status);
            long start = System.nanoTime();
            try (var file = camera.takePhotoFile()) {
                System.out.println("TIME raw " + (System.nanoTime() - start) + " 0");
                var bytes = file.bytes();
                if (!file.name().equals("DSC01234.ARW") || bytes.remaining() != (24 << 20)
                        || bytes.get(0)!='I' || bytes.get(1)!='I' || bytes.get(2)!=42 || bytes.get(3)!=0)
                    throw new AssertionError();
                for (int i = 4; i < bytes.remaining(); i++) if (bytes.get(i) != 0x5a) throw new AssertionError();
            }
            try (var file = camera.takePhotoFile()) {
                if (!file.name().equals("DSC01234.JPG") ||
                        !file.bytes().equals(ByteBuffer.wrap(Files.readAllBytes(Path.of("web/teton.jpg")))))
                    throw new AssertionError();
            }
            if (camera.takePhotoFile() != null) throw new AssertionError();
            barrier("done");
        }
        byte[] jpg = Files.readAllBytes(Path.of("web/teton.jpg"));
        for (String name : new String[]{"usb", "bare"}) new Replay(name).run(name, jpg);
    }
}
