package dev.luma.monitor;

import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.hardware.usb.UsbConstants;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbDeviceConnection;
import android.hardware.usb.UsbInterface;
import android.hardware.usb.UsbManager;
import android.hardware.usb.UsbRequest;
import android.hardware.usb.UsbEndpoint;
import java.nio.ByteBuffer;
import java.util.concurrent.TimeoutException;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;

/** Main-looper lifetime of the USB grant or local Wi-Fi binding. Bulk I/O is Rust-owned. */
final class CameraAccess implements AutoCloseable {
    // All access is confined to the main looper. A replacement Activity can
    // start while the previous worker is still draining a USB transaction.
    private static long leaseOwner;
    private final Context app;
    private final long owner;
    private long active;
    private boolean handedOff;
    private UsbDeviceConnection device;
    private UsbInterface ptp;
    private UsbRequest event;
    private ByteBuffer eventBytes;
    private BroadcastReceiver receiver, detachReceiver;
    private Network bound;
    private final Handler timer = new Handler(Looper.getMainLooper());

    CameraAccess(Context ctx, long owner) {
        this.app = ctx.getApplicationContext();
        this.owner = owner;
    }

    private void fail(long id, String error) {
        fail(id, error, false);
    }
    private void fail(long id, String error, boolean denied) {
        if (id != active) return;
        close();
        // -2 ends automatic recovery after a rejected or expired prompt.
        NativeActivity.prepared(owner, id, denied ? -2 : -1, 0, 0, error);
    }

    private void deliver(long id, int fd, int input, int output) {
        handedOff = NativeActivity.prepared(owner, id, fd, input, output, "");
        if (!handedOff) close();
    }

    @SuppressWarnings("deprecation")
    void prepare(long id, boolean useUsb, boolean recovery) {
        if (id == active) return;
        if (leaseOwner != 0) {
            NativeActivity.prepared(owner, id, -2, 0, 0,
                    "Предыдущее подключение Sony закрывается. Попробуй ещё раз");
            return;
        }
        leaseOwner = owner;
        active = id;
        try {
            if (!useUsb) {
                ConnectivityManager cm = app.getSystemService(ConnectivityManager.class);
                if (cm != null) {
                    for (Network network : cm.getAllNetworks()) {
                        NetworkCapabilities caps = cm.getNetworkCapabilities(network);
                        if (caps != null && caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
                                && !caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
                                && cm.bindProcessToNetwork(network)) {
                            bound = network;
                            break;
                        }
                    }
                }
                deliver(id, -1, 0, 0);
                return;
            }
            UsbManager usb = app.getSystemService(UsbManager.class);
            if (usb == null) { fail(id, "На устройстве нет USB Host"); return; }
            selectUsb(id, usb, null, recovery);
        } catch (RuntimeException error) {
            fail(id, useUsb ? "Нет доступа к USB. Проверь режим камеры" : "Нет доступа к сети Sony");
        }
    }

    private void selectUsb(long id, UsbManager usb, String requested, boolean recovery) {
        UsbDevice camera = null;
        UsbInterface iface = null;
        for (UsbDevice candidate : usb.getDeviceList().values()) {
            // Enumeration order is not a camera identity, especially after reconnect.
            if (candidate.getVendorId() != 0x054c || candidate.getProductId() != 0x0d97) continue;
            if (camera != null) { fail(id, "Подключи к USB одну Sony ZV-E10", true); return; }
            camera = candidate;
            for (int i = 0; i < camera.getInterfaceCount(); i++) {
                UsbInterface port = camera.getInterface(i);
                if (port.getInterfaceClass() != UsbConstants.USB_CLASS_STILL_IMAGE || port.getAlternateSetting() != 0) continue;
                if (iface != null) { fail(id, "Неоднозначный интерфейс PC Remote"); return; }
                iface = port;
            }
        }
        if (camera == null || iface == null) {
            fail(id, "ZV-E10 не найдена. Проверь кабель OTG и режим PC Remote → USB");
            return;
        }
        // The permission dialog can outlive a change of cable or hub. Only
        // open a still unique device on the original path, using fresh descriptors.
        if (requested == null) watchDetach(id, camera);
        else if (!requested.equals(camera.getDeviceName())) {
            fail(id, "Устройство USB сменилось. Выбери Sony ещё раз", true);
            return;
        }
        if (usb.hasPermission(camera)) claim(id, usb, camera, iface);
        else if (requested != null) fail(id, "Нужен доступ к ZV-E10 по USB", true);
        else if (recovery) fail(id, "Снова выбери USB, чтобы разрешить доступ к Sony", true);
        else grant(id, usb, camera);
    }

