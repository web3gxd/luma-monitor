package dev.luma.monitor;

import com.sun.management.ThreadMXBean;
import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.lang.management.ManagementFactory;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.Arrays;
import java.util.zip.CRC32;

/** JDK 17 only. Synthetic USB packets, including a split payload and trailing AF metadata. */
public final class UsbPreviewTest extends UsbPtp {
    private final ByteBuffer packet = ByteBuffer.allocate(140000).order(ByteOrder.LITTLE_ENDIAN);
    private int n, read;

    @Override void send(byte[] request) {
        int length = 98304 + (n & 3) * 1024;
        Arrays.fill(packet.array(), 140 + 98304 - 2, 140 + length, (byte) 31);
        int end = 12 + 128 + length + 256;
        packet.clear().putInt(end).putInt(0x10090002).put(request, 8, 4)
              .putInt(128).putInt(length).putInt(128 + length).putInt(256);
        packet.position(140).putInt(0x00ffd8ff).putInt(n++);
        packet.position(140 + length - 2).putShort((short) 0xd9ff);
        packet.position(end).putInt(12).putInt(0x20010003).put(request, 8, 4);
        read = 0;
    }

    @Override int receive(byte[] buffer) {
        int count = Math.min(buffer.length, packet.position() - read);
        System.arraycopy(packet.array(), read, buffer, 0, count);
        read += count;
        return count;
    }
    @Override public void close() {}

    private void verify() throws IOException {
        try (InputStream a = frameStream(); InputStream b = frameStream()) {
            if (a.available() != 98304 || b.available() != 99328) throw new AssertionError();
            if (!Arrays.equals(a.readNBytes(8), new byte[]{-1,-40,-1,0,0,0,0,0})) throw new AssertionError();
            b.close();
            b.close();
            if (b.read() != -1) throw new AssertionError();
            try (InputStream c = frameStream()) {
                if (c.available() != 100352 || a.available() != 98296) throw new AssertionError();
            }
        }
    }

    private long run(boolean stream, int count) throws Exception {
        n = 0;
        byte[] chunk = new byte[16384];
        CRC32 crc = new CRC32();
        for (int i = 0; i < count; i++) {
            try (InputStream in = stream ? frameStream() : new ByteArrayInputStream(frame())) {
                if (in.available() != 98304 + (i & 3) * 1024) throw new AssertionError();
                for (int size; (size = in.read(chunk)) != -1;) crc.update(chunk, 0, size);
            }
        }
        return crc.getValue();
    }

    public static void main(String[] args) throws Exception {
        UsbPreviewTest test = new UsbPreviewTest();
        test.verify();
        ThreadMXBean bean = (ThreadMXBean) ManagementFactory.getThreadMXBean();
        long id = Thread.currentThread().getId();
        if (test.run(false, 500) != test.run(true, 500)) throw new AssertionError();
        int count = 2500;
        long crc = -1;
        for (int pass = 0; pass < 6; pass++) {
            boolean stream = (pass & 1) == 1;
            long alloc = bean.getThreadAllocatedBytes(id), cpu = bean.getCurrentThreadCpuTime();
            long result = test.run(stream, count);
            cpu = bean.getCurrentThreadCpuTime() - cpu;
            alloc = bean.getThreadAllocatedBytes(id) - alloc;
            if (crc != -1 && crc != result) throw new AssertionError();
            crc = result;
            System.out.printf("%s: %.1f bytes/frame, %.2f us CPU/frame, CRC %08x%n",
                    stream ? "stream" : "array", alloc / (double) count, cpu / (1000. * count), crc);
        }
    }
}
