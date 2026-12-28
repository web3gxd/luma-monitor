package dev.luma.monitor;

import android.graphics.PixelFormat;
import android.media.Image;
import android.media.ImageReader;
import android.os.SystemClock;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.zip.CRC32;
import static dev.luma.monitor.NativeDisplay.*;

/** Java Surface and the actual Vulkan renderer, without a foreground app. */
public final class DisplayTest {
    private static void check(boolean condition, String reason) {
        if (!condition) throw new AssertionError(reason);
    }

    private static Image receive(ImageReader reader) throws InterruptedException {
        long end = SystemClock.elapsedRealtime() + 2000;
        while (SystemClock.elapsedRealtime() < end) {
            Image image = reader.acquireNextImage();
            if (image != null) return image;
            Thread.sleep(2);
        }
        throw new AssertionError("Reader timed out");
    }

    private static long checksum(Image image, int width, int height, byte[] original) {
        check(image.getWidth() == width && image.getHeight() == height, "Wrong dimensions");
        Image.Plane plane = image.getPlanes()[0];
        check(plane.getPixelStride() == 4, "Not RGBA8");
        ByteBuffer pixels = plane.getBuffer();
        CRC32 hash = new CRC32();
        byte[] row = new byte[width * 4];
        int mismatch = 0;
        for (int y = 0; y < height; ++y) {
            pixels.position(y * plane.getRowStride());
            pixels.get(row);
            hash.update(row);
            if (original != null) {
                for (int i = 0; i < row.length; ++i) {
                    if (row[i] != original[y * row.length + i]) mismatch++;
                }
            }
        }
        check(mismatch == 0, "Original RGBA changed: " + mismatch);
        return hash.getValue();
    }

    private static byte[] readMeter() throws InterruptedException {
        byte[] rgba = new byte[256*144*4];
        check(meter(1,rgba)==0,"Reused stale scope");
        for (int attempts=0;attempts<200;attempts++) {
            if(meter(0,rgba)==1) return rgba;
            Thread.sleep(2);
        }
        throw new AssertionError("Meter timed out");
    }

    private static void checkBins(byte[] rgba) throws InterruptedException {
        byte[] bins=new byte[4096];
        check(meter(2,bins)==0,"Reused stale histogram");
        for (int attempts=0;attempts<200;attempts++) {
            if(meter(0,bins)==2) {
                int[] expected=new int[1024];
                for(int p=0;p<rgba.length;p+=4) {
                    int r=rgba[p]&255,g=rgba[p+1]&255,b=rgba[p+2]&255;
                    expected[r]++;
                    expected[256+g]++;
                    expected[512+b]++;
                    expected[768+((13933*r+46871*g+4732*b+32768)>>16)]++;
                }
                ByteBuffer result=ByteBuffer.wrap(bins).order(java.nio.ByteOrder.LITTLE_ENDIAN);
                for(int n:expected)check(result.getInt()==n,"Wrong graded histogram");
                return;
            }
            Thread.sleep(2);
        }
        throw new AssertionError("Histogram timed out");
    }

