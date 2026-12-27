package dev.luma.monitor;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.UUID;

/** Storage regressions use a temporary session and an in-memory camera only. */
public final class PhotoFolderTest {
    private static final byte[] JPEG = {-1,-40,-1,42,-1,-39};
    private static final byte[] RAW = {'I','I',42,0,8,0,0,0,0};

    private static void enqueue(PhotoTest.Camera camera, String name, byte[] bytes) {
        camera.queue.add(new Monitor.PhotoFile(name, bytes, 0));
        camera.state = 0x8000 + camera.queue.size();
    }

    private static void expectFailure(PhotoFolder folder, String cmd, Monitor app) throws Exception {
        try {
            folder.command(cmd, app);
            throw new AssertionError("Unexpected success: " + cmd);
        } catch (IOException expected) {
            assert !expected.getMessage().isBlank();
        }
    }

    private static void reconnect(Path root, PhotoFolder folder, Monitor app, PhotoTest.Camera camera) throws Exception {
        enqueue(camera, "DSC00001.ARW", RAW);
        folder.command("pull:0", app);
        app.command("disconnect");
        assert app.command("usb").contains("\"online\":true");
        enqueue(camera, "DSC00001.JPG", JPEG);
        String result = folder.command("pull:0", app);
        assert result.contains("\"raw\":false") : result;
        assert Arrays.equals(Files.readAllBytes(root.resolve("DSC00001_1.JPG")), JPEG);
        enqueue(camera, "DSC00001.ARW", RAW);
        assert folder.command("pull:0", app).contains("\"raw\":true");
        assert Arrays.equals(Files.readAllBytes(root.resolve("DSC00001_1.ARW")), RAW);
        assert Arrays.equals(Files.readAllBytes(root.resolve("DSC00001.ARW")), RAW);
    }

    private static void unsupported(Path root, PhotoFolder folder, Monitor app, PhotoTest.Camera camera) throws Exception {
        enqueue(camera, "BAD.JPG", new byte[]{1,2,3,4,5});
        enqueue(camera, "GOOD.ARW", RAW);
        enqueue(camera, "GOOD.JPG", JPEG);
        expectFailure(folder, "pull:0", app);
        assert !Files.exists(root.resolve("BAD.JPG"));
        assert folder.command("pull:0", app).contains("\"raw\":true");
        assert camera.fileCount == 3;
    }

    private static void writeFailure(Path root, PhotoFolder folder, Monitor app, PhotoTest.Camera camera) throws Exception {
        Path gone = root.resolveSibling("detached");
        Path other = Files.createDirectory(root.resolveSibling("other"));
        enqueue(camera, "A.ARW", RAW);
        Files.move(root, gone);
        try {
            expectFailure(folder, "pull:0", app);
            assert folder.hasPendingWrite();
            assert camera.fileCount == 1;
            expectFailure(folder, "end", app);
            try {
                folder.open(other);
                throw new AssertionError("Changed the folder with a write pending");
            } catch (IOException expected) { /* restore the original drive first */ }
        } finally {
            Files.move(gone, root);
        }
        folder.command("end", app);
        assert !folder.hasPendingWrite();
        folder.open(other);
        assert folder.command("list:0", app).contains("\"rawOnly\":0");
        assert !Files.exists(other.resolve("A.ARW"));
        assert Arrays.equals(Files.readAllBytes(root.resolve("A.ARW")), RAW);
        assert camera.fileCount == 1;
    }

    private static void remap(Path root, PhotoFolder folder, Monitor app, PhotoTest.Camera camera) throws Exception {
        Path detached = root.resolveSibling("original");
        Files.move(root, detached);
        enqueue(camera, "P.ARW", RAW);
        enqueue(camera, "P.JPG", JPEG);
        try {
            expectFailure(folder, "pull:0", app);
            assert folder.hasPendingWrite() && camera.fileCount == 1;
            Files.createDirectory(root);
            expectFailure(folder, "pull:0", app);
            assert folder.hasPendingWrite() && camera.fileCount == 1;
            assert !Files.exists(root.resolve("P.ARW")) && !Files.exists(root.resolve("P.JPG"));
        } finally {
            if (Files.exists(root)) Files.move(root, root.resolveSibling("anotherDrive"));
            Files.move(detached, root);
        }
        assert folder.command("pull:0", app).contains("\"raw\":true");
        assert !folder.hasPendingWrite() && camera.fileCount == 2;
        assert Arrays.equals(Files.readAllBytes(root.resolve("P.ARW")), RAW);
        assert Arrays.equals(Files.readAllBytes(root.resolve("P.JPG")), JPEG);
    }

