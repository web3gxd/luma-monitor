//! Borrowed JPEG payloads. PTP objects may include a Sony wrapper and focus data.
const SOI: &[u8] = &[0xff, 0xd8, 0xff];
const EOI: &[u8] = &[0xff, 0xd9];

/// The returned slice is valid only for the lifetime of the received packet.
/// Give the declared image priority over EXIF thumbnails and trailing focus bytes.
pub fn jpeg(packet: &[u8]) -> Option<&[u8]> {
    jpeg_range(packet).map(|range| &packet[range])
}

/// WIC and native image decoders can borrow the exact input range in place.
pub fn jpeg_mut(packet: &mut [u8]) -> Option<&mut [u8]> {
    jpeg_range(packet).map(|range| &mut packet[range])
}

pub(crate) fn jpeg_range(packet: &[u8]) -> Option<std::ops::Range<usize>> {
    if packet.len() >= 5 && packet.starts_with(SOI) && packet.ends_with(EOI) {
        return Some(0..packet.len());
    }
    let mut offset = 0;
    if let Some(header) = packet.get(..8) {
        let start = u32::from_le_bytes(header[..4].try_into().ok()?) as usize;
        let size = u32::from_le_bytes(header[4..].try_into().ok()?) as usize;
        if start >= 8
            && let Some(data) = packet.get(start..)
            && data.starts_with(SOI)
        {
            if size >= 5
                && let Some(declared) = data.get(..size)
                && declared.ends_with(EOI)
            {
                return Some(start..start + size);
            }
            offset = start;
        }
    }
    let image = &packet[offset..];
    let start = image.windows(3).position(|w| w == SOI)?;
    let end = image.windows(2).rposition(|w| w == EOI)? + 2;
    (end >= start + 5).then_some(offset + start..offset + end)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMAGE: &[u8] = &[255, 216, 255, 225, 255, 216, 255, 217, 8, 255, 217];

    #[test]
    fn header_takes_precedence_over_other_images() {
        let mut bytes = vec![8, 0, 0, 0, IMAGE.len() as u8, 0, 0, 0];
        bytes.extend(IMAGE);
        bytes.extend(IMAGE);
        let result = jpeg(&bytes).unwrap();
        assert_eq!(result, IMAGE);
        assert_eq!(result.as_ptr(), bytes[8..].as_ptr());
    }

    #[test]
    fn raw_and_legacy_frames_retain_nested_thumbnail() {
        assert_eq!(jpeg(IMAGE), Some(IMAGE));
        assert_eq!(
            jpeg(&[&[7, 0, 0][..], IMAGE, &[1, 2]].concat()),
            Some(IMAGE)
        );
        assert_eq!(jpeg(&[&[255; 8][..], IMAGE].concat()), Some(IMAGE));
        assert_eq!(
            jpeg(&[&[8, 0, 0, 0, 255, 255, 255, 255][..], IMAGE].concat()),
            Some(IMAGE)
        );
    }

    #[test]
    fn reject_empty_overlapping_and_truncated_headers() {
        for n in 0..32 {
            assert!(jpeg(&vec![255; n]).is_none());
        }
        for packet in [
            &[255, 216, 255, 217][..],
            &[255, 217, 1, 255, 216, 255],
            &[255, 216, 255, 1, 2, 3, 4],
        ] {
            assert!(jpeg(packet).is_none());
        }
    }
}
