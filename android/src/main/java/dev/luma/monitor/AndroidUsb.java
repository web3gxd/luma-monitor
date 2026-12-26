package dev.luma.monitor;

import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.hardware.usb.UsbConstants;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbDeviceConnection;
import android.hardware.usb.UsbEndpoint;
import android.hardware.usb.UsbInterface;
import android.hardware.usb.UsbManager;
import android.hardware.usb.UsbRequest;
import android.os.Build;
import android.os.SystemClock;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

final class AndroidUsb extends UsbPtp {
    private final UsbDeviceConnection device;
    private final UsbInterface ptp;
    private final UsbEndpoint input, output;
    private final ByteBuffer event = ByteBuffer.allocateDirect(64);
    private UsbRequest pending;
    private long nextPoll;

    static AndroidUsb open(Context context) throws IOException {
        UsbManager usb = context.getSystemService(UsbManager.class);
        if (usb == null) throw new IOException("Телефон не поддерживает USB Host");
        for (UsbDevice camera : usb.getDeviceList().values()) {
            // Only the original ZV-E10 in PC Remote mode. MTP uses PID 0x0de3.
            if (camera.getVendorId() != 0x054c || camera.getProductId() != 0x0d97) continue;
            for (int i = 0; i < camera.getInterfaceCount(); i++) {
                UsbInterface ptp = camera.getInterface(i);
                if (ptp.getInterfaceClass() != UsbConstants.USB_CLASS_STILL_IMAGE) continue;
                if (!usb.hasPermission(camera)) request(context, usb, camera);
                return new AndroidUsb(usb, camera, ptp);
            }
        }
        throw new IOException("ZV-E10 не найдена. Проверь кабель OTG и режим PC Remote → USB");
    }

    private static void request(Context context, UsbManager usb, UsbDevice camera) throws IOException {
        String action = context.getPackageName() + ".USB_PERMISSION";
        CountDownLatch answered = new CountDownLatch(1);
        BroadcastReceiver receiver = new BroadcastReceiver() {
            @Override public void onReceive(Context context, Intent intent) {
                answered.countDown();
            }
        };
        IntentFilter filter = new IntentFilter(action);
        if (Build.VERSION.SDK_INT >= 33)
            context.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED);
        else
            context.registerReceiver(receiver, filter);
        try {
            Intent intent = new Intent(action).setPackage(context.getPackageName());
            usb.requestPermission(camera, PendingIntent.getBroadcast(context, camera.getDeviceId(),
                intent, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_ONE_SHOT));
            if (!answered.await(30, TimeUnit.SECONDS) || !usb.hasPermission(camera))
                throw new IOException("Нужен доступ к ZV-E10 по USB. Повтори подключение");
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            throw new IOException("Подключение отменено", e);
        } finally {
            context.unregisterReceiver(receiver);
        }
    }

    private AndroidUsb(UsbManager manager, UsbDevice camera, UsbInterface ptp) throws IOException {
        this.ptp = ptp;
        input = endpoint(ptp, UsbConstants.USB_DIR_IN);
        output = endpoint(ptp, UsbConstants.USB_DIR_OUT);
        device = manager.openDevice(camera);
        if (device == null) throw new IOException("Не удалось открыть Sony по USB");
        if (!device.claimInterface(ptp, true)) {
            device.close();
            throw new IOException("USB занят. Закрой другие приложения для Sony");
        }
        for (int i = 0; i < ptp.getEndpointCount(); i++) {
            UsbEndpoint ep = ptp.getEndpoint(i);
            if (ep.getDirection() != UsbConstants.USB_DIR_IN || ep.getType() != UsbConstants.USB_ENDPOINT_XFER_INT)
                continue;
            UsbRequest request = new UsbRequest();
            if (request.initialize(device, ep) && request.queue(event)) pending = request;
            else request.close();
            break;
        }
    }

    private static UsbEndpoint endpoint(UsbInterface ptp, int direction) throws IOException {
        for (int i = 0; i < ptp.getEndpointCount(); i++) {
            UsbEndpoint ep = ptp.getEndpoint(i);
            if (ep.getDirection() == direction && ep.getType() == UsbConstants.USB_ENDPOINT_XFER_BULK)
                return ep;
        }
        throw new IOException("Нет USB-канала PTP");
    }

    @Override int receive(byte[] buffer) {
        return device.bulkTransfer(input, buffer, buffer.length, 2500);
    }

    @Override void send(byte[] packet) throws IOException {
        // Status comes from SDIO polling. Drain notifications without waiting on the interrupt endpoint.
        if (pending != null && SystemClock.elapsedRealtime() >= nextPoll) {
            try {
                if (device.requestWait(0) == pending) {
                    event.clear();
                    if (!pending.queue(event)) {
                        pending.close();
                        pending = null;
                    }
                }
            } catch (TimeoutException noEvent) {
                // Idle cameras should not throw an Android timeout for every live-view request.
                nextPoll = SystemClock.elapsedRealtime() + 100;
            }
        }
        if (device.bulkTransfer(output, packet, packet.length, 2500) != packet.length)
            throw new IOException("Ошибка отправки PTP по USB");
    }

    @Override public void close() {
        try {
            if (pending != null) {
                pending.cancel();
                try { device.requestWait(100); } catch (TimeoutException ignored) {}
            }
            device.releaseInterface(ptp);
        } finally {
            try { device.close(); }
            finally { if (pending != null) pending.close(); }
        }
    }
}
