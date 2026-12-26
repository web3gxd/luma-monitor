package dev.luma.monitor;

import com.sun.management.ThreadMXBean;
import java.io.DataInputStream;
import java.io.InputStream;
import java.lang.management.ManagementFactory;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.UUID;
import java.util.concurrent.FutureTask;

/** Loopback only. Pause an active HTTP feed, reopen it, then measure PTP/IP fallback. */
public final class WifiPreviewTest {
    private static final int SIZE = 98304, COUNT = 800;

    private static ByteBuffer bytes(int length) {
        return ByteBuffer.allocate(length).order(ByteOrder.LITTLE_ENDIAN);
    }

    private static void accept(Socket socket) throws Exception {
        socket.setSoTimeout(7000);
        DataInputStream input = new DataInputStream(socket.getInputStream());
        int size = Integer.reverseBytes(input.readInt());
        input.skipNBytes(size - 4);
    }

    private static void camera(ServerSocket ptp, ServerSocket http) throws Exception {
        try (Socket control = ptp.accept()) {
            accept(control);
            control.setTcpNoDelay(true);
            control.getOutputStream().write(bytes(12).putInt(12).putInt(2).putInt(21).array());
            try (Socket events = ptp.accept()) {
                accept(events);
                events.getOutputStream().write(bytes(8).putInt(8).putInt(4).array());
                for (byte tag = 1; tag <= 2; tag++) {
                    try (Socket preview = http.accept()) {
                        preview.setSoTimeout(7000);
                        var input = new java.io.BufferedReader(new java.io.InputStreamReader(preview.getInputStream()));
                        while (!input.readLine().isEmpty()) {}
                        preview.getOutputStream().write("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n"
                                .getBytes(java.nio.charset.StandardCharsets.US_ASCII));
                        preview.getOutputStream().write(bytes(22).putInt(16).putInt(6).putLong(0)
                                .put(new byte[]{-1,-40,-1,tag,-1,-39}).array());
                        if (tag == 1 && input.read() != -1) throw new AssertionError();
                    }
                }
                ByteBuffer packet = bytes(20 + 12 + 8 + SIZE + 14);
                for (int id = 0; id < 100 + COUNT; id++) {
                    accept(control);
                    packet.clear().putInt(20).putInt(9).putInt(id).putLong(SIZE + 8)
                        .putInt(SIZE + 20).putInt(12).putInt(id).putInt(8).putInt(SIZE).putInt(0x01ffd8ff);
                    packet.position(40 + SIZE - 2).putShort((short) 0xd9ff)
                        .putInt(14).putInt(7).putShort((short) 0x2001).putInt(id);
                    control.getOutputStream().write(packet.array());
                }
                if (control.getInputStream().read() != -1) throw new AssertionError();
            }
        }
    }

    private static InputStream next(Wifi wifi) throws Exception {
        long end = System.nanoTime() + 8_000_000_000L;
        InputStream frame;
        while ((frame = wifi.frameStream()) == null) {
            if (System.nanoTime() > end) throw new AssertionError("Timeout");
            Thread.sleep(5);
        }
        return frame;
    }

    public static void main(String[] args) throws Exception {
        InetAddress loop = InetAddress.getByName("127.0.0.1");
        try (ServerSocket ptp = new ServerSocket(0, 2, loop); ServerSocket http = new ServerSocket(60152, 1, loop)) {
            ptp.setSoTimeout(7000);
            http.setSoTimeout(7000);
            FutureTask<Void> task = new FutureTask<>(() -> { camera(ptp, http); return null; });
            new Thread(task).start();
            try (Wifi wifi = new Wifi(new InetSocketAddress(loop, ptp.getLocalPort()), UUID.randomUUID())) {
                wifi.liveViewUrl("http://127.0.0.1:60152/liveviewstream");
                try (InputStream a = next(wifi)) {
                    if (a.readAllBytes()[3] != 1) throw new AssertionError();
                }
                wifi.pausePreview();
                try (InputStream b = next(wifi)) {
                    if (b.readAllBytes()[3] != 2) throw new AssertionError();
                }
                ThreadMXBean bean = (ThreadMXBean) ManagementFactory.getThreadMXBean();
                long id = Thread.currentThread().getId(), start = 0;
                byte[] scratch = new byte[SIZE];
                for (int i = 0; i < COUNT + 100; i++) {
                    if (i == 100) start = bean.getThreadAllocatedBytes(id);
                    try (InputStream jpeg = next(wifi)) {
                        if (jpeg.readNBytes(scratch, 0, SIZE) != SIZE || jpeg.read() != -1
                                || scratch[1] != -40 || scratch[SIZE-1] != -39) throw new AssertionError();
                    }
                }
                long allocated = bean.getThreadAllocatedBytes(id) - start;
                System.out.printf("PTP/IP fallback: %.1f bytes/frame%n", allocated / (double) COUNT);
            }
            task.get();
        }
    }
}
