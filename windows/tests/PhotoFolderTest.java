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

    public static void main(String[] args) throws Exception {
        for (String test : args.length > 0 ? args : new String[]{"write", "reconnect", "unsupported"}) {
            Path temp = Files.createTempDirectory("LUMA-Folder-");
            Path root = Files.createDirectory(temp.resolve("session"));
            PhotoTest.Camera camera = new PhotoTest.Camera();
            try (Monitor app = new Monitor(() -> camera, UUID.randomUUID()); PhotoFolder folder = new PhotoFolder()) {
                assert app.command("usb").contains("\"online\":true");
                folder.open(root);
                switch (test) {
                    case "write" -> writeFailure(root, folder, app, camera);
                    case "reconnect" -> reconnect(root, folder, app, camera);
                    case "unsupported" -> unsupported(root, folder, app, camera);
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
