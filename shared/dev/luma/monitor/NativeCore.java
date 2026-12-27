package dev.luma.monitor;

import java.io.File;
import java.io.IOException;
import java.net.URISyntaxException;

/** An optional local module. A missing or mismatched library leaves 0.5 paths available. */
final class NativeCore {
    private static final boolean LOADED = load();

    private static boolean load() {
        if (Boolean.getBoolean("luma.disableNative")) return false;
        try {
            if ("Dalvik".equals(System.getProperty("java.vm.name"))) {
                System.loadLibrary("luma_core");
            } else {
                File source = new File(NativeCore.class.getProtectionDomain().getCodeSource().getLocation().toURI());
                if (source.isDirectory()) System.loadLibrary("luma_core");
                else System.load(new File(source.getParentFile(), "luma_core.dll").getAbsolutePath());
            }
            return version() == 1;
        } catch (LinkageError | URISyntaxException | RuntimeException unavailable) {
            return false;
        }
    }

    private static native int version();
    private static native long[] inspect(String path);
    static boolean available() { return LOADED; }

    /** Embedded JPEG offset, byte count and TIFF orientation, or null if unsupported. */
    static long[] arw(String path) {
        return LOADED ? inspect(path) : null;
    }

    static boolean useTransport() { return LOADED && !Boolean.getBoolean("luma.javaTransport"); }

    static native long open(String host, int port, long guidHigh, long guidLow) throws IOException;
    static native byte[] exchange(long id, int opcode, byte[] output, int[] params, int photoBytes,
            int grace, byte[] reuse, int[] status) throws IOException;
    static native int closed(long id);
    static native void close(long id);

    private NativeCore() {}
}
