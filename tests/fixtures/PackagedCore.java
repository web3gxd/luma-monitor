package dev.luma.monitor;

import java.io.DataInputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;

/** Only this caller is in the test DEX. NativeCore and the library must come from the APK. */
public final class PackagedCore {
    private static final int SIZE = 160*1024, COUNT = 300;
    private static ByteBuffer bytes(int size) {
        return ByteBuffer.allocate(size).order(ByteOrder.LITTLE_ENDIAN);
    }

    private static void require(boolean value) {
        if (!value) throw new AssertionError("Unexpected packaged PTP/IP response");
    }

    private static ByteBuffer request(Socket link, int kind) throws Exception {
        link.setSoTimeout(5000);
        DataInputStream input = new DataInputStream(link.getInputStream());
        int n = Integer.reverseBytes(input.readInt());
        require(n>=8 && n<=4096 && Integer.reverseBytes(input.readInt())==kind);
        ByteBuffer b = bytes(n-8);
        input.readFully(b.array());
        return b;
    }

    private static void respond(ServerSocket server) throws Exception {
        try (Socket control=server.accept()) {
            request(control, 1);
            var out=control.getOutputStream();
            out.write(bytes(12).putInt(12).putInt(2).putInt(21).array());
            try (Socket event=server.accept()) {
                require(request(event,3).getInt()==21);
                event.getOutputStream().write(bytes(8).putInt(8).putInt(4).array());
                control.setTcpNoDelay(true);
                ByteBuffer large=bytes(54+SIZE);
                for (int id=0; id<5+8*COUNT; id++) {
                    var q=request(control,6);
                    require(q.getInt()==1 && q.getShort()==0x1009 && q.getInt()==id);
                    require(q.getInt()==0xffffc002 && !q.hasRemaining());
                    int size = id<5 ? 6+id : SIZE;
                    ByteBuffer packet=id<5 ? bytes(54+size) : large;
                    packet.clear();
                    packet.putInt(20).putInt(9).putInt(id).putLong(8+size)
                            .putInt(20+size).putInt(12).putInt(id).putInt(8).putInt(size)
                            .putInt((id<<24) | 0x00ffd8ff);
                    packet.position(40+size-2).putShort((short)0xd9ff)
                            .putInt(14).putInt(7).putShort((short)0x2001).putInt(id);
                    out.write(packet.array());
                }
                require(control.getInputStream().read()==-1);
            }
        }
    }

    public static void main(String[] args) throws Exception {
        var version=NativeCore.class.getDeclaredMethod("version");
        version.setAccessible(true);
        require(Integer.valueOf(2).equals(version.invoke(null)));
        InetAddress loop=InetAddress.getByName("127.0.0.1");
        try (ServerSocket server=new ServerSocket(0,2,loop)) {
            server.setSoTimeout(5000);
            FutureTask<Void> simulation=new FutureTask<>(() -> {respond(server); return null;});
            new Thread(simulation).start();
            long id=NativeCore.open(loop.getHostAddress(),server.getLocalPort(),0,1);
            try {
                require(id!=0 && NativeCore.closed(id)==0);
                byte[] reuse=new byte[16];
                int[] status={0};
                for (int i=0; i<3; i++) {
                    byte[] data=NativeCore.exchange(id,0x1009,null,new int[]{0xffffc002},0,reuse,status);
                    require(data==reuse && status[0]==6+i && data[3]==i && data[5+i]==-39);
                }
                ByteBuffer dst=ByteBuffer.allocateDirect(SIZE);
                require(NativeCore.receivePreview(id,dst.asReadOnlyBuffer())==-1);
                ByteBuffer tooSmall=ByteBuffer.allocateDirect(6);
                require(NativeCore.receivePreview(id,tooSmall)==9 && tooSmall.get(0)==0);
                require(NativeCore.receivePreview(id,dst)==10 && dst.get(3)==4 && dst.get(9)==-39);
                int[] parameter={0xffffc002};
                reuse=new byte[SIZE];
                int serial=5;
                for (boolean direct:new boolean[]{false,true,true,false,true,false,false,true}) {
                    long cpu=android.os.Debug.threadCpuTimeNanos(), start=System.nanoTime();
                    for(int i=0;i<COUNT;i++,serial++) {
                        if (direct) {
                            require(NativeCore.receivePreview(id,dst)==SIZE);
                        } else {
                            byte[] data=NativeCore.exchange(id,0x1009,null,parameter,1,reuse,status);
                            require(data==reuse && status[0]==SIZE);
                            dst.clear();
                            dst.put(data);
                        }
                        require(dst.get(3)==(byte)serial && dst.get(SIZE-1)==-39);
                    }
                    long elapsed=System.nanoTime()-start, cost=android.os.Debug.threadCpuTimeNanos()-cpu;
                    System.out.println("preview direct="+direct+" cpu_us="+cost/COUNT/1000.0+" wall_us="+elapsed/COUNT/1000.0);
                }
            } finally {
                NativeCore.close(id);
            }
            require(NativeCore.closed(id)==1);
            simulation.get(6,TimeUnit.SECONDS);
        }
        System.out.println("PASS packaged ABI 2, ordered JPEGs, bounded direct preview, reuse and disconnect");
    }
}
