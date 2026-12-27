// Optional independent round-trip with the Adobe XMP Core library. Test-only class path.
import com.adobe.internal.xmp.XMPConst;
import com.adobe.internal.xmp.XMPMeta;
import com.adobe.internal.xmp.XMPMetaFactory;
import com.adobe.internal.xmp.options.SerializeOptions;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.util.Objects;

public final class AdobeXmp {
    private static void verify(XMPMeta meta,int stars,int flag) throws Exception {
        if (!Objects.equals(meta.getPropertyInteger(XMPConst.NS_XMP,"Rating"),stars) ||
                !Objects.equals(meta.getPropertyInteger(XMPConst.NS_DM,"pick"),flag) ||
                !Objects.equals(meta.getPropertyBoolean(XMPConst.NS_DM,"good"),flag==0?null:flag>0))
            throw new AssertionError("Adobe read different marks");
    }

    public static void main(String[] args) throws Exception {
        if (args.length==0 || args.length%3!=0) throw new IllegalArgumentException("Expected XMP, stars, flag");
        for (int i=0;i<args.length;i+=3) {
            Path path=Path.of(java.net.URI.create(args[i]));
            XMPMeta meta=XMPMetaFactory.parseFromBuffer(Files.readAllBytes(path));
            int stars=Integer.parseInt(args[i+1]),flag=Integer.parseInt(args[i+2]);
            verify(meta,stars,flag);
            byte[] adobe=XMPMetaFactory.serializeToBuffer(meta,new SerializeOptions());
            verify(XMPMetaFactory.parseFromBuffer(adobe),stars,flag);
            Files.write(path.resolveSibling(path.getFileName()+".adobe"),adobe,StandardOpenOption.CREATE_NEW);
        }
        System.out.println("PASS Adobe XMP Core read and reserialization of "+args.length/3+" packets");
    }
}
