//! Loading an edited image and rendering it with its annotations.

use std::fs::File;
use std::io::BufReader;

use image::codecs::png::PngEncoder;
use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage};
use kurbo::Affine;
use moxcms::{CmsError, ColorProfile, DataColorSpace, Layout, TransformOptions};
use wgpu::util::DeviceExt;

use super::{
    GpuContext, IMAGE_TEXTURE, SceneItem, Shadow, WgpuState, checked_target_size, create_renderer,
    draw_texture, texture_descriptor,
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
        let error = |error| format!("could not decode the image: {error}");
        let mut decoder = ImageReader::new(BufReader::new(file))
            .with_guessed_format()
            .map_err(|error| error.to_string())?
            .into_decoder()
            .map_err(error)?;
        let orientation = decoder.orientation().map_err(error)?;
        let profile = decoder.icc_profile().map_err(error)?;
        let (mut width, mut height) = decoder.dimensions();
        // EXIF orientations from 5 up swap the axes.
        if orientation.to_exif() >= 5 {
            std::mem::swap(&mut width, &mut height);
        }
        // Oversized images fail before they are decoded.
        let size = checked_target_size(&self.device, [width, height], "image")?;
        if readback_size(size) > self.device.limits().max_buffer_size {
            return Err(format!("{width}x{height} is too large to save"));
        }
        let mut image = DynamicImage::from_decoder(decoder).map_err(error)?;
        image.apply_orientation(orientation);
        let has_alpha = image.color().has_alpha();
        let mut pixels = image.into_rgba8();
        if let Some(profile) = profile {
            apply_profile(&mut pixels, &profile);
        }
        if has_alpha {
            for pixel in pixels.pixels_mut() {
                let [red, green, blue, alpha] = pixel.0;
                let premultiply =
                    |channel| ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8;
                pixel.0 = [
                    premultiply(red),
                    premultiply(green),
                    premultiply(blue),
                    alpha,
                ];
            }
        }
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
            &pixels,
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
        // The renderer never shrinks the textures it needed for the export.
        if [0, 1]
            .iter()
            .any(|&axis| u32::from(size[axis]) > self.output_size[axis])
        {
            (self.main_renderer, self.main_resources) = create_renderer(&self.device, format);
        }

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

        let row = usize::from(size[0]) * BYTES_PER_PIXEL as usize;
        let mut pixels = Vec::with_capacity(row * usize::from(size[1]));
        for source in buffer
            .get_mapped_range(..)
            .chunks_exact(padded_row(size[0]) as usize)
        {
            for &[mut red, green, mut blue, alpha] in source[..row].as_chunks().0 {
                if swap_channels {
                    std::mem::swap(&mut red, &mut blue);
                }
                let scale = 255.0 / f32::from(alpha.max(1));
                pixels.extend(
                    [red, green, blue].map(|channel| (f32::from(channel) * scale + 0.5) as u8),
                );
                pixels.push(alpha);
            }
        }
        let mut png = Vec::new();
        RgbaImage::from_vec(size[0].into(), size[1].into(), pixels)
            .unwrap()
            .write_with_encoder(PngEncoder::new(&mut png))
            .map_err(|error| error.to_string())?;
        Ok(png)
    }
}

/// Converts pixels to sRGB, leaving them alone when the profile is unusable.
fn apply_profile(pixels: &mut RgbaImage, profile: &[u8]) {
    let transform = ColorProfile::new_from_slice(profile).and_then(|profile| {
        // The decoder already converted CMYK and gray pixels, so their profiles no longer apply.
        if profile.color_space != DataColorSpace::Rgb {
            return Err(CmsError::UnsupportedProfileConnection);
        }
        profile.create_transform_8bit(
            Layout::Rgba,
            &ColorProfile::new_srgb(),
            Layout::Rgba,
            TransformOptions::default(),
        )
    });
    let row = pixels.width() as usize * BYTES_PER_PIXEL as usize;
    let mut source = vec![0; row];
    let result = transform.and_then(|transform| {
        pixels.chunks_exact_mut(row).try_for_each(|pixels| {
            source.copy_from_slice(pixels);
            transform.transform(&source, pixels)
        })
    });
    if let Err(error) = result {
        log::warn!("ignored the image's color profile: {error}");
    }
}

fn padded_row(width: u16) -> u32 {
    (u32::from(width) * BYTES_PER_PIXEL).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

fn readback_size([width, height]: [u16; 2]) -> u64 {
    u64::from(padded_row(width)) * u64::from(height)
}
