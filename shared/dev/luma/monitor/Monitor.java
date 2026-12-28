package dev.luma.monitor;

import java.io.Closeable;
import java.io.ByteArrayInputStream;
import java.io.InputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.Arrays;
import java.util.UUID;
import java.util.concurrent.Callable;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.RejectedExecutionException;
import java.util.function.Consumer;

public final class Monitor implements Closeable {
    public interface Usb { Transport open() throws IOException; }

    static final int PHOTO_HANDLE = 0xFFFFC001;
    static final int MAX_PHOTO_BYTES = 64 * 1024 * 1024;
    // A file belongs to the folder writer until it has been published, even across a disk retry.
    record PhotoFile(String name, ByteBuffer bytes, long connection, Runnable release) implements AutoCloseable {
        PhotoFile(String name, byte[] bytes, long connection) {
            this(name, ByteBuffer.wrap(bytes), connection, null);
        }
        @Override public void close() { if (release!=null) release.run(); }
    }
    interface PhotoReader {
        PhotoFile readPhoto(String name, int size, long connection) throws IOException;
    }

    private final Usb usb;
    private final UUID guid;
    // WIA objects must live on a single COM thread, even when WebView changes request threads.
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private volatile Transport device;
    private boolean session;
    private long connection;
    private Properties props;
    private String lastError;
    private int frameErrors;
    private byte[] previewMessage;
    private boolean plainStatus;
    private volatile boolean visible = true;
    // A command can outlive a whole background/foreground cycle while queued or reading status.
    private volatile Object controlEpoch = new Object();

    public Monitor(Usb usb, UUID guid) {
        this.usb = usb;
        this.guid = guid;
    }

    private <T> T serial(Callable<T> work, T fallback) {
        try {
            return worker.submit(work).get();
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        } catch (ExecutionException | RejectedExecutionException e) {
            return fallback;
        }
        return fallback;
    }

    public String command(String input) {
        if ("disconnect".equals(input) || "usb".equals(input) || input.startsWith("wifi:"))
            controlEpoch = new Object();
        Object epoch = controlEpoch;
        if ("pausePreview".equals(input) && device instanceof Wifi wifi) wifi.signalPause();
        return serial(() -> {
            if (!visible && !"disconnect".equals(input)) {
                if ("status".equals(input)) return props == null ? "{\"online\":false}" : props.json();
                return error("Приложение свёрнуто");
            }
            try {
                return execute(input, epoch);
            } catch (IOException | RuntimeException e) {
                if (props == null || "status".equals(input) && !(e instanceof Transport.PtpError)) disconnect();
                return error(e.getMessage());
            }
        }, error("Сеанс закрыт"));
    }

    private static String error(String message) {
        if (message == null) message = "Ошибка соединения с Sony";
        return "{\"error\":\"" + message.replaceAll("[\\x00-\\x1f]", " ")
                .replace("\\", "\\\\").replace("\"", "\\\"") + "\"}";
    }

