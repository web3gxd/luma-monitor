package dev.luma.monitor;

import java.lang.management.ManagementFactory;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Locale;
import com.sun.management.ThreadMXBean;

/** Measure the path after the WIA driver has filled the buffer. No COM or real camera. */
public final class WiaPhotoBenchmark {
    private static void fill(ByteBuffer packet, int size) {
        packet.order(ByteOrder.LITTLE_ENDIAN).putShort(0, (short) 0x2001);
        for (int i=0;i<size;i++) packet.put(i+30,(byte)(i*13+(i>>>8)+(i>>>17)));
        packet.putInt(30,0x002a4949);
    }

    private static void check(Path file, int size) throws Exception {
        if (Files.size(file)!=size) throw new AssertionError("Wrong length");
        try (var in=Files.newInputStream(file)) {
            byte[] block=new byte[65536];
            int i=0;
            for (int n;(n=in.read(block))>0;) {
                for (int pos=0;pos<n;pos++,i++) {
                    byte value=i<4?(byte)(0x002a4949 >>> (i*8)):(byte)(i*13+(i>>>8)+(i>>>17));
                    if (block[pos]!=value) throw new AssertionError("Wrong byte "+i);
                }
            }
            if (i!=size) throw new AssertionError("Short read");
        }
    }

    public static void main(String[] args) throws Exception {
        int mb=Integer.parseInt(args[0]);
        if (mb<1 || mb>64) throw new IllegalArgumentException("Expected 1..64 MiB");
        int size=(mb<<20)-13;
        var metrics=(ThreadMXBean)ManagementFactory.getThreadMXBean();
        var pending=PhotoFolder.class.getDeclaredField("waiting");
        pending.setAccessible(true);
        var root=Files.createTempDirectory("LUMA-WIA-");
        Path file=root.resolve("TEST.ARW");
        try (var folder=new PhotoFolder()) {
            folder.open(root);
            var packets=new WinUsb.PhotoBuffer();
            try (var warm=packets.read("TEST.ARW",size,1,packet->{
                fill(packet,size);
                return packet.capacity();
            })) {
                if (!warm.bytes().isDirect()) throw new AssertionError("Unexpected heap copy");
            }
            long start=System.nanoTime(), cpu=metrics.getCurrentThreadCpuTime();
            long memory=metrics.getCurrentThreadAllocatedBytes();
            // WIA reuses the same filled memory. Exclude fixture generation from the measurement.
            Monitor.PhotoFile photo=packets.read("TEST.ARW",size,1,ByteBuffer::capacity);
            pending.set(folder,photo);
            folder.command("list:0",null);
            double ms=(System.nanoTime()-start)/1e6;
            double used=(metrics.getCurrentThreadAllocatedBytes()-memory)/1048576.0;
            double work=(metrics.getCurrentThreadCpuTime()-cpu)/1e6;
            check(file,size);
            System.out.printf(Locale.US,"OK bytes=%d elapsed_ms=%.3f thread_ms=%.3f alloc_MiB=%.4f%n",size,ms,work,used);
        } finally {
            Files.deleteIfExists(file);
            Files.delete(root);
        }
    }
}
