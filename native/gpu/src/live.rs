//! Two CPU-writable JPEG destinations. The caller asks for a slot before
//! requesting a preview. Neither a full queue nor a paused window needs a spin loop.
use crate::COLOR;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use wgpu::*;

#[cfg(target_os = "android")]
#[path = "android.rs"]
mod os;
#[cfg(windows)]
#[path = "wic.rs"]
mod os;

pub use os::Decoder;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const AVAILABLE: u8 = 0b11;
const FAILED: u8 = 0b100;

fn available(bits: u8, preferred: usize) -> Result<Option<usize>> {
    if bits & FAILED != 0 {
        return Err("failed to reclaim an upload buffer".into());
    }
    Ok([preferred, preferred ^ 1]
        .into_iter()
        .find(|i| bits & (1 << i) != 0))
}

fn pitch(width: u32) -> Option<u32> {
    width
        .checked_mul(4)?
        .checked_next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT)
}
fn stride(width: u32, height: u32, bytes: usize) -> Result<u32> {
    let tight = width.checked_mul(4).ok_or("RGBA stride overflow")?;
    let padded = pitch(width).ok_or("RGBA pitch overflow")?;
    [tight, padded]
        .into_iter()
        .find(|&n| n != 0 && height != 0 && u64::from(n) * u64::from(height) == bytes as u64)
        .ok_or_else(|| "invalid RGBA8 output dimensions".into())
}

pub struct Upload {
    texture: Texture,
    pitch: u32,
    buffers: [Buffer; 2],
    state: Arc<AtomicU8>,
    next: usize,
}

impl Upload {
    /// Decode directly into WebGPU-aligned rows even for odd-width JPEGs.
    /// The common 640/1024/1280 preview widths require no padding.
    pub fn new(device: &Device, texture: &Texture) -> Result<Self> {
        let pitch = pitch(texture.width()).ok_or("unsupported preview width")?;
        let size = u64::from(pitch) * u64::from(texture.height());
        if texture.dimension() != TextureDimension::D2
            || texture.depth_or_array_layers() != 1
            || texture.sample_count() != 1
            || texture.format() != COLOR
            || !texture
                .usage()
                .contains(TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING)
            || size > device.limits().max_buffer_size
        {
            return Err("unsupported live preview texture".into());
        }
        let buffers = [0, 1].map(|_| {
            device.create_buffer(&BufferDescriptor {
                label: Some("live JPEG"),
                usage: BufferUsages::COPY_SRC | BufferUsages::MAP_WRITE,
                size,
                mapped_at_creation: true,
            })
        });
        Ok(Self {
            texture: texture.clone(),
            pitch,
            buffers,
            state: Arc::new(AtomicU8::new(AVAILABLE)),
            next: 0,
        })
    }

    /// None means both slots are still in flight. Do not fetch a third image.
    /// The caller can try again on the next presentation tick.
    pub fn try_begin(&mut self, device: &Device) -> Result<Option<Destination<'_>>> {
        if self.state.load(Ordering::Acquire) & AVAILABLE == 0 {
            device.poll(PollType::Poll)?;
        }
        Ok(available(self.state.load(Ordering::Acquire), self.next)?
            .map(|index| Destination { owner: self, index }))
    }
}

/// A dropped destination or failed decode leaves the slot writable. Only a
/// successful decode produces a token that can upload and display the frame.
pub struct Destination<'a> {
    owner: &'a mut Upload,
    index: usize,
}

pub struct Decoded<'a>(Destination<'a>);

impl<'a> Destination<'a> {
    pub fn decode(self, decoder: &mut Decoder, jpeg: &mut [u8]) -> Result<Decoded<'a>> {
        let texture = &self.owner.texture;
        let mut data = self.owner.buffers[self.index].get_mapped_range_mut(..)?;
        decoder.decode(jpeg, texture.width(), texture.height(), data.slice(..))?;
        drop(data);
        Ok(Decoded(self))
    }
}

impl Decoded<'_> {
    /// Keep the camera texture update and every consumer in one submission.
    /// The callback owns only an atomic flag, never a renderer or a window.
    pub fn submit(
        self,
        queue: &Queue,
        mut encoder: CommandEncoder,
        render: impl FnOnce(&mut CommandEncoder),
    ) -> Result<SubmissionIndex> {
        let Destination { owner, index } = self.0;
        let bit = 1u8 << index;
        let buffer = &owner.buffers[index];
        owner.state.fetch_and(!bit, Ordering::AcqRel);
        owner.next = index ^ 1;
        buffer.unmap();
        encoder.copy_buffer_to_texture(
            TexelCopyBufferInfo {
                buffer,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(owner.pitch),
                    rows_per_image: None,
                },
            },
            owner.texture.as_image_copy(),
            owner.texture.size(),
        );
        render(&mut encoder);
        let state = Arc::clone(&owner.state);
        encoder.map_buffer_on_submit(buffer, MapMode::Write, .., move |result| {
            state.fetch_or(if result.is_ok() { bit } else { FAILED }, Ordering::Release);
        });
        queue
            .submit([encoder.finish()])
            .ok_or_else(|| "could not submit the native frame".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn padded_or_tight_rows_only() {
        for n in [1, 63, 64, 65, 677, 1024, 1280] {
            let row = pitch(n).unwrap();
            assert!(row.is_multiple_of(256) && row - n * 4 < 256);
            assert_eq!(stride(n, 3, (row * 3) as usize).unwrap(), row);
            assert_eq!(stride(n, 3, (n * 12) as usize).unwrap(), n * 4);
            assert!(stride(n, 3, (n * 12 - 1) as usize).is_err());
            assert!(stride(n, 0, 0).is_err());
        }
        assert!(pitch(u32::MAX).is_none());
    }
    #[test]
    fn only_reuse_completed_slots() {
        for next in [0, 1] {
            assert_eq!(available(AVAILABLE, next).unwrap(), Some(next));
            assert_eq!(available(1, next).unwrap(), Some(0));
            assert_eq!(available(2, next).unwrap(), Some(1));
            assert_eq!(available(0, next).unwrap(), None);
            assert!(available(FAILED | AVAILABLE, next).is_err());
        }
    }
}
