package dev.luma.monitor;

import java.io.InputStream;
import java.util.Arrays;

/** Exercise both the byte[] WebMessage path and HTTP streams that may outlive it. */
public final class PacketLeaseTest {
    public static void main(String[] args) throws Exception {
        PreviewBuffer pool = new PreviewBuffer();
        byte[] first = pool.borrow(8000);
        Arrays.fill(first,(byte)3);
        PreviewBuffer.Frame frame = (PreviewBuffer.Frame)pool.open(first,0,8000);
        assert frame.takeForMessage(null)==first;
        frame.close();
        frame.close();
        assert frame.available()==0 && frame.read()==-1;
        assert frame.takeForMessage(null)==null;
        byte[] next = pool.borrow(8000);
        assert next!=first;
        try (InputStream http = pool.open(next,20,6000)) {
            assert ((PreviewBuffer.Frame)http).takeForMessage(first)==null;
            assert http.available()==6000;
            byte[] third = pool.borrow(8000);
            assert third!=first && third!=next;
            try (var message = (PreviewBuffer.Frame)pool.open(third,0,8000)) {
                assert message.takeForMessage(first)==third;
                byte[] idle = pool.borrow(8000);
                assert idle==first;
                Arrays.fill(idle,(byte)99);
                assert http.read()==0 && third[0]==0;
            }
        }
        try (var shortTail = (PreviewBuffer.Frame)pool.open(next,0,next.length-3)) {
            assert shortTail.takeForMessage(first)==null;
            assert shortTail.readAllBytes().length==next.length-3;
        }
        try (var read = (PreviewBuffer.Frame)pool.open(next,0,8000)) {
            assert read.read()==0;
            assert read.takeForMessage(first)==null;
        }
        for (int n : new int[]{64*1024, 1024*1024+64}) {
            try (var large = (PreviewBuffer.Frame)pool.open(new byte[n],0,n>1024*1024?n-64:5)) {
                assert large.takeForMessage(first)==null;
            }
        }
        System.out.println("PASS WebMessage ownership, overlapping HTTP, offsets, short tail and oversized buffers");
    }
}
