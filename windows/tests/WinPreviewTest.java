package dev.luma.monitor;

import com.sun.management.ThreadMXBean;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.management.ManagementFactory;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;

/** Repeated responses from a synthetic WIA driver. No COM or hardware. */
public final class WinPreviewTest implements Transport {
    private static final int SIZE = 98304, RUNS = 600;
    private final ByteBuffer packet = ByteBuffer.allocateDirect(30 + 16 + SIZE).order(ByteOrder.LITTLE_ENDIAN);
    private final PreviewBuffer pool = new PreviewBuffer();
    private long checksum;
    private final OutputStream client = new OutputStream() {
        @Override public void write(int b) { throw new AssertionError("Unexpected byte by byte transfer"); }
        @Override public void write(byte[] bytes, int off, int size) {
            assert size == SIZE && bytes[off] == -1 && bytes[off+size-1] == -39;
            checksum += bytes[off+3];
        }
    };

    @Override public byte[] call(int op, byte[] out, int... params) throws IOException {
        assert op == 0x1009 && params[0] == 0xffffc002;
        return WinUsb.decode(packet, packet.capacity());
    }

    @Override public void close() {}

    private void run(int n, boolean pooled) throws IOException {
        for (int i=0;i<n;i++) {
            packet.put(49,(byte)(i+1));
            if (pooled) {
                try (InputStream jpeg = WinUsb.decodePreview(packet, packet.capacity(), pool)) {
                    if (jpeg == null || jpeg.available() != SIZE || jpeg.transferTo(client) != SIZE)
                        throw new AssertionError("Incomplete WIA frame");
                }
            } else {
                client.write(frame());
            }
        }
    }

    private void measure() throws IOException {
        packet.putShort(0, (short) 0x2001).putInt(30, 16).putInt(34, SIZE)
                .putInt(46, 0x01ffd8ff).putShort(packet.capacity()-2, (short) 0xd9ff);
        run(50,false);
        run(50,true);
        ThreadMXBean memory = (ThreadMXBean) ManagementFactory.getThreadMXBean();
        long id = Thread.currentThread().getId();
        long start = memory.getThreadAllocatedBytes(id);
        checksum = 0;
        run(RUNS,false);
        long expected = checksum;
        checksum = 0;
        long mid = memory.getThreadAllocatedBytes(id);
        run(RUNS,true);
        long end = memory.getThreadAllocatedBytes(id);
        assert checksum == expected && expected != 0;
        System.out.printf("WIA %d-byte frame allocation: previous %d, pooled %d bytes/frame%n",
                SIZE,(mid-start)/RUNS,(end-mid)/RUNS);
        assert end-mid < (mid-start)/10;
        try (InputStream a = WinUsb.decodePreview(packet,packet.capacity(),pool)) {
            packet.put(49,(byte)42);
            try (InputStream b = WinUsb.decodePreview(packet,packet.capacity(),pool)) {
                a.skipNBytes(3);
                b.skipNBytes(3);
                assert a.read() == (RUNS & 255) && b.read() == 42;
            }
        }
        packet.putShort(0,(short)0x2019);
        try {
            WinUsb.decodePreview(packet,packet.capacity(),pool);
            throw new AssertionError("Busy response decoded");
        } catch (PtpError expectedBusy) { assert expectedBusy.code == 0x2019; }
        packet.putShort(0,(short)0x2001);
        assert WinUsb.decodePreview(packet,30,pool) == null;
        assert WinUsb.decodePreview(packet,packet.capacity()-2,pool) == null;
    }

    public static void main(String[] args) throws Exception {
        new WinPreviewTest().measure();
    }
}
