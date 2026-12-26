package dev.luma.monitor;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;

/** Test APK only. Replay a JPEG through the production USB parser, without opening USB. */
final class UsbReplay extends UsbPtp {
    private final ByteBuffer packet;
    private int read;

    UsbReplay(byte[] image, boolean bare) {
        int end = 12 + image.length + (bare ? 0 : 128 + 256);
        packet = ByteBuffer.allocate(end + 12).order(ByteOrder.LITTLE_ENDIAN);
        packet.putInt(end).putInt(0x10090002).putInt(0);
        if (!bare) {
            packet.putInt(128).putInt(image.length).putInt(128+image.length).putInt(256);
            packet.position(140);
        }
        packet.put(image);
        packet.position(end);
        packet.putInt(12).putInt(0x20010003).putInt(0);
    }

    @Override void send(byte[] request) throws IOException {
        System.arraycopy(request,8,packet.array(),8,4);
        System.arraycopy(request,8,packet.array(),packet.capacity()-4,4);
        read = 0;
        try {
            Thread.sleep(8);
        } catch (InterruptedException stopped) {
            Thread.currentThread().interrupt();
            throw new IOException(stopped);
        }
    }

    @Override int receive(byte[] buffer) {
        int count = Math.min(buffer.length, packet.capacity()-read);
        System.arraycopy(packet.array(),read,buffer,0,count);
        read += count;
        return count;
    }

    @Override public void close() {}
}
