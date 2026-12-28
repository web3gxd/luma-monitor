//! Only the three selection fields may change. Leave unrelated RDF byte-for-byte intact.
use super::{Rating, invalid};
use roxmltree::{Document, Node, ParsingOptions};
use std::fmt::Write as _;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

pub const LIMIT: u64 = 4 * 1024 * 1024;
const XMP: &str = "http://ns.adobe.com/xap/1.0/";
const DM: &str = "http://ns.adobe.com/xmp/1.0/DynamicMedia/";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

fn protected() -> io::Error {
    invalid("Сложный или повреждённый XMP. Сохранение отменено")
}

fn minimal(mark: Rating) -> String {
    let Rating { stars, pick } = mark;
    let good = match pick {
        1 => "xmpDM:good=\"True\" ",
        -1 => "xmpDM:good=\"False\" ",
        _ => "",
    };
    format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
         <rdf:RDF xmlns:rdf=\"{RDF}\">\n\
         <rdf:Description rdf:about=\"\" xmlns:xmp=\"{XMP}\" \
         xmlns:xmpDM=\"{DM}\" xmpDM:pick=\"{pick}\" \
         {good}xmp:CreatorTool=\"LUMA Monitor\" xmp:Rating=\"{stars}\"/>\n\
         </rdf:RDF>\n</x:xmpmeta>\n"
    )
}

fn header(mark: Rating) -> String {
    format!("<?luma-selection {} {}?>\n", mark.stars, mark.pick)
}

// Import.lua requires SHA-256(header || XML) with LF delimiters, including the final LF if present.
fn packet(mark: Rating, xml: &str) -> io::Result<String> {
    let mut data = header(mark);
    let at = data.len();
    if at + xml.len() + "<?luma-sha256 ?>\n".len() + 64 > LIMIT as usize {
        return Err(invalid("XMP превышает 4 МиБ. Сохранение отменено"));
    }
    data.push_str(xml);
    let mut digest = [0; 32];
    // SAFETY: bounded input, SHA-256 output is exactly 32 bytes. System pseudo-handle is borrowed.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data.as_bytes(), &mut digest).ok()? };
    let mut checksum = String::from("<?luma-sha256 ");
    for byte in digest {
        write!(checksum, "{byte:02x}").unwrap();
    }
    checksum.push_str("?>\n");
    data.insert_str(at, &checksum);
    Ok(data)
}

fn field<'a>(
    description: Node<'a, '_>,
    ns: &str,
    name: &str,
    remove: &mut Vec<Range<usize>>,
) -> io::Result<Option<&'a str>> {
    let mut value = description.attribute_node((ns, name)).map(|attr| {
        remove.push(attr.range());
        attr.value().trim()
    });
    for node in description
        .children()
        .filter(|n| n.has_tag_name((ns, name)))
    {
        if value.is_some()
            || node.attributes().len() != 0
            || node.children().count() != 1
            || !node.first_child().is_some_and(|n| n.is_text())
        {
            return Err(protected());
        }
        value = Some(node.text().ok_or_else(protected)?.trim());
        remove.push(node.range());
    }
    Ok(value)
}

fn parse_mark(
    rating: Option<&str>,
    pick: Option<&str>,
    good: Option<&str>,
    fallback: impl FnOnce() -> io::Result<Rating>,
) -> io::Result<Rating> {
    let fallback = if rating.is_none() || (pick.is_none() && good.is_none()) {
        fallback()?
    } else {
        Rating::default()
    };
    let integer = |s: &str| s.parse::<i8>().map_err(|_| protected());
    let stars = rating.map(integer).transpose()?.unwrap_or(fallback.stars);
    let mut flag = pick.map(integer).transpose()?;
    if let Some(text) = good {
        let keeper = match text {
            s if s.eq_ignore_ascii_case("true") || s == "1" => 1,
            s if s.eq_ignore_ascii_case("false") || s == "0" => -1,
            _ => return Err(protected()),
        };
        if flag.is_some_and(|p| p != keeper) {
            return Err(protected());
        }
        flag = Some(keeper);
    }
    if stars == -1 && flag.is_none_or(|p| p == -1) {
        return Ok(Rating { stars: 0, pick: -1 });
    }
    let result = Rating {
        stars,
        pick: flag.unwrap_or(fallback.pick),
    };
    result.valid().then_some(result).ok_or_else(protected)
}

struct Fields<'a> {
    xml: &'a str,
    mark: Rating,
    remove: Vec<Range<usize>>,
    insert: usize,
    bind_xmp: bool,
    bind_dm: bool,
}

