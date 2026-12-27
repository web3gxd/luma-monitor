package dev.luma.monitor;

import java.io.*;
import java.nio.*;
import java.nio.channels.FileChannel;
import java.nio.file.*;
import java.nio.charset.StandardCharsets;
import javax.xml.parsers.*;
import javax.xml.transform.*;
import javax.xml.transform.dom.DOMSource;
import javax.xml.transform.stream.StreamResult;
import org.w3c.dom.*;
import org.xml.sax.*;

final class PhotoMetadata {
    private static final String XMP="http://ns.adobe.com/xap/1.0/";
    private static final String DM="http://ns.adobe.com/xmp/1.0/DynamicMedia/";
    private static final String RDF="http://www.w3.org/1999/02/22-rdf-syntax-ns#";
    private static final ThreadLocal<DocumentBuilder> PARSER=new ThreadLocal<>();
    private final Document doc;
    private final Element description;

    private static DocumentBuilder parser() throws ParserConfigurationException {
        DocumentBuilder parser=PARSER.get();
        if (parser==null) {
            var factory=DocumentBuilderFactory.newDefaultNSInstance();
            factory.setFeature("http://apache.org/xml/features/disallow-doctype-decl",true);
            factory.setAttribute("jdk.xml.maxElementDepth",128);
            parser=factory.newDocumentBuilder();
            parser.setErrorHandler(new org.xml.sax.helpers.DefaultHandler());
            PARSER.set(parser);
        }
        return parser;
    }

    PhotoMetadata(String xml) throws IOException {
        try {
            doc=parser().parse(new InputSource(new StringReader(xml.startsWith("\ufeff")?xml.substring(1):xml)));
            var packets=doc.getElementsByTagNameNS(RDF,"RDF");
            if (packets.getLength()!=1) throw new IOException("Ожидался один блок RDF");
            Element rdf=(Element)packets.item(0);
            if (rdf!=doc.getDocumentElement() && (rdf.getParentNode()!=doc.getDocumentElement()
                    || !"adobe:ns:meta/".equals(doc.getDocumentElement().getNamespaceURI())))
                throw new IOException("Неизвестный контейнер XMP");
            for (Node node=doc.getFirstChild();node!=null;node=node.getNextSibling()) {
                if (node instanceof ProcessingInstruction pi && "xpacket".equals(pi.getTarget())
                        && pi.getData().matches("(?s).*\\bend\\s*=\\s*['\"]r['\"].*"))
                    throw new IOException("XMP только для чтения");
            }
            Element found=null;
            for (Node node=rdf.getFirstChild();node!=null;node=node.getNextSibling()) {
                if (!(node instanceof Element el)) continue;
                if (found!=null || !RDF.equals(el.getNamespaceURI()) || !"Description".equals(el.getLocalName()))
                    throw new IOException("Сложный XMP защищён");
                found=el;
            }
            if (found==null) throw new IOException("Нет описания XMP");
            description=found;
        } catch (ParserConfigurationException | SAXException | RuntimeException e) {
            PARSER.remove();
            throw new IOException("Не удалось прочитать XMP",e);
        }
    }

    private Node field(String ns,String name) throws IOException {
        Node result=description.getAttributeNodeNS(ns,name);
        for (Node n=description.getFirstChild();n!=null;n=n.getNextSibling()) {
            if (!ns.equals(n.getNamespaceURI()) || !name.equals(n.getLocalName())) continue;
            if (result!=null || n.getChildNodes().getLength()!=1 || n.hasAttributes()
                    || !(n.getFirstChild() instanceof Text))
                throw new IOException("Сложное поле XMP");
            result=n;
        }
        return result;
    }

    PhotoFolder.Rating rating(PhotoFolder.Rating fallback) throws IOException {
        return rating(()->fallback);
    }

