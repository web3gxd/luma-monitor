package dev.luma.monitor;

import com.sun.net.httpserver.HttpServer;
import java.awt.image.BufferedImage;
import java.io.*;
import java.net.*;
import java.nio.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import javax.imageio.ImageIO;

/** Synthetic only. Exercises both native and Java-only builds, without Lightroom or device access. */
public final class RawPreviewTest {
    private static byte[] jpeg(int w, int h) throws IOException {
        var buffer=new ByteArrayOutputStream();
        ImageIO.write(new BufferedImage(w,h,BufferedImage.TYPE_INT_RGB),"jpeg",buffer);
        return buffer.toByteArray();
    }

    private static byte[] raw(byte[] jpg, int direction) {
        byte[] xmp=("<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">"
                +"<rdf:Description xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Rating=\"3\"/></rdf:RDF>")
                .getBytes(StandardCharsets.UTF_8);
        int offset=62+xmp.length;
        return ByteBuffer.allocate(offset+jpg.length+1024).order(ByteOrder.LITTLE_ENDIAN)
                .putShort((short)0x4949).putShort((short)42).putInt(8).putShort((short)4)
                .putShort((short)0x112).putShort((short)3).putInt(1).putInt(direction)
                .putShort((short)0x201).putShort((short)4).putInt(1).putInt(offset)
                .putShort((short)0x202).putShort((short)4).putInt(1).putInt(jpg.length)
                .putShort((short)700).putShort((short)1).putInt(xmp.length).putInt(62)
                .putInt(0).put(xmp).put(jpg).array();
    }

    private static byte[] read(HttpServer server, String cmd, int code, String mark) throws Exception {
        var url=URI.create("http://127.0.0.1:"+server.getAddress().getPort()+"/"+cmd).toURL();
        var conn=(HttpURLConnection)url.openConnection(Proxy.NO_PROXY);
        conn.setReadTimeout(3000);
        try {
            assert conn.getResponseCode()==code : cmd+" "+conn.getResponseCode();
            if (code!=200) return null;
            assert Objects.equals(mark,conn.getHeaderField("X-Luma-Mark"));
            try (var in=conn.getInputStream()) {
                byte[] data=in.readAllBytes();
                assert data.length==conn.getContentLength();
                return data;
            }
        } finally { conn.disconnect(); }
    }

    private static void blocked(PhotoFolder f,String cmd) throws Exception {
        try {
            f.command(cmd,null);
            throw new AssertionError("Unexpected write on changed or unsupported source");
        } catch (IOException expected) {}
    }

    private static long imageRev(String index) {
        var m=java.util.regex.Pattern.compile("\"imageRev\":([0-9]+)").matcher(index);
        return m.find()?Long.parseLong(m.group(1)):0;
    }

    private static HttpServer serve(PhotoFolder f) throws IOException {
        var server=HttpServer.create(new InetSocketAddress("127.0.0.1",0),1);
        server.createContext("/",ex->{
            try (ex) { f.serve(ex,ex.getRequestURI().getPath().substring(1)); }
        });
        server.start();
        return server;
    }

    private static int thumbWidth(HttpServer server) throws Exception {
        return ImageIO.read(new ByteArrayInputStream(read(server,"thumb:1",200,null))).getWidth();
    }

