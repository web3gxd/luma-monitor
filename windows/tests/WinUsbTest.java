package dev.luma.monitor;

import java.io.IOException;
import java.lang.reflect.InvocationTargetException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.Arrays;

/** Run with -ea and -Djava.library.path=.../build/native. Does not open any devices. */
public final class WinUsbTest {
    public static void main(String[] args) throws Exception {
        ByteBuffer packet = ByteBuffer.allocateDirect(128);
        int size = WinUsb.encode(packet, 0x9207, new byte[]{2, 0}, 0xd2c8);
        assert size == 40 && packet.getShort(0) == (short) 0x9207;
        assert packet.getLong(2) == 0 && packet.getInt(10) == 0xd2c8;
        assert packet.getInt(30) == 1 && packet.getInt(34) == 4 && packet.getShort(38) == 2;
        size = WinUsb.encode(packet, 0x1009, null, 0xffffc002);
        assert size == 38 && packet.getInt(10) == 0xffffc002 && packet.getInt(34) == 3;
        WinUsb.encode(packet, 0x9209, null);
        assert packet.getInt(10) == 0 && packet.getInt(30) == 0;
        packet.order(ByteOrder.LITTLE_ENDIAN).putShort(0, (short) 0x2001).putShort(30, (short) 0xd8ff);
        assert WinUsb.decode(packet, 30).length == 0;
        assert Arrays.equals(WinUsb.decode(packet, 32), new byte[]{-1, -40});
        packet.putShort(0, (short) 0x200f);
        try {
            WinUsb.decode(packet, 30);
            throw new AssertionError("Expected AccessDenied");
        } catch (Transport.PtpError error) {
            assert error.code == 0x200f;
        }
        try {
            WinUsb.decode(packet, 29);
            throw new AssertionError("Truncated header accepted");
        } catch (IOException expected) {
            assert !(expected instanceof Transport.PtpError);
        }

        System.loadLibrary("lumawia");
        var escape = WinUsb.class.getDeclaredMethod("escape", long.class, ByteBuffer.class, int.class, ByteBuffer.class);
        escape.setAccessible(true);
        try {
            escape.invoke(null, 0L, packet, size, packet);
            throw new AssertionError("Expected invalid WIA handle");
        } catch (InvocationTargetException error) {
            assert error.getCause() instanceof IOException;
            assert error.getCause().getMessage().contains("0x80070057");
        }
        System.out.println("WIA packet and JNI checks passed");
    }
}
