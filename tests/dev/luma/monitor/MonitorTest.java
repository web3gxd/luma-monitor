package dev.luma.monitor;

import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

/** Synthetic SDIO descriptors and commands only. No USB manager, sockets or hardware. */
public final class MonitorTest {
    private static final int AUTO = 0x00ffffff;
    private static final int SPEED = 0x000103e8; // 1/1000 s
    private static final String PREVIEW = "http://192.168.122.1:60152/liveviewstream?%21";

    private static void check(boolean ok) {
        if (!ok) throw new AssertionError();
    }

    private static ByteBuffer bytes() {
        return ByteBuffer.allocate(2048).order(ByteOrder.LITTLE_ENDIAN);
    }

    private static byte[] trim(ByteBuffer b) {
        return Arrays.copyOf(b.array(), b.position());
    }

    private static void string(ByteBuffer b, String value) {
        b.put((byte) (value.length() + 1)).put((value + "\0").getBytes(StandardCharsets.UTF_16LE));
    }

    private static void number(ByteBuffer b, int code, int value) {
        b.putShort((short) code).putShort((short) 6).putShort((short) 0x100).putInt(0).putInt(value).put((byte) 0);
    }

    private static void choice(ByteBuffer b, int code, int access, int enabled, int value, int... choices) {
        b.putShort((short) code).putShort((short) 6).put((byte) access).put((byte) enabled)
                .putInt(0).putInt(value).put((byte) 2).putShort((short) choices.length);
        for (int item : choices) b.putInt(item);
    }

    private static void parser() throws IOException {
        ByteBuffer legacy = bytes().putLong(4);
        choice(legacy, 0xD21E, 1, 1, AUTO);
        choice(legacy, 0xD226, 1, 1, 100, AUTO, 100, 200);
        number(legacy, 0xD218, 91);
        choice(legacy, 0xD20D, 1, 1, SPEED, SPEED, 0x000F000A);
        Properties parsed = Properties.parse(trim(legacy));
        String text = parsed.json();
        check(text.contains("\"iso\":{\"value\":100,\"choices\":[16777215, 100, 200]"));
        check(text.indexOf("\"iso\"") == text.lastIndexOf("\"iso\""));
        check(parsed.value(0xD218) == 91 && parsed.value(0xD20D) == SPEED);
        FakeUsb fake = new FakeUsb();
        parsed.set(fake, "iso", AUTO);
        check(fake.writes.equals(List.of(new Write(0x9205, 0xD226, AUTO, 4))));

        ByteBuffer dual = bytes().putLong(4);
        choice(dual, 0xD226, 1, 1, AUTO, AUTO);
        choice(dual, 0xD21E, 1, 1, 200, AUTO, 100, 200);
        dual.putShort((short) 1).putInt(200);
        choice(dual, 0xD20D, 1, 1, SPEED, SPEED);
        dual.putShort((short) 0); // Nothing currently settable.
        dual.putShort((short) 0xD278).putShort((short) 0xffff).putShort((short) 0x100).put((byte) 0);
        string(dual, PREVIEW);
        dual.put((byte) 0);
        parsed = Properties.parse(trim(dual));
        check(PREVIEW.equals(parsed.url));
        check(parsed.json().contains("\"shutter\":{\"value\":66536,\"choices\":[]"));
        parsed.set(fake, "iso", 200);
        check(fake.writes.get(1).equals(new Write(0x9205, 0xD21E, 200, 4)));
        for (byte[] bad : List.of(new byte[0], trim(bytes().putLong(4097)),
                Arrays.copyOf(trim(dual), dual.position() - 3), trim(dual.put((byte) 0)))) {
            try { Properties.parse(bad); throw new AssertionError(); } catch (IOException expected) { }
        }
    }

    record Write(int op, int property, int value, int width) { }

    private static class FakeUsb implements Transport {
        final List<Write> writes = new ArrayList<>();
        final List<Integer> phases = new ArrayList<>();
        String model = "ZV-E10";
        int dest = 1, recording = 0, touch = 1, shots = 10, frameError, rejectedRequests;
        boolean closed, detached;
        byte[] image;
        Runnable onStatus, onWrite;