    private static void rescan(Path root, PhotoFolder folder, Monitor app, PhotoTest.Camera camera) throws Exception {
        enqueue(camera, "A.JPG", JPEG);
        assert folder.command("pull:0", app).contains("\"id\":1");
        folder.open(root);
        enqueue(camera, "A.ARW", RAW);
        String result = folder.command("pull:0", app);
        assert result.contains("\"id\":1") && result.contains("\"raw\":true") : result;
        assert !Files.exists(root.resolve("A_1.ARW"));
        try {
            folder.open(root.resolve("A.ARW"));
            throw new AssertionError("A file cannot be a session");
        } catch (IOException expected) {
            assert folder.command("list:0", app).contains("\"id\":1");
        }
        folder.command("rate:1:5:1", app);
    }

    private static void changedPhoto(String test, Path root, PhotoFolder folder, Monitor app, PhotoTest.Camera camera)
            throws Exception {
        enqueue(camera, "DSC00001.ARW", RAW);
        enqueue(camera, "DSC00001.JPG", JPEG);
        String list = folder.command("pull:0", app);
        assert list.contains("\"id\":1") && list.contains("\"raw\":true");
        Path raw = root.resolve("DSC00001.ARW"), jpg = root.resolve("DSC00001.JPG"), xmp = root.resolve("DSC00001.xmp");
        switch (test) {
            case "delete" -> Files.delete(raw);
            case "raw" -> Files.write(raw, Arrays.copyOf(RAW, RAW.length+1));
            case "jpg" -> Files.write(jpg, Arrays.copyOf(JPEG, JPEG.length+1));
            case "sidecar" -> Files.writeString(xmp, "Metadata from another editor");
            default -> throw new AssertionError(test);
        }
        expectFailure(folder, "rate:1:5:1", app);
        if (test.equals("sidecar")) {
            assert Files.readString(xmp).equals("Metadata from another editor");
            long end = System.nanoTime()+2_000_000_000L;
            while (System.nanoTime()<end && !folder.command("list:0",app).contains("\"rating\":-1")) Thread.sleep(20);
            assert folder.command("list:0",app).contains("\"rating\":-1");
        } else {
            assert !Files.exists(xmp);
        }
    }

    private static void replacedFirst(Path root, PhotoFolder folder, Monitor app, PhotoTest.Camera camera) throws Exception {
        enqueue(camera, "S.ARW", RAW);
        folder.command("pull:0", app);
        Files.write(root.resolve("S.ARW"), Arrays.copyOf(RAW, RAW.length+1));
        enqueue(camera, "S.JPG", JPEG);
        assert folder.command("pull:0", app).contains("\"raw\":false");
        assert Files.exists(root.resolve("S_1.JPG"));
    }

    private static void reopen(Path root, PhotoFolder folder, Monitor app, PhotoTest.Camera camera) throws Exception {
        enqueue(camera, "P.JPG", JPEG);
        enqueue(camera, "P.ARW", RAW);
        assert folder.command("pull:0", app).contains("\"raw\":false");
        expectFailure(folder, "rate:1:5:1", app);
        assert folder.command("pull:0", app).contains("\"raw\":true");
        folder.command("rate:1:4:-1", app);
        folder.close();
        folder.open(root);
        assert folder.command("list:0", app).contains("\"rating\":4,\"pick\":-1");
        Path xmp = root.resolve("P.xmp");
        String external = Files.readString(xmp).replace("Rating=\"4\"", "Rating=\"3\"");
        Files.writeString(xmp, external);
        expectFailure(folder, "rate:2:5:1", app);
        assert Files.readString(xmp).equals(external);
    }

    private static void unnamed(Path root, PhotoFolder folder, Monitor app, PhotoTest.Camera camera) throws Exception {
        enqueue(camera, "", RAW);
        enqueue(camera, "", JPEG);
        String result = folder.command("pull:0", app);
        assert result.contains("\"raw\":false");
        assert Files.exists(root.resolve("SONY.ARW")) && Files.exists(root.resolve("SONY_1.JPG"));
    }

