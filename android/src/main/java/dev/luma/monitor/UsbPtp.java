package dev.luma.monitor;

import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.Arrays;

abstract class UsbPtp implements Transport, PreviewSource {
    private enum Payload { NONE, DATA, JPEG, STREAM }
    private static final int HEADER = 12;
    private static final byte[] EMPTY = new byte[0];
    private final ByteBuffer input = ByteBuffer.allocate(65536);
    private final ByteBuffer header = ByteBuffer.allocate(HEADER).order(ByteOrder.LITTLE_ENDIAN);
    private final ByteBuffer preview = packet(4, 1, 0x1009, 0).putInt(0xFFFFC002);
    private final PreviewBuffer pool = new PreviewBuffer();
    private int previewOffset, previewLength;
    private int next;

    UsbPtp() {
        input.limit(0);
    }

    abstract int receive(byte[] buffer) throws IOException;
    abstract void send(byte[] packet) throws IOException;

    private void read(byte[] dst, int offset, int end) throws IOException {
        while (offset < end) {
            if (!input.hasRemaining()) {
                int size = receive(input.array());
                // A zero-length USB packet may terminate an exact multiple of wMaxPacketSize.
                if (size == 0) size = receive(input.array());
                if (size <= 0) throw new IOException("Нет ответа Sony по USB");
                input.clear().limit(size);
            }
            int count = Math.min(input.remaining(), end - offset);
            if (dst == null) input.position(input.position() + count);
            else input.get(dst, offset, count);
            offset += count;
        }
    }

    private byte[] readPreview(int size, boolean streamed) throws IOException {
        // Sony prefixes its JPEG with little-endian offset and length. Read only the
        // image into its final array; the preamble and AF data can contain false SOIs.
        int prefix = Math.min(8, size);
        read(header.array(), 0, prefix);
        int start = header.getInt(0);
        int length = header.getInt(4);
        byte[] image;
        if (prefix == 8 && start >= 8 && start <= size - 5) {
            if (length < 5 || length > size - start) length = size - start;
            read(null, 0, start - prefix);
            image = streamed ? pool.borrow(length) : new byte[length];
            read(image, 0, length);
            if (image[0] == -1 && image[1] == -40 && image[2] == -1
                    && image[length - 2] == -1 && image[length - 1] == -39) {
                read(null, 0, size - start - length);
                previewOffset = 0;
                previewLength = length;
                return image;
            }
            size -= start;
            if (image.length < size) image = Arrays.copyOf(image, size);
            read(image, length, size);
        } else {
            image = streamed ? pool.borrow(size) : new byte[size];
            System.arraycopy(header.array(), 0, image, 0, prefix);
            read(image, prefix, size);
        }
        // Older layouts and bare JPEGs have no usable length word.
        int from = PreviewBuffer.jpegStart(image, 0, size);
        int end = PreviewBuffer.jpegEnd(image, from, size);
        if (from + 4 >= end) {
            if (streamed) pool.recycle(image);
            return EMPTY;
        }
        previewOffset = from;
        previewLength = end - from;
        return streamed || from == 0 && end == image.length ? image : Arrays.copyOfRange(image, from, end);
    }

    private static ByteBuffer packet(int length, int type, int op, int id) {
        return ByteBuffer.allocate(HEADER + length).order(ByteOrder.LITTLE_ENDIAN)
            .putInt(HEADER + length).putShort((short) type).putShort((short) op).putInt(id);
    }

    @Override public final synchronized byte[] frame() throws IOException {
        return fetch(false);
    }

    @Override public final synchronized InputStream frameStream() throws IOException {
        byte[] image = fetch(true);
        return image == null ? null : pool.open(image, previewOffset, previewLength);
    }

    private byte[] fetch(boolean streamed) throws IOException {
        int id = next++;
        send(preview.putInt(8, id).array());
        byte[] image = response(0x1009, id, streamed ? Payload.STREAM : Payload.JPEG);
        return image.length == 0 ? null : image;
    }

    @Override public final synchronized byte[] call(int op, byte[] out, int... params) throws IOException {
        if (params.length > 5) throw new IOException("Слишком много параметров PTP");
        if (op == 0x1002 || op == 0x9210) next = 0;
        int id = next++;
        ByteBuffer command = packet(4 * params.length, 1, op, id);
        for (int param : params) command.putInt(param);
        send(command.array());
        if (out != null) send(packet(out.length, 2, op, id).put(out).array());
        return response(op, id, out == null ? Payload.DATA : Payload.NONE);
    }

    private byte[] response(int op, int id, Payload payload) throws IOException {
        byte[] data = null;
        while (true) {
            read(header.array(), 0, HEADER);
            int size = header.getInt(0);
            int type = header.getShort(4);
            int code = header.getShort(6) & 0xFFFF;
            if (size < HEADER || size > 8388608 || header.getInt(8) != id)
                throw new IOException("Повреждён заголовок PTP");
            if (type == 2 && code == op && data == null && payload != Payload.NONE) {
                if (payload != Payload.DATA) data = readPreview(size - HEADER, payload == Payload.STREAM);
                else {
                    data = new byte[size - HEADER];
                    read(data, 0, data.length);
                }
            } else if (type == 3 && size <= HEADER + 20) {
                read(null, 0, size - HEADER);
                if (payload == Payload.STREAM && (code == 0x200f || code == 0x2019)) return EMPTY;
                if (code != 0x2001) throw new PtpError(code);
                return data == null ? EMPTY : data;
            } else {
                throw new IOException("Неожиданный пакет PTP");
            }
        }
    }
}
