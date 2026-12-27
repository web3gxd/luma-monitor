package dev.luma.monitor;

import java.io.DataInputStream;
import java.io.IOException;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.SocketException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;

/** Synthetic tether queue, packed WIA responses and IPv4 loopback only. */
public final class PhotoTest {
    private static final byte[] JPEG = {-1, -40, -1, 23, -1, -39};
    private static final byte[] RAW = new byte[24 * 1024 * 1024 + 19];

    private static void check(boolean ok) {
        if (!ok) throw new AssertionError();
    }

    private static ByteBuffer bytes(int capacity) {
        return ByteBuffer.allocate(capacity).order(ByteOrder.LITTLE_ENDIAN);
    }

    private static void string(ByteBuffer b, String value) {
        b.put((byte) (value.length() + 1)).put((value + "\0").getBytes(StandardCharsets.UTF_16LE));
    }

    private static void property(ByteBuffer b, int code, int value) {
        b.putShort((short) code).putShort((short) 4).putShort((short) 0x100)
                .putShort((short) 0).putShort((short) value).put((byte) 0);
    }

    static class Camera implements Transport, Monitor.PhotoReader {
        final ArrayDeque<Monitor.PhotoFile> queue = new ArrayDeque<>();
        final List<Integer> buttons = new ArrayList<>();
        int dest = 0x11, state = 0, infoCount, fileCount, error, reportedSize, expectedSize;
        boolean brokenName, failPress;
        Thread owner;
        CountDownLatch consumed, release;

        @Override public byte[] call(int op, byte[] out, int... params) throws IOException {
            if (owner == null) owner = Thread.currentThread();
            check(owner == Thread.currentThread());
            ByteBuffer b = bytes(128);
            switch (op) {
                case 0x1001:
                    b.position(31);
                    string(b, "Sony");
                    string(b, "ZV-E10");
                    break;
                case 0x1002: case 0x1003: case 0x9201: case 0x9202: break;
                case 0x9209:
                    b.putLong(4);
                    property(b, 0xD215, state);
                    property(b, 0xD222, dest);
                    property(b, 0xD249, 22);
                    property(b, 0xD21D, 0);
                    break;
                case 0x9207:
                    check(out.length == 2 && out[1] == 0);
                    buttons.add(params[0] * 16 + out[0]);
                    if (failPress && params[0] == 0xD2C2 && out[0] == 2) throw new PtpError(0x2019);
                    break;
                case 0x1008:
                    check(params.length == 1 && params[0] == 0xFFFFC001 && out == null);
                    infoCount++;
                    if (error != 0) throw new PtpError(error);
                    Monitor.PhotoFile first = queue.getFirst();
                    b.putShort(4, (short) (first.bytes().array() == RAW ? 0xb101 : 0x3801));
                    b.putInt(8, reportedSize != 0 ? reportedSize : first.bytes().remaining());
                    b.position(52);
                    if (brokenName) b.put((byte) 250);
                    else string(b, first.name());
                    break;
                case 0x1009:
                    check(params.length == 1 && params[0] == 0xFFFFC001 && out == null);
                    check(expectedSize == (reportedSize != 0 ? reportedSize : queue.getFirst().bytes().remaining()));
                    expectedSize = 0;
                    fileCount++;
                    byte[] data = queue.removeFirst().bytes().array();
                    state = 0x8000 + queue.size();
                    return data;
                default: throw new AssertionError("Unexpected operation " + op);
            }
            return Arrays.copyOf(b.array(), b.position());
        }

        @Override public Monitor.PhotoFile readPhoto(String name, int size, long connection) throws IOException {
            expectedSize = size;
            byte[] data = call(0x1009, null, Monitor.PHOTO_HANDLE);
            if (consumed != null) {
                consumed.countDown();
                try { check(release.await(5, TimeUnit.SECONDS)); }
                catch (InterruptedException e) { throw new IOException(e); }
            }
            return new Monitor.PhotoFile(name, data, connection);
        }

        @Override public void close() { check(owner == Thread.currentThread()); }
    }