    private static void replaceJpeg(Path root) throws Exception {
        byte[] source=raw(jpeg(240,160),1), first=jpeg(720,360), second=jpeg(240,480);
        Path raw=Files.write(root.resolve("A.ARW"),source), jpg=Files.write(root.resolve("A.JPG"),first);
        Files.setLastModifiedTime(jpg,java.nio.file.attribute.FileTime.fromMillis(1_700_000_000_000L));
        try (PhotoFolder f=new PhotoFolder()) {
            f.open(root);
            assert f.command("list:0",null).contains("\"id\":1,\"name\":\"A.JPG\",\"rating\":3");
            var server=serve(f);
            try {
                assert thumbWidth(server)==180;
                Path other=Files.write(root.resolve("B.JPG"),first);
                Files.setLastModifiedTime(other,java.nio.file.attribute.FileTime.fromMillis(1_700_000_001_000L));
                Files.write(jpg,second);
                blocked(f,"rate:1:4:1:3:0");
                f.open(root);
                String changed=f.command("list:0",null);
                assert changed.contains("\"id\":1,\"name\":\"A.JPG\"") : changed;
                assert changed.indexOf("A.JPG")<changed.indexOf("B.JPG") : changed;
                long version=imageRev(changed);
                assert version>0 : changed;
                assert thumbWidth(server)==90;
                f.command("rate:1:4:1:3:0",null);
                f.open(root);
                assert imageRev(f.command("list:0",null))==version;
                if (NativeCore.available()) for (boolean partial:List.of(false,true)) {
                    if (partial) Files.write(jpg,Arrays.copyOf(first,4));
                    else Files.delete(jpg);
                    f.open(root);
                    String single=f.command("list:0",null);
                    assert single.contains("\"id\":1,\"name\":\"A.ARW\",\"embedded\":true,\"rating\":4,\"pick\":1") : single;
                    assert single.indexOf("A.ARW")<single.indexOf("B.JPG") && imageRev(single)>version : single;
                    assert thumbWidth(server)==180;
                    if (partial) blocked(f,"rate:1:0:0:4:1");
                    Files.write(jpg,second);
                    f.open(root);
                    String restored=f.command("list:0",null);
                    assert restored.contains("\"id\":1,\"name\":\"A.JPG\",\"rating\":4,\"pick\":1") : restored;
                    assert imageRev(restored)>imageRev(single) && restored.indexOf("A.JPG")<restored.indexOf("B.JPG");
                    assert thumbWidth(server)==90;
                    version=imageRev(restored);
                }
                blocked(f,"rate:1:0:0:3:0"); // A tab still editing the original camera rating.
                assert Arrays.equals(source,Files.readAllBytes(raw));
                Files.write(raw,raw(first,1));
                f.open(root);
                assert !f.command("list:0",null).contains("\"id\":1,");
                blocked(f,"rate:1:5:1:4:1");
            } finally { server.stop(0); }
        }
    }

    private static void selectedJpeg(Path root) throws Exception {
        byte[] image=jpeg(240,160);
        Files.write(root.resolve("A.ARW"),raw(image,1));
        Path jpg=Files.write(root.resolve("A.JPG"),image);
        try (PhotoFolder f=new PhotoFolder()) {
            f.select(List.of(jpg));
            Files.write(root.resolve("A.JPEG"),image);
            f.select(List.of(jpg));
            String ambiguous=f.command("list:0",null);
            assert ambiguous.contains("\"raw\":false") && !ambiguous.contains("\"id\":1,") : ambiguous;
            blocked(f,"rate:1:4:1:3:0");
            Files.delete(jpg);
            long end=System.nanoTime()+2_000_000_000L;
            while (System.nanoTime()<end && !f.command("list:0",null).contains("\"items\":[]")) Thread.sleep(20);
            String hidden=f.command("list:0",null);
            assert hidden.contains("\"items\":[]") : hidden; // No alternate JPEG or embedded image.
            assert !Files.exists(root.resolve("A.xmp"));
        }
    }

    private static void preview(Path root) throws Exception {
        byte[] jpg=jpeg(720,480), original=raw(jpg,6);
        Path file=Files.write(root.resolve("A.ARW"),original);
        try (PhotoFolder f=new PhotoFolder()) {
            f.open(root);
            String index=f.command("list:0",null);
            if (!NativeCore.available()) {
                assert index.contains("\"rawOnly\":1,\"items\":[]") : index;
                blocked(f,"rate:1:4:1:0:0");
                return;
            }
            assert index.contains("\"embedded\":true,\"rating\":0") : index;
            var server=serve(f);
            try {
                byte[] full=read(server,"image:1",200,"3,0");
                assert full.length==jpg.length+36;
                int endOfJfif=4+Short.toUnsignedInt(ByteBuffer.wrap(jpg).getShort(4));
                assert Arrays.equals(jpg,0,endOfJfif,full,0,endOfJfif);
                assert Arrays.equals(jpg,endOfJfif,jpg.length,full,endOfJfif+36,full.length);
                var tiny=ImageIO.read(new ByteArrayInputStream(read(server,"thumb:1",200,null)));
                assert tiny.getWidth()==120 && tiny.getHeight()==180 : tiny;
                assert f.command("list:0",null).contains("\"rating\":3");
                f.command("rate:1:5:1:3:0",null);
                assert Arrays.equals(original,Files.readAllBytes(file));
                Path side=root.resolve("A.xmp");
                String before=Files.readString(side);
                assert before.contains("xmp:Rating=\"5\"");
                byte[] external=jpeg(360,180);
                Path arriving=Files.write(root.resolve("A.JPG"),Arrays.copyOf(external,4));
                f.open(root);
                String partial=f.command("list:0",null);
                assert partial.contains("\"id\":1,\"name\":\"A.ARW\",\"embedded\":true") : partial;
                assert Arrays.equals(full,read(server,"image:1",200,"5,1"));
                blocked(f,"rate:1:0:0:5:1");
                Files.write(arriving,external);
                blocked(f,"rate:1:0:0:5:1");
                assert Files.readString(side).equals(before);
                f.open(root);
                index=f.command("list:0",null);
                assert index.contains("\"id\":1,\"name\":\"A.JPG\",\"rating\":5,\"pick\":1") : index;
                assert !index.contains("embedded") && index.split("\"id\":").length==2;
                assert Arrays.equals(read(server,"image:1",200,null),external);
                assert thumbWidth(server)==180;

                // Embedded orientation takes precedence. Do not inject a second Exif segment.
                Path portrait=Files.write(root.resolve("B.ARW"),raw(full,3));
                f.select(List.of(portrait));
                assert Arrays.equals(read(server,"image:2",200,"3,0"),full);
                Files.writeString(portrait,"replacement");
                read(server,"image:2",404,null);
                blocked(f,"rate:2:5:1:3:0");
                assert !Files.exists(root.resolve("B.xmp"));

                f.select(List.of(Files.write(root.resolve("C.ARW"),new byte[128])));
                read(server,"image:3",422,null);
                assert f.command("list:0",null).contains("\"items\":[]");
                blocked(f,"rate:3:5:1:0:0");
                assert !Files.exists(root.resolve("C.xmp"));
            } finally { server.stop(0); }
        }
    }

