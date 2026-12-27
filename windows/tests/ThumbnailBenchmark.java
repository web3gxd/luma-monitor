package dev.luma.monitor;

import com.sun.management.ThreadMXBean;
import java.lang.management.ManagementFactory;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.Locale;

/** Explicit fixture only. Measure JPEG thumbnails with a warm file cache, never a camera folder. */
public final class ThumbnailBenchmark {
    private static byte[] read(Path path, RawPreview preview) throws Exception {
        if (!Boolean.parseBoolean(System.getProperty("luma.nativeThumbnail","true")))
            return Thumbnail.read(path,preview);
        byte[] tiny=Thumbnail.nativePreview(path,preview);
        if (tiny==null) throw new AssertionError("Native thumbnail unavailable");
        return tiny;
    }

    public static void main(String[] args) throws Exception {
        Path path=Path.of(args[0]);
        boolean raw=path.toString().toUpperCase(Locale.ROOT).endsWith(".ARW");
        RawPreview preview=raw ? RawPreview.find(path, Files.size(path)) : null;
        if (raw && preview==null) throw new AssertionError("Expected a valid ARW preview");
        int count=Integer.parseInt(args[1]);
        if (count<5 || count>10000) throw new IllegalArgumentException("Expected 5..10000 iterations");
        ThreadMXBean bean=(ThreadMXBean)ManagementFactory.getThreadMXBean();
        long tid=Thread.currentThread().getId();
        long[] times=new long[count];
        int size=0;
        long allocated=0, cpu=0;
        for (int i=-8;i<count;i++) {
            if (i==0) {
                allocated=bean.getThreadAllocatedBytes(tid);
                cpu=bean.getCurrentThreadCpuTime();
            }
            long start=System.nanoTime();
            byte[] tiny=read(path,preview);
            if (i>=0) times[i]=System.nanoTime()-start;
            if (tiny.length<32 || tiny[0]!=-1 || tiny[1]!=-40
                    || tiny[tiny.length-2]!=-1 || tiny[tiny.length-1]!=-39)
                throw new AssertionError("Expected JPEG output");
            size=tiny.length;
        }
        cpu=bean.getCurrentThreadCpuTime()-cpu;
        allocated=bean.getThreadAllocatedBytes(tid)-allocated;
        Arrays.sort(times);
        System.out.printf(Locale.ROOT,"kind=%s n=%d size=%d allocated=%d cpu=%.3f ms=%.3f p95=%.3f%n",
                raw?"ARW":"JPEG",count,size,allocated/count,cpu*1e-6/count,
                times[count/2]*1e-6,times[count*95/100]*1e-6);
    }
}