    private static void interruptedPull() throws Exception {
        Camera camera = new Camera();
        camera.queue.add(new Monitor.PhotoFile("DSC00123.JPG", JPEG, 0));
        camera.state = 0x8001;
        camera.consumed = new CountDownLatch(1);
        camera.release = new CountDownLatch(1);
        try (Monitor monitor = new Monitor(() -> camera, UUID.randomUUID())) {
            check(monitor.command("usb").contains("\"online\":true"));
            FutureTask<Boolean> pull = new FutureTask<>(() -> {
                Monitor.PhotoFile file = monitor.takePhotoFile();
                return file.bytes().array() == JPEG && Thread.currentThread().isInterrupted();
            });
            Thread client = new Thread(pull);
            client.start();
            check(camera.consumed.await(5, TimeUnit.SECONDS));
            client.interrupt();
            camera.release.countDown();
            check(pull.get(5, TimeUnit.SECONDS));
            check(camera.fileCount == 1 && monitor.takePhotoFile() == null);
        }
    }

    private static void queue() throws Exception {
        Camera camera = new Camera();
        camera.queue.add(new Monitor.PhotoFile("DSC00123.ARW", RAW, 0));
        camera.queue.add(new Monitor.PhotoFile("DSC00123.JPG", JPEG, 0));
        try (Monitor monitor = new Monitor(() -> camera, UUID.randomUUID())) {
            check(monitor.takePhotoFile() == null);
            check(monitor.command("usb").contains("\"online\":true"));
            for (int state : new int[]{0, 1, 2, 0x8000, 0xffff}) {
                camera.state = state;
                check(monitor.takePhotoFile() == null);
            }
            camera.state = 0x8002;
            camera.dest = 1;
            check(monitor.command("photo").contains("\"error\""));
            check(monitor.takePhotoFile() == null);
            camera.dest = 0x10;
            check(monitor.takePhotoFile() == null && camera.infoCount == 0 && camera.buttons.isEmpty());
            camera.dest = 0x11;
            camera.failPress = true;
            check(monitor.command("photo").contains("\"error\""));
            check(camera.buttons.equals(List.of(0xD2C12, 0xD2C22, 0xD2C21, 0xD2C11)));
            for (int error : new int[]{0x2019, 0x2009}) {
                camera.error = error;
                check(monitor.takePhotoFile() == null);
            }
            camera.error = 0;
            for (int size : new int[]{-1, Monitor.MAX_PHOTO_BYTES + 1, 0}) {
                camera.reportedSize = size;
                camera.brokenName = size == 0;
                try { monitor.takePhotoFile(); throw new AssertionError(); } catch (IOException expected) { }
            }
            camera.brokenName = false;
            check(camera.fileCount == 0);
            for (Monitor.PhotoFile file : List.copyOf(camera.queue)) {
                Monitor.PhotoFile result = monitor.takePhotoFile();
                check(file.name().equals(result.name()) && file.bytes().equals(result.bytes()));
            }
            check(camera.fileCount == 2 && monitor.takePhotoFile() == null);
            camera.queue.add(new Monitor.PhotoFile("DSC00124.JPG", JPEG, 0));
            camera.state = 0x8001;
            camera.reportedSize = JPEG.length + 1;
            try { monitor.takePhotoFile(); throw new AssertionError(); } catch (IOException expected) { }
        }
    }

    private static void wia() throws IOException {
        ByteBuffer request = bytes(38);
        check(WinUsb.encode(request, 0x1009, null, 0xFFFFC001) == 38);
        check(request.getInt(10) == 0xFFFFC001 && request.getInt(30) == 1 && request.getInt(34) == 3);
        ByteBuffer reply = ByteBuffer.allocateDirect(RAW.length + 30).order(ByteOrder.LITTLE_ENDIAN);
        reply.putShort((short) 0x2001).position(30).put(RAW);
        check(Arrays.equals(WinUsb.decode(reply, reply.capacity()), RAW));
        try { WinUsb.decode(reply, reply.capacity() + 1); throw new AssertionError(); } catch (IOException expected) { }
    }

