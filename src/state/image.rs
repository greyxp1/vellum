//! Editing an image file on a temporary canvas.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::output::Output;
use super::{Mode, State};
use crate::OutputId;
use crate::draw::Point;
use crate::render::Image;

// Long enough for the compositor to report the pointer over a new overlay.
const POINTER_TIMEOUT: Duration = Duration::from_millis(100);

pub(super) struct EditedImage {
    path: PathBuf,
    pub(super) texture: Image,
    /// Logical pixels per image pixel, kept once shown so annotations stay aligned.
    pub(super) scale: Option<[f64; 2]>,
    /// When to stop waiting for the pointer to select an output.
    select_at: Instant,
}

impl EditedImage {
    /// Fits the image on the output, showing at most one screen pixel per image pixel.
    pub(super) fn scale_on(&self, output: &Output) -> [f64; 2] {
        self.scale.unwrap_or_else(|| {
            let (size, available) = (self.texture.size(), output.buffer_size());
            let fit = [0, 1].map(|axis| f64::from(available[axis]) / f64::from(size[axis]));
            let fit = fit[0].min(fit[1]).min(1.0);
            output.render_scale().map(|scale| fit / scale)
        })
    }

    /// The canvas point at the output's corner that centers the image on whole screen pixels.
    pub(super) fn origin_on(&self, output: &Output) -> Point {
        let (size, available) = (self.texture.size(), output.buffer_size());
        let (scale, render_scale) = (self.scale_on(output), output.render_scale());
        let [x, y] = [0, 1].map(|axis| {
            let extent = f64::from(size[axis]) * scale[axis] * render_scale[axis];
            let margin = ((f64::from(available[axis]) - extent) / 2.0).round();
            (-margin / render_scale[axis]) as f32
        });
        Point::new(x, y)
    }
}

impl State {
    pub(crate) fn edit_image(&mut self, path: PathBuf) -> Result<(), String> {
        if self.image.is_some() {
            return Err("an image is already open".into());
        }
        let gpu = self.gpu.as_ref().ok_or("the overlay is not ready")?;
        let texture = gpu.load_image(&path)?;
        // Entering from inactive selects the output under the pointer again.
        self.set_mode(Mode::Inactive);
        self.set_mode(Mode::Image);
        // The pointer only matters when there is a choice of outputs.
        let wait = POINTER_TIMEOUT * u32::from(self.wayland.outputs.len() > 1);
        self.image = Some(EditedImage {
            path,
            texture,
            scale: None,
            select_at: Instant::now() + wait,
        });
        Ok(())
    }

    /// The output that shows the image, and when, if no pointer selects one. Compositors report
    /// no pointer while it is hidden.
    pub(super) fn image_fallback(&self) -> Option<(Instant, OutputId)> {
        let image = self.image.as_ref()?;
        let output = self.keyboard_output?;
        (self.selected_output.is_none() && self.wayland.outputs.contains_key(&output))
            .then_some((image.select_at, output))
    }

    /// Saves and closes any open image, returning whether none remains open.
    pub(super) fn close_image(&mut self) -> bool {
        // An image that was never shown has no annotations.
        let Some((image, scale)) = self.image.as_ref().and_then(|i| Some((i, i.scale?))) else {
            self.image = None;
            return true;
        };
        let result = self
            .wayland
            .outputs
            .values_mut()
            .find_map(|output| output.wgpu.as_mut())
            .ok_or_else(|| "no output is available".into())
            .and_then(|wgpu| self.draw.export_image(wgpu, &image.texture, scale))
            .and_then(|png| match png {
                Some(png) => write_copy(&image.path, &png)
                    .map(Some)
                    .map_err(|error| error.to_string()),
                None => Ok(None),
            });
        match result {
            Ok(path) => {
                if let Some(path) = path {
                    log::info!("saved {}", path.display());
                }
                self.image = None;
            }
            Err(error) => {
                log::error!("could not save the edited image: {error}");
                let size = image.texture.size();
                let [x, y] = [0, 1].map(|axis| (f64::from(size[axis]) * scale[axis] / 2.0) as f32);
                self.draw
                    .show_error(format!("Could not save: {error}"), Point::new(x, y));
                self.refresh_cursor();
                self.request_render();
            }
        }
        self.image.is_none()
    }
}

/// Writes `name-edited.png` beside the original, numbering it when that name is taken.
fn write_copy(original: &Path, png: &[u8]) -> std::io::Result<PathBuf> {
    let name = original.file_stem().unwrap_or_default().to_string_lossy();
    let mut path = original.with_file_name(format!("{name}-edited.png"));
    let mut number = 2;
    let mut file = loop {
        match File::create_new(&path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                path.set_file_name(format!("{name}-edited-{number}.png"));
                number += 1;
            }
            result => break result?,
        }
    };
    if let Err(error) = file.write_all(png) {
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}
