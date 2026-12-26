package dev.luma.monitor;

import com.sun.net.httpserver.HttpExchange;
import java.awt.EventQueue;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.file.*;
import java.nio.file.attribute.BasicFileAttributes;
import java.nio.file.attribute.FileTime;
import java.util.*;
import javax.imageio.ImageIO;
import javax.imageio.stream.FileImageInputStream;
import javax.swing.JFileChooser;
import javax.swing.JDialog;
import static java.nio.file.StandardWatchEventKinds.*;

/** Only a native folder selection grants access. The browser receives opaque image numbers. */
final class PhotoFolder implements AutoCloseable {
    private Path root;
    private Object rootId;
    private WatchService watch;
    private long revision, serial;
    private record Asset(Path path, long size, FileTime modified, FileTime created, Object fileKey) {
        static Asset read(Path path) throws IOException {
            try {
                var a = Files.readAttributes(path, BasicFileAttributes.class, LinkOption.NOFOLLOW_LINKS);
                return a.isRegularFile() ? new Asset(path,a.size(),a.lastModifiedTime(),a.creationTime(),a.fileKey()) : null;
            } catch (NoSuchFileException e) {
                return null;
            }
        }
        boolean unchanged() throws IOException { return equals(read(path)); }
        String name() { return path.getFileName().toString(); }
    }
    private record Shot(long id, Asset jpg, Asset raw) {}
    private final Map<Long,Shot> shots = new HashMap<>();
    private final Map<String,Asset> pairs = new HashMap<>();
    private long connection;
    private final Set<Path> published = new HashSet<>();
    private final Map<Long,byte[]> cache = new LinkedHashMap<>();
    private record Rating(int stars, int pick) {}
    private static final Rating UNRATED = new Rating(0,0);
    private final Map<Long,Rating> ratings = new HashMap<>();
    private Monitor.PhotoFile waiting;
    private long dirty;

    synchronized boolean hasPendingWrite() {
        return waiting != null;
    }

    static String quote(String s) {
        StringBuilder text = new StringBuilder(s.length()+2);
        appendQuoted(text,s);
        return text.toString();
    }

    private static void appendQuoted(StringBuilder text, String value) {
        text.append('"');
        for (int i=0; i<value.length(); i++) {
            char c = value.charAt(i);
            if (c=='\\' || c=='"') text.append('\\');
            text.append(c<' ' ? ' ' : c);
        }
        text.append('"');
    }

    private boolean choose() throws Exception {
        Path[] selection = {null};
        EventQueue.invokeAndWait(() -> {
            JFileChooser chooser = new JFileChooser(root == null ? null : root.toFile()) {
                @Override protected JDialog createDialog(java.awt.Component parent) {
                    JDialog dialog = super.createDialog(parent);
                    dialog.setAlwaysOnTop(true);
                    return dialog;
                }
            };
            chooser.setDialogTitle("LUMA Monitor · Папка съёмки");
            chooser.setFileSelectionMode(JFileChooser.DIRECTORIES_ONLY);
            chooser.setAcceptAllFileFilterUsed(false);
            if (chooser.showDialog(null,"Выбрать папку") == JFileChooser.APPROVE_OPTION)
                selection[0] = chooser.getSelectedFile().toPath();
        });
        if (selection[0] == null) return false;
        open(selection[0]);
        return true;
    }

    // A disconnected volume can be replaced by another one with the same drive letter.
    private static Object identity(Path folder) throws IOException {
        var attrs = Files.readAttributes(folder, BasicFileAttributes.class, LinkOption.NOFOLLOW_LINKS);
        if (!attrs.isDirectory()) throw new NotDirectoryException(folder.toString());
        return attrs.fileKey() != null ? attrs.fileKey() : attrs.creationTime();
    }

    private void requireRoot() throws IOException {
        Object current;
        try { current = identity(root); }
        catch (IOException e) { throw new IOException("Нет доступа к папке съёмки. Проверь диск", e); }
        if (!rootId.equals(current))
            throw new IOException("Папка съёмки сменилась. Подключи исходный диск");
    }

    synchronized void open(Path folder) throws IOException {
        Path next = folder.toRealPath();
        if (waiting != null) saveWaiting();
        Object nextId = identity(next);
        boolean same = next.equals(root) && nextId.equals(rootId);
        WatchService events = next.getFileSystem().newWatchService();
        try {
            next.register(events, ENTRY_CREATE, ENTRY_MODIFY, ENTRY_DELETE);
            Index index = readDirectory(next);
            if (!nextId.equals(identity(next))) throw new IOException("Папка изменилась во время открытия");
            // Keep the old selection until the new folder can be read in full.
            if (!same) close();
            else if (watch != null) watch.close();
            watch = events;
            root = next;
            rootId = nextId;
            dirty = 0;
            published.clear();
            apply(index, same);
        } finally {
            if (watch != events) events.close();
        }
    }