    private static void largeRaw(Path root, PhotoFolder folder, Monitor app, PhotoTest.Camera camera) throws Exception {
        byte[] file = new byte[24 * 1024 * 1024 + 777];
        new java.util.Random(709).nextBytes(file);
        System.arraycopy(RAW, 0, file, 0, RAW.length);
        enqueue(camera, "LARGE.ARW", file);
        enqueue(camera, "LARGE.JPG", JPEG);
        long start = System.nanoTime();
        assert folder.command("pull:0", app).contains("\"raw\":true");
        System.out.printf("24 MiB pair to disk %.1f ms%n", (System.nanoTime()-start)/1e6);
        assert Arrays.equals(Files.readAllBytes(root.resolve("LARGE.ARW")), file);
        assert Arrays.equals(Files.readAllBytes(root.resolve("LARGE.JPG")), JPEG);
    }

    private static void flags(Path root, PhotoFolder folder, Monitor app) throws Exception {
        folder.close();
        for (int i=0; i<18; i++) {
            Files.write(root.resolve("Frame"+i+".JPG"), JPEG);
            Files.write(root.resolve("Frame"+i+".ARW"), RAW);
        }
        folder.open(root);
        for (int i=0; i<18; i++)
            folder.command("rate:"+(i+1)+":"+(i/3)+":"+(i%3-1), app);
        String marked=folder.command("list:0", app);
        folder.close();
        folder.open(root);
        String restored=folder.command("list:0", app);
        for (int i=0; i<18; i++) {
            String name="\"name\":\"Frame"+i+".JPG\"";
            int from=marked.indexOf(name);
            assert restored.contains(marked.substring(from,marked.indexOf('}',from)));
            String marker="\"rating\":"+(i/3)+",\"pick\":"+(i%3-1)+",";
            assert restored.split(marker,-1).length==2 : marker;
        }
        folder.close();
        Path edited=root.resolve("Frame0.xmp");
        Files.writeString(edited, Files.readString(edited)+"\n");
        Files.write(root.resolve("Frame1.xmp"),new byte[]{-1,-1});
        Files.write(root.resolve("Frame2.xmp"),new byte[1200]);
        folder.open(root);
        String guarded=folder.command("list:0",app);
        assert guarded.split("\"rating\":-1",-1).length==4;
    }

    private static void catalogue(Path root, PhotoFolder folder, Monitor app) throws Exception {
        assert PhotoFolder.quote("A\\B \"Кадр\"\n\t").equals("\"A\\\\B \\\"Кадр\\\"  \"");
        folder.close();
        for (int i=0; i<128; i++) {
            Files.write(root.resolve("Кадр "+i+".jpeg"), JPEG);
            Files.write(root.resolve("Кадр "+i+".ARW"), RAW);
        }
        folder.open(root);
        String list = folder.command("list:0", app);
        assert list.split("\"rating\":0,\"pick\":0,\"raw\":true", -1).length == 129;
        assert list.contains("\"name\":\"Кадр 127.jpeg\"");
        folder.command("rate:1:5:1", app);
        folder.close();
        Files.writeString(root.resolve("foreign.xmp"), "Other editor");
        Files.write(root.resolve("foreign.JPG"), JPEG);
        folder.open(root);
        String restored = folder.command("list:0", app);
        assert restored.split("\"rating\":5,\"pick\":1", -1).length == 2;
        assert restored.contains("\"name\":\"foreign.JPG\",\"rating\":-1");
        String rev = restored.split("\"revision\":")[1].split(",")[0];
        assert folder.command("list:"+rev, app).equals("{}");
    }