    private static void cycle(long generation, int w, int h, ByteBuffer jpeg, byte[] rgba)
            throws Exception {
        try (ImageReader sink = ImageReader.newInstance(w, h, PixelFormat.RGBA_8888, 2)) {
            attach(generation, sink.getSurface(), w, h);
            try {
                detach(generation - 1);
                resize(generation - 1, 0, 0);
                check(draw(generation - 1, jpeg) == SUSPENDED, "Accepted an old frame");
                resize(generation, 0, 0);
                check(draw(generation, jpeg) == SUSPENDED, "Displayed while hidden");
                resize(generation, w, h);
                check(draw(generation, ByteBuffer.allocateDirect(17)) == INVALID, "Corrupt JPEG");
                check(sink.acquireNextImage() == null, "Old image in new queue");
                long[] codes = new long[4];
                byte[] graded=null;
                for (int i = 0; i < codes.length; ++i) {
                    configure(new int[]{i == 0 || i == 3 ? 0 : 3, i == 2 ? 61 : 0, 1, 0, 101, 101, 101, 0});
                    check(draw(generation, jpeg) == PRESENTED, "Missing frame");
                    try (Image image = receive(sink)) {
                        codes[i] = checksum(image, w, h, i == 0 && w == 1024 && h == 576 ? rgba : null);
                        byte[] sample=readMeter();
                        checkBins(sample);
                        if(i==1) graded=sample;
                        else if(i==2) check(java.util.Arrays.equals(sample,graded),"Peaking leaked into meter");
                        else {
                            for(int p=0;p<256*144;p++) {
                                int offset=((p/256*4+2)*1024+(p%256*4+2))*4;
                                for(int j=0;j<4;j++)check(sample[4*p+j]==rgba[offset+j],"Wrong native scope pixel");
                            }
                            if(i==3) check(!java.util.Arrays.equals(sample,graded),"Resolve ignored");
                        }
                    }
                }
                if(w==1024 && h==576) {
                    configure(new int[]{0,0,1,0,101,101,101,0,32768,32768,32768});
                    check(draw(generation,jpeg)==PRESENTED,"Missing zoom");
                    try(Image image=receive(sink)) {
                        Image.Plane plane=image.getPlanes()[0];
                        ByteBuffer data=plane.getBuffer();
                        for(int y=0;y<h;y+=17) for(int x=0;x<w;x+=11) {
                            int from=((h/4+y/2)*w+w/4+x/2)*4;
                            int to=y*plane.getRowStride()+x*4;
                            for(int k=0;k<4;k++) check(data.get(to+k)==rgba[from+k],"Zoom mismatch");
                        }
                        byte[] sample=readMeter();
                        for(int p=0;p<256*144;p+=47) {
                            int from=((p/256*4+2)*1024+(p%256*4+2))*4;
                            for(int k=0;k<4;k++) check(sample[p*4+k]==rgba[from+k],"Crop altered scopes");
                        }
                    }
                }
                check(codes[0] == codes[3] && codes[0] != codes[1] && codes[1] != codes[2],
                    "Source, Resolve, peaking or reset frame stale");
            } finally {
                detach(generation);
            }
            check(draw(generation, jpeg) == SUSPENDED, "Rendered after surface destruction");
        }
    }

    public static void main(String[] args) throws Exception {
        Path directory = Path.of(args[0]);
        byte[] table = Files.readAllBytes(directory.resolve("resolve.rgb"));
        byte[] data = Files.readAllBytes(directory.resolve("frame.jpg"));
        byte[] rgba = Files.readAllBytes(directory.resolve("frame.rgba"));
        ByteBuffer jpeg = ByteBuffer.allocateDirect(data.length).put(data).flip();
        long generation = 1;
        for (int session = 0; session < 2; session++) {
            start(1024, 576, table);
            try {
                try {
                    configure(new int[]{0, 101, 1, 0, 101, 101, 101, 0});
                    throw new AssertionError("Out-of-range peaking accepted");
                } catch (IllegalStateException expected) {
                    check(expected.getMessage().contains("assist"), "Unexpected native error");
                }
                for (int[] size : new int[][]{{1024,576}, {576,1024}, {2424,1080}, {1024,576}}) {
                    cycle(generation++, size[0], size[1], jpeg, rgba);
                }
            } finally {
                stop();
                stop();
            }
        }
        startCube(1024,576,table,"LUT_3D_SIZE 2\n"+"1 0 0\n".repeat(8));
        try (ImageReader sink=ImageReader.newInstance(1024,576,PixelFormat.RGBA_8888,2)) {
            attach(generation,sink.getSurface(),1024,576);
            for (int strength:new int[]{100,0}) {
                configure(new int[]{0,0,1,0,101,101,101,0,32768,32768,0,strength});
                check(draw(generation,jpeg)==PRESENTED,"Missing cube frame");
                try(Image image=receive(sink)) {
                    byte[] graded=readMeter();
                    checkBins(graded);
                    for(int i=0;i<256*144;i+=31) {
                        int from=((i/256*4+2)*1024+(i%256*4+2))*4;
                        for(int c=0;c<3;c++)
                            check(graded[i*4+c]==(strength==0?rgba[from+c]:c==0?-1:0),"LUT strength");
                    }
                }
            }
            detach(generation);
        } finally {stop();}
        check(jpeg.equals(ByteBuffer.wrap(data)), "Source JPEG changed");
        System.out.println("PASS Java Surface, 9 bindings, 38 frames, custom cube and RGBY bins including zoom, stale generations, pause, restart and original pixels");
    }
}
