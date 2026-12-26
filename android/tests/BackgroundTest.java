package dev.luma.monitor;

import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.UUID;

/** Drive the same visibility and expiry hooks as the Activity without an emulator. */
public final class BackgroundTest implements Transport {
    private int calls;
    private boolean closed;

    @Override public byte[] call(int op, byte[] out, int... params) {
        if (closed) throw new AssertionError();
        calls++;
        if (op == 0x1001) return ByteBuffer.allocate(64).position(32).put((byte) 7)
                .put("ZV-E10\0".getBytes(StandardCharsets.UTF_16LE)).array();
        if (op == 0x9209) return ByteBuffer.allocate(23).order(ByteOrder.LITTLE_ENDIAN).putLong(1)
                .putShort((short) 0xD218).putShort((short) 6).putShort((short) 0x100)
                .putInt(0).putInt(88).put((byte) 0).array();
        if (op == 0x1009) return new byte[]{-1,-40,-1,8,-1,-39};
        return new byte[0];
    }

    @Override public void close() { closed = true; }

    public static void main(String[] args) throws Exception {
        BackgroundTest camera = new BackgroundTest();
        try (Monitor app = new Monitor(() -> camera, UUID.randomUUID())) {
            if (!app.command("usb").contains("\"online\":true")) throw new AssertionError();
            int before = camera.calls;
            app.visible(false);
            if (app.frameStream() != null || app.frame() != null || !app.command("status").contains("\"battery\":88")
                    || !app.command("af").contains("\"error\"") || camera.calls != before) throw new AssertionError();
            app.visible(true);
            try (InputStream jpeg = app.frameStream()) {
                if (jpeg == null || jpeg.available() != 6 || camera.calls != before + 1) throw new AssertionError();
            }
            app.visible(false);
            app.expireBackground();
            app.visible(true);
            if (!app.command("status").contains("\"online\":false") || !camera.closed || app.frameStream() != null)
                throw new AssertionError();
        }
        System.out.println("Background pause, resume and expiry OK");
    }
}