    private static void sleep(int ms) throws IOException {
        try { Thread.sleep(ms); }
        catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            throw new IOException("Операция прервана", e);
        }
    }

    private void connect(String input) throws IOException {
        disconnect();
        lastError = null;
        frameErrors = 0;
        plainStatus = false;
        device = input.equals("usb") ? usb.open() : new Wifi(input.substring(5), guid);
        connection++;
        if (!device.managesSession()) {
            device.call(0x1001, null);
            device.call(0x1002, null, 1);
            session = true;
        }
        device.call(0x9201, null, 1, 0, 0);
        device.call(0x9201, null, 2, 0, 0);
        device.call(0x9202, null, 300);
        device.call(0x9201, null, 3, 0, 0);
        verifyModel(device.call(0x1001, null));
        for (int attempt = 0; ; attempt++) {
            try {
                refresh();
                return;
            } catch (Transport.PtpError e) {
                if (e.code != 0x2019 || attempt >= 12) throw e;
                sleep(200);
            }
        }
    }

    private static void verifyModel(byte[] info) throws IOException {
        try {
            ByteBuffer b = ByteBuffer.wrap(info).order(ByteOrder.LITTLE_ENDIAN);
            b.position(8);
            Properties.string(b);
            b.getShort();
            for (int i = 0; i < 5; i++) {
                int n = b.getInt();
                if (n < 0 || n > b.remaining()/2) throw new IOException("Ошибка описания устройства");
                b.position(b.position() + 2*n);
            }
            Properties.string(b);
            if (!Properties.string(b).trim().equalsIgnoreCase("ZV-E10"))
                throw new IOException("Эта сборка рассчитана на Sony ZV-E10 первого поколения");
        } catch (RuntimeException e) {
            throw new IOException("Не удалось определить модель Sony", e);
        }
    }

    private void refresh() throws IOException {
        byte[] data;
        try {
            data = device.call(0x9209, null, plainStatus ? new int[0] : new int[]{0, 0});
        } catch (Transport.PtpError e) {
            if (plainStatus || e.code != 0x201D) throw e;
            plainStatus = true;
            data = device.call(0x9209, null);
        }
        props = Properties.parse(data);
        if (device instanceof Wifi && props.url != null) ((Wifi) device).liveViewUrl(props.url);
    }

    private void requireControl(Object epoch) throws IOException {
        if (!visible || epoch != controlEpoch) throw new IOException("Команда Sony отменена после смены сеанса");
    }

    private String execute(String input, Object epoch) throws IOException {
        if ("disconnect".equals(input)) {
            disconnect();
            lastError = null;
            return "{\"online\":false}";
        }
        if ("usb".equals(input) || input.startsWith("wifi:")) {
            connect(input);
            controlEpoch = new Object(); // Reject controls queued before the handshake completed.
            return props.json();
        }
        if (device == null) return lastError != null ? error(lastError) : "{\"online\":false}";
        String[] parts = input.split(":", -1);
        int expected = parts[0].equals("tap") || parts[0].equals("set") ? 3 :
                parts[0].equals("mf") || parts[0].equals("zoom") ? 2 : 1;
        if (parts.length != expected) throw new IOException("Некорректная команда");
        if (!"status".equals(input) && !"pausePreview".equals(input)) requireControl(epoch);
        switch (parts[0]) {
            case "pausePreview":
                if (device instanceof Wifi wifi) wifi.pausePreview();
                return "{}";
            case "status":
                refresh();
                break;
            case "start":
            case "stop":
                refresh();
                boolean start = "start".equals(input);
                long state = props.value(0xD21D);
                if (state < 0 || (state == 1) == start) throw new IOException("Проверь статус REC на Sony");
                requireControl(epoch);
                control(0xD2C8, start ? 2 : 1);
                break;
            case "af":
                pulse(0xD2C1, 320);
                break;
            case "photo":
                refresh();
                if (!props.savesToCard())
                    throw new IOException("Сначала выбери Camera Only или PC + Camera на Sony");
                if (props.value(0xD21D) == 1 || props.value(0xD249) <= 0 || props.value(0xD249) == 0xffffffffL)
                    throw new IOException("Выбери режим фото и проверь карту памяти");
                requireControl(epoch);
                try {
                    control(0xD2C1, 2);
                    sleep(260);
                    requireControl(epoch);
                    pulse(0xD2C2, 100);
                } finally { control(0xD2C1, 1); }
                break;
            case "mf":
                control(0xD2D1, number(parts, 1, -7, 7));
                break;
            case "zoom":
                control(0xD2DD, number(parts, 1, -1, 1));
                try { sleep(240); } finally { control(0xD2DD, 0); }
                break;
            case "tap":
                if (props.value(0xD284) != 1) throw new IOException("Sony сейчас блокирует сенсорный фокус");
                int xy = number(parts, 1, 0, 639) << 16 | number(parts, 2, 0, 479);
                device.call(0x9207, ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN).putInt(xy).array(), 0xD2E4);
                break;
            case "cancel":
                pulse(0xD2E5, 50);
                break;
            case "set":
                refresh();
                requireControl(epoch);
                props.set(device, parts[1], Long.parseLong(parts[2]));
                break;
            default: throw new IOException("Неизвестная команда");
        }
        return props.json();
    }

    private static int number(String[] parts, int index, int min, int max) throws IOException {
        if (index >= parts.length) throw new IOException("Пропущен параметр");
        int v = Integer.parseInt(parts[index]);
        if (v < min || v > max) throw new IOException("Недопустимое значение");
        return v;
    }

    private void pulse(int code, int duration) throws IOException {
        try { control(code, 2); sleep(duration); } finally { control(code, 1); }
    }

    private void control(int code, int value) throws IOException {
        device.call(0x9207, new byte[]{(byte) value, (byte) (value >> 8)}, code);
    }

    void visible(boolean shown) {
        if (shown != visible) controlEpoch = new Object();
        visible = shown;
        if (!shown && device instanceof Wifi wifi) {
            wifi.signalPause();
            worker.execute(wifi::pausePreview);
        }
    }

    void expireBackground() {
        if (!visible) worker.execute(this::disconnect);
    }

    // Keep readiness, ObjectInfo and the consuming GetObject on the same COM
    // thread, without a preview request or another poll between them.
    PhotoFile takePhotoFile() throws Exception {
        boolean interrupted = false;
        try {
            var pull = worker.submit(this::pollPhoto);
            // GetObject consumes a queue entry. Never resubmit or abandon that entry.
            while (true) {
                try { return pull.get(); }
                catch (InterruptedException e) { interrupted = true; }
            }
        } catch (RejectedExecutionException closed) {
            return null;
        } catch (ExecutionException e) {
            if (e.getCause() instanceof Exception cause) throw cause;
            throw e;
        } finally {
            if (interrupted) Thread.currentThread().interrupt();
        }
    }

    private PhotoFile pollPhoto() throws IOException {
        if (device == null || !visible) return null;
        try {
            refresh();
            if (!props.photoReady()) return null;
            ByteBuffer info = ByteBuffer.wrap(device.call(0x1008, null, PHOTO_HANDLE)).order(ByteOrder.LITTLE_ENDIAN);
            if (info.limit() < 53) throw new IOException("Неполное описание снимка Sony");
            int size = info.getInt(8);
            if (size <= 0 || size > MAX_PHOTO_BYTES) throw new IOException("Некорректный размер снимка Sony");
            info.position(52);
            if ((info.get(52) & 255) * 2 > info.remaining() - 1) throw new IOException("Неполное имя снимка Sony");
            String name = Properties.string(info);
            PhotoFile photo = device instanceof PhotoReader reader ? reader.readPhoto(name, size, connection)
                    : new PhotoFile(name, device.call(0x1009, null, PHOTO_HANDLE), connection);
            if (photo.bytes().remaining() != size) {
                photo.close();
                throw new IOException("Размер снимка не совпал с описанием Sony");
            }
            return photo;
        } catch (Transport.PtpError e) {
            if (e.code == 0x2019 || e.code == 0x2009) return null;
            throw e;
        }
    }

    private interface Capture<T> { T read(Transport camera) throws IOException; }

    public byte[] frame() {
        return capture(Transport::frame);
    }

    InputStream frameStream() {
        return capture(Monitor::openJpeg);
    }

    private static InputStream openJpeg(Transport camera) throws IOException {
        if (camera instanceof PreviewSource source) return source.frameStream();
        byte[] data = camera.frame();
        return data == null ? null : new ByteArrayInputStream(data);
    }

    private <T> T capture(Capture<T> capture) {
        return visible ? serial(() -> readFrame(capture), null) : null;
    }

    // The WebView asks for its next frame only after consuming the previous reply.
    // Its UI thread never waits for a camera read.
    void requestFrame(Consumer<byte[]> result) {
        try {
            worker.execute(() -> result.accept(readFrame(this::packPreview)));
        } catch (RejectedExecutionException closed) {
            result.accept(null);
        }
    }

    // The slot belongs to the camera worker until the callback. A previous
    // displayed frame stays available for snapshots while a read is pending.
    static final class SurfaceFrame {
        ByteBuffer storage;
        byte[] packet;
        int capacity = 192 * 1024;

        ByteBuffer writable(int bytes) {
            if (storage == null || storage.capacity() < bytes)
                storage = ByteBuffer.allocateDirect(bytes);
            storage.clear();
            return storage;
        }
    }

    void requestSurface(SurfaceFrame frame, Consumer<SurfaceFrame> result) {
        try {
            worker.execute(() -> result.accept(readFrame(camera -> {
                frame.packet = null;
                if (camera instanceof Wifi wifi && wifi.directPreview()) {
                    ByteBuffer slot = frame.writable(frame.capacity);
                    int n = wifi.receivePreview(slot);
                    if (n == 0) return null;
                    if (n > slot.capacity()) {
                        frame.capacity = n;
                        return null;
                    }
                    slot.limit(n);
                } else {
                    frame.packet = packPreview(camera);
                    if (frame.packet == null) return null;
                }
                return frame;
            })));
        } catch (RejectedExecutionException closed) { result.accept(null); }
    }

    private byte[] packPreview(Transport camera) throws IOException {
        try (InputStream jpeg = openJpeg(camera)) {
            if (jpeg == null) return null;
            int n = jpeg.available();
            if (n < 5 || n > 8 * 1024 * 1024) throw new IOException("Некорректный размер превью");
            // ImageDecoder needs the JPEG at offset zero on Android. Store its
            // little-endian length at the end and disclose no previous pixels in the gap.
            byte[] packet = jpeg instanceof PreviewBuffer.Frame frame ? frame.takeForMessage(previewMessage) : null;
            if (packet == null) {
                packet = previewMessage;
                if (packet == null || packet.length < n+4 || packet.length > n+4+PreviewBuffer.MAX_PADDING)
                    packet = new byte[(n+4+16383) & ~16383];
                if (jpeg.read(packet,0,n) != n) throw new IOException("Неполный кадр Sony");
                if (jpeg instanceof PreviewBuffer.Frame frame) frame.discardOversized(previewMessage);
            }
            previewMessage = packet.length <= 1024*1024 ? packet : null;
            int end = packet.length-4;
            Arrays.fill(packet,n,end,(byte) 0);
            packet[end] = (byte)n;
            packet[end+1] = (byte)(n >>> 8);
            packet[end+2] = (byte)(n >>> 16);
            packet[end+3] = 0;
            return packet;
        }
    }

    private <T> T readFrame(Capture<T> capture) {
        if (device == null || !visible) return null;
        try {
            T jpeg = capture.read(device);
            frameErrors = 0;
            return jpeg;
        } catch (IOException | RuntimeException e) {
            if (e instanceof Transport.PtpError ptp && (ptp.code == 0x200f || ptp.code == 0x2019)) return null;
            if (++frameErrors >= 5) {
                lastError = "Live View прерван. " + e.getMessage();
                disconnect();
            }
            return null;
        }
    }

    private void disconnect() {
        previewMessage = null;
        if (device == null) return;
        // A detached Android USB device can also throw during teardown.
        try { if (session) device.call(0x1003, null); } catch (IOException | RuntimeException ignored) {}
        try { device.close(); } catch (IOException | RuntimeException ignored) {}
        session = false;
        props = null;
        device = null;
    }

    @Override public void close() {
        visible = false;
        controlEpoch = new Object();
        serial(() -> { disconnect(); return true; }, false);
        worker.shutdown();
    }
}
