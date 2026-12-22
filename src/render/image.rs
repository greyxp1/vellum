//! Loading an edited image and rendering it with its annotations.

use std::fs::File;
use std::io::Read;

use kurbo::Affine;
use vello_hybrid::Pixmap;
use wgpu::util::DeviceExt;

use super::{
    GpuContext, IMAGE_TEXTURE, SceneItem, Shadow, WgpuState, checked_target_size, draw_texture,
    texture_descriptor,
};

const BYTES_PER_PIXEL: u32 = 4;

#[derive(Clone)]
pub(crate) struct Image(wgpu::Texture);

impl Image {
    pub(crate) fn size(&self) -> [u16; 2] {
        // Loading validates these dimensions.
        [self.0.width() as u16, self.0.height() as u16]
    }
}

impl GpuContext {
    pub(crate) fn load_image(&self, file: &mut File) -> Result<Image, String> {
        // Reading a pipe would block the overlay.
        if !file
            .metadata()
            .map_err(|error| error.to_string())?
            .is_file()
        {
            return Err("not a regular file".into());
        }
        let mut data = Vec::new();
        file.read_to_end(&mut data)
            .map_err(|error| error.to_string())?;
        // The header holds the size, so oversized images fail before they are decoded.
        let dimension = |at: usize| {
            let bytes = data.get(at..at + 4)?;
            Some(u32::from_be_bytes(bytes.try_into().unwrap()))
        };
        let (true, Some(width), Some(height)) = (
            data.starts_with(b"\x89PNG\r\n\x1a\n"),
            dimension(16),
            dimension(20),
        ) else {
            return Err("not a PNG image".into());
        };
        let size = checked_target_size(&self.device, [width, height], "image")?;
        if readback_size(size) > self.device.limits().max_buffer_size {
            return Err(format!("{width}x{height} is too large to save"));
        }
        let pixmap = Pixmap::from_png(std::io::Cursor::new(data))
            .map_err(|error| format!("could not decode the image: {error}"))?;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let texture = self.device.create_texture_with_data(
            &self.queue,
            &wgpu::TextureDescriptor {
                view_formats: &[format.add_srgb_suffix()],
                ..texture_descriptor(
                    "edited image",
                    format,
                    wgpu::TextureUsages::TEXTURE_BINDING,
                    size,
                )
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            pixmap.data_as_u8_slice(),
        );
        Ok(Image(texture))
    }
}

impl WgpuState {
    pub(super) fn bind_image(&mut self, image: Option<&Image>) {
        let Some(Image(texture)) = image else {
            self.texture_bindings.remove(IMAGE_TEXTURE);
            return;
        };
        let format = if self.surface_config.format.is_srgb() {
            texture.format().add_srgb_suffix()
        } else {
            texture.format()
        };
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(format),
            ..Default::default()
        });
        self.texture_bindings.insert(IMAGE_TEXTURE, view);
    }

    /// Encodes the image with its annotations, whose coordinates are `scale` per image pixel.
    pub(crate) fn export_image(
        &mut self,
        items: &[SceneItem<'_>],
        image: &Image,
        scale: [f64; 2],
    ) -> Result<Vec<u8>, String> {
        use wgpu::TextureFormat::{Bgra8Unorm, Rgba8Unorm};
        // The renderer only draws to its surface's format.
        let format = self.surface_config.format;
        let swap_channels = match format.remove_srgb_suffix() {
            Rgba8Unorm => false,
            Bgra8Unorm => true,
            _ => return Err(format!("unsupported surface format {format:?}")),
        };
        let size = image.size();
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
        let descriptor = texture_descriptor("image export", format, usage, size);
        let target = self.device.create_texture(&descriptor);
        self.bind_image(Some(image));
        let transform = Affine::scale_non_uniform(1.0 / scale[0], 1.0 / scale[1]);
        let view = target.create_view(&Default::default());
        self.render_scene(size, &view, |this, _, shadows| {
            let quality = peniko::ImageQuality::Low;
            let scene = &mut this.main_scene;
            draw_texture(scene, IMAGE_TEXTURE, quality, size, Affine::IDENTITY);
            scene.set_transform(transform);
            this.append_annotations(items, &[], Shadow::None, transform, shadows);
            Ok(())
        })?;

        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("image export"),
            size: readback_size(size),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row(size[0])),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        self.queue.submit(Some(encoder.finish()));
        let (sender, receiver) = std::sync::mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            let _ = sender.send(result);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|error| error.to_string())?;
        receiver
            .recv()
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;

        let mut pixmap = Pixmap::new(size[0], size[1]);
        let row = usize::from(size[0]) * BYTES_PER_PIXEL as usize;
        let mapped = buffer.get_mapped_range(..);
        for (pixels, source) in pixmap
            .data_as_u8_slice_mut()
            .chunks_exact_mut(row)
            .zip(mapped.chunks_exact(padded_row(size[0]) as usize))
        {
            pixels.copy_from_slice(&source[..row]);
        }
        if swap_channels {
            for pixel in pixmap.data_mut() {
                std::mem::swap(&mut pixel.r, &mut pixel.b);
            }
        }
        encode(pixmap).map_err(|error| error.to_string())
    }
}

// Pixmap's own encoder can take seconds on photos, blocking the overlay.
fn encode(pixmap: Pixmap) -> Result<Vec<u8>, png::EncodingError> {
    let mut data = Vec::new();
    let mut encoder = png::Encoder::new(&mut data, pixmap.width().into(), pixmap.height().into());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header()?;
    let pixels = pixmap.take_unpremultiplied();
    let bytes: Vec<_> = pixels
        .iter()
        .flat_map(|pixel| [pixel.r, pixel.g, pixel.b, pixel.a])
        .collect();
    writer.write_image_data(&bytes)?;
    writer.finish()?;
    Ok(data)
}

fn padded_row(width: u16) -> u32 {
    (u32::from(width) * BYTES_PER_PIXEL).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

fn readback_size([width, height]: [u16; 2]) -> u64 {
    u64::from(padded_row(width)) * u64::from(height)
}
