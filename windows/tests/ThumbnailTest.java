package dev.luma.monitor;

import java.awt.image.BufferedImage;
import java.io.ByteArrayInputStream;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import javax.imageio.ImageIO;
import java.nio.ByteOrder;
import java.util.Arrays;

public final class ThumbnailTest {
    private static ByteBuffer exif(ByteOrder order, int value) {
        return ByteBuffer.allocate(44).putInt(0x45786966).putShort((short) 0)
                .putShort((short) (order == ByteOrder.LITTLE_ENDIAN ? 0x4949 : 0x4d4d))
                .order(order).putShort((short) 42).putInt(8).putShort((short) 2)
                .putShort((short) 0x10f).putShort((short) 2).putInt(1).putInt(0)
                .putShort((short) 0x112).putShort((short) 3).putInt(1)
                .putShort((short) value).putShort((short) 0).putInt(0);
    }

    private static void fineDetail() throws Exception {
        var path = Files.createTempFile("LUMA-тест-", ".jpg");
        try {
            var source = new BufferedImage(1440, 960, BufferedImage.TYPE_INT_RGB);
            for (int y = 0; y < 960; y++)
                for (int x = 0; x < 1440; x++)
                    source.setRGB(x, y, ((x / 4 + y / 4) % 2 == 0) ? 0 : 0xffffff);
            ImageIO.write(source, "jpeg", path.toFile());
            byte[] original = Files.readAllBytes(path);
            var scaled = ImageIO.read(new ByteArrayInputStream(Thumbnail.read(path)));
            assert Arrays.equals(original, Files.readAllBytes(path));
            assert scaled.getWidth() == 180 && scaled.getHeight() == 120;
            for (int y = 0; y < scaled.getHeight(); y++)
                for (int x = 0; x < scaled.getWidth(); x++)
                    assert Math.abs((scaled.getRGB(x, y) & 255) - 128) < 12 : "Lost fine detail";
        } finally { Files.deleteIfExists(path); }
    }

    public static void main(String[] args) throws Exception {
        fineDetail();
        for (var order : new ByteOrder[]{ByteOrder.LITTLE_ENDIAN, ByteOrder.BIG_ENDIAN}) {
            for (int i = 0; i <= 9; i++)
                assert Thumbnail.orientation(exif(order, i).array()) == (i >= 1 && i <= 8 ? i : 1);
            byte[] data = exif(order, 6).array();
            for (int i = 0; i < 40; i++)
                assert Thumbnail.orientation(Arrays.copyOf(data, i)) == 1;
            for (int pos : new int[]{0, 7, 10, 32}) {
                assert Thumbnail.orientation(exif(order, 6).putInt(pos, -1).array()) == 1;
                assert Thumbnail.orientation(exif(order, 6).putInt(pos, Integer.MAX_VALUE).array()) == 1;
            }
        }
        System.out.println("PASS WIC fine detail, source bytes, TIFF byte orders, orientation and incomplete EXIF");
    }
}
