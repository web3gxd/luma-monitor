package dev.luma.monitor;

import android.app.Activity;
import android.app.Instrumentation;
import android.media.MediaExtractor;
import android.media.MediaFormat;
import android.os.Bundle;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;

/** No activities, camera, microphone, network or shared-storage permissions. */
public final class MediaSmoke extends Instrumentation {
    private static native String runTests(String directory);

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle report = new Bundle();
        int code = Activity.RESULT_CANCELED;
        try {
            System.loadLibrary("media_smoke");
            NativeMedia.init(getTargetContext());
            File dir = new File(getTargetContext().getCacheDir(), "synthetic-" + System.nanoTime());
            if (!dir.mkdir()) throw new IllegalStateException("mkdir");
            var assets = getTargetContext().getAssets();
            for (String name : assets.list("")) {
                if (!name.equals("preview7.webm") && !name.equals("preview7-opus.webm") && !name.equals("silent.mp4")) continue;
                try (InputStream input = assets.open(name);
                     FileOutputStream output = new FileOutputStream(new File(dir,name))) {
                    byte[] buffer = new byte[16384];
                    for (int n; (n = input.read(buffer)) != -1;) output.write(buffer,0,n);
                }
            }
            MediaExtractor streams = new MediaExtractor();
            try {
                streams.setDataSource(new File(dir,"silent.mp4").getPath());
                boolean avc = false, aac = false;
                for (int i=0; i<streams.getTrackCount(); i++) {
                    MediaFormat format = streams.getTrackFormat(i);
                    String mime = format.getString(MediaFormat.KEY_MIME);
                    avc |= MediaFormat.MIMETYPE_VIDEO_AVC.equals(mime);
                    aac |= MediaFormat.MIMETYPE_AUDIO_AAC.equals(mime)
                            && format.getInteger(MediaFormat.KEY_SAMPLE_RATE) == 48000
                            && format.getInteger(MediaFormat.KEY_CHANNEL_COUNT) == 1;
                }
                if (!aac || !avc) throw new IllegalStateException("Expected 48 kHz mono AAC and H.264");
            } finally { streams.release(); }
            File opus = new File(dir,"preview7-opus.webm");
            if (opus.isFile()) {
                streams = new MediaExtractor();
                try {
                    streams.setDataSource(opus.getPath());
                    boolean found = false;
                    for (int i=0; i<streams.getTrackCount(); i++)
                        found |= MediaFormat.MIMETYPE_AUDIO_OPUS.equals(streams.getTrackFormat(i).getString(MediaFormat.KEY_MIME));
                    if (!found) throw new IllegalStateException("Expected Opus");
                } finally { streams.release(); }
            }
            String result = runTests(dir.getAbsolutePath());
            report.putString("stream", result);
            if (result != null && result.startsWith("PASS ")) code = Activity.RESULT_OK;
        } catch (Throwable t) {
            report.putString("stream", "FAIL " + android.util.Log.getStackTraceString(t));
        }
        finish(code, report);
    }
}