fn parse(text: &str, fallback: impl FnOnce() -> io::Result<Rating>) -> io::Result<Fields<'_>> {
    if text.len() > LIMIT as usize || text.contains("<!DOCTYPE") {
        return Err(protected());
    }
    let mut xml = text.strip_prefix('\u{feff}').unwrap_or(text);
    let marked = xml.starts_with("<?luma-selection ");
    if marked {
        xml = xml.split_once('\n').ok_or_else(protected)?.1;
        if xml.starts_with("<?luma-sha256 ") {
            xml = xml.split_once('\n').ok_or_else(protected)?.1;
        }
    }
    if xml.contains("<?luma-selection") || xml.contains("<?luma-sha256") {
        return Err(protected());
    }
    let options = ParsingOptions {
        nodes_limit: 131_072,
        ..Default::default()
    };
    // roxmltree recognizes an XML declaration only after a literal space. Normalize one
    // separator for validation while keeping byte offsets into the original packet intact.
    let mut normalized;
    let input = if xml.starts_with("<?xml")
        && matches!(xml.as_bytes().get(5), Some(b'\n' | b'\r' | b'\t'))
    {
        normalized = xml.to_owned();
        normalized.replace_range(5..6, " ");
        normalized.as_str()
    } else {
        xml
    };
    let doc = Document::parse_with_options(input, options).map_err(|_| protected())?;
    let root = doc.root_element();
    let mut block = None;
    for node in doc.descendants() {
        if node.has_tag_name((RDF, "RDF")) && block.replace(node).is_some() {
            return Err(protected());
        }
        if let Some(pi) = node.pi().filter(|pi| pi.target == "xpacket") {
            let norm: String = pi.value.unwrap_or_default().split_whitespace().collect();
            if norm.contains("end='r'") || norm.contains("end=\"r\"") {
                return Err(invalid("XMP только для чтения"));
            }
        }
        if node.first_child().is_none() && node.ancestors().take(130).count() >= 130 {
            return Err(protected());
        }
    }
    let rdf = block.ok_or_else(protected)?;
    if rdf != root
        && (rdf.parent() != Some(root) || root.tag_name().namespace() != Some("adobe:ns:meta/"))
    {
        return Err(protected());
    }
    let mut descriptions = rdf.children().filter(Node::is_element);
    let desc = descriptions.next().ok_or_else(protected)?;
    if !desc.has_tag_name((RDF, "Description")) || descriptions.next().is_some() {
        return Err(protected());
    }
    let bind = |name, ns| match desc.lookup_namespace_uri(Some(name)) {
        Some(current) if current != ns => Err(protected()),
        current => Ok(current.is_none()),
    };
    let mut remove = Vec::with_capacity(3);
    let mark = parse_mark(
        field(desc, XMP, "Rating", &mut remove)?,
        field(desc, DM, "pick", &mut remove)?,
        field(desc, DM, "good", &mut remove)?,
        fallback,
    )?;
    if marked {
        let legacy = xml == minimal(mark) && text == header(mark) + xml;
        if !legacy && packet(mark, xml)? != text {
            return Err(invalid("Контрольная сумма XMP изменилась"));
        }
    }
    // Insert right after the qualified element name, before any attributes or namespace declarations.
    let tag = &xml[desc.range()];
    let insert = desc.range().start
        + tag
            .find([' ', '\t', '\r', '\n', '/', '>'])
            .ok_or_else(protected)?;
    Ok(Fields {
        xml,
        mark,
        remove,
        insert,
        bind_xmp: bind("xmp", XMP)?,
        bind_dm: bind("xmpDM", DM)?,
    })
}

pub fn rating(text: &str, fallback: impl FnOnce() -> io::Result<Rating>) -> io::Result<Rating> {
    Ok(parse(text, fallback)?.mark)
}