    private static void tether(Path root) throws Exception {
        var camera=new PhotoTest.Camera();
        byte[] jpg=jpeg(180,120), raw=raw(jpg,1);
        try (Monitor app=new Monitor(()->camera,UUID.randomUUID()); PhotoFolder f=new PhotoFolder()) {
            assert app.command("usb").contains("\"online\":true");
            f.open(root);
            camera.queue.add(new Monitor.PhotoFile("D.ARW",raw,0));
            camera.state=0x8001;
            assert f.command("pull:0",app).contains("\"name\":\"D.ARW\",\"embedded\":true");
            f.command("rate:1:5:1",app);
            camera.queue.add(new Monitor.PhotoFile("D.JPG",jpg,0));
            camera.state=0x8001;
            String list=f.command("pull:0",app);
            assert list.contains("\"id\":1,\"name\":\"D.JPG\",\"rating\":5,\"pick\":1") : list;
            assert list.split("\"id\":").length==2 && !list.contains("embedded") && list.contains("\"rawOnly\":0");
            assert Arrays.equals(raw,Files.readAllBytes(root.resolve("D.ARW")));
            assert Arrays.equals(jpg,Files.readAllBytes(root.resolve("D.JPG")));
        }
    }

    private static void firstFilter(Path root) throws Exception {
        byte[] jpg=jpeg(36,24);
        byte[] source=raw(jpg,1);
        for (int i=0;i<140;i++) {
            Path file=Files.write(root.resolve(String.format("%03d.ARW",i)),source);
            Files.setLastModifiedTime(file,java.nio.file.attribute.FileTime.fromMillis(1_700_000_000_000L+1000L*i));
        }
        try (PhotoFolder f=new PhotoFolder()) {
            f.open(root);
            String first=f.command("list:0",null);
            assert !first.contains("\"rating\":3") : "RAWs must not be eagerly read";
            int pages=0;
            String ready;
            do {
                ready=f.command("list:stars:0",null);
                assert ++pages<=150 : "Unbounded metadata pass";
            } while (ready.contains("\"indexing\":true"));
            assert pages>1 : "No yielding on a large RAW-only folder";
            assert ready.split("\"rating\":3,").length==141 : "Missing stars before opening ARWs";
            Files.write(root.resolve("000.JPG"),jpg);
            f.open(root);
            String next=f.command("list:0",null);
            assert next.indexOf("000.JPG")>=0 && next.indexOf("000.JPG")<next.indexOf("001.ARW") : "Late JPEG reordered the filmstrip";
        }
    }

    public static void main(String[] args) throws Exception {
        Path root=Files.createTempDirectory("LUMA-preview-");
        try {
            preview(root);
            replaceJpeg(Files.createDirectory(root.resolve("replace")));
            selectedJpeg(Files.createDirectory(root.resolve("selected")));
            if (NativeCore.available()) firstFilter(Files.createDirectory(root.resolve("filtered")));
            if (NativeCore.available()) tether(Files.createDirectory(root.resolve("capture")));
            System.out.println("PASS ARW previews, native="+NativeCore.available());
        } finally {
            try (var files=Files.walk(root)) {
                for (Path file:files.sorted(Comparator.reverseOrder()).toList()) Files.delete(file);
            }
        }
    }
}
