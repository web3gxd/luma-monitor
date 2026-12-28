package dev.luma.monitor;

import android.content.Context;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.util.Base64;
import android.view.Gravity;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.widget.FrameLayout;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.CountDownLatch;
import java.util.function.Consumer;

// Single outstanding camera request. GPU ownership stays on one thread, even across rotation.
final class VulkanPreview extends SurfaceView implements SurfaceHolder.Callback {
    private static final byte[] DRAWN = {1};
    private final HandlerThread thread = new HandlerThread("Luma Vulkan");
    private final Handler owner;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private final byte[] sample = new byte[256*144*4];
    private final byte[] histogram = new byte[4096];
    private final int[] options = new int[11], cubeOptions = new int[12];
    volatile String cube;
    private String appliedCube;
    private volatile long generation;
    private volatile boolean failed;
    private boolean ready, closed;
    private volatile long epoch;
    private int fps=30;
    void interrupt() { epoch++; }

    // Only one JPEG in flight. Paint each frame immediately and acknowledge
    // the group once. Meter requests and settings changes remain single-frame.
    void request(Monitor monitor, int mode, Consumer<byte[]> reply) {
        int count=mode>=3 && mode<=8 ? mode-1 : 1;
        pump(monitor, count, count==1?mode:0, epoch, android.os.SystemClock.uptimeMillis(), 0, reply);
    }

    private void pump(Monitor monitor, int count, int meter, long sequence, long start,
                      int done, Consumer<byte[]> reply) {
        if (closed || !ready || previous==null || sequence!=epoch || failed) {
            reply.accept(done==0 ? null : new byte[]{(byte)done});
            return;
        }
        monitor.requestSurface(slot, frame -> ui.post(() -> {
            if (frame==null || closed || sequence!=epoch || android.os.SystemClock.uptimeMillis()-start>=4000) {
                reply.accept(done==0 ? null : new byte[]{(byte)done});
                return;
            }
            render(frame, meter, data -> {
                if (data!=DRAWN || count==1) {
                    reply.accept(data);
                    return;
                }
                int shown=done+1;
                long due=start+(shown*1000L+fps/2)/fps;
                if (shown>=count || sequence!=epoch || due<android.os.SystemClock.uptimeMillis()-8) {
                    reply.accept(new byte[]{(byte)shown});
                } else {
                    ui.postAtTime(()->pump(monitor,count,0,sequence,start,shown,reply),due);
                }
            });
        }));
    }
    private int inputWidth, inputHeight;
    private String previous;
    private long attached;
    private boolean running;
    private ByteBuffer buffer;
    private final Monitor.SurfaceFrame slot = new Monitor.SurfaceFrame();
    private boolean configure;
    private byte[] calibration;
    private int misses;

    VulkanPreview(Context context) {
        super(context);
        thread.start();
        owner = new Handler(thread.getLooper());
        getHolder().addCallback(this);
        setVisibility(GONE);
    }

    @Override public void surfaceCreated(SurfaceHolder holder) { generation++; }
    @Override public void surfaceChanged(SurfaceHolder holder, int format, int w, int h) {
        ready = w == inputWidth && h == inputHeight;
    }
    @Override public void surfaceDestroyed(SurfaceHolder holder) {
        ready = false;
        generation++;
        if (closed) return;
        // SurfaceHolder requires rendering to have stopped before returning.
        CountDownLatch done = new CountDownLatch(1);
        owner.post(() -> {
            try { detach(); } finally { done.countDown(); }
        });
        boolean interrupted = false;
        for (;;) {
            try { done.await(); break; } catch (InterruptedException e) { interrupted = true; }
        }
        if (interrupted) Thread.currentThread().interrupt();
    }

    private void detach() {
        if (attached != 0) NativeDisplay.detach(attached);
        attached = 0;
    }
    private void stop() {
        if (running) NativeDisplay.stop();
        running = false;
        appliedCube = null;
        attached = 0;
    }

    void reset() {
        interrupt();
        if (closed || getVisibility() == GONE) return;
        setVisibility(GONE);
        previous = null;
        owner.post(this::stop);
    }

    void close() {
        reset();
        closed = true;
        thread.quitSafely();
    }

    private byte[] calibration() throws Exception {
        if (calibration == null) {
            try (InputStream in = getResources().getAssets().open("resolve.js")) {
                String js = new java.io.BufferedReader(new java.io.InputStreamReader(in, StandardCharsets.US_ASCII))
                    .lines().collect(java.util.stream.Collectors.joining());
                int start = js.indexOf("atob('")+6;
                calibration = Base64.decode(js.substring(start, js.indexOf("')",start)), Base64.DEFAULT);
            }
        }
        return calibration;
    }