pub fn update(
    text: Option<&str>,
    fallback: impl FnOnce() -> io::Result<Rating>,
    expected: Rating,
    mark: Rating,
) -> io::Result<String> {
    if !mark.valid() || !expected.valid() {
        return Err(protected());
    }
    let fields = text.map(|s| parse(s, fallback)).transpose()?;
    if fields.as_ref().is_some_and(|f| f.mark != expected) {
        return Err(invalid(
            "XMP изменился в другой программе. Проверь отметку заново",
        ));
    }
    let Some(mut f) = fields else {
        return packet(mark, &minimal(mark));
    };
    if f.xml == minimal(f.mark) {
        return packet(mark, &minimal(mark));
    }
    let mut xml = f.xml.to_owned();
    f.remove.sort_unstable_by_key(|r| r.start);
    for range in f.remove.into_iter().rev() {
        // Remove one separator with each old attribute to avoid growth on repeated edits.
        let start = if xml.as_bytes()[range.start] != b'<' && xml[..range.start].ends_with(' ') {
            range.start - 1
        } else {
            range.start
        };
        xml.replace_range(start..range.end, "");
    }
    let mut attrs = String::new();
    if f.bind_xmp {
        write!(attrs, " xmlns:xmp=\"{XMP}\"").unwrap();
    }
    if f.bind_dm {
        write!(attrs, " xmlns:xmpDM=\"{DM}\"").unwrap();
    }
    write!(
        attrs,
        " xmp:Rating=\"{}\" xmpDM:pick=\"{}\"",
        mark.stars, mark.pick
    )
    .unwrap();
    match mark.pick {
        1 => attrs.push_str(" xmpDM:good=\"True\""),
        -1 => attrs.push_str(" xmpDM:good=\"False\""),
        _ => (),
    }
    xml.insert_str(f.insert, &attrs);
    // An XML declaration must be first and cannot follow our two processing instructions.
    if xml
        .strip_prefix("<?xml")
        .is_some_and(|s| s.starts_with(char::is_whitespace))
    {
        xml.drain(..xml.find("?>").ok_or_else(protected)? + 2);
    }
    if rating(&xml, || Err(protected()))? != mark {
        return Err(protected());
    }
    packet(mark, &xml)
}

/// Sony stores its in-camera stars as XMP in TIFF IFD0 tag 700.
pub fn camera_stars(mut file: impl Read + Seek) -> io::Result<Rating> {
    let none = Rating::default();
    let size = file.seek(SeekFrom::End(0))?;
    if size < 10 {
        return Ok(none);
    }
    file.rewind()?;
    let mut head = [0; 8192];
    let mut len = size.min(head.len() as u64) as usize;
    file.read_exact(&mut head[..len])?;
    let (u16_at, u32_at) = match &head[..4] {
        b"II*\0" => (
            u16::from_le_bytes as fn(_) -> u16,
            u32::from_le_bytes as fn(_) -> u32,
        ),
        b"MM\0*" => (
            u16::from_be_bytes as fn(_) -> u16,
            u32::from_be_bytes as fn(_) -> u32,
        ),
        _ => return Ok(none),
    };
    let table = u64::from(u32_at(head[4..8].try_into().unwrap()));
    if table < 8 || table + 2 > size {
        return Ok(none);
    }
    // Keep the common IFD0 + packet in one 8 KiB read. A relocated directory gets one
    // additional bounded read regardless of the TIFF-provided offset or entry count.
    let mut origin = 0;
    if table + 2 > len as u64 || {
        let pos = table as usize;
        pos + 2 + usize::from(u16_at([head[pos], head[pos + 1]])) * 12 > len
    } {
        origin = table;
        len = (size - origin).min(head.len() as u64) as usize;
        file.seek(SeekFrom::Start(origin))?;
        file.read_exact(&mut head[..len])?;
    }
    let pos = (table - origin) as usize;
    let count = usize::from(u16_at([head[pos], head[pos + 1]]));
    if count > 512 || pos + 2 + count * 12 > len {
        return Ok(none);
    }
    for entry in head[pos + 2..len].as_chunks::<12>().0.iter().take(count) {
        if u16_at([entry[0], entry[1]]) != 700 {
            continue;
        }
        let length = u32_at(entry[4..8].try_into().unwrap()) as usize;
        let start = u64::from(u32_at(entry[8..].try_into().unwrap()));
        if !(1..=262_144).contains(&length) || start + length as u64 > size {
            break;
        }
        let mut bytes;
        let xml = if start >= origin && start - origin + length as u64 <= len as u64 {
            let offset = (start - origin) as usize;
            &head[offset..offset + length]
        } else {
            bytes = vec![0; length];
            file.seek(SeekFrom::Start(start))?;
            file.read_exact(&mut bytes)?;
            &bytes[..]
        };
        if let Ok(text) = std::str::from_utf8(xml)
            && let Ok(mark) = rating(
                text.trim_matches(|c: char| c == '\0' || c.is_whitespace()),
                || Ok(none),
            )
        {
            return Ok(Rating {
                stars: mark.stars,
                pick: 0,
            });
        }
        break;
    }
    Ok(none)
}
