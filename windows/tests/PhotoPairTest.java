package dev.luma.monitor;

import java.io.IOException;
import java.nio.file.*;
import java.util.*;

/** Synthetic Sony replies only. A folder change must not pull the next exposure. */
public final class PhotoPairTest {
    private static final byte[] JPEG={-1,-40,-1,42,-1,-39}, RAW={'I','I',42,0,8,0,0,0,0};

    private static void queue(PhotoTest.Camera camera, String name, byte[] bytes) {
        camera.queue.add(new Monitor.PhotoFile(name,bytes,0));
        camera.state=0x8000+camera.queue.size();
    }

    private static void change(Path base, String scenario) throws Exception {
        Path old=Files.createDirectory(base.resolve("old")), next=Files.createDirectory(base.resolve("next"));
        PhotoTest.Camera camera=new PhotoTest.Camera();
        try (Monitor app=new Monitor(()->camera,UUID.randomUUID()); PhotoFolder f=new PhotoFolder()) {
            assert app.command("usb").contains("\"online\":true");
            boolean suffix=scenario.equals("suffix");
            if (suffix) Files.writeString(old.resolve("A.xmp"),"keep");
            boolean acr=scenario.equals("acr");
            if (acr) Files.writeString(old.resolve("A.acr"),"existing edit");
            f.open(old);
            boolean rawFirst=scenario.endsWith("Raw");
            if (rawFirst) queue(camera,"A.ARW",RAW);
            else queue(camera,"A.JPG",JPEG);
            if (scenario.equals("twoReady")) queue(camera,"A.ARW",RAW);
            f.command("pull:0",app);
            boolean develop=scenario.equals("developRaw");
            if (develop) Files.writeString(old.resolve("A.xmp"),"editor wrote after RAW");
            if (scenario.equals("reopen")) f.command("end",app);
            if (scenario.startsWith("subset")) f.select(List.of(Files.write(old.resolve("B.JPG"),JPEG)));
            else f.open(next);
            assert camera.fileCount==1;
            if (scenario.equals("single") || scenario.equals("reconnect")) {
                if (scenario.equals("reconnect")) {
                    app.command("disconnect");
                    assert app.command("usb").contains("\"online\":true");
                } else queue(camera,"C.JPG",JPEG);
                queue(camera,"A.ARW",RAW);
                f.command("pull:0",app);
                f.command("pull:0",app);
                assert Files.exists(next.resolve("A.ARW")) && !Files.exists(old.resolve("A.ARW"));
                return;
            }
            if (rawFirst) queue(camera,"A.JPG",JPEG);
            else if (!scenario.equals("twoReady")) queue(camera,"A.ARW",RAW);
            if (scenario.equals("replaced")) {
                Files.writeString(old.resolve("A.JPG"),"new");
                f.command("pull:0",app);
                assert Files.exists(next.resolve("A.ARW")) && !Files.exists(old.resolve("A_1.ARW"));
                assert Files.readString(old.resolve("A.JPG")).equals("new");
                return;
            }
            queue(camera,"C.JPG",JPEG);
            if (scenario.equals("removed")) {
                Path gone=Files.move(old,old.resolveSibling("detached"));
                try {
                    f.command("pull:0",app);
                    throw new AssertionError("Detached original directory");
                } catch (IOException expected) {
                    assert f.hasPendingWrite() && camera.fileCount==2;
                } finally { Files.move(gone,old); }
            }
            String result=f.command("pull:0",app);
            assert camera.fileCount==2 : "Pulled a different shot";
            assert !f.hasPendingWrite() && result.contains("\"rawOnly\":0") && !result.contains("A.JPG") : result;
            String name=suffix||acr?"A_1":"A";
            if (acr) assert Files.readString(old.resolve("A.acr")).equals("existing edit");
            if (develop) assert Files.readString(old.resolve("A.xmp")).equals("editor wrote after RAW");
            if (suffix) assert Files.readString(old.resolve("A.xmp")).equals("keep");
            assert Arrays.equals(Files.readAllBytes(old.resolve(name+".JPG")),JPEG);
            assert Arrays.equals(Files.readAllBytes(old.resolve(name+".ARW")),RAW);
            assert !Files.exists(next.resolve("A.JPG")) && !Files.exists(next.resolve("A.ARW"));
            assert f.command("pull:0",app).contains("C.JPG");
        }
    }

    private static void guard(Path root, boolean unicode) throws Exception {
        Path jpg=Files.write(root.resolve(unicode?"Straße.JPG":"A.JPG"),JPEG);
        Files.write(root.resolve(unicode?"STRASSE.ARW":"A.ARW"),RAW);
        try (PhotoFolder f=new PhotoFolder()) {
            f.select(List.of(jpg));
            if (unicode) assert f.command("list:0",null).contains("\"raw\":false");
            else Files.write(root.resolve("A.JPEG"),JPEG);
            try {
                f.command("rate:1:4:1:0:0",null);
                throw new AssertionError("Ambiguous pair rated");
            } catch (IOException expected) {
                try (var files=Files.list(root)) {
                    assert files.noneMatch(p->p.toString().endsWith(".xmp"));
                }
            }
        }
    }

    public static void main(String[] args) throws Exception {
        for (String scenario : args.length>0 ? args : new String[]{
                "twoReady","reopen","firstRaw","subset","subsetRaw","single","suffix","acr","developRaw","removed","replaced","reconnect","late","unicode"}) {
            Path folder=Files.createTempDirectory("LUMA-pair-");
            try {
                if (scenario.equals("late") || scenario.equals("unicode")) guard(folder,scenario.equals("unicode"));
                else change(folder,scenario);
                System.out.println("PASS pair "+scenario);
            } finally {
                try (var files=Files.walk(folder)) {
                    for (Path file : files.sorted(Comparator.reverseOrder()).toList()) Files.delete(file);
                }
            }
        }
    }
}
