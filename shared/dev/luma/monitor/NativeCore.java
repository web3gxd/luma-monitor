package dev.luma.monitor;

import java.io.IOException;

/** An optional local module. A missing or mismatched library leaves 0.5 paths available. */
final class NativeCore {
    private static final boolean LOADED = load();

    private static boolean load() {
        if (Boolean.getBoolean("luma.disableNative")) return false;
        try {
            // Android resolves its packaged ABI. The Windows launcher restricts
            // java.library.path to the application directory beside monitor.jar.
            System.loadLibrary("luma_core");
            return version() == 2;
        } catch (LinkageError | RuntimeException unavailable) {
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
    static native byte[] exchange(long id, int opcode, byte[] output, int[] params,
            int grace, byte[] reuse, int[] status) throws IOException;
    static native int receivePreview(long id, java.nio.ByteBuffer target);
    static native int receivePhoto(long id, java.nio.ByteBuffer target);
    static native int closed(long id);
    static native void close(long id);

    private NativeCore() {}
}