    private static String stem(String file) {
        return file.substring(0,file.lastIndexOf('.')).toUpperCase(Locale.ROOT);
    }

    private record Index(Map<String,Asset> jpgs, Map<String,Asset> raws, Set<String> sidecars) {}

    private static Index readDirectory(Path folder) throws IOException {
        Map<String,Asset> jpgs = new HashMap<>(), raws = new HashMap<>();
        Set<String> sidecars = new HashSet<>();
        try (DirectoryStream<Path> files = Files.newDirectoryStream(folder)) {
            for (Path file : files) {
                String name = file.getFileName().toString().toUpperCase(Locale.ROOT);
                if (name.endsWith(".XMP")) sidecars.add(stem(name));
                boolean raw = name.endsWith(".ARW");
                if (!raw && !name.endsWith(".JPEG") && !name.endsWith(".JPG")) continue;
                Asset asset = Asset.read(file);
                if (asset == null || asset.size < 4) continue;
                if (raw) raws.put(stem(name), asset);
                else if (asset.size <= 128L*1024*1024) jpgs.put(stem(name), asset);
            }
        }
        return new Index(jpgs, raws, sidecars);
    }

    private void apply(Index index, boolean refreshRatings) {
        Map<String,Shot> previous = new HashMap<>();
        for (Shot shot : shots.values()) previous.put(stem(shot.jpg.name()),shot);
        Map<Long,Shot> next = new HashMap<>();
        for (var entry : index.jpgs.entrySet()) {
            String key = entry.getKey();
            Asset jpg = entry.getValue(), raw = index.raws.get(key);
            Shot old = previous.get(key);
            boolean same = old != null && old.jpg.equals(jpg) && (old.raw == null || old.raw.equals(raw));
            long id = same ? old.id : ++serial;
            next.put(id,new Shot(id,jpg,raw));
        }
        int singles = index.raws.size();
        for (Shot shot : next.values()) if (shot.raw != null) singles--;
        if (refreshRatings || !shots.equals(next) || rawOnly!=singles) {
            ratings.keySet().retainAll(next.keySet());
            for (Shot shot : next.values()) {
                if (refreshRatings || !ratings.containsKey(shot.id))
                    ratings.put(shot.id, index.sidecars.contains(stem(shot.jpg.name())) ? readRating(shot) : UNRATED);
            }
            rawOnly = singles;
            shots.clear();
            shots.putAll(next);
            cache.keySet().retainAll(next.keySet());
            revision++;
        }
    }
    private int rawOnly;

    private static Path sidecar(Shot s) {
        String name = s.jpg.name();
        return s.jpg.path.resolveSibling(name.substring(0,name.lastIndexOf('.'))+".xmp");
    }

    private static String xmp(Rating rating) {
        return "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n" +
            "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n" +
            "<rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" " +
            "xmlns:xmpDM=\"http://ns.adobe.com/xmp/1.0/DynamicMedia/\" xmpDM:pick=\""+rating.pick+"\" " +
            (rating.pick==0 ? "" : "xmpDM:good=\""+(rating.pick>0?"True":"False")+"\" ") +
            "xmp:CreatorTool=\"LUMA Monitor\" xmp:Rating=\""+rating.stars+"\"/>\n</rdf:RDF>\n</x:xmpmeta>\n";
    }

    private static Rating readRating(Shot s) {
        Path file=sidecar(s);
        if (!Files.exists(file,LinkOption.NOFOLLOW_LINKS)) return UNRATED;
        try {
            if (Files.isRegularFile(file,LinkOption.NOFOLLOW_LINKS) && Files.size(file)<1024) {
                String text=Files.readString(file);
                for(int i=0;i<=5;i++) for(int f=-1;f<=1;f++) {
                    Rating r=new Rating(i,f);
                    if (text.equals(xmp(r))) return r;
                }
            }
        } catch (IOException ignored) {}
        return new Rating(-1,0);
    }