        private byte[] properties() {
            ByteBuffer b = bytes().putLong(11);
            number(b, 0xD222, dest);
            number(b, 0xD249, shots);
            number(b, 0xD21D, recording);
            number(b, 0xD284, touch);
            // A compact control descriptor with a 4-byte value type but only 4 reserved bytes.
            b.putShort((short) 0xD2E4).putShort((short) 6).put((byte) 0x82).put((byte) 1)
                    .putInt(0).put((byte) 1);
            choice(b, 0xD21E, 1, 1, 200, AUTO, 100, 200);
            b.putShort((short) 2).putInt(100).putInt(200);
            choice(b, 0xD20D, 1, 1, SPEED, SPEED);
            choice(b, 0xD23F, 0, 1, 1, 1, 2);
            choice(b, 0xD26A, 1, 2, 1, 1, 2);
            choice(b, 0xD2CA, 1, 1, 1, 1, 2);
            b.putShort((short) 0x5010).putShort((short) 3).putShort((short) 0x101).putInt(0)
                    .put((byte) 1).putShort((short) -300).putShort((short) 300).putShort((short) 300);
            return trim(b);
        }

        @Override public byte[] call(int op, byte[] out, int... params) throws IOException {
            check(!closed);
            if (detached) throw new IllegalStateException("USB detached");
            switch (op) {
                case 0x1001:
                    ByteBuffer device = bytes().position(31);
                    string(device, "Sony");
                    string(device, model);
                    return trim(device);
                case 0x1002: case 0x1003: break;
                case 0x9201: phases.add(params[0]); break;
                case 0x9202:
                    phases.add(params[0]);
                    return trim(bytes().putShort((short) 300).putInt(1).putShort((short) 0xD21E)
                            .putInt(1).putShort((short) 0xD2E4));
                case 0x9209:
                    if (params.length > 0) {
                        rejectedRequests++;
                        throw new PtpError(0x201D);
                    }
                    if (onStatus != null) onStatus.run();
                    return properties();
                case 0x1009:
                    check(params[0] == 0xffffc002);
                    if (frameError != 0) throw new PtpError(frameError);
                    if (image != null) return image;
                    return new byte[]{8, 0, 0, 0, 7, 0, 0, 0, -1, -40, -1, 4, 3, -1, -39, 0};
                case 0x9205: case 0x9207:
                    ByteBuffer data = ByteBuffer.wrap(out).order(ByteOrder.LITTLE_ENDIAN);
                    int value = out.length == 2 ? data.getShort() : data.getInt();
                    writes.add(new Write(op, params[0], value, out.length));
                    if (onWrite != null) onWrite.run();
                    break;
                default: throw new AssertionError("Unexpected PTP operation " + op);
            }
            return new byte[0];
        }

        @Override public void close() {
            closed = true;
            if (detached) throw new IllegalStateException("Already detached");
        }
    }

    private static void controls() {
        FakeUsb fake = new FakeUsb();
        try (Monitor monitor = new Monitor(() -> fake, UUID.randomUUID())) {
            check(monitor.command("usb").contains("\"online\":true"));
            check(fake.phases.equals(List.of(1, 2, 300, 3)));
            fake.frameError = 0x200f;
            for (int i = 0; i < 6; i++) check(monitor.frame() == null);
            fake.frameError = 0;
            check(Arrays.equals(monitor.frame(), new byte[]{-1, -40, -1, 4, 3, -1, -39}));
            for (String command : List.of("photo", "stop", "mf:-8", "zoom:2", "tap:640:479", "tap:0:-1",
                    "tap:0:1:", "zoom:1:0", "mf:1:", "set:iso:100:",
                    "set:iso:16777215", "set:profile:2", "set:quality:2", "set:0xD2CA:1", "set:ev:-200",
                    "set:ev:65536", "set:iso:-1", "set:iso:NaN", "format", "0x100B")) {
                check(monitor.command(command).contains("\"error\""));
            }
            fake.dest = 0x10;
            check(monitor.command("photo:extra").contains("\"error\""));
            fake.shots = 0;
            check(monitor.command("photo").contains("\"error\""));
            fake.shots = 12;
            fake.recording = 1;
            check(monitor.command("photo").contains("\"error\""));
            check(monitor.command("start").contains("\"error\""));
            check(monitor.command("start:").contains("\"error\""));
            check(fake.rejectedRequests == 1);
            check(fake.writes.isEmpty());
            monitor.command("stop");
            fake.recording = 0;
            monitor.command("start");
            monitor.command("mf:-2");
            monitor.command("tap:639:479");
            monitor.command("zoom:1");
            monitor.command("set:iso:100");
            monitor.command("set:shutter:" + SPEED);
            monitor.command("set:ev:-300");
            fake.dest = 0x11;
            monitor.command("photo");
            check(fake.writes.equals(List.of(
                    new Write(0x9207, 0xD2C8, 1, 2), new Write(0x9207, 0xD2C8, 2, 2),
                    new Write(0x9207, 0xD2D1, -2, 2), new Write(0x9207, 0xD2E4, 639 << 16 | 479, 4),
                    new Write(0x9207, 0xD2DD, 1, 2), new Write(0x9207, 0xD2DD, 0, 2),
                    new Write(0x9205, 0xD21E, 100, 4), new Write(0x9205, 0xD20D, SPEED, 4),
                    new Write(0x9205, 0x5010, -300, 2),
                    new Write(0x9207, 0xD2C1, 2, 2), new Write(0x9207, 0xD2C2, 2, 2),
                    new Write(0x9207, 0xD2C2, 1, 2), new Write(0x9207, 0xD2C1, 1, 2))));
            monitor.command("disconnect");
            check(fake.closed && monitor.frame() == null);
        }
        FakeUsb wrong = new FakeUsb();
        wrong.model = "ZV-E10M2";
        try (Monitor monitor = new Monitor(() -> wrong, UUID.randomUUID())) {
            check(monitor.command("usb").contains("\"error\""));
            check(wrong.closed && wrong.writes.isEmpty());
        }
    }

