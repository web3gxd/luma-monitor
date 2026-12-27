//! Test packets in RAM. No access to USB interfaces, settings or shutter controls.
use crate::Result;
use luma_core::usb::{self, Preview};

pub struct Fixture {
    packet: Vec<u8>,
    size: usize,
    preview: Preview,
}

impl Fixture {
    pub fn new(jpeg: &[u8]) -> Result<Self> {
        if !jpeg.starts_with(&[255, 216, 255]) || !jpeg.ends_with(&[255, 217]) {
            return Err("invalid replay JPEG".into());
        }
        let size = jpeg.len() + 8;
        let mut packet = vec![0; 12];
        packet[4..8].copy_from_slice(&[2, 0, 9, 16]); // Data, GetObject
        packet.extend(16_u32.to_le_bytes());
        packet.extend(u32::try_from(size)?.to_le_bytes());
        // Other markers before and after the declared live view must be ignored.
        packet.extend([255, 216, 255, 1, 255, 217, 0, 0]);
        packet.extend([255, 216, 255, 254, 0, 6, 0, 0, 0, 0]);
        packet.extend_from_slice(&jpeg[2..]);
        packet.extend(b"focus\xff\xd9");
        let length = u32::try_from(packet.len())?;
        packet[..4].copy_from_slice(&length.to_le_bytes());
        packet.extend([12, 0, 0, 0, 3, 0, 1, 32, 0, 0, 0, 0]); // Response, OK
        Ok(Self {
            packet,
            size,
            preview: Preview::default(),
        })
    }

    pub fn frame(&mut self, index: u32) -> Result<&mut [u8]> {
        // Use the GetObject request's transaction number in both responses.
        let id = index + 1;
        let request = usb::request(id);
        let response = self.packet.len() - 4;
        self.packet[8..12].copy_from_slice(&request[8..12]);
        self.packet[response..].copy_from_slice(&request[8..12]);
        self.packet[34..38].copy_from_slice(&index.to_be_bytes());
        // Alternate aligned and short bulk reads. The last read can include the reply.
        let chunk = if index.is_multiple_of(2) {
            65536
        } else {
            32767
        };
        let mut source = self.packet.chunks(chunk);
        let image = self
            .preview
            .read(id, |target| {
                let bytes = source.next().ok_or(std::io::ErrorKind::UnexpectedEof)?;
                target[..bytes.len()].copy_from_slice(bytes);
                Ok(bytes.len())
            })?
            .ok_or("missing USB JPEG")?;
        if image.len() != self.size || source.next().is_some() {
            return Err("invalid USB JPEG boundaries".into());
        }
        Ok(image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_and_full_transfers_update_the_frame_number() {
        let mut jpeg = vec![17; 166782];
        jpeg[..3].copy_from_slice(&[255, 216, 255]);
        jpeg[166780..].copy_from_slice(&[255, 217]);
        let mut wire = Fixture::new(&jpeg).unwrap();
        for index in 0..64 {
            let view = wire.frame(index).unwrap();
            assert_eq!(view[6..10], index.to_be_bytes());
            assert_eq!(view[10..], jpeg[2..]);
            view.fill(0);
        }
    }
}
