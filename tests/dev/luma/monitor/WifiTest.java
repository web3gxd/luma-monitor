package dev.luma.monitor;

import java.io.ByteArrayInputStream;
import java.io.DataInputStream;
import java.io.IOException;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.UUID;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;

/** Synthetic Sony responder. All sockets are bound to IPv4 loopback. */
public final class WifiTest {
    private static final byte[] JPEG = { -1, -40, -1, 23, -1, -39 };

    private static void check(boolean ok) {
        if (!ok) throw new AssertionError();
    }

    private static ByteBuffer bytes(int n) {
        return ByteBuffer.allocate(n).order(ByteOrder.LITTLE_ENDIAN);
    }

    private static ByteBuffer receive(Socket socket, int expectedType) throws IOException {
        socket.setSoTimeout(4000);
        DataInputStream input = new DataInputStream(socket.getInputStream());
        int size = Integer.reverseBytes(input.readInt());
        check(size >= 8 && size < 4096 && Integer.reverseBytes(input.readInt()) == expectedType);
        ByteBuffer data = bytes(size - 8);
        input.readFully(data.array());
        return data;
    }

    private static void send(Socket socket, int type, ByteBuffer body) throws IOException {
        int length = body.capacity() + 8;
        socket.getOutputStream().write(bytes(length).putInt(length).putInt(type).put(body.array()).array());
    }

    private static void request(Socket socket, int phase, int op, int id, int... params) throws IOException {
        ByteBuffer packet = receive(socket, 6);
        check(packet.getInt() == phase && (packet.getShort() & 65535) == op && packet.getInt() == id);
        for (int param : params) check(packet.getInt() == param);
        check(!packet.hasRemaining());
    }

    private static void response(Socket socket, int id, int status) throws IOException {
        send(socket, 7, bytes(6).putShort((short) status).putInt(id));
    }

    private static void simulate(ServerSocket ptp, ServerSocket http) throws IOException {
        try (Socket control = ptp.accept()) {
            ByteBuffer init = receive(control, 1);
            check(init.getInt(init.limit() - 4) == 65536);
            send(control, 2, bytes(26).putInt(97));
            try (Socket events = ptp.accept()) {
                check(receive(events, 3).getInt() == 97);
                send(events, 4, bytes(0));
                send(events, 13, bytes(0));
                receive(events, 14);
                request(control, 1, 0x1002, 0, 1);
                response(control, 0, 0x2001);
                request(control, 1, 0x9209, 1);
                send(control, 9, bytes(12).putInt(1).putLong(-1));
                send(control, 10, bytes(5).putInt(1).put((byte) 7));
                send(control, 12, bytes(5).putInt(1).put((byte) 8));
                response(control, 1, 0x2001);
                request(control, 2, 0x9205, 2, 0xD26A);
                ByteBuffer start = receive(control, 9);
                check(start.getInt() == 2 && start.getLong() == 2);
                ByteBuffer end = receive(control, 12);
                check(end.getInt() == 2 && end.getShort() == 1);
                response(control, 2, 0x2019);
                try (Socket viewer = http.accept()) {
                    viewer.setSoTimeout(4000);
                    var in = new java.io.BufferedReader(new java.io.InputStreamReader(
                            viewer.getInputStream(), StandardCharsets.US_ASCII));
                    check(in.readLine().equals("GET /liveviewstream?%21 HTTP/1.1"));
                    while (!in.readLine().isEmpty()) { }
                    viewer.getOutputStream().write("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n"
                            .getBytes(StandardCharsets.US_ASCII));
                    viewer.getOutputStream().write(bytes(22 + JPEG.length).putInt(22).putInt(JPEG.length)
                            .putInt(16).putInt(6).put(new byte[6]).put(JPEG).array());
                }
                request(control, 1, 0x1009, 3, 0xFFFFC002);
                send(control, 9, bytes(12).putInt(3).putLong(JPEG.length));
                send(control, 12, bytes(4 + JPEG.length).putInt(3).put(JPEG));
                response(control, 3, 0x2001);
                request(control, 1, 0x9209, 4);
                // Split a response inside its header. A retry of the command or the whole
                // header would consume the wrong bytes and corrupt the next transaction.
                byte[] ack = bytes(14).putInt(14).putInt(7).putShort((short) 0x2001).putInt(4).array();
                control.getOutputStream().write(ack,0,3);
                try { Thread.sleep(5400); }
                catch (InterruptedException stopped) { throw new IOException(stopped); }
                control.getOutputStream().write(ack,3,ack.length-3);
                request(control, 1, 0x1003, 5);
                response(control, 5, 0x2001);
                check(control.getInputStream().read() == -1);
            }
        }
    }

    private static void expectFrame(Wifi wifi) throws Exception {
        long end = System.nanoTime() + 3_000_000_000L;
        byte[] frame;
        while ((frame = wifi.frame()) == null && System.nanoTime() < end) Thread.sleep(5);
        check(Arrays.equals(frame, JPEG));
    }

    public static void main(String[] args) throws Exception {
        for (String good : new String[] {"192.168.122.1", "10.0.0.2", "172.16.0.1", "172.31.0.1"})
            check(Wifi.privateAddress(good).getHostAddress().equals(good));
        for (String bad : new String[] {"127.0.0.1", "172.32.0.1", "10.0.0.256", "192.168.1.01",
                "10.0.2.1:80", "10.1.1.2/other", "localhost", "::1", "8.8.8.8"}) {
            try { Wifi.privateAddress(bad); throw new AssertionError(bad); } catch (IOException expected) { }
        }
        byte[] overflow = bytes(16).putInt(16).putInt(Integer.MAX_VALUE).array();
        try {
            Wifi.readFrame(new DataInputStream(new ByteArrayInputStream(overflow)));
            throw new AssertionError();
        } catch (IOException expected) { }
        InetAddress local = InetAddress.getByName("127.0.0.1");
        try (ServerSocket ptp = new ServerSocket(0, 2, local);
             ServerSocket http = new ServerSocket(60152, 1, local)) {
            ptp.setSoTimeout(4000);
            http.setSoTimeout(4000);
            FutureTask<Void> simulation = new FutureTask<>(() -> { simulate(ptp, http); return null; });
            new Thread(simulation).start();
            try (Wifi wifi = new Wifi(new InetSocketAddress(local, ptp.getLocalPort()), UUID.randomUUID())) {
                check(wifi.call(0x1002, null, 1).length == 0);
                check(Arrays.equals(wifi.call(0x9209, null), new byte[] {7, 8}));
                try {
                    wifi.call(0x9205, new byte[] {1, 0}, 0xD26A);
                    throw new AssertionError();
                } catch (Transport.PtpError error) { check(error.code == 0x2019); }
                wifi.liveViewUrl("http://127.0.0.1:60152/liveviewstream?%21");
                wifi.liveViewUrl("http://127.0.0.1:60152/other");
                expectFrame(wifi);
                expectFrame(wifi); // End of HTTP stream switches to PTP.
                check(wifi.call(0x9209, null).length == 0);
                wifi.call(0x1003, null);
            } finally {
                simulation.get(5, TimeUnit.SECONDS);
            }
        }
        System.out.println("Wi-Fi loopback OK");
    }
}