    @SuppressWarnings("deprecation")
    private void watchDetach(long id, UsbDevice camera) {
        detachReceiver = new BroadcastReceiver() {
            @Override public void onReceive(Context ctx, Intent intent) {
                if (detachReceiver != this || active != id
                        || !UsbManager.ACTION_USB_DEVICE_DETACHED.equals(intent.getAction())) return;
                UsbDevice unplugged = intent.getParcelableExtra(UsbManager.EXTRA_DEVICE);
                if (unplugged == null || !camera.getDeviceName().equals(unplugged.getDeviceName())) return;
                if (handedOff) {
                    trace("device detached");
                    NativeActivity.detached(owner, id);
                } else {
                    fail(id, "Sony отключена от USB", true);
                }
            }
        };
        IntentFilter filter = new IntentFilter(UsbManager.ACTION_USB_DEVICE_DETACHED);
        if (Build.VERSION.SDK_INT >= 33) app.registerReceiver(detachReceiver, filter, Context.RECEIVER_NOT_EXPORTED);
        else app.registerReceiver(detachReceiver, filter);
    }

    private void grant(long id, UsbManager usb, UsbDevice camera) {
        // Session numbers restart on Activity recreation. A previous permission
        // sheet can still return after its receiver has been unregistered.
        String action = app.getPackageName() + ".USB_" + java.util.UUID.randomUUID();
        receiver = new BroadcastReceiver() {
            @Override public void onReceive(Context ctx, Intent intent) {
                if (receiver != this || active != id || !action.equals(intent.getAction())) return;
                cancelGrant();
                try {
                    selectUsb(id, usb, camera.getDeviceName(), false);
                } catch (RuntimeException e) { fail(id, "Доступ к USB потерян"); }
            }
        };
        IntentFilter filter = new IntentFilter(action);
        if (Build.VERSION.SDK_INT >= 33) app.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED);
        else app.registerReceiver(receiver, filter);
        Intent broadcast = new Intent(action).setPackage(app.getPackageName());
        PendingIntent grant = PendingIntent.getBroadcast(app, camera.getDeviceId(), broadcast,
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_ONE_SHOT);
        usb.requestPermission(camera, grant);
        timer.postDelayed(() -> fail(id, "Истекло время ожидания разрешения USB", true), 30000);
    }

    private void claim(long id, UsbManager usb, UsbDevice camera, UsbInterface iface) {
        int input = 0, output = 0;
        UsbEndpoint interrupt = null;
        for (int i = 0; i < iface.getEndpointCount(); i++) {
            var ep = iface.getEndpoint(i);
            boolean in = ep.getDirection() == UsbConstants.USB_DIR_IN;
            if (ep.getType() == UsbConstants.USB_ENDPOINT_XFER_BULK) {
                if ((in ? input : output) != 0) {
                    fail(id, "Неоднозначный интерфейс PC Remote");
                    return;
                }
                if (in) input = ep.getAddress(); else output = ep.getAddress();
            } else if (in && ep.getType() == UsbConstants.USB_ENDPOINT_XFER_INT) {
                interrupt = ep;
            }
        }
        if (input == 0 || output == 0) { fail(id, "Нет каналов USB PTP"); return; }
        long started = android.os.SystemClock.elapsedRealtime();
        device = usb.openDevice(camera);
        if (device == null || !device.claimInterface(iface, true)) {
            fail(id, "USB занят. Закрой другие приложения для Sony");
            return;
        }
        ptp = iface;
        // Keep a single interrupt IN queued, like the previous Android
        // transport. Never issue synchronous interrupt reads alongside PTP.
        if (interrupt != null) {
            var pending = new UsbRequest();
            try {
                ByteBuffer buffer = ByteBuffer.allocateDirect(Math.max(64, interrupt.getMaxPacketSize()));
                if (pending.initialize(device, interrupt) && pending.queue(buffer)) {
                    event = pending;
                    eventBytes = buffer;
                }
            } catch (RuntimeException ignored) {
                // Optional. SDIO remains the authoritative source of status.
            } finally {
                if (event != pending) pending.close();
            }
        }
        int fd = device.getFileDescriptor();
        if (fd < 0) { fail(id, "Соединение с USB закрыто"); return; }
        trace(event == null ? "claimed, interrupt IN unavailable" : "claimed, interrupt IN queued");
        traceDelay("claim", started);
        deliver(id, fd, input, output);
    }

    // Invoked at the existing status cadence. No timer, polling thread,
    // or per-frame JNI traffic. Bulk traffic on this device is synchronous.
    void drain(long id) {
        if (active != id || event == null) return;
        boolean received = false;
        try {
            if (device.requestWait(0) == event) {
                received = true;
                eventBytes.clear();
                if (event.queue(eventBytes)) return;
            }
        } catch (TimeoutException pending) {
            return;
        } catch (RuntimeException disconnected) {
            // The camera worker handles unplug and recovery.
        }
        trace(received ? "interrupt IN requeue failed" : "interrupt IN wait failed");
        stopEvents();
    }
    private void stopEvents() {
        if (event == null) return;
        try {
            event.cancel();
            device.requestWait(0);
        } catch (TimeoutException pending) {
            // Cancellation need not have completed yet.
        } catch (RuntimeException ignored) { trace("interrupt IN cancel failed"); }
        try { event.close(); } catch (RuntimeException ignored) { trace("interrupt IN close failed"); }
        event = null;
        eventBytes = null;
    }

    private void cancelGrant() {
        timer.removeCallbacksAndMessages(null);
        if (receiver != null) {
            try { app.unregisterReceiver(receiver); } catch (IllegalArgumentException ignored) { }
            receiver = null;
        }
    }
    void trace(String state) {
        if (device != null) android.util.Log.i("LumaUSB", state);
    }

    private void traceDelay(String stage, long started) {
        long elapsed = android.os.SystemClock.elapsedRealtime() - started;
        if (elapsed > 16) trace(stage + " took " + elapsed + " ms");
    }

    // releaseInterface affects the worker's duplicate fd too. A pending
    // permission can be cancelled now. Rust releases an accepted grant on drop.
    void retire(boolean changing) {
        if (!handedOff) { close(); return; }
        trace(changing ? "recreating activity" : "destroying activity");
    }

    void release(long caller, long id) {
        if (caller == owner && id == active) close();
    }

    @Override public void close() {
        active = 0;
        handedOff = false;
        cancelGrant();
        if (detachReceiver != null) {
            try { app.unregisterReceiver(detachReceiver); } catch (IllegalArgumentException ignored) { }
            detachReceiver = null;
        }
        if (device != null) {
            long started = android.os.SystemClock.elapsedRealtime();
            stopEvents();
            if (ptp != null) {
                try { trace(device.releaseInterface(ptp) ? "interface released" : "release failed"); }
                catch (RuntimeException ignored) { trace("release failed"); }
            }
            try { device.close(); } catch (RuntimeException ignored) { trace("close failed"); }
            traceDelay("release", started);
            device = null;
            ptp = null;
        }
        if (bound != null) {
            try {
                ConnectivityManager cm = app.getSystemService(ConnectivityManager.class);
                if (cm != null && bound.equals(cm.getBoundNetworkForProcess())) cm.bindProcessToNetwork(null);
            } catch (RuntimeException ignored) {
                android.util.Log.w("LumaUSB", "Wi-Fi release failed");
            }
            bound = null;
        }
        if (leaseOwner == owner) leaseOwner = 0;
    }
}
