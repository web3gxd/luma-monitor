package dev.luma.monitor;

import java.io.IOException;
import java.lang.reflect.InvocationTargetException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.Arrays;

/** Run with -ea and -Djava.library.path=.../build/native. Does not open any devices. */
public final class WinUsbTest {
    private static Monitor.PhotoFile capture(WinUsb.PhotoBuffer photos, int n) throws IOException {
        return photos.read("TEST.ARW",n,77,packet->{
            assert packet.isDirect() && packet.capacity()==30+n;
            packet.order(ByteOrder.LITTLE_ENDIAN).putShort(0,(short)0x2001);
            for (int i=0;i<n;i++) packet.put(i+30,(byte)(n+i));
            return packet.capacity();
        });
    }

    private static void blocked(WinUsb.PhotoBuffer photos, int n) {
        try {
            photos.read("BAD",n,1,p->{throw new AssertionError("Driver should not have been called");});
            throw new AssertionError("Invalid photo request accepted");
        } catch (IOException expected) { }
    }

    private static void directPhotos() throws IOException {
        var photos=new WinUsb.PhotoBuffer();
        blocked(photos,0);
        blocked(photos,Monitor.MAX_PHOTO_BYTES+1);
        for (int count : new int[]{0,29,30,44,46}) {
            try {
                photos.read("BAD",15,1,p->{
                    p.order(ByteOrder.LITTLE_ENDIAN).putShort(0,(short)0x2001);
                    return count;
                });
                throw new AssertionError("Invalid WIA count "+count);
            } catch (IOException expected) { }
        }
        try {
            photos.read("BUSY",15,1,p->{
                p.order(ByteOrder.LITTLE_ENDIAN).putShort(0,(short)0x2019);
                return 30;
            });
            throw new AssertionError("Busy accepted");
        } catch (Transport.PtpError error) { assert error.code==0x2019; }
        var first=capture(photos,3000000);
        assert first.bytes().isDirect() && first.bytes().isReadOnly();
        assert first.bytes().remaining()==3000000 && first.connection()==77;
        blocked(photos,10);
        first.close();
        try (var small=capture(photos,17)) {
            first.close();
            blocked(photos,5);
            photos.clear();  // Simulate disconnect before a disk retry.
            assert small.bytes().remaining()==17 && small.bytes().capacity()==17;
            for (int i=0;i<17;i++) assert small.bytes().get(i)==(byte)(17+i);
        }
        try (var next=capture(photos,9)) { assert next.bytes().get(0)==9; }
        System.out.println("PASS WIA direct buffers, exact sizes, pending ownership and disconnect");
    }

    public static void main(String[] args) throws Exception {
        directPhotos();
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
