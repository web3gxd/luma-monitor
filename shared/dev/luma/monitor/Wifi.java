package dev.luma.monitor;

import java.io.BufferedInputStream;
import java.io.DataInputStream;
import java.io.FilterInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.HttpURLConnection;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.Proxy;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.net.URL;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicReference;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** PC Remote over PTP/IP. Sony advertises a separate HTTP preview in property D278. */
public final class Wifi implements Transport, PreviewSource, Monitor.PhotoReader {
    private static final UUID PROCESS_ID = UUID.randomUUID();
    private static final String SERVICE = "urn:schemas-sony-com:service:DigitalImaging:1";
    private static final int LIMIT = 4 * 1024 * 1024;
    private final Socket command = new Socket(Proxy.NO_PROXY);
    private final Socket events = new Socket(Proxy.NO_PROXY);
    private static final byte[] EMPTY = new byte[0];
    private final ByteBuffer header = bytes(32);
    private final String host;
    private final long nativeHandle;
    private final int[] status = new int[1];
    private static final int TIMEOUT = 5000;
    private final Replies replies;
    private final DataInputStream input;
    private int sequence;
    private volatile String preview;
    private volatile Preview reader;
    private final PreviewBuffer pool = new PreviewBuffer();
    private final DirectPhotos photos = new DirectPhotos(0);
    private int received;

    // A timeout in the middle of a PTP/IP packet must never leave part of the old
    // transaction in front of the next one. Retry only the underlying socket read.
    private final class Replies extends FilterInputStream {
        boolean allowGrace;

        Replies(InputStream in) { super(in); }

        @Override public int read(byte[] b, int offset, int len) throws IOException {
            try {
                return in.read(b,offset,len);
            } catch (SocketTimeoutException timeout) {
                if (!allowGrace || timeout.bytesTransferred != 0) {
                    command.close();
                    throw timeout;
                }
                allowGrace = false;
                command.setSoTimeout(2000);
                try {
                    return in.read(b,offset,len);
                } catch (IOException lost) {
                    command.close();
                    throw lost;
                } finally {
                    if (!command.isClosed()) command.setSoTimeout(TIMEOUT);
                }
            }
        }
    }

    public Wifi(String ip) throws IOException {
        this(ip, PROCESS_ID);
    }

    public Wifi(String ip, UUID guid) throws IOException {
        this(new InetSocketAddress(ip.trim().isEmpty() ? discover() : privateAddress(ip.trim()), 15740), guid);
    }

    static InetAddress privateAddress(String text) throws IOException {
        String[] parts = text.split("\\.", -1);
        byte[] address = new byte[4];
        if (parts.length == 4) {
            for (int i = 0; i < 4; i++) {
                if (!parts[i].matches("0|[1-9][0-9]{0,2}") || Integer.parseInt(parts[i]) > 255)
                    throw new IOException("Некорректный адрес камеры");
                address[i] = (byte) Integer.parseInt(parts[i]);
            }
            InetAddress ip = InetAddress.getByAddress(address);
            if (ip.isSiteLocalAddress()) return ip;
        }
        throw new IOException("Нужен локальный IPv4 камеры, например 192.168.122.1");
    }

    private static InetAddress discover() throws IOException {
        byte[] query = ("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\n" +
                "MAN: \"ssdp:discover\"\r\nMX: 1\r\nST: " + SERVICE + "\r\n\r\n")
                .getBytes(StandardCharsets.US_ASCII);
        try (DatagramSocket socket = new DatagramSocket()) {
            socket.send(new DatagramPacket(query, query.length, InetAddress.getByName("239.255.255.250"), 1900));
            long end = System.nanoTime() + 1800_000_000L;
            while (System.nanoTime() < end) {
                DatagramPacket response = new DatagramPacket(new byte[4096], 4096);
                socket.setSoTimeout((int) Math.max(1, (end - System.nanoTime()) / 1_000_000));
                try {
                    socket.receive(response);
                } catch (SocketTimeoutException timeout) {
                    break;
                }
                String headers = new String(response.getData(), 0, response.getLength(), StandardCharsets.US_ASCII);
                InetAddress sender = response.getAddress();
                if (headers.startsWith("HTTP/1.1 200") && headers.contains(SERVICE)
                        && sender.getAddress().length == 4 && sender.isSiteLocalAddress()) return sender;
            }
        }
        throw new IOException("Sony не найдена. Укажи IP вручную, обычно 192.168.122.1 для Wi-Fi Direct");
    }