    // One control string per settings change. Native window uses the camera's resolution.
    boolean prepare(String config) {
        if (failed || closed || config == null || config.length()>160) return false;
        if (config.isEmpty()) return previous != null && ready;
        if (!config.equals(previous)) {
            configure = true;
            String[] fields = config.split(",");
            if (fields.length!=19) return false;
            try {
                int w=Integer.parseInt(fields[0]), h=Integer.parseInt(fields[1]);
                if (w<64 || w>4096 || w%64!=0 || h<1 || h>4096) return false;
                int x=Integer.parseInt(fields[2]), y=Integer.parseInt(fields[3]);
                int width=Integer.parseInt(fields[4]), height=Integer.parseInt(fields[5]);
                if(width<1 || height<1 || width>8192 || height>8192) return false;
                for(int i=0;i<options.length;i++) options[i]=Integer.parseInt(fields[i+6]);
                cubeOptions[11]=Integer.parseInt(fields[17]);
                fps=Integer.parseInt(fields[18]);
                if (fps!=18 && fps!=25 && fps!=30) return false;
                if(inputWidth!=w || inputHeight!=h) {
                    reset();
                    ready=false;
                    inputWidth=w;
                    inputHeight=h;
                    getHolder().setFixedSize(w,h);
                }
                FrameLayout.LayoutParams lp=(FrameLayout.LayoutParams)getLayoutParams();
                if(lp.width!=width || lp.height!=height || lp.leftMargin!=x || lp.topMargin!=y) {
                    lp.width=width; lp.height=height; lp.leftMargin=x; lp.topMargin=y;
                    lp.gravity=Gravity.TOP|Gravity.START;
                    setLayoutParams(lp);
                }
                setVisibility(VISIBLE);
                previous=config;
            } catch (NumberFormatException e) { return false; }
        }
        return ready;
    }

    // Snapshot only for freeze, comparison and JPEG export. Never send live JPEGs back to JavaScript.
    synchronized String snapshot() {
        if (buffer==null || buffer.remaining()==0) return "";
        ByteBuffer view=buffer.duplicate();
        byte[] jpeg=new byte[view.remaining()];
        view.get(jpeg);
        return Base64.encodeToString(jpeg,Base64.NO_WRAP);
    }

    private void render(Monitor.SurfaceFrame frame, int meter, Consumer<byte[]> reply) {
        if (!ready || closed || previous == null) {
            reply.accept(null);
            return;
        }
        byte[] packet = frame.packet;
        long id=generation;
        Surface window=getHolder().getSurface();
        int w=inputWidth, h=inputHeight;
        owner.post(() -> {
            byte[] answer=packet;
            try {
                if (generation==id && window.isValid()) {
                    String imported = cube;
                    if (running && imported != appliedCube) stop();
                    if(!running) {
                        if (imported == null) NativeDisplay.start(w,h,calibration());
                        else NativeDisplay.startCube(w,h,calibration(),imported);
                        appliedCube=imported;
                        configure=true;
                        running=true;
                    }
                    if(attached!=id) {
                        detach();
                        NativeDisplay.attach(id,window,w,h);
                        attached=id;
                    }
                    if (configure) {
                        if (imported == null) NativeDisplay.configure(options);
                        else {
                            System.arraycopy(options,0,cubeOptions,0,options.length);
                            NativeDisplay.configure(cubeOptions);
                        }
                        configure = false;
                    }
                    ByteBuffer next = frame.storage;
                    if (packet != null) {
                        int n=packet.length;
                        int count=(packet[n-4]&255)|((packet[n-3]&255)<<8)|((packet[n-2]&255)<<16)|(packet[n-1]<<24);
                        next = frame.writable(n);
                        next.put(packet,0,count);
                        next.flip();
                    }
                    int result = NativeDisplay.draw(id,next);
                    if (result == NativeDisplay.PRESENTED) {
                        synchronized (this) {
                            frame.storage = buffer;
                            buffer = next;
                        }
                        misses=0;
                        int kind=NativeDisplay.meter(meter,sample);
                        if (kind==2) {
                            System.arraycopy(sample,0,histogram,0,histogram.length);
                            answer=histogram;
                        } else answer=kind==1?sample:DRAWN;
                    } else if(++misses>=3 || result==NativeDisplay.REBIND) {
                        failed=true;
                    }
                }
            } catch(Exception | LinkageError error) {
                failed=true;
                android.util.Log.w("LumaDisplay","Switching to WebGL",error);
            }
            byte[] data=answer;
            ui.post(() -> {
                if(failed) reset();
                reply.accept(generation==id?data:null);
            });
        });
    }
}
