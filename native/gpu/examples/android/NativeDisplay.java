package dev.luma.monitor;

import android.view.Surface;
import java.nio.ByteBuffer;

/** A single render thread owns all calls, including attach and detach. */
final class NativeDisplay {
    static final int SUSPENDED = 0, PRESENTED = 1, BUSY = 2, INVALID = 3, REBIND = 4;
    static { System.loadLibrary("android_surface"); }

    private NativeDisplay() {}

    static native void start(int width, int height, byte[] calibration);
    static native void startCube(int width, int height, byte[] calibration, String text);
    static native void stop();
    static native void attach(long generation, Surface surface, int width, int height);
    static native void resize(long generation, int width, int height);
    static native void detach(long generation);
    static native void configure(int[] options);
    static native void waveform(long generation, byte[] grid, int[] rectangle, int hz);
    static native int updates();
    static native int meter(int request, byte[] rgba);

    // Reuse a single writable direct buffer. Neither the array nor an RGB
    // bitmap is passed back to the JVM. Never share it with a concurrent writer.
    static int draw(long generation, ByteBuffer jpeg) {
        if (!jpeg.isDirect() || jpeg.isReadOnly() || jpeg.position() != 0) {
            throw new IllegalArgumentException("Expected a writable direct buffer at offset zero");
        }
        return submit(generation, jpeg, jpeg.remaining());
    }

    private static native int submit(long generation, ByteBuffer jpeg, int count);
}
