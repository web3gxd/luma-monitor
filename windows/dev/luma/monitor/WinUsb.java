package dev.luma.monitor;

import java.io.IOException;
import java.io.InputStream;
import java.net.URISyntaxException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.file.Files;
import java.nio.file.Path;

/** PC Remote over Microsoft's PTP driver. All calls, including close, belong to one COM thread. */
public final class WinUsb implements Transport, PreviewSource, Monitor.PhotoReader {
    private static final int REQUEST_HEADER = 38;
    private static final int RESPONSE_HEADER = 30;
    private final Thread owner = Thread.currentThread();
    private final ByteBuffer request = ByteBuffer.allocateDirect(REQUEST_HEADER + 4096);
    private final ByteBuffer response = ByteBuffer.allocateDirect(RESPONSE_HEADER + 4 * 1024 * 1024);
    private final PreviewBuffer pool = new PreviewBuffer();
    private final PhotoBuffer photos = new PhotoBuffer();
    private long device;

    private static native long openDevice() throws IOException;
    private static native int escape(long device, ByteBuffer in, int size, ByteBuffer out) throws IOException;
    private static native void release(long device);

    static void loadLibrary() throws IOException {
        try {
            Path source = Path.of(WinUsb.class.getProtectionDomain().getCodeSource().getLocation().toURI());
            if (Files.isDirectory(source)) System.loadLibrary("lumawia");
            else System.load(source.resolveSibling("lumawia.dll").toString());
        } catch (UnsatisfiedLinkError | URISyntaxException error) {
            throw new IOException("Не удалось загрузить lumawia.dll для Windows x64", error);
        }
    }

    public WinUsb() throws IOException {
        loadLibrary();
        try { device = openDevice(); }
        catch (UnsatisfiedLinkError error) { throw new IOException("Несовместимая версия lumawia.dll", error); }
        if (device == 0) {
            throw new IOException("Windows не видит ZV-E10. Включи PC Remote → USB, проверь кабель и закрой Imaging Edge.");
        }
    }

    @Override public boolean managesSession() { return true; }

    private void checkThread() throws IOException {
        if (Thread.currentThread() != owner) throw new IOException("Смена потока WIA во время работы");
    }

    // PTP_VENDOR_DATA_IN and PTP_VENDOR_DATA_OUT are packed. The driver supplies session and transaction IDs.
    static int encode(ByteBuffer buffer, int op, byte[] out, int... params) throws IOException {
        if (op < 0 || op > 0xffff || params.length > 5 ||
                (out != null && out.length > buffer.capacity() - REQUEST_HEADER)) {
            throw new IOException("Неверные параметры запроса WIA");
        }
        int phase = out != null ? 4 : (op == 0x1002 || op == 0x1003 ? 5 : 3);
        buffer.clear().order(ByteOrder.LITTLE_ENDIAN).putShort((short) op).putLong(0);
        for (int i = 0; i < 5; i++) buffer.putInt(i < params.length ? params[i] : 0);
        buffer.putInt(params.length).putInt(phase);
        if (out != null) buffer.put(out);
        return buffer.position();
    }

    private static int payloadSize(ByteBuffer buffer, int size) throws IOException {
        if (size < RESPONSE_HEADER || size > buffer.capacity()) throw new IOException("Неполный ответ WIA");
        int code = buffer.order(ByteOrder.LITTLE_ENDIAN).getShort(0) & 0xffff;
        if (code != 0x2001) throw new PtpError(code);
        return size - RESPONSE_HEADER;
    }

    static byte[] decode(ByteBuffer buffer, int size) throws IOException {
        byte[] data = new byte[payloadSize(buffer, size)];
        buffer.get(RESPONSE_HEADER, data);
        return data;
    }

    static InputStream decodePreview(ByteBuffer buffer, int size, PreviewBuffer pool) throws IOException {
        int length = payloadSize(buffer, size);
        byte[] bytes = pool.borrow(length);
        buffer.get(RESPONSE_HEADER, bytes, 0, length);
        return pool.jpeg(bytes, length);
    }

    @Override public InputStream frameStream() throws IOException {
        int received = exchange(response, 0x1009, null, 0xffffc002);
        return decodePreview(response, received, pool);
    }

    @Override public byte[] call(int op, byte[] out, int... params) throws IOException {
        return transfer(response, op, out, params);
    }

    // Independent from preview/status traffic. The WIA call and its exact-size output
    // slice stay on the COM thread, only the read-only payload crosses to the writer.
    static final class PhotoBuffer {
        interface Receive { int into(ByteBuffer target) throws IOException; }
        private ByteBuffer storage;
        private ByteBuffer outstanding;

        synchronized Monitor.PhotoFile read(String name, int size, long connection, Receive receive) throws IOException {
            if (size <= 0 || size > Monitor.MAX_PHOTO_BYTES) throw new IOException("Недопустимый размер фото WIA");
            if (outstanding!=null) throw new IOException("Предыдущий снимок ещё не записан");
            int required=RESPONSE_HEADER+size;
            // Allow small changes in compressed file size without reallocating the entire RAW.
            if (storage==null || storage.capacity()<required) {
                int block=1024*1024;
                storage=ByteBuffer.allocateDirect(RESPONSE_HEADER+(size+block-1)/block*block);
            }
            ByteBuffer packet=storage.slice(0,required);
            if (payloadSize(packet,receive.into(packet))!=size)
                throw new IOException("Размер снимка не совпал с описанием Sony");
            ByteBuffer payload=packet.slice(RESPONSE_HEADER,size).asReadOnlyBuffer();
            outstanding=packet;
            return new Monitor.PhotoFile(name,payload,connection,()->release(packet));
        }

        private synchronized void release(ByteBuffer packet) {
            // A repeated close of an older shot cannot release the current one.
            if (outstanding==packet) outstanding=null;
        }

        synchronized void clear() { storage=null; }
    }

    @Override public Monitor.PhotoFile readPhoto(String name, int size, long connection) throws IOException {
        checkThread();
        return photos.read(name,size,connection,packet -> exchange(packet,0x1009,null,Monitor.PHOTO_HANDLE));
    }

    private byte[] transfer(ByteBuffer target, int op, byte[] out, int... params) throws IOException {
        return decode(target, exchange(target, op, out, params));
    }

    private int exchange(ByteBuffer target, int op, byte[] out, int... params) throws IOException {
        checkThread();
        if (device == 0) throw new IOException("Камера отключена");
        int size = encode(request, op, out, params);
        return escape(device, request, size, target);
    }

    @Override public void close() throws IOException {
        checkThread();
        if (device != 0) release(device);
        device = 0;
        photos.clear();
    }
}
