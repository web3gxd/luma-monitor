package dev.luma.monitor;

import android.graphics.PixelFormat;
import android.media.Image;
import android.media.ImageReader;
import android.os.SystemClock;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.zip.CRC32;
import static dev.luma.monitor.NativeDisplay.*;

/** Java Surface and the actual Vulkan renderer, without a foreground app. */
public final class DisplayTest {
    private static void check(boolean condition, String reason) {
        if (!condition) throw new AssertionError(reason);
    }

    private static Image receive(ImageReader reader) throws InterruptedException {
        long end = SystemClock.elapsedRealtime() + 2000;
        while (SystemClock.elapsedRealtime() < end) {
            Image image = reader.acquireNextImage();
            if (image != null) return image;
            Thread.sleep(2);
        }
        throw new AssertionError("Reader timed out");
    }

    private static long checksum(Image image, int width, int height, byte[] original) {
        check(image.getWidth() == width && image.getHeight() == height, "Wrong dimensions");
        Image.Plane plane = image.getPlanes()[0];
        check(plane.getPixelStride() == 4, "Not RGBA8");
        ByteBuffer pixels = plane.getBuffer();
        CRC32 hash = new CRC32();
        byte[] row = new byte[width * 4];
        int mismatch = 0;
        for (int y = 0; y < height; ++y) {
            pixels.position(y * plane.getRowStride());
            pixels.get(row);
            hash.update(row);
            if (original != null) {
                for (int i = 0; i < row.length; ++i) {
                    if (row[i] != original[y * row.length + i]) mismatch++;
                }
            }
        }
        check(mismatch == 0, "Original RGBA changed: " + mismatch);
        return hash.getValue();
    }

    private static void cycle(long generation, int w, int h, ByteBuffer jpeg, byte[] rgba)
            throws Exception {
        try (ImageReader sink = ImageReader.newInstance(w, h, PixelFormat.RGBA_8888, 2)) {
            attach(generation, sink.getSurface(), w, h);
            try {
                detach(generation - 1);
                resize(generation - 1, 0, 0);
                check(draw(generation - 1, jpeg) == SUSPENDED, "Accepted an old frame");
                resize(generation, 0, 0);
                check(draw(generation, jpeg) == SUSPENDED, "Displayed while hidden");
                resize(generation, w, h);
                check(draw(generation, ByteBuffer.allocateDirect(17)) == INVALID, "Corrupt JPEG");
                check(sink.acquireNextImage() == null, "Old image in new queue");
                long[] codes = new long[4];
                for (int i = 0; i < codes.length; ++i) {
                    configure(new int[]{i == 0 || i == 3 ? 0 : 3, i == 2 ? 61 : 0, 1, 0, 101, 101, 101, 0});
                    check(draw(generation, jpeg) == PRESENTED, "Missing frame");
                    try (Image image = receive(sink)) {
                        codes[i] = checksum(image, w, h, i == 0 && w == 1024 && h == 576 ? rgba : null);
                    }
                }
                check(codes[0] == codes[3] && codes[0] != codes[1] && codes[1] != codes[2],
                    "Source, Resolve, peaking or reset frame stale");
            } finally {
                detach(generation);
            }
            check(draw(generation, jpeg) == SUSPENDED, "Rendered after surface destruction");
        }
    }

    public static void main(String[] args) throws Exception {
        Path directory = Path.of(args[0]);
        byte[] table = Files.readAllBytes(directory.resolve("resolve.rgb"));
        byte[] data = Files.readAllBytes(directory.resolve("frame.jpg"));
        byte[] rgba = Files.readAllBytes(directory.resolve("frame.rgba"));
        ByteBuffer jpeg = ByteBuffer.allocateDirect(data.length).put(data).flip();
        long generation = 1;
        for (int session = 0; session < 2; session++) {
            start(1024, 576, table);
            try {
                try {
                    configure(new int[]{0, 101, 1, 0, 101, 101, 101, 0});
                    throw new AssertionError("Out-of-range peaking accepted");
                } catch (IllegalStateException expected) {
                    check(expected.getMessage().contains("assist"), "Unexpected native error");
                }
                for (int[] size : new int[][]{{1024,576}, {576,1024}, {2424,1080}, {1024,576}}) {
                    cycle(generation++, size[0], size[1], jpeg, rgba);
                }
            } finally {
                stop();
                stop();
            }
        }
        check(jpeg.equals(ByteBuffer.wrap(data)), "Source JPEG changed");
        System.out.println("PASS Java Surface, 8 bindings, 32 frames, stale generations, pause, restart and original pixels");
    }
}
