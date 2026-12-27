package dev.luma.monitor;

import java.lang.management.ManagementFactory;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Locale;
import com.sun.management.ThreadMXBean;

/** Run after check.ps1. Only the current thread is measured. All inputs are disposable. */
public final class FolderBenchmark {
    private static final String XMP = """
        <x:xmpmeta xmlns:x="adobe:ns:meta/">
        <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
        <rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/"
          xmlns:xmpDM="http://ns.adobe.com/xmp/1.0/DynamicMedia/"
          xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
          crs:Exposure2012="+0.55" crs:WhiteBalance="As Shot" xmp:Rating="4" xmpDM:pick="1" xmpDM:good="True">
          <crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 0</rdf:li><rdf:li>255, 255</rdf:li></rdf:Seq></crs:ToneCurvePV2012>
        </rdf:Description></rdf:RDF></x:xmpmeta>
        """;

    public static void main(String[] args) throws Exception {
        int n = args.length == 0 ? 1000 : Integer.parseInt(args[0]);
        if (n < 6 || n > 5000) throw new IllegalArgumentException("Expected 6–5000 pairs");
        var metrics = (ThreadMXBean) ManagementFactory.getThreadMXBean();
        var root = Files.createTempDirectory("LUMA-folder-");
        try {
            byte[] mock = new byte[8192];
            for (int i = 0; i < n; i++) {
                String name = "Test" + i;
                Files.writeString(root.resolve(name+".JPG"), "jpeg");
                Files.write(root.resolve(name+".ARW"), mock);
                Files.writeString(root.resolve(name+".xmp"), XMP);
            }
            System.out.println("run selected ms cpu_ms allocated_MiB");
            for (int i = 0; i < 5; i++) {
                boolean select = i%2 == 1;
                long start = System.nanoTime(), cpu = metrics.getCurrentThreadCpuTime();
                long bytes = metrics.getCurrentThreadAllocatedBytes();
                try (PhotoFolder folder = new PhotoFolder()) {
                    if (select) folder.select(List.of(root.resolve("Test0.ARW"),root.resolve("Test5.JPG")));
                    else folder.open(root);
                    String result = folder.command("list:0",null);
                    long took = System.nanoTime()-start;
                    long used = metrics.getCurrentThreadAllocatedBytes()-bytes;
                    long cpuTime = metrics.getCurrentThreadCpuTime()-cpu;
                    int count = result.split("\"rating\":4,\"pick\":1,\"raw\":true",-1).length-1;
                    if (count != (select ? 2 : n)) throw new AssertionError("Unexpected selection " + count);
                    System.out.printf(Locale.ROOT,"%d %d %.3f %.3f %.3f%n",
                            i,count,took*1e-6,cpuTime*1e-6,used*0x1p-20);
                }
            }
        } finally {
            try (var files = Files.list(root)) {
                for (Path file : files.toList()) Files.delete(file);
            }
            Files.delete(root);
        }
    }
}