    private static void picker(Path root, PhotoFolder folder, Monitor app) throws Exception {
        Path raw=root.resolve("A.ARW"), jpg=root.resolve("A.JPG"), xmp=root.resolve("A.xmp");
        String xml="""
            <x:xmpmeta xmlns:x="adobe:ns:meta/">
              <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/"
                  xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
                  crs:Exposure2012="+0.55"><xmp:Rating>3</xmp:Rating></rdf:Description>
              </rdf:RDF>
            </x:xmpmeta>
            """;
        byte[] packet=xml.getBytes(java.nio.charset.StandardCharsets.UTF_8);
        byte[] original=java.nio.ByteBuffer.allocate(26+packet.length).order(java.nio.ByteOrder.LITTLE_ENDIAN)
            .putShort((short)0x4949).putShort((short)42).putInt(8).putShort((short)1)
            .putShort((short)700).putShort((short)1).putInt(packet.length).putInt(26)
            .putInt(0).put(packet).array();
        Files.write(raw,original);
        Files.write(jpg,JPEG);
        folder.select(java.util.List.of(raw,jpg));
        assert folder.command("list:0",app).contains("\"rating\":3,\"pick\":0");
        Files.write(root.resolve("B.JPG"),JPEG);
        Files.writeString(xmp,xml.replace(">3<",">4<"));
        folder.select(java.util.List.of(raw));
        String list=folder.command("list:0",app);
        assert list.contains("\"rating\":4,\"pick\":0") && !list.contains("B.JPG");
        folder.command("rate:1:4:1",app);
        String data=Files.readString(xmp);
        assert data.startsWith("<?luma-selection 4 1?>") && data.contains("crs:Exposure2012=\"+0.55\"");
        assert data.contains("xmpDM:pick=\"1\"") && data.contains("xmp:Rating=\"4\"");
        folder.open(root);
        assert folder.command("list:0",app).contains("\"rating\":4,\"pick\":1");
        folder.command("rate:1:4:-1",app);
        data=Files.readString(xmp);
        assert data.startsWith("<?luma-selection 4 -1?>") && data.indexOf("luma-selection")==data.lastIndexOf("luma-selection");
        assert java.util.Arrays.equals(original, Files.readAllBytes(raw));
        assert java.util.Arrays.equals(JPEG, Files.readAllBytes(jpg));
    }

    private static final class WiaCamera extends PhotoTest.Camera {
        final WinUsb.PhotoBuffer packets=new WinUsb.PhotoBuffer();

        @Override public Monitor.PhotoFile readPhoto(String name, int size, long connection) throws IOException {
            return packets.read(name,size,connection,packet->{
                try (var source=super.readPhoto(name,size,connection)) {
                    packet.order(java.nio.ByteOrder.LITTLE_ENDIAN).putShort(0,(short)0x2001);
                    packet.put(30,source.bytes(),0,size);
                    return packet.capacity();
                }
            });
        }

        @Override public void close() {
            packets.clear();
            super.close();
        }
    }

    public static void main(String[] args) throws Exception {
        for (String test : args.length > 0 ? args : new String[]{"write", "reconnect", "unsupported",
                "delete", "raw", "jpg", "sidecar", "replacedFirst", "reopen", "unnamed", "largeRaw", "catalogue", "flags", "picker", "remap", "rescan",
                "wia-write", "wia-remap", "wia-unsupported", "wia-largeRaw", "wia-reconnect"}) {
            Path temp = Files.createTempDirectory("LUMA-Folder-");
            Path root = Files.createDirectory(temp.resolve("session"));
            PhotoTest.Camera camera = test.startsWith("wia-") ? new WiaCamera() : new PhotoTest.Camera();
            try (Monitor app = new Monitor(() -> camera, UUID.randomUUID()); PhotoFolder folder = new PhotoFolder()) {
                assert app.command("usb").contains("\"online\":true");
                folder.open(root);
                switch (test.replace("wia-","")) {
                    case "write" -> writeFailure(root, folder, app, camera);
                    case "reconnect" -> reconnect(root, folder, app, camera);
                    case "unsupported" -> unsupported(root, folder, app, camera);
                    case "replacedFirst" -> replacedFirst(root, folder, app, camera);
                    case "reopen" -> reopen(root, folder, app, camera);
                    case "unnamed" -> unnamed(root, folder, app, camera);
                    case "largeRaw" -> largeRaw(root, folder, app, camera);
                    case "picker" -> picker(root, folder, app);
                    case "flags" -> flags(root, folder, app);
                    case "catalogue" -> catalogue(root, folder, app);
                    case "remap" -> remap(root, folder, app, camera);
                    case "rescan" -> rescan(root, folder, app, camera);
                    case "delete", "raw", "jpg", "sidecar" -> changedPhoto(test, root, folder, app, camera);
                    default -> throw new AssertionError(test);
                }
                System.out.println("PASS folder " + test);
            } finally {
                try (var files = Files.walk(temp)) {
                    for (Path path : files.sorted(java.util.Comparator.reverseOrder()).toList()) Files.delete(path);
                }
            }
        }
    }
}
