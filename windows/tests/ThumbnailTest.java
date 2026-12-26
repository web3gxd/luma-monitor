package dev.luma.monitor;

import java.nio.ByteBuffer;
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

    public static void main(String[] args) {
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
        System.out.println("PASS TIFF byte orders, orientation and incomplete optional EXIF");
    }
}