    Wifi(InetSocketAddress camera, UUID guid) throws IOException {
        host = camera.getAddress().getHostAddress();
        if (NativeCore.useTransport()) {
            // Once pairing starts a failure belongs to this session. Never replay it in Java.
            replies = null;
            input = null;
            nativeHandle = NativeCore.open(host, camera.getPort(),
                    guid.getMostSignificantBits(), guid.getLeastSignificantBits());
            return;
        }
        nativeHandle = 0;
        try {
            command.connect(camera, 3500);
            command.setTcpNoDelay(true);
            command.setSoTimeout(60_000); // First pairing waits for confirmation on the camera.
            replies = new Replies(command.getInputStream());
            input = new DataInputStream(new BufferedInputStream(replies));
            byte[] name = "LUMA Monitor\0".getBytes(StandardCharsets.UTF_16LE);
            send(command, 1, bytes(20 + name.length).putLong(guid.getMostSignificantBits())
                    .putLong(guid.getLeastSignificantBits()).put(name).putInt(0x10000));
            ByteBuffer ack = packet(input, 4096);
            if (ack.getInt() != 2 || ack.remaining() < 4)
                throw new IOException("Sony отклонила подключение. Открой PC Remote → Pairing и повтори");
            command.setSoTimeout(TIMEOUT);
            events.connect(camera, 3500);
            events.setSoTimeout(5000);
            DataInputStream eventInput = new DataInputStream(events.getInputStream());
            send(events, 3, bytes(4).putInt(ack.getInt()));
            if (packet(eventInput, 4096).getInt() != 4) throw new IOException("Нет канала событий Sony");
            events.setSoTimeout(0);
            background("Sony events", () -> {
                try {
                    while (!events.isClosed()) {
                        if (packet(eventInput, 4096).getInt() == 13) send(events, 14, bytes(0));
                    }
                } catch (IOException lost) {
                    close();
                }
            });
        } catch (IOException | RuntimeException e) {
            close();
            throw e;
        }
    }

    private static void background(String name, Runnable work) {
        Thread thread = new Thread(work, name);
        thread.setDaemon(true);
        thread.start();
    }

    private static ByteBuffer bytes(int size) {
        return ByteBuffer.allocate(size).order(ByteOrder.LITTLE_ENDIAN);
    }

    private static void send(Socket socket, int type, ByteBuffer body) throws IOException {
        int size = 8 + body.position();
        socket.getOutputStream().write(bytes(size).putInt(size).putInt(type).put(body.array(), 0, size - 8).array());
    }

    // Keep the type word, skip the length word. All lengths include both.
    private static ByteBuffer packet(DataInputStream stream, int limit) throws IOException {
        int size = Integer.reverseBytes(stream.readInt());
        if (size < 8 || size > limit) throw new IOException("Некорректный размер пакета PTP/IP");
        ByteBuffer packet = bytes(size - 4);
        stream.readFully(packet.array());
        return packet;
    }

    @Override public synchronized byte[] call(int op, byte[] out, int... params) throws IOException {
        return exchange(op, out, params, false, 0);
    }

    @Override public synchronized Monitor.PhotoFile readPhoto(String name, int size, long connection) throws IOException {
        if (size <= 0 || size > Monitor.MAX_PHOTO_BYTES) throw new IOException("Недопустимый размер фото PTP/IP");
        if (nativeHandle != 0) {
            // A local buffer refusal happens before GetObject and leaves the session intact.
            return photos.read(name, size, connection, packet -> {
                int result = NativeCore.receivePhoto(nativeHandle, packet);
                if (result < 0) {
                    close();
                    throw new IOException("Соединение с Sony прервано или снимок неполный");
                }
                if (result > 0) throw new PtpError(result - 1);
                return size;
            });
        }
        try {
            byte[] bytes=exchange(0x1009, null, new int[]{Monitor.PHOTO_HANDLE}, false, size);
            return new Monitor.PhotoFile(name, bytes, connection);
        } catch (PtpError e) {
            throw e;
        } catch (IOException e) {
            // After a truncated transfer the next TCP bytes may still be image data.
            close();
            throw e;
        }
    }

