package dev.luma.monitor;

import java.io.IOException;
import java.nio.file.*;
import java.util.*;

final class Catalog {
    final Map<String,PhotoFolder.Rating> marks = new HashMap<>();
    String warning = "";
    private native boolean read(String uri, String folder);

    private void accept(String name, int stars, int pick) {
        if (stars>=0 && stars<=5 && pick>=-1 && pick<=1)
            marks.put(name.toUpperCase(Locale.ROOT), new PhotoFolder.Rating(stars,pick));
    }

    private static boolean busy(Path file) {
        for (String ext : List.of(".lock","-wal","-shm","-journal"))
            if (!Files.notExists(Path.of(file+ext),LinkOption.NOFOLLOW_LINKS)) return true;
        return false;
    }

    static Catalog load(Path root) {
        Catalog c = new Catalog();
        if (root.getFileName()==null) return c;
        String name = root.getFileName().toString();
        Path nested = root.resolve(name);
        Path file = root.resolve(name+".lrcat");
        if (!Files.isRegularFile(file,LinkOption.NOFOLLOW_LINKS)) {
            if (!Files.isDirectory(nested,LinkOption.NOFOLLOW_LINKS)) return c;
            file = nested.resolve(name+".lrcat");
            if (!Files.isRegularFile(file,LinkOption.NOFOLLOW_LINKS)) return c;
        }
        c.warning = "Каталог Lightroom недоступен. Закрой Lightroom и открой папку заново";
        if (busy(file)) return c;
        try {
            WinUsb.loadLibrary();
            if (c.read(file.toUri().toASCIIString()+"?immutable=1",root.toString().replace('\\','/')) && !busy(file))
                c.warning = "";
            else c.marks.clear();
        } catch (IOException | UnsatisfiedLinkError e) { c.marks.clear(); }
        return c;
    }
}
