package dev.luma.monitor;

import java.io.IOException;
import java.nio.BufferUnderflowException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;

final class Properties {
    static final class Setting {
        int type;
        long value;
        final List<Long> choices = new ArrayList<>();
    }

    private static String key(int code) {
        switch (code) {
            case 0x5007: return "aperture";
            case 0x5005: return "wb";
            case 0x500A: return "focus";
            case 0x500E: return "mode";
            case 0x5010: return "ev";
            case 0xD20D: return "shutter";
            case 0xD20F: return "kelvin";
            case 0xD21E: case 0xD226: return "iso";
            case 0xD22C: return "area";
            case 0xD26A: return "quality";
            case 0xD241: return "format";
            case 0xD242: return "rate";
            case 0xD23F: return "profile";
            case 0xD283: return "tap";
            case 0xD25F: return "zoomMode";
            default: return null;
        }
    }

    private final LinkedHashMap<Integer, Setting> items = new LinkedHashMap<>();
    String url;

    long value(int code) {
        Setting item = items.get(code);
        return item == null ? -1 : item.value;
    }

    boolean savesToCard() {
        long destination = value(0xD222);
        return destination == 0x10 || destination == 0x11;
    }

    boolean photoReady() {
        // A count without the ready bit means Sony is still processing the file.
        // Premature access to the capture handle can hang some Sony firmware.
        long queue = value(0xD215);
        return value(0xD222) == 0x11 && queue > 0x8000 && queue < 0xffff;
    }

    void set(Transport device, String name, long value) throws IOException {
        for (int code : items.keySet()) {
            Setting item = items.get(code);
            if (name.equals(key(code)) && item.choices.contains(value)) {
                byte[] bytes = ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN).putLong(value).array();
                device.call(0x9205, java.util.Arrays.copyOf(bytes, 1 << ((item.type - 1) / 2)), code);
                return;
            }
        }
        throw new IOException("Sony не разрешает эту настройку в текущем режиме");
    }

    String json() {
        StringBuilder s = new StringBuilder("{\"online\":true");
        int[] codes = {0xD218,0xD21D,0xD249,0xD24A,0xD251,0xD284,0xD285,0xD222,0xD25C,0xD221};
        String[] names = {"battery","rec","photos","seconds","heat","touch","tracking","dest","zoom","lv"};
        for (int i = 0; i < codes.length; i++) s.append(",\"").append(names[i]).append("\":").append(value(codes[i]));
        s.append(",\"settings\":{");
        String prefix = "";
        for (int code : items.keySet()) {
            if (key(code) == null) continue;
            Setting p = items.get(code);
            s.append(prefix).append('"').append(key(code)).append("\":{\"value\":").append(p.value)
                .append(",\"choices\":").append(p.choices).append('}');
            prefix = ",";
        }
        return s.append("}}").toString();
    }

    // On v300 the second list is settable now, even when empty. Older firmware can
    // go straight to the next property (codes start at 0x5000) after one list.
    private static void enumeration(ByteBuffer b, Setting s, boolean writable) throws IOException {
        int n = b.getShort() & 65535;
        s.choices.clear();
        for (int j = 0; j < n; j++) {
            long v = read(b, s.type);
            if (writable && n <= 2048) s.choices.add(v);
        }
    }

    private static boolean boundary(ByteBuffer b, int pos) {
        return pos == b.limit() || (pos <= b.limit() - 2 && (b.getShort(pos) & 65535) >= 0x5000);
    }

    static Properties parse(byte[] packet) throws IOException {
        Properties p = new Properties();
        ByteBuffer b = ByteBuffer.wrap(packet).order(ByteOrder.LITTLE_ENDIAN);
        try {
            long count = b.getLong();
            if (count < 1 || count > 4096) throw new IOException("Некорректное число параметров Sony");
            for (int i = 0; i < count; i++) {
                int code = b.getShort() & 65535;
                Setting s = new Setting();
                s.type = b.getShort() & 65535;
                int access = b.get(), enabled = b.get();
                // Compact SDIO control records carry four reserved bytes and a flag,
                // unlike the full property descriptors returned by older firmware.
                if ((access & 0x80) != 0 && boundary(b, b.position() + 5)) {
                    b.position(b.position() + 5);
                    continue;
                }
                boolean writable = access == 1 && enabled == 1 && key(code) != null && s.type <= 6;
                read(b, s.type);
                if (code == 0xD278 && s.type == 0xffff) p.url = string(b);
                else s.value = read(b, s.type);
                int form = b.get() & 255;
                if (form == 1) {
                    long min = read(b, s.type), max = read(b, s.type), step = read(b, s.type);
                    if (writable && step > 0 && (max - min) / step < 1024) {
                        for (long v = min; v <= max; v += step) s.choices.add(v);
                    }
                } else if (form == 2) {
                    enumeration(b, s, writable);
                    if (!boundary(b, b.position())) enumeration(b, s, writable);
                } else if (form != 0) throw new IOException("Неизвестный формат параметра Sony " + form);
                if ((code == 0xD21E || code == 0xD226 || code == 0xD20D) && s.type != 6) continue;
                if (p.items.put(code, s) != null) throw new IOException("Повтор параметра Sony");
            }
            if (b.hasRemaining()) throw new IOException("Лишние данные в ответе Sony");
            // ZV-E10 1.00 can advertise an empty D21E and a separate direct ISO list.
            Setting iso = p.items.get(0xD21E), direct = p.items.get(0xD226);
            if (iso != null && direct != null)
                p.items.remove(iso.choices.isEmpty() && !direct.choices.isEmpty() ? 0xD21E : 0xD226);
            return p;
        } catch (BufferUnderflowException | IllegalArgumentException e) {
            throw new IOException("Неполный ответ с параметрами Sony", e);
        }
    }

    static String string(ByteBuffer b) {
        int n = (b.get() & 255) * 2;
        if (n == 0) return "";
        byte[] raw = new byte[n];
        b.get(raw);
        return new String(raw, 0, n - 2, StandardCharsets.UTF_16LE);
    }

    private static long read(ByteBuffer b, int t) throws IOException {
        if (t == 0xffff) { string(b); return 0; }
        if (t >= 0x4001 && t <= 0x400a) {
            int n = b.getInt(), width = 1 << ((t - 0x4001) / 2);
            if (n < 0 || n > b.remaining() / width) throw new IOException("Неверная длина массива Sony");
            b.position(b.position() + n * width);
            return 0;
        }
        switch (t) {
            case 1: return b.get();
            case 2: return b.get() & 255;
            case 3: return b.getShort();
            case 4: return b.getShort() & 65535;
            case 5: return b.getInt();
            case 6: return b.getInt() & 0xffffffffL;
            case 7: case 8: return b.getLong();
            case 9: case 10: b.getLong(); return b.getLong();
            default: throw new IOException("Неизвестный тип параметра Sony " + t);
        }
    }
}
