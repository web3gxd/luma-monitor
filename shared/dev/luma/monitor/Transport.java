package dev.luma.monitor;

import java.io.Closeable;
import java.io.ByteArrayInputStream;
import java.io.InputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.Arrays;

public interface Transport extends Closeable {
    byte[] call(int op, byte[] out, int... params) throws IOException;
    default boolean managesSession() { return false; }

    final class PtpError extends IOException {
        public final int code;
        public PtpError(int code) {
            super(String.format("Ответ Sony 0x%04X", code));
            this.code = code;
        }
    }

    default byte[] frame() throws IOException {
        byte[] data = call(0x1009, null, 0xFFFFC002);
        if (data.length >= 5 && data[0] == -1 && data[1] == -40 && data[2] == -1 &&
                data[data.length - 2] == -1 && data[data.length - 1] == -39) return data;
        if (data.length >= 13) {
            ByteBuffer header = ByteBuffer.wrap(data).order(ByteOrder.LITTLE_ENDIAN);
            int offset = header.getInt(), length = header.getInt();
            if (offset >= 8 && length >= 5 && offset <= data.length - length &&
                    data[offset] == -1 && data[offset+1] == -40 && data[offset+2] == -1 &&
                    data[offset+length-2] == -1 && data[offset+length-1] == -39)
                return Arrays.copyOfRange(data, offset, offset + length);
        }
        int start = PreviewBuffer.jpegStart(data, 0, data.length);
        int end = PreviewBuffer.jpegEnd(data, start, data.length);
        return start+4 < end ? Arrays.copyOfRange(data, start, end) : null;
    }
}

interface PreviewSource {
    /** A complete in-memory JPEG. available() is its exact size until the first read. */
    InputStream frameStream() throws IOException;
}

/** Each response owns its buffer until close. Only one idle array is retained per camera. */
final class PreviewBuffer {
    private static final byte[] CLOSED = new byte[0];
    private byte[] idle;

    synchronized byte[] borrow(int length) {
        byte[] array = idle;
        idle = null;
        if (array != null && array.length >= length) return array;
        return new byte[(length + 16383) & ~16383];
    }

    synchronized void recycle(byte[] array) {
        if (array.length <= 1024 * 1024 && (idle == null || array.length > idle.length)) idle = array;
    }

    InputStream open(byte[] array, int offset, int length) {
        return new ByteArrayInputStream(array, offset, length) {
            @Override public synchronized void close() {
                if (buf == CLOSED) return;
                byte[] released = buf;
                buf = CLOSED;
                pos = mark = count = 0;
                recycle(released);
            }
        };
    }

    static int jpegStart(byte[] data, int start, int end) {
        while (start + 4 < end && (data[start] != -1 || data[start+1] != -40 || data[start+2] != -1)) start++;
        return start;
    }

    static int jpegEnd(byte[] data, int start, int end) {
        // EXIF thumbnails can contain an earlier EOI. Only scan the bytes actually received.
        while (start + 4 < end && (data[end-2] != -1 || data[end-1] != -39)) end--;
        return end;
    }

    InputStream jpeg(byte[] data, int size) {
        int start = 0, end = size;
        if (size >= 13) {
            ByteBuffer header = ByteBuffer.wrap(data).order(ByteOrder.LITTLE_ENDIAN);
            int offset = header.getInt(), length = header.getInt();
            if (offset >= 8 && offset <= size - 5 && data[offset] == -1 && data[offset+1] == -40) {
                start = offset;
                if (length >= 5 && length <= size - start &&
                        data[start+length-2] == -1 && data[start+length-1] == -39)
                    end = start + length;
            }
        }
        start = jpegStart(data, start, end);
        end = jpegEnd(data, start, end);
        if (start + 4 < end) return open(data, start, end - start);
        recycle(data);
        return null;
    }
}