    private String rate(String cmd) throws IOException {
        requireRoot();
        String[] parts=cmd.split(":");
        Shot s=shots.get(Long.parseLong(parts[1]));
        if (s==null || s.raw==null || !s.jpg.unchanged() || !s.raw.unchanged())
            throw new IOException("Пара ARW + JPEG изменилась. Проверь кадр заново");
        Rating stars=new Rating(Integer.parseInt(parts[2]),Integer.parseInt(parts[3]));
        Path target=sidecar(s);
        Path temp=Files.createTempFile(root,".luma-",".part");
        try {
            Files.writeString(temp,xmp(stars));
            requireRoot();
            boolean exists = Files.exists(target,LinkOption.NOFOLLOW_LINKS);
            Rating disk = readRating(s);
            if (disk.stars<0 || !disk.equals(ratings.get(s.id)))
                throw new IOException("XMP изменился в другой программе. Файл сохранён без изменений");
            if (exists) {
                Files.move(temp,target,StandardCopyOption.ATOMIC_MOVE,StandardCopyOption.REPLACE_EXISTING);
            } else Files.move(temp,target);
        } finally { Files.deleteIfExists(temp); }
        ratings.put(s.id,stars);
        revision++;
        return "{\"ok\":true}";
    }

    // Publish only complete files. Never overwrite another session, even on repeated camera numbers.
    private Path saveWaiting() throws IOException {
        Monitor.PhotoFile photo = waiting;
        byte[] b = photo.bytes();
        boolean jpeg = b.length>4 && b[0]==-1 && b[1]==-40 && b[2]==-1;
        boolean raw = b.length>8 && b[0]==73 && b[1]==73 && b[2]==42 && b[3]==0;
        if (!jpeg && !raw) {
            waiting = null;
            throw new IOException("Файл Sony пропущен. Проверь оригинал на карте и формат RAW + JPEG");
        }
        requireRoot();
        if (connection != photo.connection()) {
            pairs.clear();
            connection = photo.connection();
        }
        String name = photo.name();
        boolean named = name != null && name.matches("(?i)[a-z0-9_-]{1,72}\\.(arw|jpe?g)");
        String key = named ? stem(name) : "SONY";
        if (key.matches("CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9]")) key = "SONY_"+key;
        String ext = jpeg ? ".JPG" : ".ARW";
        Asset first = named ? pairs.get(key) : null;
        String base = first != null ? stem(first.name()) : key;
        boolean second = first != null && first.name().endsWith(jpeg?".ARW":".JPG") && first.unchanged()
                && !Files.exists(root.resolve(base+ext),LinkOption.NOFOLLOW_LINKS)
                && !Files.exists(root.resolve(base+".JPEG"),LinkOption.NOFOLLOW_LINKS)
                && !Files.exists(root.resolve(base+".xmp"),LinkOption.NOFOLLOW_LINKS);
        if (!second) {
            base = key;
            for (int i=1; Files.exists(root.resolve(base+".ARW")) || Files.exists(root.resolve(base+".JPG"))
                    || Files.exists(root.resolve(base+".JPEG")) || Files.exists(root.resolve(base+".xmp")); i++) base = key+"_"+i;
        }
        Path dest = root.resolve(base+ext);
        Path temp = Files.createTempFile(root,".luma-",".part");
        try {
            // Larger writes reduce Windows I/O calls without another full RAW-sized buffer.
            int block = 1024 * 1024;
            try (var out = Files.newOutputStream(temp)) {
                for (int pos=0; pos<b.length; pos+=block)
                    out.write(b,pos,Math.min(block,b.length-pos));
            }
            requireRoot();
            Files.move(temp,dest);
            waiting = null;
        } finally { Files.deleteIfExists(temp); }
        Asset saved = Asset.read(dest);
        if (saved==null) throw new IOException("Файл перемещён сразу после записи. Проверь папку");
        if (second) pairs.remove(key); else if (named) pairs.put(key,saved);
        published.add(dest.getFileName());
        // Direct captures only change one pair, even in a folder with thousands of frames.
        if (jpeg) {
            long id=++serial;
            Shot shot=new Shot(id,saved,second ? first : null);
            shots.put(id,shot);
            ratings.put(id,readRating(shot));
            if (second && rawOnly>0) rawOnly--;
        } else {
            boolean matched=false;
            for (var entry : shots.entrySet()) {
                Shot s=entry.getValue();
                if (second && s.raw==null && s.jpg.equals(first)) {
                    entry.setValue(new Shot(s.id,s.jpg,saved));
                    matched=true;
                    break;
                }
            }
            if (!matched) rawOnly++;
        }
        revision++;
        return dest;
    }

