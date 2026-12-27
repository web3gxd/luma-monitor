package dev.luma.monitor;

import java.awt.geom.AffineTransform;
import java.awt.image.BufferedImage;
import java.awt.image.DataBufferByte;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.file.Path;
import javax.imageio.ImageIO;
import javax.imageio.ImageReader;
import javax.imageio.metadata.IIOMetadataNode;
import javax.imageio.stream.FileImageInputStream;
import javax.imageio.stream.ImageInputStream;
import javax.imageio.stream.MemoryCacheImageInputStream;
import javax.imageio.stream.MemoryCacheImageOutputStream;

/** Subsample the JPEG first. Rotate only the small preview and copy no metadata into it. */
final class Thumbnail {
    private static native boolean scale(String path, int width, int height, byte[] output);
    private static native byte[] render(String path, long offset, long length, int orientation);

    static byte[] nativePreview(Path file, RawPreview preview) {
        if (!NativeCore.available()) return null;
        try {
            return preview==null ? render(file.toString(),0,0,1)
                    : render(file.toString(),preview.offset(),preview.length(),preview.orientation());
        } catch (UnsatisfiedLinkError legacy) { return null; }
    }

    static byte[] read(Path file, RawPreview preview) throws IOException {
        if (Boolean.parseBoolean(System.getProperty("luma.nativeThumbnail","true"))) {
            byte[] tiny=nativePreview(file,preview);
            if (tiny!=null) return tiny;
        }
        if (preview==null) return read(file, new FileImageInputStream(file.toFile()));
        try (var in=preview.open(file)) { return read(null, new MemoryCacheImageInputStream(in)); }
    }

    private static BufferedImage scaled(Path file, ImageReader decoder) throws IOException {
        int width = decoder.getWidth(0), height = decoder.getHeight(0);
        int edge = Math.max(width, height);
        if (file != null && edge > 180) {
            int w = Math.max(1, Math.round(width * 180f / edge));
            int h = Math.max(1, Math.round(height * 180f / edge));
            var image = new BufferedImage(w, h, BufferedImage.TYPE_3BYTE_BGR);
            try {
                WinUsb.loadLibrary();
                if (scale(file.toString(), w, h, ((DataBufferByte) image.getRaster().getDataBuffer()).getData()))
                    return image;
            } catch (IOException | UnsatisfiedLinkError ignored) {
                // Older or missing native library. Folder review still works with ImageIO.
            }
        }
        int step = Math.max(1, edge / 180);
        var settings = decoder.getDefaultReadParam();
        settings.setSourceSubsampling(step, step, 0, 0);
        return decoder.read(0, settings);
    }

    static byte[] read(Path file) throws IOException {
        return read(file, (RawPreview)null);
    }

    private static byte[] read(Path file, ImageInputStream in) throws IOException {
        try (in) {
            var decoder = ImageIO.getImageReadersByFormatName("JPEG").next();
            try {
                decoder.setInput(in, true, false);
                int direction = orientation(decoder);
                BufferedImage small = scaled(file, decoder);
                var bytes = new ByteArrayOutputStream(8192);
                try (var out = new MemoryCacheImageOutputStream(bytes)) {
                    ImageIO.write(orient(small, direction), "jpeg", out);
                }
                return bytes.toByteArray();
            } finally { decoder.dispose(); }
        }
    }

    private static int orientation(ImageReader decoder) {
        try {
            var metadata = decoder.getImageMetadata(0);
            var root = (IIOMetadataNode) metadata.getAsTree(metadata.getNativeMetadataFormatName());
            var markers = root.getElementsByTagName("unknown");
            for (int i = 0; i < markers.getLength(); i++) {
                var node = (IIOMetadataNode) markers.item(i);
                if (node.getUserObject() instanceof byte[] data) {
                    int value = orientation(data);
                    if (value != 1) return value;
                }
            }
        } catch (IOException | IllegalArgumentException ignored) {
            // Missing or malformed optional metadata must not hide a decodable JPEG.
        }
        return 1;
    }

    // Only the inline SHORT in the first TIFF directory can orient the main image.
    static int orientation(byte[] data) {
        if (data.length < 16) return 1;
        ByteBuffer b = ByteBuffer.wrap(data);
        if (b.getInt(0) != 0x45786966 || b.getShort(4) != 0) return 1; // Exif
        if (b.getShort(6) == 0x4949) b.order(ByteOrder.LITTLE_ENDIAN);
        else if (b.getShort(6) != 0x4d4d) return 1;
        if (b.getShort(8) != 42) return 1;
        int offset = b.getInt(10);
        if (offset < 8 || offset > data.length - 8) return 1;
        int fields = Short.toUnsignedInt(b.getShort(6 + offset));
        for (int p = 8 + offset; fields-- > 0 && p <= data.length - 12; p += 12) {
            if (b.getShort(p) == 0x112 && b.getShort(p+2) == 3 && b.getInt(p+4) == 1) {
                int value = b.getShort(p+8);
                return value >= 1 && value <= 8 ? value : 1;
            }
        }
        return 1;
    }

    private static BufferedImage orient(BufferedImage source, int direction) {
        int w = source.getWidth(), h = source.getHeight();
        var transform = switch (direction) {
            case 2 -> new AffineTransform(-1, 0, 0, 1, w, 0);
            case 3 -> new AffineTransform(-1, 0, 0, -1, w, h);
            case 4 -> new AffineTransform(1, 0, 0, -1, 0, h);
            case 5 -> new AffineTransform(0, 1, 1, 0, 0, 0);
            case 6 -> new AffineTransform(0, 1, -1, 0, h, 0);
            case 7 -> new AffineTransform(0, -1, -1, 0, h, w);
            case 8 -> new AffineTransform(0, -1, 1, 0, 0, w);
            default -> null;
        };
        if (transform == null) return source;
        var output = new BufferedImage(direction >= 5 ? h : w, direction >= 5 ? w : h, BufferedImage.TYPE_INT_RGB);
        var graphics = output.createGraphics();
        try { graphics.drawImage(source, transform, null); }
        finally { graphics.dispose(); }
        return output;
    }
}