    PhotoFolder.Rating rating(java.util.function.Supplier<PhotoFolder.Rating> fallback) throws IOException {
        Node rating=field(XMP,"Rating"),pick=field(DM,"pick"),good=field(DM,"good");
        try {
            int stars=rating==null?fallback.get().stars():Integer.parseInt(rating.getTextContent().trim());
            int flag=pick!=null ? Integer.parseInt(pick.getTextContent().trim())
                    : (good==null && stars!=-1 ? fallback.get().pick() : 0);
            if (good!=null) {
                int keeper=switch (good.getTextContent().trim().toLowerCase(java.util.Locale.ROOT)) {
                    case "true","1" -> 1;
                    case "false","0" -> -1;
                    default -> throw new IOException("Неизвестное значение good");
                };
                if (pick!=null && keeper!=flag) throw new IOException("Разные значения pick и good");
                flag=keeper;
            }
            if (stars==-1) {
                if ((pick!=null || good!=null) && flag!=-1) throw new IOException("Разные метки отказа");
                stars=0;
                flag=-1;
            }
            if (stars<0 || stars>5 || flag< -1 || flag>1) throw new IOException("Неизвестная оценка");
            return new PhotoFolder.Rating(stars,flag);
        } catch (NumberFormatException e) { throw new IOException(e); }
    }

    private void set(String ns,String prefix,String key,String value) throws IOException {
        String bound=description.lookupNamespaceURI(prefix);
        if (bound!=null && !ns.equals(bound)) throw new IOException("Конфликт пространств имён XMP");
        Node node=field(ns,key);
        if (node instanceof Attr a) description.removeAttributeNode(a);
        else if (node!=null) description.removeChild(node);
        if (value!=null) description.setAttributeNS(ns,prefix+":"+key,value);
    }

    String write(PhotoFolder.Rating mark) throws IOException {
        set(XMP,"xmp","Rating",String.valueOf(mark.stars()));
        set(DM,"xmpDM","pick",String.valueOf(mark.pick()));
        set(DM,"xmpDM","good",mark.pick()==0?null:mark.pick()>0?"True":"False");
        for (Node n=doc.getFirstChild();n!=null;) {
            Node next=n.getNextSibling();
            if (n instanceof ProcessingInstruction && (n.getNodeName().equals("luma-selection")
                    || n.getNodeName().equals("luma-sha256"))) doc.removeChild(n);
            n=next;
        }
        try {
            var out=new StringWriter();
            var transform=TransformerFactory.newDefaultInstance().newTransformer();
            transform.setOutputProperty(OutputKeys.OMIT_XML_DECLARATION,"yes");
            transform.transform(new DOMSource(doc),new StreamResult(out));
            return out.toString();
        } catch (TransformerException e) { throw new IOException(e); }
    }

    // Sony stores the in-camera star rating in TIFF IFD0, tag 700. Never decode the sensor data.
    static int stars(Path raw) {
        try (FileChannel in=FileChannel.open(raw,StandardOpenOption.READ,LinkOption.NOFOLLOW_LINKS)) {
            ByteBuffer data=ByteBuffer.allocate(8192);
            if (in.read(data)<10) return 0;
            data.flip();
            if (data.getShort(0)==0x4949) data.order(ByteOrder.LITTLE_ENDIAN);
            else if (data.getShort(0)!=0x4d4d) return 0;
            if (data.getShort(2)!=42) return 0;
            int offset=data.getInt(4);
            int count=Short.toUnsignedInt(data.getShort(offset));
            for (int i=0;i<count;i++) {
                int pos=offset+2+i*12;
                if (data.getShort(pos)!=700) continue;
                int length=data.getInt(pos+4),start=data.getInt(pos+8);
                if (length<1 || length>262144 || start<0) return 0;
                if (start>data.limit()-length) {
                    data=ByteBuffer.allocate(length);
                    if (in.read(data,start)!=length) return 0;
                    start=0;
                }
                String xml=new String(data.array(),start,length,StandardCharsets.UTF_8).trim();
                if (xml.contains("<xmp:Rating>0</xmp:Rating>")) return 0;
                return new PhotoMetadata(xml).rating(new PhotoFolder.Rating(0,0)).stars();
            }
        } catch (IOException | IndexOutOfBoundsException ignored) {}
        return 0;
    }
}
