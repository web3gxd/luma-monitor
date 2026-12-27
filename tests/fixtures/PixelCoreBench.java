package dev.luma.monitor;

import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import java.util.Locale;

/** Runs in a temporary ART process with loopback sockets. No display, APK install or camera. */
public final class PixelCoreBench {
    public static void main(String[] args) throws Throwable {
        if (!NativeCore.available()) throw new AssertionError("JNI module not loaded");
        int count = 0;
        for (MediaCodecInfo entry : new MediaCodecList(MediaCodecList.ALL_CODECS).getCodecInfos()) {
            if (entry.isEncoder() || entry.isAlias()) continue;
            for (String name : entry.getSupportedTypes()) {
                String mime = name.toLowerCase(Locale.ROOT);
                if (mime.contains("jpeg") || mime.contains("mjpg")) {
                    System.out.printf("JPEG decoder %s %s hw=%b%n",entry.getName(),mime,entry.isHardwareAccelerated());
                    ++count;
                }
            }
        }
        System.out.println("MediaCodec JPEG decoders: " + count);
        System.out.println("ImageDecoder JPEG: " + android.graphics.ImageDecoder.isMimeTypeSupported("image/jpeg"));
        System.setProperty("luma.requireNative","true");
        WifiTest.main(args);
        PhotoTransferBenchmark.main(new String[]{"24"});
        System.clearProperty("luma.requireNative");
        // Both sender and receiver share one ART process. Allocation figures include both.
        for (boolean legacy : new boolean[]{true,false,false,true}) {
            System.setProperty("luma.javaTransport",Boolean.toString(legacy));
            if (NativeCore.useTransport()==legacy) throw new AssertionError("Unexpected transport");
            WifiPreviewTest.main(args);
            PacketBenchmark.main(args);
        }
        System.out.println("PASS JNI, Android loopback, packet transfer");
    }
}
final class BenchAlloc {
    static long current() {
        return Long.parseLong(android.os.Debug.getRuntimeStat("art.gc.bytes-allocated"));
    }
}
