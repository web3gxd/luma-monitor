package dev.luma.monitor;

import java.io.InputStream;
import java.lang.invoke.MethodHandles;
import java.lang.invoke.MethodType;
import java.util.Arrays;
import java.util.Random;
import java.util.UUID;

/** JVM replay of the final packet boundary, without ADB, USB timing or WebView. */
public final class PacketBenchmark {
    private static final class Replay implements Transport, PreviewSource {
        private final PreviewBuffer pool = new PreviewBuffer();
        final byte[] jpeg = new byte[172001];
        byte[] source;

        Replay() {
            new Random(709).nextBytes(jpeg);
            jpeg[0] = jpeg[2] = jpeg[jpeg.length-2] = -1;
            jpeg[1] = -40;
            jpeg[jpeg.length-1] = -39;
        }

        public InputStream frameStream() {
            source = pool.borrow(jpeg.length);
            System.arraycopy(jpeg,0,source,0,jpeg.length);
            return pool.open(source,0,jpeg.length);
        }

        public byte[] call(int op, byte[] output, int... params) { throw new AssertionError(); }
        public void close() {}
    }

    public static void main(String[] args) throws Throwable {
        var handle = MethodHandles.privateLookupIn(Monitor.class,MethodHandles.lookup())
                .findVirtual(Monitor.class,"packPreview",MethodType.methodType(byte[].class, Transport.class));
        Replay source = new Replay();
        try (Monitor app = new Monitor(() -> source, UUID.randomUUID())) {
            long[] times = new long[3000];
            long allocated = 0, direct = 0;
            for (int i = -600; i < times.length; ++i) {
                if (i==0) allocated = BenchAlloc.current();
                source.jpeg[10000]=(byte)i;
                long start=System.nanoTime();
                byte[] packet = (byte[])handle.invokeExact(app,(Transport)source);
                if (i>=0) {
                    times[i] = System.nanoTime()-start;
                    if (packet==source.source) direct++;
                }
                if (packet[10000]!=(byte)i || packet[0]!=-1 || packet[source.jpeg.length]!=0)
                    throw new AssertionError();
            }
            allocated = BenchAlloc.current()-allocated;
            Arrays.sort(times);
            System.out.printf(java.util.Locale.ROOT,
                    "frames=%d direct=%d Java=%.1f B/frame median=%.3f us p95=%.3f us%n",
                    times.length,direct,(double)allocated/times.length,times[1500]/1e3,times[2850]/1e3);
        }
    }
}