    private static void receive(Socket socket, int type) throws IOException {
        socket.setSoTimeout(5000);
        DataInputStream in = new DataInputStream(socket.getInputStream());
        int n = Integer.reverseBytes(in.readInt());
        check(n >= 8 && n <= 256 && Integer.reverseBytes(in.readInt()) == type);
        ByteBuffer body = bytes(n - 8);
        in.readFully(body.array());
        if (type == 6) check(body.getShort(4) == 0x1009 && body.getInt(10) == 0xFFFFC001);
    }

    private static void send(Socket socket, int type, ByteBuffer body) throws IOException {
        socket.getOutputStream().write(bytes(8).putInt(8 + body.capacity()).putInt(type).array());
        socket.getOutputStream().write(body.array());
    }

    private static void simulate(ServerSocket server, CountDownLatch halfSent) throws IOException {
        try (Socket control = server.accept()) {
            receive(control, 1);
            send(control, 2, bytes(26).putInt(3));
            try (Socket events = server.accept()) {
                receive(events, 3);
                send(events, 4, bytes(0));
                receive(control, 6);
                send(control, 9, bytes(12).putInt(0).putLong(-1));
                send(control, 10, bytes(11).putInt(0).put(RAW, 0, 7));
                if (halfSent != null) {
                    // Interrupt a single EndData body mid-read, not at a packet boundary.
                    var out = control.getOutputStream();
                    out.write(bytes(12).putInt(12 + RAW.length - 7).putInt(12).putInt(0).array());
                    out.write(RAW, 7, RAW.length / 2 - 7);
                    halfSent.countDown();
                    try { check(control.getInputStream().read() == -1); }
                    catch (SocketException reset) { /* Windows may reset a socket with unread data. */ }
                    return;
                }
                send(control, 12, bytes(4 + RAW.length - 7).putInt(0).put(RAW, 7, RAW.length - 7));
                send(control, 7, bytes(6).putShort((short) 0x2001).putInt(0));
                receive(control, 6);
                // A failed object can carry a complete payload. It must not be handed to the writer.
                send(control, 9, bytes(12).putInt(1).putLong(JPEG.length));
                send(control, 12, bytes(4 + JPEG.length).putInt(1).put(new byte[JPEG.length]));
                send(control, 7, bytes(6).putShort((short) 0x2019).putInt(1));
                receive(control, 6);
                send(control, 9, bytes(12).putInt(2).putLong(JPEG.length));
                send(control, 12, bytes(4 + JPEG.length).putInt(2).put(JPEG));
                send(control, 7, bytes(6).putShort((short) 0x2001).putInt(2));
                receive(control, 6);
                send(control, 9, bytes(12).putInt(3).putLong(JPEG.length + 1));
                check(control.getInputStream().read() == -1);
            }
        }
    }

    private static void cancelPhoto(Wifi wifi, CountDownLatch halfSent) throws Exception {
        FutureTask<Void> receive = new FutureTask<>(() -> {
            try {
                wifi.readPhoto("cancel.ARW", RAW.length, 7);
                throw new AssertionError("Partial RAW delivered");
            } catch (IOException expected) { check(!(expected instanceof Transport.PtpError)); }
            return null;
        });
        new Thread(receive).start();
        check(halfSent.await(5, TimeUnit.SECONDS) && !receive.isDone());
        FutureTask<Void> cancel = new FutureTask<>(() -> { wifi.close(); return null; });
        new Thread(cancel).start();
        cancel.get(2, TimeUnit.SECONDS);
        receive.get(2, TimeUnit.SECONDS);
    }

