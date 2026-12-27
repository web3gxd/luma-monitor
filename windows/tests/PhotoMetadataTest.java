package dev.luma.monitor;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;

/** Only synthetic packets and temporary companions. No user catalog or originals. */
public final class PhotoMetadataTest {
    private static String packet(String props, String children) {
        return """
            <x:xmpmeta xmlns:x="adobe:ns:meta/">
              <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/"
                  xmlns:xmpDM="http://ns.adobe.com/xmp/1.0/DynamicMedia/"
                  xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
                  crs:Exposure2012="+0.55" %s>%s</rdf:Description>
              </rdf:RDF>
            </x:xmpmeta>
            """.formatted(props, children);
    }

    private static void marks() throws Exception {
        var zero = new PhotoFolder.Rating(0,0);
        var keep = new PhotoMetadata(packet("xmpDM:good=\"True\"", ""));
        assert keep.rating(zero).equals(new PhotoFolder.Rating(0,1));
        assert new PhotoMetadata(packet("xmpDM:good=\"False\"", "")).rating(zero).pick() == -1;
        assert new PhotoMetadata(packet("xmp:Rating=\"-1\"", "")).rating(zero)
                .equals(new PhotoFolder.Rating(0,-1));
        assert new PhotoMetadata(packet("xmpDM:pick=\"0\"","")).rating(new PhotoFolder.Rating(3,1))
                .equals(new PhotoFolder.Rating(3,0));
        String extra = "<crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 0</rdf:li></rdf:Seq></crs:ToneCurvePV2012>";
        var m = new PhotoMetadata(packet("", extra));
        String out = m.write(new PhotoFolder.Rating(5,-1));
        assert out.contains(extra) && out.contains("crs:Exposure2012=\"+0.55\"");
        assert new PhotoMetadata(out).rating(zero).equals(new PhotoFolder.Rating(5,-1));
        for (String invalid : List.of(
                packet("", "<xmp:Rating><rdf:li>3</rdf:li></xmp:Rating>"),
                packet("xmp:Rating=\"2\"","<xmp:Rating>4</xmp:Rating>"),
                packet("", "<xmpDM:good><rdf:li>True</rdf:li></xmpDM:good>"),
                packet("xmpDM:pick=\"1\" xmpDM:good=\"False\"",""),
                packet("xmpDM:pick=\"8\"",""),
                packet("xmpDM:good=\"unsure\"",""),
                packet("xmp:custom=\"do not rebind\"","").replace("http://ns.adobe.com/xap/1.0/","urn:studio"),
                packet("xmpDM:custom=\"do not rebind\"","").replace("http://ns.adobe.com/xmp/1.0/DynamicMedia/","urn:studio"),
                "<!DOCTYPE x [<!ENTITY x '5'>]>" + packet("xmp:Rating=\"&x;\"",""),
                packet("","") + "<?xpacket end=\"r\"?>",
                "<wrap>" + packet("","") + packet("","") + "</wrap>")) {
            try {
                var data = new PhotoMetadata(invalid);
                data.rating(zero);
                data.write(zero);
                throw new AssertionError("Unsafe update allowed: " + invalid.substring(0,60));
            } catch (IOException expected) {}
        }
    }

    private static void subset(Path root) throws Exception {
        Path raw = root.resolve("A.ARW"), jpg = root.resolve("A.JPG"), other = root.resolve("A.JPEG");
        for (String f : List.of("A.ARW", "A.JPG","A.JPEG","B.ARW","B.JPG","C.ARW"))
            Files.writeString(root.resolve(f),"test");
        try (PhotoFolder folder = new PhotoFolder()) {
            for (Path chosen : List.of(jpg, other)) {
                folder.select(List.of(chosen));
                String list = folder.command("list:0",null);
                assert list.contains("\"name\":\""+chosen.getFileName()+"\"") : list;
                assert !list.contains("B.JPG") && list.contains("\"raw\":false") : list;
            }
            Files.delete(other);
            folder.select(List.of(jpg,raw));
            String list = folder.command("list:0",null);
            assert list.contains("\"rawOnly\":0") && list.contains("\"raw\":true") : list;
            folder.open(root);
            String all = folder.command("list:0",null);
            assert all.contains("B.JPG") && all.contains("\"rawOnly\":1");
            String id = all.split("\"name\":\"B.JPG\"")[0].replaceAll(".*\"id\":([0-9]+),$","$1");
            folder.select(List.of(jpg));
            try {
                folder.command("rate:"+id+":5:1",null);
                throw new AssertionError("Rated a hidden file");
            } catch (IOException expected) {}
            assert !Files.exists(root.resolve("B.xmp"));
            folder.close();
            // An Adobe rewrite removes the LUMA handoff but can retain CreatorTool and rename prefixes.
            Path side = root.resolve("A.xmp");
            Files.writeString(side, packet("xmp:CreatorTool=\"LUMA Monitor\" xmp:Rating=\"5\" xmpDM:pick=\"-1\"","")
                    .replace("rdf:","R:").replace("xmlns:rdf=", "xmlns:R="));
            folder.select(List.of(jpg));
            String adobe = folder.command("list:0",null);
            assert adobe.contains("\"rating\":5,\"pick\":-1") : adobe;
            String selected = adobe.replaceAll(".*\"id\":([0-9]+),.*","$1");
            folder.command("rate:"+selected+":4:1",null);
            folder.close();
            folder.select(List.of(jpg));
            String saved = folder.command("list:0",null);
            assert saved.contains("\"rating\":4,\"pick\":1") : saved;
            assert Files.readString(side).contains("crs:Exposure2012=\"+0.55\"");
            // Another tab still has 5 / rejected, although the backend has already seen 4 / picked.
            String latestId=saved.replaceAll(".*\"id\":([0-9]+),.*","$1");
            String before=Files.readString(side);
            try {
                folder.command("rate:"+latestId+":0:0:5:-1",null);
                throw new AssertionError("A stale tab overwrote a newer selection");
            } catch (IOException expected) {}
            assert Files.readString(side).equals(before);
            folder.command("rate:"+latestId+":3:0:4:1",null);
            assert Files.readString(side).contains("xmp:Rating=\"3\"");
            folder.close();
            // A stale header cannot vouch for a modified XML body.
            Files.writeString(side, Files.readString(side).replace("+0.55","+0.75"));
            folder.select(List.of(jpg));
            assert folder.command("list:0",null).contains("\"rating\":-1");
        }
    }

    public static void main(String[] args) throws Exception {
        Path root=Files.createTempDirectory("LUMA-mark-");
        try {
            if (args.length==0 || "subset".equals(args[0])) subset(root);
            if (args.length==0 || "marks".equals(args[0])) marks();
        } finally {
            try (var files=Files.list(root)) {
                for (Path file:files.toList()) Files.delete(file);
            }
            Files.delete(root);
        }
        System.out.println("PASS Adobe XMP preservation, invalid ratings, nested fields and explicit selections");
    }
}