    private void updates() throws IOException {
        requireRoot();
        if (watch == null) {
            open(root);
            return;
        }
        WatchKey key;
        Set<String> sidecars = new HashSet<>();
        boolean overflow = false;
        while ((key=watch.poll())!=null) {
            for (WatchEvent<?> event : key.pollEvents()) {
                if (event.kind()==OVERFLOW) {
                    overflow = true;
                    continue;
                }
                String name = event.context().toString().toUpperCase(Locale.ROOT);
                if (name.endsWith(".XMP")) sidecars.add(stem(name));
                else if (dirty==0 && (event.kind()==ENTRY_DELETE || !published.contains(event.context()))
                        && (name.endsWith(".ARW") || name.endsWith(".JPEG") || name.endsWith(".JPG")))
                    dirty=System.nanoTime();
            }
            if (!key.reset()) {
                watch.close();
                watch = null;
                open(root);
                return;
            }
        }
        published.clear();
        if (overflow || dirty!=0 && System.nanoTime()-dirty>150_000_000L) {
            apply(readDirectory(root), overflow);
            dirty=0;
        }
        if (!overflow && !sidecars.isEmpty()) {
            for (Shot shot : shots.values()) {
                if (!sidecars.contains(stem(shot.jpg.name()))) continue;
                Rating disk = readRating(shot);
                if (!disk.equals(ratings.put(shot.id, disk))) revision++;
            }
        }
    }

    synchronized String command(String cmd, Monitor camera) throws Exception {
        if (cmd.equals("choose") && !choose()) return "{}";
        if (cmd.equals("end")) { close(); return "{}"; }
        if (root==null) return "{\"folder\":\"\",\"items\":[]}";
        if (cmd.startsWith("rate:")) return rate(cmd);
        String latest = "";
        if (cmd.startsWith("pull:") || waiting!=null) {
            // A failed disk write must not consume the next camera object.
            for (int i=0;i<2;i++) {
                if (waiting==null) {
                    if (!cmd.startsWith("pull:")) break;
                    waiting = camera.takePhotoFile();
                }
                if (waiting==null) break;
                Path saved = saveWaiting();
                latest = saved.getFileName().toString();
                if (latest.endsWith(".JPG")) break;
            }
        }
        updates();
        if (cmd.endsWith(":"+revision) && latest.isEmpty()) return "{}";
        StringBuilder json = new StringBuilder(160 + Math.min(shots.size(),65536)*64);
        json.append("{\"folder\":").append(quote(root.toString()))
            .append(",\"revision\":").append(revision).append(",\"saved\":").append(quote(latest))
            .append(",\"rawOnly\":").append(rawOnly).append(",\"items\":[");
        for (Shot shot : shots.values().stream().sorted(Comparator.comparing((Shot s)->s.jpg.modified)
                .thenComparing(s->s.jpg.name())).toList()) {
            if (json.charAt(json.length()-1)!='[') json.append(',');
            Rating mark = ratings.get(shot.id);
            json.append("{\"id\":").append(shot.id).append(",\"name\":");
            appendQuoted(json,shot.jpg.name());
            json.append(",\"rating\":").append(mark.stars).append(",\"pick\":")
                .append(mark.pick).append(",\"raw\":").append(shot.raw!=null).append('}');
        }
        return json.append("]}").toString();
    }

    void serve(HttpExchange ex, String query) throws IOException {
        String[] parts = query.split(":");
        boolean small = parts[0].equals("thumb");
        long id = Long.parseLong(parts[1]);
        Shot shot;
        byte[] data;
        synchronized (this) { shot=shots.get(id); data=cache.get(id); }
        if (shot==null || !shot.jpg.unchanged()) {
            ex.sendResponseHeaders(404,-1);
            return;
        }
        ex.getResponseHeaders().set("Content-Type","image/jpeg");
        if (!small) {
            try (var in = Files.newInputStream(shot.jpg.path,LinkOption.NOFOLLOW_LINKS)) {
                ex.sendResponseHeaders(200,shot.jpg.size);
                in.transferTo(ex.getResponseBody());
            }
            return;
        }
        if (data==null) {
            try (var in = new FileImageInputStream(shot.jpg.path.toFile())) {
                var decoder = ImageIO.getImageReadersByFormatName("JPEG").next();
                try {
                    decoder.setInput(in,true,true);
                    int step = Math.max(1,Math.max(decoder.getWidth(0),decoder.getHeight(0))/180);
                    var settings = decoder.getDefaultReadParam();
                    settings.setSourceSubsampling(step,step,0,0);
                    var bytes = new ByteArrayOutputStream();
                    ImageIO.write(decoder.read(0,settings),"jpeg",bytes);
                    data=bytes.toByteArray();
                } finally { decoder.dispose(); }
            }
            synchronized (this) {
                if (cache.size()>=24) cache.remove(cache.keySet().iterator().next());
                cache.put(id,data);
            }
        }
        ex.sendResponseHeaders(200,data.length);
        ex.getResponseBody().write(data);
    }

    @Override public synchronized void close() throws IOException {
        if (waiting != null) saveWaiting();
        if (watch!=null) watch.close();
        watch=null;
        root=null;
        rootId=null;
        pairs.clear();
        published.clear();
        shots.clear();
        ratings.clear();
        cache.clear();
        rawOnly=0;
        dirty=0;
        revision++;
    }
}