    private static void pausedControls() {
        for (String action : List.of("start", "stop", "photo", "set:iso:100")) {
            for (boolean resume : new boolean[]{false, true}) {
                FakeUsb fake = new FakeUsb();
                fake.dest = 0x11;
                fake.recording = action.equals("stop") ? 1 : 0;
                try (Monitor app = new Monitor(() -> fake, UUID.randomUUID())) {
                    check(app.command("usb").contains("\"online\":true"));
                    fake.onStatus = () -> {
                        app.visible(false);
                        if (resume) app.visible(true);
                    };
                    check(app.command(action).contains("\"error\"") && fake.writes.isEmpty());
                    fake.onStatus = null;
                    if (resume) {
                        check(app.command("mf:1").contains("\"online\":true"));
                        check(fake.writes.size() == 1);
                    }
                    app.command("disconnect");
                    check(fake.closed);
                }
            }
        }
        for (int pressed : List.of(1, 2)) {
            FakeUsb fake = new FakeUsb();
            fake.dest = 0x11;
            try (Monitor app = new Monitor(() -> fake, UUID.randomUUID())) {
                check(app.command("usb").contains("\"online\":true"));
                fake.onWrite = () -> {
                    if (fake.writes.size() == pressed) app.visible(false);
                };
                String result = app.command("photo");
                check(result.contains("\"error\"") == (pressed == 1));
                check(fake.writes.size() == 2 * pressed);
                for (int i = 0; i < pressed; i++) {
                    check(fake.writes.get(i).equals(new Write(0x9207, 0xD2C1 + i, 2, 2)));
                    check(fake.writes.get(2*pressed-1-i).equals(new Write(0x9207, 0xD2C1 + i, 1, 2)));
                }
            }
        }
    }

    private static byte[] preview(Monitor monitor) throws Exception {
        CompletableFuture<byte[]> result = new CompletableFuture<>();
        monitor.requestFrame(result::complete);
        return result.get(1, TimeUnit.SECONDS);
    }

