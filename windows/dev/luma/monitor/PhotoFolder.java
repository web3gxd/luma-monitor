package dev.luma.monitor;

import com.sun.net.httpserver.HttpExchange;
import java.awt.EventQueue;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.file.*;
import java.nio.file.attribute.BasicFileAttributes;
import java.util.*;
import javax.imageio.ImageIO;
import javax.imageio.stream.FileImageInputStream;
import javax.swing.JFileChooser;
import javax.swing.JDialog;
import static java.nio.file.StandardWatchEventKinds.*;

/** Only a native folder selection grants access. The browser receives opaque image numbers. */
final class PhotoFolder implements AutoCloseable {
    private Path root;
    private WatchService watch;
    private long revision, serial;
    private record Shot(long id, String name, Path jpg, boolean raw, long time, long size) {}
    private final Map<Long,Shot> shots = new HashMap<>();
    private final Map<String,String> pairs = new HashMap<>();
    private long connection;
    private final Set<Path> published = new HashSet<>();
    private final Map<Long,byte[]> cache = new LinkedHashMap<>();
    private record Rating(int stars, int pick) {}
    private final Map<Long,Rating> ratings = new HashMap<>();
    private Monitor.PhotoFile waiting;
    private long dirty;

    synchronized boolean hasPendingWrite() {
        return waiting != null;
    }

    static String quote(String s) {
        return "\"" + s.replace("\\","\\\\").replace("\"","\\\"").replaceAll("[\\x00-\\x1f]"," ") + "\"";
    }

    private void choose() throws Exception {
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
        if (selection[0] != null) open(selection[0]);
    }

    synchronized void open(Path folder) throws IOException {
        Path next = folder.toRealPath();
        if (waiting != null) saveWaiting();
        WatchService events = next.getFileSystem().newWatchService();
        try { next.register(events, ENTRY_CREATE, ENTRY_MODIFY, ENTRY_DELETE); }
        catch (IOException e) { events.close(); throw e; }
        close();
        watch = events;
        root = next;
        scan();
    }

    private static String stem(String file) {
        return file.substring(0,file.lastIndexOf('.')).toUpperCase(Locale.ROOT);
    }

    private void scan() throws IOException {
        Map<String,Shot> previous = new HashMap<>();
        for (Shot shot : shots.values()) previous.put(stem(shot.name),shot);
        Map<String,Path> jpgs = new HashMap<>();
        Set<String> raws = new HashSet<>();
        try (DirectoryStream<Path> files = Files.newDirectoryStream(root)) {
            for (Path file : files) {
                String name = file.getFileName().toString().toUpperCase(Locale.ROOT);
                if (name.endsWith(".ARW") && Files.isRegularFile(file, LinkOption.NOFOLLOW_LINKS))
                    raws.add(stem(name));
                if (name.endsWith(".JPEG") || name.endsWith(".JPG")) jpgs.put(stem(name),file);
            }
        }
        Map<Long,Shot> next = new HashMap<>();
        for (var entry : jpgs.entrySet()) {
            Path file = entry.getValue();
            BasicFileAttributes a;
            try { a = Files.readAttributes(file,BasicFileAttributes.class,LinkOption.NOFOLLOW_LINKS); }
            catch (NoSuchFileException e) { continue; }
            if (!a.isRegularFile() || a.size()<4 || a.size()>128L*1024*1024) continue;
            String key = entry.getKey();
            Shot old = previous.get(key);
            long time = a.lastModifiedTime().toMillis();
            long id = old != null && old.jpg.equals(file) && old.size==a.size() && old.time==time ? old.id : ++serial;
            next.put(id,new Shot(id,file.getFileName().toString(),file,raws.contains(key),time,a.size()));
        }
        int singles = raws.size();
        for (Shot shot : next.values()) if (shot.raw) singles--;
        if (!shots.equals(next) || rawOnly!=singles) {
            ratings.keySet().retainAll(next.keySet());
            for (Shot shot : next.values()) ratings.computeIfAbsent(shot.id, ignored -> readRating(shot));
            rawOnly = singles;
            shots.clear();
            shots.putAll(next);
            cache.keySet().retainAll(next.keySet());
            revision++;
        }
    }
    private int rawOnly;

