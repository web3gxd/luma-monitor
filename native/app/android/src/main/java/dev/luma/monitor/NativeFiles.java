package dev.luma.monitor;

import android.app.Activity;
import android.content.ContentValues;
import android.content.Intent;
import android.content.res.AssetFileDescriptor;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.net.Uri;
import android.os.Environment;
import android.os.CancellationSignal;
import android.provider.MediaStore;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;

/** SAF grants only. Unsaved recordings stay in filesDir until publication succeeds. */
@SuppressWarnings("deprecation")
final class NativeFiles implements AutoCloseable {
    private static final int PICK = 40;
    // A slow document provider must not block a recording being published.
    private final ExecutorService exports = Executors.newSingleThreadExecutor();
    private final ExecutorService imports = Executors.newSingleThreadExecutor();
    private long picking;
    private Future<?> copying;
    private CancellationSignal opening;
    private final Activity host;
    private final long owner;
    NativeFiles(Activity activity, long id) {
        host = activity;
        owner = id;
        // A killed process may leave one unfinished picker copy. Do not
        // discard documents or any private recording waiting for export.
        imports.execute(() -> {
            File[] files = new File(host.getCacheDir(), "imports").listFiles();
            if (files == null) return;
            long old = System.currentTimeMillis() - 24 * 3600_000L;
            for (File file : files) {
                if (file.getName().startsWith("open-") && file.isFile()
                        && file.lastModified() < old) file.delete();
            }
        });
    }

    private boolean tryVideo(AssetFileDescriptor asset, long ticket) {
        try {
            var fd = asset.getFileDescriptor();
            var stat = Os.fstat(fd);
            // Do not hand a subselection of a document to a whole-file player.
            if (asset.getStartOffset() != 0 || !OsConstants.S_ISREG(stat.st_mode) ||
                    stat.st_size <= 0 || asset.getLength() != stat.st_size ||
                    Os.lseek(fd, 0, OsConstants.SEEK_CUR) != 0) return false;
            return NativeActivity.video(owner, ticket, asset.getParcelFileDescriptor().getFd());
        } catch (ErrnoException error) {
            return false;
        }
    }

    void cancelImport() {
        picking = 0;
        if (copying != null && !copying.isDone()) {
            copying.cancel(true);
            opening.cancel();
        }
        opening = null;
        copying = null;
    }

    private static int requestCode(long ticket) { return PICK + (int)(ticket & 0x7fff); }