    private static void wifi(boolean cancel) throws Exception {
        InetAddress local = InetAddress.getByName("127.0.0.1");
        try (ServerSocket server = new ServerSocket(0, 2, local)) {
            server.setSoTimeout(5000);
            CountDownLatch halfSent = cancel ? new CountDownLatch(1) : null;
            FutureTask<Void> simulation = new FutureTask<>(() -> { simulate(server, halfSent); return null; });
            new Thread(simulation).start();
            try (Wifi wifi = new Wifi(new InetSocketAddress(local, server.getLocalPort()), UUID.randomUUID())) {
                if (cancel) {
                    cancelPhoto(wifi, halfSent);
                    return;
                }
                try (Monitor.PhotoFile file = wifi.readPhoto("frame.ARW", RAW.length, 7)) {
                    check(file.bytes().equals(ByteBuffer.wrap(RAW)) && file.connection()==7);
                    check(file.bytes().isDirect()==NativeCore.useTransport());
                    if (file.bytes().isDirect()) {
                        check(file.bytes().isReadOnly());
                        // The writer still owns this RAW. No command should reach the camera.
                        try {
                            wifi.readPhoto("early.JPG", JPEG.length, 7);
                            throw new AssertionError("Pending RAW overwritten");
                        } catch (IOException expected) { check(!(expected instanceof Transport.PtpError)); }
                        check(file.bytes().equals(ByteBuffer.wrap(RAW)));
                    }
                }
                try {
                    wifi.readPhoto("busy.JPG",JPEG.length,7);
                    throw new AssertionError("Busy delivered a file");
                } catch (Transport.PtpError error) { check(error.code==0x2019); }
                try (Monitor.PhotoFile file = wifi.readPhoto("frame.JPG", JPEG.length, 7)) {
                    check(file.bytes().equals(ByteBuffer.wrap(JPEG)) && file.bytes().capacity()==JPEG.length);
                }
                try { wifi.readPhoto("bad.JPG", JPEG.length, 7); throw new AssertionError(); } catch (IOException expected) { }
            } finally {
                simulation.get(6, TimeUnit.SECONDS);
            }
        }
    }

    private static void clearDuringRead() throws Exception {
        DirectPhotos photos = new DirectPhotos(0);
        CountDownLatch started = new CountDownLatch(1), resume = new CountDownLatch(1);
        FutureTask<Monitor.PhotoFile> read = new FutureTask<>(() ->
            photos.read("frame.JPG", JPEG.length, 7, packet -> {
                started.countDown();
                try { check(resume.await(5, TimeUnit.SECONDS)); }
                catch (InterruptedException e) { throw new IOException(e); }
                packet.put(JPEG);
                return JPEG.length;
            }));
        new Thread(read).start();
        check(started.await(5, TimeUnit.SECONDS));
        FutureTask<Void> clear = new FutureTask<>(() -> { photos.clear(); return null; });
        new Thread(clear).start();
        try {
            clear.get(2, TimeUnit.SECONDS);
            try {
                photos.read("next.JPG", JPEG.length, 7, p -> { throw new AssertionError("Buffer reused"); });
                throw new AssertionError();
            } catch (IOException expected) { }
        } finally { resume.countDown(); }
        try (var file = read.get(2, TimeUnit.SECONDS)) {
            check(file.bytes().equals(ByteBuffer.wrap(JPEG)));
        }
    }

    private static void largePhoto(DirectPhotos photos, int mib) throws IOException {
        int size = mib * 1024 * 1024;
        try (var file = photos.read("test.ARW", size, 1, packet -> {
            check(packet.isDirect() && packet.capacity() == size);
            packet.put(size - 1, (byte) mib);
            return size;
        })) {
            check(file.bytes().capacity() == size && file.bytes().get(size - 1) == mib);
        }
    }

    public static void main(String[] args) throws Exception {
        if (args.length == 1 && args[0].equals("--direct-memory")) {
            // Run separately under -XX:MaxDirectMemorySize=96m with no retained file handles.
            DirectPhotos photos = new DirectPhotos(0);
            largePhoto(photos, 63);
            largePhoto(photos, 64);
            System.out.println("Direct RAW resize 63 -> 64 MiB OK");
            return;
        }
        if (Boolean.getBoolean("luma.requireNative")) check(NativeCore.useTransport());
        for (int i = 0; i < RAW.length; i++) RAW[i] = (byte) (i * 13);
        RAW[0] = RAW[1] = 'I';
        RAW[2] = 42;
        RAW[3] = 0;
        queue();
        interruptedPull();
        wia();
        wifi(true);
        wifi(false);
        clearDuringRead();
        System.out.println("Tether queue, WIA packets, RAW cancellation and PTP/IP loopback OK, native=" + NativeCore.useTransport());
    }
}
