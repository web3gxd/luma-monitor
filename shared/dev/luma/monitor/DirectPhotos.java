package dev.luma.monitor;

import java.io.IOException;
import java.nio.ByteBuffer;

/** A single direct destination, released only when the folder writer is finished.
 * Preview and status traffic never use this storage, even during a disk retry. */
class DirectPhotos {
    interface Receive { int into(ByteBuffer target) throws IOException; }
    private final int header;
    private ByteBuffer storage;
    private ByteBuffer outstanding;

    DirectPhotos(int header) { this.header=header; }

    int payloadSize(ByteBuffer packet, int received) throws IOException { return received; }

    private synchronized ByteBuffer reserve(int size) throws IOException {
        if (size<=0 || size>Monitor.MAX_PHOTO_BYTES) throw new IOException("Недопустимый размер фото Sony");
        if (outstanding!=null) throw new IOException("Предыдущий снимок ещё не записан");
        int required=header+size;
        // Allow small changes in compressed size without reallocating the whole RAW.
        if (storage==null || storage.capacity()<required) {
            int block=1024*1024;
            // Let the VM reclaim the previous allocation before reserving a larger RAW.
            storage=null;
            storage=ByteBuffer.allocateDirect(header+(size+block-1)/block*block);
        }
        // slice() gives JNI the actual capacity, including the WIA header if present.
        storage.clear().limit(required);
        outstanding=storage.slice();
        return outstanding;
    }

    Monitor.PhotoFile read(String name, int size, long connection, Receive receive) throws IOException {
        // Keep ownership, but let disconnect clear the cache while native I/O unwinds.
        ByteBuffer packet=reserve(size);
        try {
            if (payloadSize(packet,receive.into(packet))!=size)
                throw new IOException("Размер снимка не совпал с описанием Sony");
            packet.clear().position(header);
            ByteBuffer payload=packet.slice().asReadOnlyBuffer();
            return new Monitor.PhotoFile(name,payload,connection,()->release(packet));
        } catch (IOException | RuntimeException | Error failure) {
            release(packet);
            throw failure;
        }
    }

    private synchronized void release(ByteBuffer packet) {
        // A repeated close of an older shot cannot release the current one.
        if (outstanding==packet) outstanding=null;
    }

    synchronized void clear() { storage=null; }
}