    private byte[] exchange(int op, byte[] out, int[] params, boolean pooled, int photoBytes) throws IOException {
        if (params.length > 5 || (out != null && out.length > LIMIT)) throw new IOException("Параметры PTP/IP");
        if (nativeHandle != 0) {
            byte[] data = NativeCore.exchange(nativeHandle, op, out, params,
                    reader != null && (pooled || op == 0x9209) ? 1 : 0, pooled ? pool.borrow(0) : null, status);
            if (status[0] < 0) throw new PtpError(-1 - status[0]);
            received = status[0];
            return data;
        }
        int limit = photoBytes > 0 ? photoBytes : LIMIT;
        if (op == 0x1002 || op == 0x9210) sequence = 0;
        // One short grace period for preview/status only, never re-send a camera operation.
        replies.allowGrace = reader != null && (pooled || op == 0x9209);
        int tid = sequence++;
        ByteBuffer request = bytes(10 + params.length * 4).putInt(out == null ? 1 : 2).putShort((short) op).putInt(tid);
        for (int param : params) request.putInt(param);
        send(command, 6, request);
        if (out != null) {
            send(command, 9, bytes(12).putInt(tid).putLong(out.length));
            send(command, 12, bytes(4 + out.length).putInt(tid).put(out));
        }
        byte[] data = EMPTY;
        int used = 0;
        long length = -2; // -1 is the protocol's unknown length sentinel.
        boolean ended = false;
        for (int count = 0; count < (photoBytes > 0 ? 65536 : 4096); count++) {
            input.readFully(header.array(), 0, 8);
            int packetSize = header.getInt(0), type = header.getInt(4);
            if (packetSize < 8 || packetSize > Math.max(limit + 12, 4104)) break;
            int body = packetSize - 8;
            if (type == 13 || type == 8 || type == 14) {
                if (body > 4096 || input.skipBytes(body) != body) break;
                if (type == 13) send(command, 14, bytes(0));
                continue;
            }
            int prefix = type == 7 ? body : type == 9 ? 12 : 4;
            if (body < prefix || (type == 7 && (body < 6 || body > 26))) break;
            input.readFully(header.array(), 0, prefix);
            if (header.getInt(type == 7 ? 2 : 0) != tid) break;
            if (type == 7) {
                int code = header.getShort(0) & 0xFFFF;
                if (code != 0x2001) throw new PtpError(code);
                if (length != -2 && (!ended || (length != -1 && used != length))) break;
                received = used;
                return pooled || used == data.length ? data : Arrays.copyOf(data, used);
            }
            if (type == 9 && length == -2 && body == 12) {
                length = header.getLong(4);
                if (length == -1 && photoBytes > 0) length = photoBytes;
                if (length < -1 || length > limit) break;
                if (length > 0) data = pooled ? pool.borrow((int) length) : new byte[(int) length];
            } else if ((type == 10 || type == 12) && length != -2 && !ended) {
                // Read payload directly into the final buffer, including fragmented data phases.
                int countBytes = body - 4;
                if (countBytes > limit - used || (length >= 0 && countBytes > length - used)) break;
                if (used + countBytes > data.length && used == 0 && pooled)
                    data = pool.borrow(countBytes);
                if (used + countBytes > data.length)
                    data = Arrays.copyOf(data, Math.min(limit, Math.max(used + countBytes, 2 * data.length)));
                input.readFully(data, used, countBytes);
                used += countBytes;
                ended = type == 12;
            } else break;
        }
        throw new IOException("Неполный или некорректный ответ PTP/IP");
    }

    public void liveViewUrl(String url) {
        if (url != null && url.length() <= 2048) {
            String base = "http://" + host + ":60152/liveviewstream";
            if (url.equals(base) || (url.startsWith(base + "?") && url.matches("[!-~]+")))
                preview = url;
        }
    }

    private static final class Jpeg {
        final byte[] data;
        final int length;
        Jpeg(byte[] data, int length) {
            this.data = data;
            this.length = length;
        }
    }

    private boolean closed() {
        return nativeHandle != 0 ? NativeCore.closed(nativeHandle) != 0 : command.isClosed();
    }

    private final class Preview {
        final AtomicReference<Jpeg> latest = new AtomicReference<>();
        volatile HttpURLConnection http;
        volatile boolean usePtp, paused;

        private HttpURLConnection get(String url) throws IOException {
            HttpURLConnection conn = (HttpURLConnection) new URL(url).openConnection(Proxy.NO_PROXY);
            http = conn;
            if (paused || reader != this || closed()) throw new IOException("Соединение закрыто");
            conn.setInstanceFollowRedirects(false);
            conn.setUseCaches(false);
            conn.setConnectTimeout(1500);
            conn.setReadTimeout(4000);
            if (conn.getResponseCode() != 200) throw new IOException("Нет потока Sony");
            return conn;
        }

        private void description() throws IOException {
            try (InputStream source = get("http://" + host + ":64321/dd.xml").getInputStream()) {
                byte[] xml = new byte[65536];
                int n = 0;
                while (n < xml.length) {
                    int read = source.read(xml, n, xml.length - n);
                    if (read < 0) break;
                    n += read;
                }
                Matcher url = Pattern.compile("X_ScalarWebAPI_LiveView_URL>\\s*([^<\\s]+)")
                        .matcher(new String(xml, 0, n, StandardCharsets.UTF_8));
                if (url.find()) liveViewUrl(url.group(1).replace("&amp;", "&"));
            } finally {
                if (http != null) http.disconnect();
            }
        }

