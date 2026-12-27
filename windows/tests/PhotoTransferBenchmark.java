package dev.luma.monitor;

import java.io.DataInputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.UUID;
import java.util.concurrent.FutureTask;

/** Run in separate processes to measure high-water RSS with the same sender and heap. */
public final class PhotoTransferBenchmark {
    private static ByteBuffer bytes(int length) {
        return ByteBuffer.allocate(length).order(ByteOrder.LITTLE_ENDIAN);
    }

    private static void accept(Socket socket) throws Exception {
        socket.setSoTimeout(15000);
        DataInputStream input = new DataInputStream(socket.getInputStream());
        int size = Integer.reverseBytes(input.readInt());
        if (size < 8 || size > 512) throw new AssertionError("Packet length");
        input.skipNBytes(size - 4);
    }

    private static byte sample(int index) {
        return (byte) (index * 27 + (index >>> 9) + (index >>> 17));
    }

    private static void camera(ServerSocket server, int size) throws Exception {
        try (Socket control = server.accept()) {
            accept(control);
            var out = control.getOutputStream();
            out.write(bytes(12).putInt(12).putInt(2).putInt(21).array());
            try (Socket events = server.accept()) {
                accept(events);
                events.getOutputStream().write(bytes(8).putInt(8).putInt(4).array());
                accept(control);
                out.write(bytes(20).putInt(20).putInt(9).putInt(0).putLong(size).array());
                // Cross chunk boundaries and finish on an uneven tail.
                byte[] chunk = new byte[65533];
                ByteBuffer header = bytes(12);
                for (int offset = 0; offset < size; offset += chunk.length) {
                    int n = Math.min(chunk.length, size - offset);
                    for (int i = 0; i < n; i++) chunk[i] = sample(offset + i);
                    out.write(header.clear().putInt(n + 12).putInt(offset + n == size ? 12 : 10).putInt(0).array());
                    out.write(chunk, 0, n);
                }
                out.write(bytes(14).putInt(14).putInt(7).putShort((short) 0x2001).putInt(0).array());
                if (control.getInputStream().read() != -1) throw new AssertionError("Unexpected replay");
            }
        }
    }

    public static void main(String[] args) throws Exception {
        int size = Integer.parseInt(args[0]) << 20;
        if (size <= 0 || size > Monitor.MAX_PHOTO_BYTES) throw new IllegalArgumentException("Expected 1..64 MiB");
        if (Boolean.getBoolean("luma.requireNative") && !NativeCore.useTransport())
            throw new AssertionError("Native module not loaded");
        InetAddress loop = InetAddress.getByName("127.0.0.1");
        try (ServerSocket ptp = new ServerSocket(0, 2, loop)) {
            ptp.setSoTimeout(15000);
            FutureTask<Void> task = new FutureTask<>(() -> { camera(ptp, size); return null; });
            new Thread(task).start();
            try (Wifi wifi = new Wifi(new InetSocketAddress(loop, ptp.getLocalPort()), UUID.randomUUID())) {
                long start = System.nanoTime();
                try (Monitor.PhotoFile photo = wifi.readPhoto("TEST.ARW",size,1)) {
                    long elapsed = System.nanoTime() - start;
                    ByteBuffer data = photo.bytes();
                    if (data.remaining() != size) throw new AssertionError("Unexpected length");
                    for (int i = 0; i < size; i++)
                        if (data.get(i) != sample(i)) throw new AssertionError("Corruption at " + i);
                    System.out.println("bytes=" + size + " us=" + elapsed / 1000 + " native=" + NativeCore.useTransport());
                }
            }
            task.get();
        }
    }
}
