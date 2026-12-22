//! Editing an image file on a temporary canvas.

use std::fs::File;
use std::io::{ErrorKind, PipeWriter, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::FallocateFlags;

use super::output::Output;
use super::{Mode, State};
use crate::OutputId;
use crate::draw::Point;
use crate::render::Image;

// Long enough for the compositor to report the pointer over a new overlay.
const POINTER_TIMEOUT: Duration = Duration::from_millis(100);

enum Destination {
    /// Save a copy beside this original.
    Beside(PathBuf),
    /// Replace the client's temporary file, then signal that it is ready. A client that stopped
    /// has no signal.
    Client {
        file: File,
        signal: Option<PipeWriter>,
    },
}

pub(super) struct EditedImage {
    destination: Destination,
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
    /// Opens the image in the first descriptor. Without a path, the result goes back to it and
    /// the second descriptor is the pipe that the client waits on.
    pub(crate) fn edit_image(
        &mut self,
        path: Option<PathBuf>,
        fds: Vec<OwnedFd>,
    ) -> Result<(), String> {
        if self.image.is_some() {
            return Err("an image is already open".into());
        }
        let gpu = self.gpu.as_ref().ok_or("the overlay is not ready")?;
        let mut fds = fds.into_iter();
        let mut file = File::from(fds.next().ok_or("missing image")?);
        let texture = gpu.load_image(&mut file)?;
        let destination = match path {
            Some(path) => Destination::Beside(path),
            None => Destination::Client {
                file,
                signal: Some(fds.next().ok_or("missing completion pipe")?.into()),
            },
        };
        // Entering from inactive selects the output under the pointer again.
        self.set_mode(Mode::Inactive);
        self.set_mode(Mode::Image);
        // The pointer only matters when there is a choice of outputs.
        let wait = POINTER_TIMEOUT * u32::from(self.wayland.outputs.len() > 1);
        self.image = Some(EditedImage {
            destination,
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
        let Some(image) = &mut self.image else {
            return true;
        };
        let result = match image.scale {
            Some(scale) if self.draw.has_image_annotations() => self
                .wayland
                .outputs
                .values_mut()
                .find_map(|output| output.wgpu.as_mut())
                .ok_or_else(|| "no output is available".into())
                .and_then(|wgpu| self.draw.export_image(wgpu, &image.texture, scale))
                .map(Some),
            // An image that was never shown has no annotations either.
            _ => Ok(None),
        }
        .and_then(|png| {
            image
                .destination
                .finish(png.as_deref())
                .map_err(|error| error.to_string())
        });
        match result {
            Ok(()) => self.image = None,
            Err(error) => {
                log::error!("could not save the edited image: {error}");
                self.show_image_error(format!("Could not save: {error}"));
            }
        }
        self.image.is_none()
    }

    fn show_image_error(&mut self, error: String) {
        let Some(image) = &self.image else {
            return;
        };
        let (size, scale) = (image.texture.size(), image.scale.unwrap_or_default());
        let [x, y] = [0, 1].map(|axis| (f64::from(size[axis]) * scale[axis] / 2.0) as f32);
        self.draw.show_error(error, Point::new(x, y));
        self.refresh_cursor();
        self.request_render();
    }

    /// The pipe whose client waits for the edited image.
    pub(crate) fn image_client(&self) -> Option<BorrowedFd<'_>> {
        match &self.image.as_ref()?.destination {
            Destination::Client { signal, .. } => signal.as_ref().map(AsFd::as_fd),
            Destination::Beside(_) => None,
        }
    }

    /// Closes an image whose client stopped, or warns when that would lose annotations.
    pub(crate) fn image_client_gone(&mut self) {
        let Some(EditedImage {
            destination: Destination::Client { signal, .. },
            ..
        }) = &mut self.image
        else {
            return;
        };
        *signal = None;
        if self.draw.has_image_annotations() {
            log::warn!("the command waiting for the edited image stopped");
            self.show_image_error("Cannot save: the command waiting for this image stopped".into());
        } else {
            self.set_mode(Mode::Inactive);
        }
    }
}

impl Destination {
    /// Delivers the annotated image, or `None` when it has no annotations.
    fn finish(&mut self, png: Option<&[u8]>) -> std::io::Result<()> {
        match self {
            Self::Beside(original) => {
                if let Some(png) = png {
                    let path = write_copy(original, png)?;
                    log::info!("saved {}", path.display());
                }
            }
            Self::Client { file, signal } => {
                // Without annotations the file still holds the original.
                let Some(signal) = signal else {
                    return Ok(());
                };
                if let Some(png) = png {
                    let size = png.len() as u64;
                    // Reserving the space first keeps the original intact when there is too little.
                    rustix::fs::fallocate(&file, FallocateFlags::KEEP_SIZE, 0, size)?;
                    file.write_all_at(png, 0)?;
                    file.set_len(size)?;
                }
                // Staying open cannot help once the client is gone.
                if let Err(error) = signal.write_all(&[0]) {
                    log::warn!("the edited image was not collected: {error}");
                }
            }
        }
        Ok(())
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