    void browse(long ticket) {
        cancelImport();
        picking = ticket;
        int type = (int)(ticket & 3);
        Intent picker = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE);
        picker.setType(type == 2 ? "image/*" : "*/*");
        if (type == 0) picker.putExtra(Intent.EXTRA_MIME_TYPES, new String[]{"image/*","video/*","application/octet-stream"});
        try { host.startActivityForResult(picker, requestCode(ticket)); }
        catch (RuntimeException error) {
            picking = 0;
            NativeActivity.document(owner, ticket, "", "Не удалось открыть список файлов");
        }
    }

    private String displayName(Uri uri) {
        String[] columns = {OpenableColumns.DISPLAY_NAME};
        try (var cursor = host.getContentResolver().query(uri, columns, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                String name = cursor.getString(cursor.getColumnIndexOrThrow(OpenableColumns.DISPLAY_NAME));
                if (name != null) return new File(name.replace('\\', '/')).getName();
            }
        } catch (RuntimeException ignored) {
            // Some providers allow reading the document but not its metadata.
        }
        return "";
    }

    private String importSuffix(int type, Uri uri) {
        if (type == 1) {
            String stem = displayName(uri).replaceFirst("(?i)\\.cube$", "");
            String label = stem.substring(0, Math.min(32, stem.length())).replaceAll("[^\\p{L}\\p{Nd}]+", " ").trim();
            return label.isEmpty() ? ".cube" : "__" + label + ".cube";
        }
        if (type != 0) return ".bin";
        String mime = host.getContentResolver().getType(uri);
        mime = mime == null ? "" : mime.trim().toLowerCase(Locale.ROOT);
        if (mime.startsWith("video/")) return mime.contains("webm") ? ".webm" : ".mp4";
        if (mime.isEmpty() || mime.equals("application/octet-stream")) {
            String name = displayName(uri);
            int dot = name.lastIndexOf('.');
            if (dot >= 0) {
                String ext = name.substring(dot).toLowerCase(Locale.ROOT);
                return switch (ext) {
                    case ".mp4", ".webm", ".mov", ".m4v", ".mkv", ".avi", ".3gp", ".mts", ".m2ts" -> ext;
                    default -> ".bin";
                };
            }
        }
        return ".bin";
    }

    private static long copy(InputStream input, OutputStream output, long max) throws IOException {
        if (input == null || output == null) throw new IOException("Файл недоступен");
        byte[] buffer = new byte[128 * 1024];
        int n;
        long total = 0;
        while ((n = input.read(buffer)) != -1) {
            total += n;
            if (total > max) throw new IOException("Недостаточно места или файл слишком большой");
            if (Thread.currentThread().isInterrupted()) throw new IOException("Операция отменена");
            output.write(buffer, 0, n);
        }
        if (total == 0) throw new IOException("Файл пуст");
        return total;
    }
    void selected(int request, int result, Intent data) {
        long ticket = picking;
        if (ticket == 0 || request != requestCode(ticket)) return;
        picking = 0;
        Uri uri = data == null ? null : data.getData();
        if (result != Activity.RESULT_OK || uri == null || !"content".equals(uri.getScheme())) {
            NativeActivity.document(owner, ticket, "", "");
            return;
        }
        int type = (int)(ticket & 3);
        CancellationSignal signal = new CancellationSignal();
        opening = signal;
        copying = imports.submit(() -> {
            File tmp = null;
            try {
                String suffix = importSuffix(type, uri);
                boolean video = type == 0 && !suffix.equals(".bin");
                signal.throwIfCanceled();
                try (var asset = host.getContentResolver().openAssetFileDescriptor(uri, "r", signal)) {
                    if (asset == null) throw new IOException("Файл недоступен");
                    signal.throwIfCanceled();
                    if (video && tryVideo(asset, ticket)) return;
                    // Pipe, cloud stream, ranged asset or small image/LUT.
                    // Keep the original open; a provider may only allow one read.
                    File cache = new File(host.getCacheDir(), "imports");
                    if (!cache.isDirectory() && !cache.mkdirs()) throw new IOException("Не удалось открыть кэш");
                    long limit = type == 1 ? 16L << 20 : video ? 4L << 30 : 256L << 20;
                    limit = Math.min(limit, cache.getUsableSpace() - (64L << 20));
                    if (asset.getLength() > limit) throw new IOException("Недостаточно места или файл слишком большой");
                    tmp = File.createTempFile("open-", suffix, cache);
                    try (InputStream input = asset.createInputStream();
                            FileOutputStream output = new FileOutputStream(tmp)) {
                        copy(input, output, limit);
                    }
                }
                signal.throwIfCanceled();
                NativeActivity.document(owner, ticket, tmp.getAbsolutePath(), "");
            } catch (IOException | RuntimeException error) {
                if (tmp != null) tmp.delete();
                if (signal.isCanceled()) return;
                NativeActivity.document(owner, ticket, "", error instanceof IOException && error.getMessage() != null ?
                        error.getMessage() : "Не удалось прочитать файл");
            }
        });
    }
    void export(File file) {
        exports.execute(() -> {
            Uri pending = null;
            var resolver = host.getContentResolver();
            try {
                if (BuildConfig.DEBUG) {
                    File dest = new File(host.getFilesDir(), "exports");
                    if (!dest.isDirectory() && !dest.mkdirs()) throw new IOException();
                    try (InputStream in = new FileInputStream(file); OutputStream out = new FileOutputStream(new File(dest, file.getName()))) {
                        if (copy(in, out, file.length()) != file.length()) throw new IOException();
                    }
                } else {
                    ContentValues values = new ContentValues();
                    values.put(MediaStore.Downloads.DISPLAY_NAME, file.getName());
                    values.put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS);
                    values.put(MediaStore.Downloads.MIME_TYPE, file.getName().endsWith(".mp4") ? "video/mp4" : "image/jpeg");
                    values.put(MediaStore.Downloads.IS_PENDING, 1);
                    pending = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
                    if (pending == null) throw new IOException();
                    try (InputStream in = new FileInputStream(file); OutputStream out = resolver.openOutputStream(pending, "w")) {
                        if (copy(in, out, file.length()) != file.length()) throw new IOException();
                    }
                    values.clear();
                    values.put(MediaStore.Downloads.IS_PENDING, 0);
                    if (resolver.update(pending, values, null, null) != 1) throw new IOException();
                    pending = null;
                }
                NativeActivity.document(owner, -1, file.getAbsolutePath(), "");
            } catch (IOException | RuntimeException error) {
                if (pending != null) {
                    try { resolver.delete(pending, null, null); } catch (RuntimeException ignored) { }
                }
                NativeActivity.document(owner, -1, "", "Не удалось сохранить в Загрузки");
            }
        });
    }
    @Override public void close() {
        cancelImport();
        imports.shutdownNow();
        exports.shutdown();
    }
}