    private static void asyncPreview() throws Exception {
        FakeUsb fake = new FakeUsb();
        Monitor monitor = new Monitor(() -> fake, UUID.randomUUID());
        try (monitor) {
            check(preview(monitor) == null);
            check(monitor.command("usb").contains("\"online\":true"));
            byte[] expected = monitor.frame();
            byte[] first = preview(monitor);
            checkMessage(first, expected);
            java.util.Random random = new java.util.Random(709);
            byte[] previous = null;
            for (int length : new int[]{166782, 156000, 171234, 180220, 180221, 1000000, 7}) {
                byte[] jpeg = fake.image = new byte[length];
                random.nextBytes(jpeg);
                jpeg[0] = jpeg[2] = jpeg[length-2] = -1;
                jpeg[1] = -40;
                jpeg[length-1] = -39;
                byte[] packet = preview(monitor);
                checkMessage(packet, jpeg);
                if (length==156000 || length==171234 || length==180220) check(packet == previous);
                previous = packet;
            }
            fake.image = null;
            monitor.visible(false);
            check(preview(monitor) == null);
            monitor.visible(true);
            fake.frameError = 0x2019;
            for (int i = 0; i < 10; i++) check(preview(monitor) == null);
            fake.frameError = 0;
            checkMessage(preview(monitor), expected);
            fake.frameError = 0x2002;
            for (int i = 0; i < 5; i++) check(preview(monitor) == null);
            check(fake.closed && fake.writes.isEmpty());
        }
        check(preview(monitor) == null);
        FakeUsb unplugged = new FakeUsb();
        try (Monitor app = new Monitor(() -> unplugged, UUID.randomUUID())) {
            check(app.command("usb").contains("\"online\":true"));
            unplugged.detached = true;
            for (int i = 0; i < 5; i++) check(preview(app) == null);
            check(unplugged.closed && app.command("status").contains("Live View"));
            app.command("disconnect");
            check(app.command("status").contains("\"online\":false"));
        }
    }

    private static void pooledPreview(boolean alternate) throws Exception {
        class PooledUsb extends FakeUsb implements PreviewSource {
            final PreviewBuffer pool = new PreviewBuffer();
            byte[] source;

            @Override public InputStream frameStream() {
                source = pool.borrow(image.length);
                System.arraycopy(image, 0, source, 0, image.length);
                return pool.open(source, 0, image.length);
            }
        }
        PooledUsb fake = new PooledUsb();
        byte[] large = new byte[310*1024], middle = new byte[295*1024], small = new byte[90*1024];
        byte[] reduced = alternate ? new byte[190*1024] : small;
        for (byte[] jpeg : List.of(large, middle, small, reduced)) {
            Arrays.fill(jpeg, (byte)(jpeg.length / 1024));
            jpeg[0] = jpeg[2] = jpeg[jpeg.length-2] = -1;
            jpeg[1] = -40;
            jpeg[jpeg.length-1] = -39;
        }
        try (Monitor app = new Monitor(() -> fake, UUID.randomUUID())) {
            check(app.command("usb").contains("\"online\":true"));
            fake.image = large;
            byte[] first = preview(app);
            check(first == fake.source);
            app.visible(false);
            check(preview(app) == null && app.frameStream() == null);
            app.visible(true);
            fake.image = small;
            byte[] second;
            try (InputStream http = app.frameStream()) {
                check(fake.source != first);
                checkMessage(first, large);
                fake.image = large;
                second = preview(app);
                check(second == fake.source && second != first);
                fake.image = middle;
                check(preview(app) == first && first == fake.source);
                checkMessage(first, middle); // Includes clearing old JPEG bytes up to the trailer.
                check(Arrays.equals(http.readAllBytes(), small));
            }
            fake.image = small;
            byte[] compact = preview(app);
            checkMessage(compact, small);
            for (int i = 0; i < 4; i++) {
                fake.image = large;
                check(preview(app) == second && second == fake.source);
                fake.image = small;
                check(preview(app) == compact && compact == fake.source);
            }
            // After a sustained drop in size, the old large array must stop circulating.
            fake.image = reduced;
            checkMessage(preview(app), reduced);
            int direct = 0;
            for (int i = 0; i < 8; i++) {
                fake.image = i % 2 == 0 ? small : reduced;
                byte[] packet = preview(app);
                checkMessage(packet, fake.image);
                if (packet == fake.source) direct++;
            }
            if (direct != 8) throw new AssertionError("Direct packets after shrinking: " + direct + "/8");
        }
    }

    private static void checkMessage(byte[] packet, byte[] jpeg) {
        int end = packet.length-4;
        int length = ByteBuffer.wrap(packet).order(ByteOrder.LITTLE_ENDIAN).getInt(end);
        check(length == jpeg.length && end >= length);
        check(Arrays.equals(packet, 0, length, jpeg, 0, length));
        for (int i=length; i<end; i++) check(packet[i]==0);
    }

    public static void main(String[] args) throws Exception {
        parser();
        controls();
        pausedControls();
        asyncPreview();
        pooledPreview(false);
        pooledPreview(true);
        System.out.println("Monitor synthetic SDIO OK");
    }
}