    private static Path sidecar(Shot s) {
        return s.jpg.resolveSibling(s.name.substring(0,s.name.lastIndexOf('.'))+".xmp");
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
        if (!Files.exists(file,LinkOption.NOFOLLOW_LINKS)) return new Rating(0,0);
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
        String[] parts=cmd.split(":");
        Shot s=shots.get(Long.parseLong(parts[1]));
        if (s==null || !s.raw || !Files.isRegularFile(s.jpg,LinkOption.NOFOLLOW_LINKS))
            throw new IOException("Оценка XMP требует пары ARW + JPEG");
        Rating stars=new Rating(Integer.parseInt(parts[2]),Integer.parseInt(parts[3]));
        Path target=sidecar(s);
        Path temp=Files.createTempFile(root,".luma-",".part");
        try {
            Files.writeString(temp,xmp(stars));
            if (Files.exists(target,LinkOption.NOFOLLOW_LINKS)) {
                if (readRating(s).stars<0) throw new IOException("Существующий XMP сохранён без изменений");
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
        if (connection != photo.connection()) {
            pairs.clear();
            connection = photo.connection();
        }
        String name = photo.name();
        boolean named = name != null && name.matches("(?i)[a-z0-9_-]{1,72}\\.(arw|jpe?g)");
        String key = named ? stem(name) : "SONY";
        if (key.matches("CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9]")) key = "SONY_"+key;
        String ext = jpeg ? ".JPG" : ".ARW";
        String base = named ? pairs.get(key) : null;
        boolean second = base != null && Files.isRegularFile(root.resolve(base+(jpeg?".ARW":".JPG")),LinkOption.NOFOLLOW_LINKS)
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
            Files.write(temp,b);
            Files.move(temp,dest);
            waiting = null;
        } finally { Files.deleteIfExists(temp); }
        if (second) pairs.remove(key); else if (named) pairs.put(key,base);
        published.add(dest.getFileName());
        // Direct captures only change one pair, even in a folder with thousands of frames.
        if (jpeg) {
            long id=++serial;
            boolean paired=Files.isRegularFile(root.resolve(base+".ARW"),LinkOption.NOFOLLOW_LINKS);
            Shot shot=new Shot(id,dest.getFileName().toString(),dest,paired,Files.getLastModifiedTime(dest).toMillis(),b.length);
            shots.put(id,shot);
            ratings.put(id,readRating(shot));
            if (paired && rawOnly>0) rawOnly--;
        } else {
            boolean matched=false;
            for (var entry : shots.entrySet()) {
                Shot s=entry.getValue();
                if (!s.raw && stem(s.name).equals(base)) {
                    entry.setValue(new Shot(s.id,s.name,s.jpg,true,s.time,s.size));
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
        WatchKey key;
        while ((key=watch.poll())!=null) {
            for (WatchEvent<?> event : key.pollEvents())
                if (event.kind()==OVERFLOW || (!published.contains(event.context()) &&
                        event.context().toString().matches("(?i).*\\.(arw|jpe?g)$")))
                    dirty = System.nanoTime();
            if (!key.reset()) throw new IOException("Папка недоступна. Выбери папку заново");
        }
        published.clear();
        if (dirty!=0 && System.nanoTime()-dirty>150_000_000L) {
            scan();
            dirty=0;
        }
    }

    synchronized String command(String cmd, Monitor camera) throws Exception {
        if (cmd.equals("choose")) choose();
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
        StringBuilder json = new StringBuilder("{\"folder\":").append(quote(root.toString()))
            .append(",\"revision\":").append(revision).append(",\"saved\":").append(quote(latest))
            .append(",\"rawOnly\":").append(rawOnly).append(",\"items\":[");
        for (Shot shot : shots.values().stream().sorted(Comparator.comparingLong(Shot::time)
                .thenComparing(Shot::name)).toList()) {
            if (json.charAt(json.length()-1)!='[') json.append(',');
            json.append("{\"id\":").append(shot.id).append(",\"name\":").append(quote(shot.name))
                .append(",\"rating\":").append(ratings.get(shot.id).stars).append(",\"pick\":")
                .append(ratings.get(shot.id).pick).append(",\"raw\":").append(shot.raw).append('}');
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
        if (shot==null || !Files.isRegularFile(shot.jpg,LinkOption.NOFOLLOW_LINKS)) {
            ex.sendResponseHeaders(404,-1);
            return;
        }
        ex.getResponseHeaders().set("Content-Type","image/jpeg");
        if (!small) {
            try (var in = Files.newInputStream(shot.jpg,LinkOption.NOFOLLOW_LINKS)) {
                ex.sendResponseHeaders(200,shot.size);
                in.transferTo(ex.getResponseBody());
            }
            return;
        }
        if (data==null) {
            try (var in = new FileImageInputStream(shot.jpg.toFile())) {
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
