package dev.luma.monitor;

import java.io.*;
import java.nio.file.*;

/** A checked slice of the original. No decoded pixels or RAW bytes live in the folder index. */
record RawPreview(long offset, long length, int orientation) {
    static RawPreview find(Path path, long size) {
        long[] view=NativeCore.arw(path.toString());
        if (view==null || view.length!=3 || view[0]<8 || view[1]<32 || view[1]>64L*1024*1024
                || view[0]>size-view[1] || view[2]<1 || view[2]>8) return null;
        return new RawPreview(view[0],view[1],(int)view[2]);
    }

    long bytes() { return length+(orientation==1?0:36); }

    private byte[] orientedHeader(InputStream file) throws IOException {
        // JFIF decoders require APP0 immediately after SOI. Preserve it ahead of our Exif.
        byte[] head=file.readNBytes(6);
        if (head.length!=6 || head[0]!=-1 || head[1]!=-40) throw new IOException("JPEG изменился");
        boolean jfif=head[2]==-1 && head[3]==-32;
        int keep=jfif?4+((head[4]&255)<<8)+(head[5]&255):6;
        if (keep<6 || keep>length) throw new IOException("Неверная длина APP0");
        byte[] prefix=new byte[keep+36];
        System.arraycopy(head,0,prefix,0,6);
        if (jfif) {
            if (file.readNBytes(prefix,6,keep-6)!=keep-6) throw new EOFException();
        } else System.arraycopy(head,2,prefix,38,4);
        // The ARW header supplies the orientation only if the embedded JPEG has none of its own.
        byte[] exif={-1,-31,0,34, 'E','x','i','f',0,0,
            'I','I',42,0, 8,0,0,0, 1,0, 0x12,1, 3,0, 1,0,0,0, (byte)orientation,0,0,0, 0,0,0,0};
        System.arraycopy(exif,0,prefix,jfif?keep:2,exif.length);
        return prefix;
    }

    InputStream open(Path path) throws IOException {
        InputStream file=Files.newInputStream(path,LinkOption.NOFOLLOW_LINKS);
        byte[] header;
        try {
            file.skipNBytes(offset);
            header=orientation==1?null:orientedHeader(file);
        }
        catch (IOException e) { file.close(); throw e; }
        InputStream jpeg=new InputStream() {
            long remaining=bytes()-(header==null?0:header.length);
            @Override public int read() throws IOException {
                if (remaining==0) return -1;
                int b=file.read();
                if (b<0) throw new EOFException();
                remaining--;
                return b;
            }
            @Override public int read(byte[] b, int off, int len) throws IOException {
                if (len==0) return 0;
                if (remaining==0) return -1;
                int n=file.read(b,off,(int)Math.min(remaining,len));
                if (n<0) throw new EOFException();
                remaining-=n;
                return n;
            }
            @Override public void close() throws IOException { file.close(); }
        };
        return header==null ? jpeg : new SequenceInputStream(new ByteArrayInputStream(header),jpeg);
    }
}
