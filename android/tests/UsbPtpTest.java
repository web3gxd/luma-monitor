package dev.luma.monitor;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.ArrayDeque;
import java.util.Arrays;
import java.util.Queue;

/** Run on the JVM with Transport.java and UsbPtp.java, no camera or Android runtime. */
public final class UsbPtpTest extends UsbPtp {
    private final Queue<byte[]> replies = new ArrayDeque<>();
    private final Queue<byte[]> sent = new ArrayDeque<>();

    @Override int receive(byte[] buffer) {
        byte[] part = replies.remove();
        System.arraycopy(part, 0, buffer, 0, part.length);
        return part.length;
    }

    @Override void send(byte[] data) { sent.add(data.clone()); }
    @Override public void close() {}

    private static byte[] words(int... values) {
        ByteBuffer b = ByteBuffer.allocate(4 * values.length).order(ByteOrder.LITTLE_ENDIAN);
        for (int value : values) b.putInt(value);
        return b.array();
    }

    private static void match(byte[] actual, byte[] expected) {
        if (!Arrays.equals(actual, expected)) throw new AssertionError(Arrays.toString(actual));
    }

    private static void embeddedThumbnail() throws IOException {
        UsbPtpTest usb = new UsbPtpTest();
        // A bare frame with JPEG markers inside an APP1 payload, then a smaller
        // padded frame in the same pool. Never stop at the thumbnail's EOI.
        byte[] full = words(0xE1FFD8FF,0x78451000,0x00006669,0x01FFD8FF,0xD9FF0302,0x02FFDAFF,0xD9FF0504);
        byte[] small = words(0x01FFD8FF,0xD9FF0302);
        for (int id=0; id<4; id++) {
            byte[] data = id<2 ? full : small;
            int extra = id>=2 ? 8 : 0;
            usb.replies.add(words(12+data.length+extra, 0x10090002, id));
            usb.replies.add(Arrays.copyOf(data, data.length+extra));
            usb.replies.add(words(12, 0x20010003, id));
            if (id==0 || id==3) match(usb.frame(), data);
            else try (var stream = usb.frameStream()) { match(stream.readAllBytes(),data); }
        }
        // Padding on both sides, a short payload and a return to the Sony header.
        byte[] padded = ByteBuffer.allocate(4+full.length+3).position(4).put(full).array();
        usb.replies.add(words(12+padded.length, 0x10090002, 4));
        usb.replies.add(padded);
        usb.replies.add(words(12, 0x20010003, 4, 16, 0x10090002, 5, 0x01FFD8FF, 12, 0x20010003, 5,
                             28, 0x10090002, 6, 8, 8, 0x01FFD8FF, 0xD9FF0302, 12, 0x20010003, 6));
        try (var stream = usb.frameStream()) { match(stream.readAllBytes(),full); }
        if (usb.frameStream() != null) throw new AssertionError("Reused trailing bytes");
        try (var stream = usb.frameStream()) { match(stream.readAllBytes(),small); }
        Transport generic = new Transport() {
            @Override public byte[] call(int op, byte[] out, int... args) {return padded;}
            @Override public void close() {}
        };
        match(generic.frame(),full);
        try (var stream = new PreviewBuffer().jpeg(padded, padded.length)) { match(stream.readAllBytes(),full); }
    }

    public static void main(String[] args) throws IOException {
        embeddedThumbnail();
        UsbPtpTest usb = new UsbPtpTest();
        usb.replies.add(words(12, 0x20010003, 0));
        usb.call(0x1002, null, 1);
        match(usb.sent.remove(), words(16, 0x10020001, 0, 1));

        // Header split over two USB reads, then payload and response in a single read.
        usb.replies.add(words(20, 0x10090002));
        usb.replies.add(words(1, 0x01FFD8FF, 0xD9FF0302, 16, 0x20010003, 1, 888));
        match(usb.frame(), words(0x01FFD8FF, 0xD9FF0302));
        match(usb.sent.remove(), words(16, 0x10090001, 1, 0xFFFFC002));

        usb.replies.add(new byte[0]);
        usb.replies.add(words(12, 0x20010003, 2));
        usb.call(0x9205, words(100), 0xD21E);
        match(usb.sent.remove(), words(16, 0x92050001, 2, 0xD21E));
        match(usb.sent.remove(), words(16, 0x92050002, 2, 100));

        usb.replies.add(words(12, 0x200F0003, 3));
        try {
            usb.frame();
            throw new AssertionError("Missing PTP error");
        } catch (PtpError expected) {
            if (expected.code != 0x200F) throw expected;
        }
        for (byte[] bad : new byte[][]{words(12, 0x20010003, 73), words(0x7FFFFFFF, 0x10090002, 5)}) {
            usb.replies.add(bad);
            try {
                usb.frame();
                throw new AssertionError("Bad header accepted");
            } catch (IOException expected) {
                if (expected instanceof PtpError) throw expected;
            }
        }
        // False SOI in the preamble, real JPEG in two chunks, trailing AF data.
        usb.replies.add(words(40, 0x10090002, 6, 16));
        usb.replies.add(words(8, 0x01FFD8FF, 0xD9FF0302, 0x11FFD8FF));
        usb.replies.add(words(0xD9FF2322, 77, 12, 0x20010003, 6));
        byte[] first = usb.frame();
        match(first, words(0x11FFD8FF, 0xD9FF2322));
        // Unusable JPEG length, then a short or missing payload. No stale bytes.
        usb.replies.add(words(32, 0x10090002, 7, 8, 0x7FFFFFFF, 0x22FFD8FF, 0xD9FF2423, 42,
                              12, 0x20010003, 7, 16, 0x10090002, 8, 1, 12, 0x20010003, 8,
                              12, 0x20010003, 9));
        match(usb.frame(), words(0x22FFD8FF, 0xD9FF2423));
        if (usb.frame() != null || usb.frame() != null) throw new AssertionError("Stale frame");
        match(first, words(0x11FFD8FF, 0xD9FF2322));
        // Payload crosses a full 64 KiB transfer. The next call must receive its own response.
        byte[] large = new byte[90000];
        Arrays.fill(large, (byte) 31);
        large[0] = large[2] = large[89998] = -1;
        large[1] = -40;
        large[89999] = -39;
        usb.replies.add(words(90020, 0x10090002, 10, 8, 90000));
        usb.replies.add(Arrays.copyOfRange(large, 0, 65536));
        usb.replies.add(Arrays.copyOfRange(large, 65536, 90000));
        usb.replies.add(words(12, 0x20010003, 10, 12, 0x20010003, 11));
        match(usb.frame(), large);
        match(usb.call(0x1003, null), new byte[0]);
        System.out.println("USB PTP tests passed");
    }
}