        // A separate reader prevents a slow display or a settings change from queuing old frames.
        private void receiveFrames() {
            try {
                if (preview == null) {
                    try { description(); } catch (IOException unavailable) { /* Try default endpoint. */ }
                }
                String url = preview != null ? preview : "http://" + host + ":60152/liveviewstream";
                try (DataInputStream stream = new DataInputStream(new BufferedInputStream(get(url).getInputStream()))) {
                    while (!paused && reader == this && !closed()) {
                        Jpeg dropped = latest.getAndSet(readFrame(stream, pool));
                        if (dropped != null) pool.recycle(dropped.data);
                    }
                }
            } catch (IOException failure) {
                // The original ZV-E10 also serves frames over GetObject, including on Wi-Fi.
                usePtp = true;
            } finally {
                if (http != null) http.disconnect();
            }
        }
    }

    // Never block the UI or wait behind a stalled PTP transaction to stop the HTTP reader.
    void signalPause() {
        Preview active = reader;
        if (active != null) active.paused = true;
    }

    void pausePreview() {
        Preview previous = reader;
        reader = null;
        if (previous != null && previous.http != null) previous.http.disconnect();
    }

    static byte[] readFrame(DataInputStream stream) throws IOException {
        return readFrame(stream, null).data;
    }

    private static Jpeg readFrame(DataInputStream stream, PreviewBuffer buffers) throws IOException {
        int image = Integer.reverseBytes(stream.readInt());
        int size = Integer.reverseBytes(stream.readInt());
        int focus = Integer.reverseBytes(stream.readInt());
        int focusSize = Integer.reverseBytes(stream.readInt());
        if (image < 16 || image > LIMIT || size < 4 || size > LIMIT - image ||
                focusSize < 0 || (focusSize > 0 && (focus < 16 || focus > LIMIT || focusSize > LIMIT - focus)))
            throw new IOException("Некорректный заголовок Sony Live View");
        int end = focusSize > 0 ? Math.max(image + size, focus + focusSize) : image + size;
        if (stream.skipBytes(image - 16) != image - 16) throw new IOException("Неполный заголовок кадра");
        byte[] jpeg = buffers == null ? new byte[size] : buffers.borrow(size);
        stream.readFully(jpeg, 0, size);
        if (stream.skipBytes(end - image - size) != end - image - size || jpeg[0] != -1 || jpeg[1] != -40)
            throw new IOException("Повреждённый кадр Live View");
        return new Jpeg(jpeg, size);
    }

    // Use the native fast path only after the handshake selected GetObject.
    // HTTP streaming and discovery still own their own frame lifecycle.
    synchronized boolean directPreview() {
        return nativeHandle != 0 && reader != null && reader.usePtp && !reader.paused;
    }

    synchronized int receivePreview(ByteBuffer target) throws IOException {
        if (!directPreview()) return 0;
        int n = NativeCore.receivePreview(nativeHandle, target);
        if (n == -1) throw new IOException("Соединение с Sony прервано");
        if (n < 0) throw new PtpError(-1-n);
        return n;
    }

    private InputStream objectFrame() throws IOException {
        byte[] data = exchange(0x1009, null, new int[]{0xFFFFC002}, true, 0);
        if (nativeHandle == 0) return pool.jpeg(data, received);
        if (received > 0) return pool.open(data, 0, received);
        pool.recycle(data);
        return null;
    }

    @Override public synchronized byte[] frame() throws IOException {
        try (InputStream jpeg = frameStream()) {
            if (jpeg == null) return null;
            byte[] copy = new byte[jpeg.available()];
            new DataInputStream(jpeg).readFully(copy);
            return copy;
        }
    }

    @Override public synchronized InputStream frameStream() throws IOException {
        if (closed()) throw new IOException("Соединение с Sony закрыто");
        Preview active = reader;
        if (active == null) {
            active = new Preview();
            // Prefer a URL advertised in D278. Otherwise the existing PTP
            // connection can give us a frame before either HTTP timeout.
            if (preview == null) {
                try {
                    InputStream first = objectFrame();
                    if (first != null) {
                        active.usePtp = true;
                        reader = active;
                        return first;
                    }
                } catch (PtpError unsupported) { /* Try the HTTP endpoint. */ }
            }
            reader = active;
            background("Sony preview", active::receiveFrames);
            return null;
        }
        if (active.paused) return null;
        Jpeg frame = active.latest.getAndSet(null);
        if (frame != null) return pool.open(frame.data, 0, frame.length);
        return active.usePtp ? objectFrame() : null;
    }

    @Override public void close() {
        if (nativeHandle != 0) {
            NativeCore.close(nativeHandle);
            photos.clear();
        }
        try { command.close(); } catch (IOException ignored) { }
        try { events.close(); } catch (IOException ignored) { }
        pausePreview();
    }
}
