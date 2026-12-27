package dev.luma.monitor;

import com.sun.net.httpserver.HttpExchange;
import java.awt.EventQueue;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.file.*;
import java.nio.file.attribute.BasicFileAttributes;
import java.nio.file.attribute.FileTime;
import java.util.*;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import javax.swing.JFileChooser;
import javax.swing.JDialog;
import static java.nio.file.StandardWatchEventKinds.*;

/** Only a native folder selection grants access. The browser receives opaque image numbers. */
final class PhotoFolder implements AutoCloseable {
    private Path root;
    private Object rootId;
    private WatchService watch;
    private long revision, serial, imageVersion;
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
    private record Shot(long id, Asset image, Asset raw, FileTime order, long imageRev) {
        boolean embedded() { return image==raw; }
    }
    private final Map<Long,Shot> shots = new HashMap<>();
    private record Embedded(long id, RawPreview preview) {}
    private final Map<Asset,Embedded> embedded = new HashMap<>();
    private final Map<String,Asset> pairs = new LinkedHashMap<>(16,0.75f,true);
    // Only the very next object can complete a pair across a folder change.
    private record Partial(String key, Asset file, Object rootId) {}
    private Partial last;
    private long connection;
    private final Set<Path> published = new HashSet<>();
    private final Map<Long,byte[]> cache = new LinkedHashMap<>();
    record Rating(int stars, int pick) {}
    private static final Rating UNRATED = new Rating(0,0);
    private final Map<Long,Rating> ratings = new HashMap<>();
    private Catalog catalog=new Catalog();
    private Map<String,String> selection=Map.of();
    private final Map<Asset,Rating> baseMarks=new HashMap<>();
    private final Set<Long> unreadStars=new LinkedHashSet<>();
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
        var chosen = new ArrayList<Path>();
        EventQueue.invokeAndWait(() -> {
            JFileChooser chooser = new JFileChooser(root == null ? null : root.toFile()) {
                @Override protected JDialog createDialog(java.awt.Component parent) {
                    JDialog dialog = super.createDialog(parent);
                    dialog.setAlwaysOnTop(true);
                    return dialog;
                }
            };
            chooser.setDialogTitle("LUMA Monitor · Папка съёмки");
            chooser.setFileSelectionMode(JFileChooser.FILES_AND_DIRECTORIES);
            chooser.setMultiSelectionEnabled(true);
            chooser.setAcceptAllFileFilterUsed(false);
            chooser.setFileFilter(new javax.swing.filechooser.FileNameExtensionFilter(
                "Папка или кадры ARW / JPEG", "arw","jpg","jpeg"));
            if (chooser.showDialog(null,"Открыть") == JFileChooser.APPROVE_OPTION)
                for (var file : chooser.getSelectedFiles()) chosen.add(file.toPath());
        });
        if (chosen.isEmpty()) return false;
        select(chosen);
        return true;
    }

    synchronized void select(List<Path> chosen) throws IOException {
        Path first=chosen.get(0);
        if (chosen.size()==1 && Files.isDirectory(first)) { open(first); return; }
        Map<String,String> names=new HashMap<>();
        for (Path path : chosen) {
            String name=path.getFileName().toString();
            if (!path.getParent().equals(first.getParent()) || !Files.isRegularFile(path,LinkOption.NOFOLLOW_LINKS)
                    || !name.matches("(?i).+\\.(arw|jpe?g)"))
                throw new IOException("Выбери кадры из одной папки");
            String key=stem(name);
            if (name.toUpperCase(Locale.ROOT).endsWith(".ARW")) names.putIfAbsent(key,"");
            else {
                String prior=names.put(key,name);
                if (prior!=null && !prior.isEmpty() && !prior.equalsIgnoreCase(name))
                    throw new IOException("Выбери один JPEG на пару");
            }
        }
        open(first.getParent(),names);
    }

    // A disconnected volume can be replaced by another one with the same drive letter.
    private static Object identity(Path folder) throws IOException {
        var attrs = Files.readAttributes(folder, BasicFileAttributes.class, LinkOption.NOFOLLOW_LINKS);
        if (!attrs.isDirectory()) throw new NotDirectoryException(folder.toString());
        return attrs.fileKey() != null ? attrs.fileKey() : attrs.creationTime();
    }

    private void requireRoot() throws IOException {
        requireRoot(root,rootId);
    }

    private static void requireRoot(Path root, Object rootId) throws IOException {
        Object current;
        try { current = identity(root); }
        catch (IOException e) { throw new IOException("Нет доступа к папке съёмки. Проверь диск", e); }
        if (!rootId.equals(current))
            throw new IOException("Папка съёмки сменилась. Подключи исходный диск");
    }

    synchronized void open(Path folder) throws IOException {
        open(folder,Map.of());
    }

    private void open(Path folder, Map<String,String> chosen) throws IOException {
        Path next = folder.toRealPath();
        if (waiting != null) saveWaiting();
        Object nextId = identity(next);
        boolean same = next.equals(root) && nextId.equals(rootId);
        WatchService events = next.getFileSystem().newWatchService();
        try {
            next.register(events, ENTRY_CREATE, ENTRY_MODIFY, ENTRY_DELETE);
            Index index = readDirectory(next,chosen);
            if (!nextId.equals(identity(next))) throw new IOException("Папка изменилась во время открытия");
            // Keep the old selection until the new folder can be read in full.
            if (!same) releaseFolder(true);
            else if (watch != null) watch.close();
            watch = events;
            root = next;
            rootId = nextId;
            dirty = 0;
            published.clear();
            selection=chosen;
            catalog=Catalog.load(root);
            baseMarks.clear();
            unreadStars.clear();
            embedded.values().removeIf(v->v.id==0);
            apply(index, same);
        } finally {
            if (watch != events) events.close();
        }
    }

    private static String stem(String file) {
        return file.substring(0,file.lastIndexOf('.')).toUpperCase(Locale.ROOT);
    }

    private record Index(Map<String,Asset> jpgs, Map<String,Asset> raws, Set<String> sidecars,
                         Set<String> ambiguous) {}

    private static Index readDirectory(Path folder, Map<String,String> chosen) throws IOException {
        Map<String,Asset> jpgs = new HashMap<>(), raws = new HashMap<>();
        Set<String> sidecars = new HashSet<>(), ambiguous = new HashSet<>();
        try (DirectoryStream<Path> files = Files.newDirectoryStream(folder)) {
            for (Path file : files) {
                String name = file.getFileName().toString().toUpperCase(Locale.ROOT);
                boolean raw = name.endsWith(".ARW");
                if (!raw && !name.endsWith(".JPEG") && !name.endsWith(".JPG") && !name.endsWith(".XMP")) continue;
                String key=stem(name);
                if (!chosen.isEmpty() && !chosen.containsKey(key)) continue;
                if (name.endsWith(".XMP")) {sidecars.add(key);continue;}
                Asset asset = Asset.read(file);
                if (asset == null || asset.size < 4) continue;
                if (raw) {
                    if (raws.put(key,asset)!=null) ambiguous.add(key);
                } else if (asset.size <= 128L*1024*1024) {
                    Asset prior=jpgs.putIfAbsent(key,asset);
                    if (prior!=null) {
                        // Two JPEGs may have different crops. Never associate their marks with one RAW.
                        ambiguous.add(key);
                        String preferred=chosen.getOrDefault(key,"");
                        if (preferred.isEmpty()?name.endsWith(".JPG"):name.equalsIgnoreCase(preferred))
                            jpgs.put(key,asset);
                    }
                }
            }
        }
        if (!chosen.isEmpty()) jpgs.entrySet().removeIf(entry->{
            String requested=chosen.get(entry.getKey());
            return !requested.isEmpty() && !requested.equalsIgnoreCase(entry.getValue().name());
        });
        return new Index(jpgs, raws, sidecars, ambiguous);
    }

    // Marks belong to the unchanged RAW. Its displayed JPEG can change independently.
    private Shot updateShot(Shot old, Asset image, Asset raw) {
        if (old!=null && old.image.equals(image) && Objects.equals(old.raw,raw)) return old;
        if (raw!=null && image!=raw) embedded.remove(raw);
        if (old!=null && raw!=null) {
            if (raw.equals(old.raw)) {
                cache.remove(old.id);
                return new Shot(old.id,image,raw,old.order,++imageVersion);
            }
            if (old.raw==null && old.image.equals(image))
                return new Shot(old.id,image,raw,old.order,old.imageRev);
        }
        return new Shot(++serial,image,raw,image.modified,0);
    }

    // Enumerate candidates without opening a single RAW. Inspect only visible frames.
    private Shot candidate(Asset raw, Shot old) {
        if (raw.size<40 || !NativeCore.available()) return null;
        var view=embedded.get(raw);
        if (view!=null && view.id==0) return null;
        Shot shot=updateShot(old,raw,raw);
        if (view==null || view.id!=shot.id) embedded.put(raw,new Embedded(shot.id,null));
        return shot;
    }

    // External tethering tools often create the final name before writing the pixels.
    // Probe only a new companion to an already visible ARW. Do not open every JPEG on scan.
    private static boolean completeJpeg(Asset image) {
        if (image.size<8) return false;
        try (var file=Files.newByteChannel(image.path,StandardOpenOption.READ,LinkOption.NOFOLLOW_LINKS)) {
            var pair=java.nio.ByteBuffer.allocate(2);
            if (file.read(pair)!=2 || pair.getShort(0)!=(short)0xffd8) return false;
            file.position(image.size-2);
            return file.read(pair.clear())==2 && pair.getShort(0)==(short)0xffd9 && image.unchanged();
        } catch (IOException ignored) { return false; }
    }

    private void apply(Index index, boolean refreshRatings) {
        Map<String,Shot> previous = new HashMap<>();
        for (Shot shot : shots.values()) previous.put(stem(shot.image.name()),shot);
        Map<Long,Shot> next = new HashMap<>();
        for (var entry : index.jpgs.entrySet()) {
            String key = entry.getKey();
            Asset jpg = entry.getValue(), raw = index.ambiguous.contains(key)?null:index.raws.get(key);
            // Full Unicode uppercasing can collapse distinct Windows names (Straße and STRASSE).
            if (raw!=null && !raw.path.equals(sibling(jpg,".ARW"))) raw=null;
            Shot old = previous.get(key);
            if (old!=null && raw!=null && raw.equals(old.raw) && !old.image.equals(jpg) && !completeJpeg(jpg)) {
                // A truncated companion cannot be streamed. Keep an explicitly selected JPEG
                // restricted to that file, otherwise show the RAW while the writer finishes.
                String preferred=selection.getOrDefault(key,"");
                if (!preferred.isEmpty() && !preferred.equalsIgnoreCase(old.image.name())) continue;
                Shot fallback=preferred.isEmpty() ? candidate(raw,old) : null;
                next.put(old.id,fallback!=null ? fallback : old);
                continue;
            }
            Shot shot=updateShot(old,jpg,raw);
            next.put(shot.id,shot);
        }
        int singles = index.raws.size();
        for (Shot shot : next.values()) if (shot.raw != null) singles--;
        if (singles>0 && NativeCore.available()) for (var entry:index.raws.entrySet()) {
            String key=entry.getKey();
            if (index.jpgs.containsKey(key) || index.ambiguous.contains(key)
                    || !selection.getOrDefault(key,"").isEmpty()) continue;
            Shot shot=candidate(entry.getValue(),previous.get(key));
            if (shot!=null) {
                next.put(shot.id,shot);
                singles--;
            }
        }
        if (refreshRatings || !shots.equals(next) || rawOnly!=singles) {
            ratings.keySet().retainAll(next.keySet());
            unreadStars.retainAll(next.keySet());
            var current=new HashSet<>(index.raws.values());
            baseMarks.keySet().retainAll(current);
            embedded.keySet().retainAll(current);
            for (Shot shot : next.values()) {
                if (refreshRatings || !shot.equals(shots.get(shot.id)))
                    ratings.put(shot.id, index.sidecars.contains(stem(shot.image.name())) ? readRating(shot) : base(shot));
            }
            rawOnly = singles;
            shots.clear();
            shots.putAll(next);
            cache.keySet().retainAll(next.keySet());
            revision++;
        }
    }
    private int rawOnly;

    private static Path sibling(Asset image, String suffix) {
        String name=image.name();
        return image.path.resolveSibling(name.substring(0,name.lastIndexOf('.'))+suffix);
    }

    private static Path sidecar(Shot s) {
        return sibling(s.raw!=null?s.raw:s.image,".xmp");
    }

    private static boolean validPair(Shot s) throws IOException {
        if (s!=null && s.embedded())
            return s.raw.unchanged() && Files.notExists(sibling(s.raw,".JPG"),LinkOption.NOFOLLOW_LINKS)
                    && Files.notExists(sibling(s.raw,".JPEG"),LinkOption.NOFOLLOW_LINKS);
        if (s==null || s.raw==null || !s.raw.path.equals(sibling(s.image,".ARW"))
                || !s.image.unchanged() || !s.raw.unchanged()) return false;
        // A second crop can arrive before the next debounced folder scan.
        String other=s.image.name().toUpperCase(Locale.ROOT).endsWith(".JPG")?".JPEG":".JPG";
        return Files.notExists(sibling(s.image,other), LinkOption.NOFOLLOW_LINKS);
    }

    private static String xmp(Rating rating) {
        return "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n" +
            "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n" +
            "<rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" " +
            "xmlns:xmpDM=\"http://ns.adobe.com/xmp/1.0/DynamicMedia/\" xmpDM:pick=\""+rating.pick+"\" " +
            (rating.pick==0 ? "" : "xmpDM:good=\""+(rating.pick>0?"True":"False")+"\" ") +
            "xmp:CreatorTool=\"LUMA Monitor\" xmp:Rating=\""+rating.stars+"\"/>\n</rdf:RDF>\n</x:xmpmeta>\n";
    }

    private static String marker(Rating r) {
        return "<?luma-selection "+r.stars+" "+r.pick+"?>\n";
    }

    // The Lightroom plugin accepts only this exact packet. Any subsequent edit invalidates the handoff.
    private static String packet(Rating mark, String xml) {
        String head=marker(mark);
        try {
            var hash=MessageDigest.getInstance("SHA-256");
            hash.update(head.getBytes(StandardCharsets.UTF_8));
            String digest=HexFormat.of().formatHex(hash.digest(xml.getBytes(StandardCharsets.UTF_8)));
            return head+"<?luma-sha256 "+digest+"?>\n"+xml;
        } catch (NoSuchAlgorithmException impossible) {
            throw new AssertionError(impossible);
        }
    }

    private static final Rating FOREIGN = new Rating(-1,0);
    private static final Map<String,Rating> OWN_XMP = new HashMap<>();
    static {
        for (int stars=0; stars<=5; stars++) for (int pick=-1; pick<=1; pick++) {
            Rating mark = new Rating(stars, pick);
            OWN_XMP.put(xmp(mark), mark);
            OWN_XMP.put(marker(mark)+xmp(mark), mark);
            OWN_XMP.put(packet(mark,xmp(mark)), mark);
        }
    }

    private Rating base(Shot s) {
        if (s.raw==null) return UNRATED;
        Rating known=baseMarks.get(s.raw);
        if (known!=null) return known;
        Rating mark=catalog.marks.get(stem(s.raw.name()));
        if (mark==null && s.embedded() && embedded.get(s.raw).preview==null) {
            unreadStars.add(s.id);
            return UNRATED;
        }
        unreadStars.remove(s.id);
        if (mark==null) mark=new Rating(PhotoMetadata.stars(s.raw.path),0);
        baseMarks.put(s.raw,mark);
        return mark;
    }

    private record Sidecar(Rating rating, PhotoMetadata metadata) {}

    private Sidecar readSidecar(Shot s, Asset file) throws IOException {
        if (file==null) {
            if (!Files.notExists(sidecar(s),LinkOption.NOFOLLOW_LINKS))
                throw new IOException("Недоступный XMP");
            return new Sidecar(base(s),null);
        }
        if (file.size>4*1024*1024) throw new IOException("XMP превышает 4 МиБ");
        String text=Files.readString(file.path);
        Rating own=OWN_XMP.get(text);
        if (own!=null) return new Sidecar(own,null);
        // Adobe may retain CreatorTool while replacing both the namespace prefixes and the packet.
        PhotoMetadata metadata=new PhotoMetadata(text);
        Rating mark=metadata.rating(()->base(s));
        if (text.contains("<?luma-selection") || text.contains("<?luma-sha256")) {
            int start=text.indexOf('\n',marker(mark).length());
            if (start<0 || !text.equals(packet(mark,text.substring(start+1))))
                throw new IOException("Контрольная сумма XMP изменилась");
        }
        return new Sidecar(mark,metadata);
    }

    private Rating readRating(Shot s) {
        unreadStars.remove(s.id);
        try {
            return readSidecar(s,Asset.read(sidecar(s))).rating;
        } catch (IOException ignored) { return FOREIGN; }
    }

    // Only the four-star filter needs marks for RAWs outside the visible strip.
    // Yield to camera pulls and folder changes between batches.
    private void indexStars() throws IOException {
        long until=System.nanoTime()+25_000_000L;
        for (int i=0;i<64 && !unreadStars.isEmpty();i++) {
            long id=unreadStars.iterator().next();
            Shot shot=shots.get(id);
            if (!shot.raw.unchanged()) {
                dirty=System.nanoTime()-200_000_000L;
                throw new IOException("Снимок изменился. Обновляю список");
            }
            baseMarks.put(shot.raw,new Rating(PhotoMetadata.stars(shot.raw.path),0));
            Rating mark=readRating(shot);
            if (!mark.equals(ratings.put(id,mark))) revision++;
            if (System.nanoTime()>=until) break;
        }
    }

    private String rate(String cmd) throws IOException {
        requireRoot();
        String[] parts=cmd.split(":");
        Shot s=shots.get(Long.parseLong(parts[1]));
        if (!validPair(s) || s.embedded() && preview(s)==null)
            throw new IOException("Пара ARW + JPEG изменилась. Проверь кадр заново");
        Rating stars=new Rating(Integer.parseInt(parts[2]),Integer.parseInt(parts[3]));
        Path target=sidecar(s);
        Path temp=Files.createTempFile(root,".luma-",".part");
        try {
            Asset before=Asset.read(target);
            boolean exists = before!=null;
            Sidecar disk=readSidecar(s,before);
            // The folder watcher may already have seen a newer version than the tab saving this edit.
            Rating expected=parts.length==6 ? new Rating(Integer.parseInt(parts[4]),Integer.parseInt(parts[5]))
                    : ratings.get(s.id);
            if (!disk.rating.equals(expected) || !disk.rating.equals(ratings.get(s.id)))
                throw new IOException("XMP изменился в другой программе. Файл сохранён без изменений");
            String output=disk.metadata==null ? xmp(stars) : disk.metadata.write(stars);
            if (disk.metadata!=null && !new PhotoMetadata(output).rating(UNRATED).equals(stars))
                throw new IOException("Не удалось проверить XMP");
            byte[] data=packet(stars,output).getBytes(StandardCharsets.UTF_8);
            if (data.length>4*1024*1024)
                throw new IOException("XMP превышает 4 МиБ. Сохранение отменено");
            Files.write(temp,data);
            requireRoot();
            if (!validPair(s) || (exists && !before.unchanged()))
                throw new IOException("Файлы изменились во время записи");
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
        // Never advance the owner's position: a failed disk write must restart at byte zero.
        ByteBuffer b=photo.bytes().slice();
        boolean jpeg = b.remaining()>4 && b.get(0)==-1 && b.get(1)==-40 && b.get(2)==-1;
        boolean raw = b.remaining()>8 && b.get(0)==73 && b.get(1)==73 && b.get(2)==42 && b.get(3)==0;
        if (!jpeg && !raw) {
            photo.close();
            waiting = null;
            last = null;
            throw new IOException("Файл Sony пропущен. Проверь оригинал на карте и формат RAW + JPEG");
        }
        if (connection != photo.connection()) {
            pairs.clear();
            last=null;
            connection = photo.connection();
        }
        String name = photo.name();
        boolean named = name != null && name.matches("(?i)[a-z0-9_-]{1,72}\\.(arw|jpe?g)");
        String key = named ? stem(name) : "SONY";
        if (key.matches("CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9]")) key = "SONY_"+key;
        String ext = jpeg ? ".JPG" : ".ARW";
        Asset first = named ? pairs.get(key) : null;
        Path folder=root;
        Object owner=rootId;
        String opposite=jpeg?".ARW":".JPG";
        if (named && last!=null && last.key.equals(key) && last.file.name().endsWith(opposite)) {
            first=last.file;
            folder=first.path.getParent();
            owner=last.rootId;
        }
        requireRoot(folder,owner);
        String base = first != null ? stem(first.name()) : key;
        boolean second = first != null && first.name().endsWith(opposite) && first.unchanged()
                && !Files.exists(folder.resolve(base+ext),LinkOption.NOFOLLOW_LINKS)
                && !Files.exists(folder.resolve(base+".JPEG"),LinkOption.NOFOLLOW_LINKS)
                // Lightroom may already have saved the RAW's edit before the JPEG arrives.
                && (jpeg || (Files.notExists(folder.resolve(base+".xmp"),LinkOption.NOFOLLOW_LINKS)
                    && Files.notExists(folder.resolve(base+".acr"),LinkOption.NOFOLLOW_LINKS)));
        if (!second) {
            // A renamed or replaced first file no longer authorizes a write to the previous folder.
            if (!folder.equals(root) || !owner.equals(rootId)) {
                requireRoot();
                folder=root;
                owner=rootId;
            }
            base = key;
            for (int i=1; Files.exists(folder.resolve(base+".ARW")) || Files.exists(folder.resolve(base+".JPG"))
                    || Files.exists(folder.resolve(base+".JPEG")) || Files.exists(folder.resolve(base+".xmp"))
                    || Files.exists(folder.resolve(base+".acr")); i++) base = key+"_"+i;
        }
        Path dest = folder.resolve(base+ext);
        Path temp = Files.createTempFile(folder,".luma-",".part");
        try {
            // 1 MiB writes keep WIA direct and bound the temporary copy for heap buffers.
            int end=b.limit();
            try (var out=Files.newByteChannel(temp,StandardOpenOption.WRITE)) {
                while (b.position()<end) {
                    b.limit(Math.min(end,b.position()+1024*1024));
                    if (out.write(b)<=0) throw new IOException("Не удалось записать снимок");
                }
            }
            requireRoot(folder,owner);
            Files.move(temp,dest);
            photo.close();
            waiting = null;
            last = null;
        } finally { Files.deleteIfExists(temp); }
        Asset saved = Asset.read(dest);
        if (saved==null) throw new IOException("Файл перемещён сразу после записи. Проверь папку");
        if (!folder.equals(root) || !owner.equals(rootId)) return null;
        if (second) {
            pairs.remove(key);
            if (!selection.isEmpty() && !selection.containsKey(base)) return null;
        } else if (named) {
            last=new Partial(key,saved,owner);
            // Bound unmatched names in long JPEG-only sessions. No image bytes are retained.
            pairs.put(key,saved);
            if (pairs.size()>64) pairs.remove(pairs.keySet().iterator().next());
        }
        published.add(dest.getFileName());
        if (!selection.isEmpty()) selection.put(stem(saved.name()),"");
        // Direct captures only change one pair, even in a folder with thousands of frames.
        if (jpeg) {
            Embedded view=second ? embedded.get(first) : null;
            Shot old=view==null ? null : shots.get(view.id);
            Shot shot=updateShot(old,saved,second ? first : null);
            shots.put(shot.id,shot);
            ratings.put(shot.id,readRating(shot));
            if (second && old==null && rawOnly>0) rawOnly--;
        } else {
            boolean matched=false;
            for (var entry : shots.entrySet()) {
                Shot s=entry.getValue();
                if (second && s.raw==null && s.image.equals(first)) {
                    Shot pair=updateShot(s,s.image,saved);
                    entry.setValue(pair);
                    ratings.put(s.id,readRating(pair));
                    matched=true;
                    break;
                }
            }
            if (!matched) {
                Shot shot=candidate(saved,null);
                if (shot==null) rawOnly++;
                else {
                    shots.put(shot.id,shot);
                    ratings.put(shot.id,readRating(shot));
                }
            }
        }
        revision++;
        return dest;
    }

    private void restoreWatch() throws IOException {
        open(root,selection);
    }

    private void updates() throws IOException {
        requireRoot();
        if (watch == null) {
            restoreWatch();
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
                restoreWatch();
                return;
            }
        }
        published.clear();
        if (overflow || dirty!=0 && System.nanoTime()-dirty>150_000_000L) {
            apply(readDirectory(root,selection), overflow);
            dirty=0;
        }
        if (!overflow && !sidecars.isEmpty()) {
            for (Shot shot : shots.values()) {
                if (!sidecars.contains(stem(shot.image.name()))) continue;
                Rating disk = readRating(shot);
                if (!disk.equals(ratings.put(shot.id, disk))) revision++;
            }
        }
    }

    synchronized String command(String cmd, Monitor camera) throws Exception {
        if (cmd.equals("choose") && !choose()) return "{}";
        if (cmd.equals("end")) { releaseFolder(true); return "{}"; }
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
                if (saved==null) break; // Finished the old selection. Leave the next shot queued.
                latest = saved.getFileName().toString();
                if (latest.endsWith(".JPG")) break;
            }
        }
        updates();
        if (cmd.contains(":stars:") && !unreadStars.isEmpty()) {
            indexStars();
            if (!unreadStars.isEmpty() && latest.isEmpty()) return "{\"indexing\":true}";
        }
        if (cmd.endsWith(":"+revision) && latest.isEmpty()) return "{}";
        StringBuilder json = new StringBuilder(160 + Math.min(shots.size(),65536)*64);
        json.append("{\"folder\":").append(quote(root.toString()))
            .append(",\"revision\":").append(revision).append(",\"saved\":").append(quote(latest))
            .append(",\"catalogWarning\":").append(quote(catalog.warning))
            .append(",\"subset\":").append(!selection.isEmpty())
            .append(",\"unreadStars\":").append(!unreadStars.isEmpty())
            .append(",\"rawOnly\":").append(rawOnly).append(",\"items\":[");
        for (Shot shot : shots.values().stream().sorted(Comparator.comparing(Shot::order)
                .thenComparing(s->s.raw!=null?s.raw.name():s.image.name())).toList()) {
            if (json.charAt(json.length()-1)!='[') json.append(',');
            Rating mark = ratings.get(shot.id);
            json.append("{\"id\":").append(shot.id).append(",\"name\":");
            appendQuoted(json,shot.image.name());
            if (shot.embedded()) json.append(",\"embedded\":true");
            json.append(",\"rating\":").append(mark.stars).append(",\"pick\":")
                .append(mark.pick).append(",\"raw\":").append(shot.raw!=null);
            if (shot.imageRev!=0) json.append(",\"imageRev\":").append(shot.imageRev);
            json.append('}');
        }
        return json.append("]}").toString();
    }

    private RawPreview preview(Shot shot) throws IOException {
        synchronized (this) {
            if (!shot.equals(shots.get(shot.id))) return null;
            RawPreview hit=embedded.get(shot.raw).preview;
            if (hit!=null) return hit;
        }
        RawPreview view=RawPreview.find(shot.raw.path,shot.raw.size);
        synchronized (this) {
            if (!shot.equals(shots.get(shot.id)) || !shot.raw.unchanged()) return null;
            if (view==null) {
                embedded.put(shot.raw,new Embedded(0,null));
                shots.remove(shot.id);
                ratings.remove(shot.id);
                unreadStars.remove(shot.id);
                rawOnly++;
                revision++;
            } else {
                embedded.put(shot.raw,new Embedded(shot.id,view));
                Rating mark=readRating(shot);
                if (!mark.equals(ratings.put(shot.id,mark))) revision++;
            }
        }
        return view;
    }

    void serve(HttpExchange ex, String query) throws IOException {
        String[] parts = query.split(":");
        boolean small = parts[0].equals("thumb");
        long id = Long.parseLong(parts[1]);
        Shot shot;
        byte[] data;
        synchronized (this) { shot=shots.get(id); data=cache.get(id); }
        if (shot==null || !shot.image.unchanged()) {
            ex.sendResponseHeaders(404,-1);
            return;
        }
        ex.getResponseHeaders().set("Content-Type","image/jpeg");
        if (!small || data==null) {
            RawPreview view=shot.embedded()?preview(shot):null;
            if (shot.embedded() && view==null) {
                ex.sendResponseHeaders(422,-1);
                return;
            }
            if (view!=null && !small) synchronized (this) {
                if (!shot.equals(shots.get(id))) {
                    ex.sendResponseHeaders(404,-1);
                    return;
                }
                // Camera ratings are discovered lazily, before the next list poll.
                Rating mark=ratings.get(id);
                ex.getResponseHeaders().set("X-Luma-Mark",mark.stars+","+mark.pick);
            }
            if (small) data=Thumbnail.read(shot.image.path,view);
            else try (var in=view==null ? Files.newInputStream(shot.image.path,LinkOption.NOFOLLOW_LINKS)
                    : view.open(shot.image.path)) {
                if (!shot.image.unchanged()) {
                    ex.sendResponseHeaders(404,-1);
                    return;
                }
                ex.sendResponseHeaders(200,view==null?shot.image.size:view.bytes());
                in.transferTo(ex.getResponseBody());
                return;
            }
            synchronized (this) {
                if (!shot.equals(shots.get(id))) {
                    ex.sendResponseHeaders(404,-1);
                    return;
                }
                if (!shot.image.unchanged()) {
                    ex.sendResponseHeaders(404,-1);
                    return;
                }
                if (cache.size()>=24) cache.remove(cache.keySet().iterator().next());
                cache.put(id,data);
            }
        }
        ex.sendResponseHeaders(200,data.length);
        ex.getResponseBody().write(data);
    }

    @Override public synchronized void close() throws IOException {
        releaseFolder(false);
    }

    private void releaseFolder(boolean keepLast) throws IOException {
        if (waiting != null) saveWaiting();
        if (watch!=null) watch.close();
        watch=null;
        root=null;
        rootId=null;
        pairs.clear();
        if (!keepLast) last=null;
        published.clear();
        shots.clear();
        embedded.clear();
        ratings.clear();
        selection=Map.of();
        baseMarks.clear();
        unreadStars.clear();
        catalog=new Catalog();
        cache.clear();
        rawOnly=0;
        dirty=0;
        revision++;
    }
}
