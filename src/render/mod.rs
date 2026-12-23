mod geometry;
mod gpu;
mod image;
pub(crate) use gpu::GpuContext;
pub(crate) use image::Image;
mod picker;
mod text;

use crate::draw::Shadow;
use crate::text::TextSpec;
use geometry::DrawCommand;
pub(crate) use geometry::{Contour, Geometry, LocalGeometry};
use peniko::Style as Paint;
pub(crate) use text::contrasting_color;

use kurbo::Affine;
use picker::PickerState;
use std::borrow::Cow;
use text::TextState;
use vello_common::{TextureId, geometry::RectU16};

// The picker owns texture 0 and color glyph bitmaps follow these.
const ANNOTATION_CACHE_TEXTURE: TextureId = TextureId(1);
const IMAGE_TEXTURE: TextureId = TextureId(2);

pub(crate) struct Viewport {
    pub origin: [f32; 2],
    pub scale: [f64; 2],
    pub background: Option<crate::Rgba>,
    /// The edited image, placed at the canvas origin, and its scale in logical pixels.
    pub image: Option<(Image, [f64; 2])>,
    pub cursor_shadow: bool,
    pub interactive: bool,
    // Identifies the committed items so unchanged frames reuse their rendering.
    pub revision: Option<u64>,
}

/// Annotations carry their offset or opacity and shadow.
pub(crate) enum SceneItem<'a> {
    Geometry(Cow<'a, Geometry>, [f32; 2], f32, Shadow),
    Text(TextSpec<'a>, f32, Shadow),
    /// Traces the next item beneath it, so later annotations cover both.
    Contour(&'a Contour),
    Feedback(TextSpec<'a>),
}

impl SceneItem<'_> {
    fn shadow(&self) -> Option<Shadow> {
        match self {
            Self::Geometry(.., shadow) | Self::Text(.., shadow) => Some(*shadow),
            Self::Contour(_) | Self::Feedback(_) => None,
        }
    }
}

pub(crate) struct Previews<'a> {
    pub annotations: &'a [Geometry],
    pub annotation_shadow: Shadow,
    pub contours: &'a [Contour],
    pub decorations: &'a [Geometry],
    pub cursor: Option<Geometry>,
}

pub(crate) struct WgpuState {
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    output_size: [u32; 2],
    can_shrink: bool,
    device: wgpu::Device,
    queue: wgpu::Queue,
    main_renderer: vello_hybrid::Renderer,
    main_resources: vello_hybrid::Resources,
    main_scene: vello_hybrid::Scene,
    // Built on first use to avoid compiling a second pipeline per output.
    picker: Option<PickerState>,
    annotation_cache: Option<(AnnotationKey, wgpu::TextureView)>,
    text: TextState,
    // Textures the main scene samples: the picker target, annotation cache, edited image and
    // color glyph bitmaps.
    texture_bindings: vello_hybrid::TextureBindings,
}

// Revision, target size, and origin and scale bits.
type AnnotationKey = (u64, [u16; 2], [u32; 2], [u64; 2]);

impl WgpuState {
    pub(crate) fn size(&self) -> [u32; 2] {
        self.output_size
    }

    pub(crate) fn new(
        gpu: &GpuContext,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        can_shrink: bool,
    ) -> Result<Self, String> {
        checked_target_size(&gpu.device, [width, height], "annotation")?;
        let output_size = [width, height];
        let [width, height] = if can_shrink { [1, 1] } else { output_size };
        let capabilities = surface.get_capabilities(&gpu.adapter);
        use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm, Rgba8UnormSrgb};
        // Wayland blends encoded colors. Avoid sRGB targets (which encode RGB after
        // Vello premultiplies edge coverage) and 2-bit alpha formats like Rgb10a2Unorm.
        let format = capabilities
            .formats
            .iter()
            .copied()
            .min_by_key(|format| match format {
                Bgra8Unorm | Rgba8Unorm => 0,
                Bgra8UnormSrgb | Rgba8UnormSrgb => 1,
                _ => 2,
            })
            .ok_or("GPU adapter does not support the Wayland surface")?;
        // Vello writes premultiplied alpha. Wayland composites inherited alpha as premultiplied.
        let alpha_mode = [
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::Inherit,
        ]
        .into_iter()
        .find(|mode| capabilities.alpha_modes.contains(mode))
        .ok_or("GPU surface does not support transparency")?;
        let device = gpu.device.clone();
        let queue = gpu.queue.clone();
        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            // Wayland frame callbacks pace redraws, so Mailbox only avoids blocking on a busy output.
            present_mode: if capabilities
                .present_modes
                .contains(&wgpu::PresentMode::Mailbox)
            {
                wgpu::PresentMode::Mailbox
            } else {
                wgpu::PresentMode::Fifo
            },
            desired_maximum_frame_latency: 1,
            alpha_mode,
            view_formats: vec![],
        };
        log::debug!("surface configuration: {surface_config:?}");
        surface.configure(&device, &surface_config);

        let (main_renderer, main_resources) = create_renderer(&device, format);

        Ok(Self {
            surface,
            surface_config,
            output_size,
            can_shrink,
            device,
            queue,
            main_renderer,
            main_resources,
            main_scene: vello_hybrid::Scene::new(1, 1),
            picker: None,
            annotation_cache: None,
            text: TextState::default(),
            texture_bindings: vello_hybrid::TextureBindings::new(),
        })
    }

    // A new Wayland overlay on the same output can reuse the renderer and its caches.
    pub(crate) fn replace_surface(&mut self, surface: wgpu::Surface<'static>) {
        surface.configure(&self.device, &self.surface_config);
        self.surface = surface;
    }

    pub(crate) fn hide_annotations(&self) -> Result<Option<wgpu::SurfaceTexture>, String> {
        let Some(frame) = self.acquire_frame()? else {
            return Ok(None);
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let view = frame.texture.create_view(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("hide annotations for capture"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        self.queue.submit(Some(encoder.finish()));
        Ok(Some(frame))
    }

    pub(crate) fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        if width == 0 || height == 0 || [width, height] == self.output_size {
            return Ok(());
        }
        checked_target_size(&self.device, [width, height], "annotation")?;
        self.output_size = [width, height];
        Ok(())
    }

    fn resize_surface(&mut self, [width, height]: [u32; 2]) {
        if width == self.surface_config.width && height == self.surface_config.height {
            return;
        }
        self.surface_config.width = width;
        self.surface_config.height = height;
        log::debug!("resizing surface to {width}x{height}");
        self.surface.configure(&self.device, &self.surface_config);
    }

    fn acquire_frame(&self) -> Result<Option<wgpu::SurfaceTexture>, String> {
        log::trace!("acquiring surface frame");
        let mut status = self.surface.get_current_texture();
        if matches!(
            status,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost
        ) {
            log::debug!("reconfiguring surface after acquisition: {status:?}");
            self.surface.configure(&self.device, &self.surface_config);
            status = self.surface.get_current_texture();
        }
        let output = match status {
            wgpu::CurrentSurfaceTexture::Success(output)
            | wgpu::CurrentSurfaceTexture::Suboptimal(output) => output,
            status @ (wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Outdated
            | wgpu::CurrentSurfaceTexture::Lost) => {
                log::trace!("surface acquisition deferred: {status:?}");
                return Ok(None);
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("surface acquisition validation error".into());
            }
        };
        log::trace!("surface frame acquired");
        Ok(Some(output))
    }

    pub(crate) fn render(
        &mut self,
        items: &[SceneItem<'_>],
        previews: Previews<'_>,
        picker: Option<&LocalGeometry<'_>>,
        viewport: Viewport,
        before_present: impl FnOnce(),
    ) -> Result<bool, String> {
        let Viewport {
            origin: viewport_origin,
            scale,
            background,
            ref image,
            cursor_shadow,
            interactive,
            revision,
        } = viewport;
        let empty = items.is_empty()
            && previews.annotations.is_empty()
            && previews.contours.is_empty()
            && previews.decorations.is_empty()
            && previews.cursor.is_none()
            && picker.is_none()
            && background.is_none();
        // Keep pipelines warm while releasing full-output swapchain and depth buffers. Interactive
        // outputs keep their size because reconfiguring waits for the device to go idle.
        self.resize_surface(if empty && !interactive && self.can_shrink {
            [1, 1]
        } else {
            self.output_size
        });
        // Creation and resize validate these dimensions.
        let size = [
            self.surface_config.width as u16,
            self.surface_config.height as u16,
        ];
        // Caching spares unchanged annotations their shadow filters.
        let cacheable = interactive
            && items
                .iter()
                .any(|item| item.shadow().is_some_and(|shadow| shadow != Shadow::None));
        if !cacheable && self.annotation_cache.take().is_some() {
            self.texture_bindings.remove(ANNOTATION_CACHE_TEXTURE);
        }
        let cache_key = revision.filter(|_| cacheable).map(|revision| {
            let (origin, scale) = (viewport_origin.map(f32::to_bits), scale.map(f64::to_bits));
            (revision, size, origin, scale)
        });
        let Some(output) = self.acquire_frame()? else {
            return Ok(false);
        };

        let scene_transform = Affine::scale_non_uniform(scale[0], scale[1])
            * Affine::translate((
                -f64::from(viewport_origin[0]),
                -f64::from(viewport_origin[1]),
            ));
        let cached = self.annotation_cache.as_ref().map(|(key, _)| *key);
        let cache_rebuilt = cache_key.is_some() && cached != cache_key;
        if let Some(key) = cache_key.filter(|_| cache_rebuilt) {
            let view = match self.annotation_cache.take() {
                Some((old, view)) if old.1 == size => view,
                _ => {
                    let format = self.surface_config.format;
                    let view = sampled_target(&self.device, "annotation cache", format, size);
                    self.texture_bindings
                        .insert(ANNOTATION_CACHE_TEXTURE, view.clone());
                    view
                }
            };
            self.render_scene(size, &view, |this, _, shadows| {
                this.main_scene.set_transform(scene_transform);
                this.append_annotations(items, &[], Shadow::None, scene_transform, shadows);
                Ok(())
            })?;
            self.annotation_cache = Some((key, view));
        }
        if empty {
            // Reset keeps the recorder's peak allocations. Empty frames can release
            // that CPU storage while retaining the GPU device and pipelines.
            self.main_scene = vello_hybrid::Scene::new(size[0], size[1]);
        }
        self.bind_image(image.as_ref().map(|(image, _)| image));
        let swapchain_view = output.texture.create_view(&Default::default());
        self.render_scene(size, &swapchain_view, |this, encoder, shadows| {
            let is_srgb = this.surface_config.format.is_srgb();
            let scene = &mut this.main_scene;
            if let Some(color) = background {
                let [width, height] = size.map(f64::from);
                scene.set_paint(vello_color(color, is_srgb));
                scene.fill_rect(&kurbo::Rect::new(0.0, 0.0, width, height));
            }
            if let Some((image, image_scale)) = image {
                let pixel_scale = [0, 1].map(|axis| image_scale[axis] * scale[axis]);
                let quality = if pixel_scale.iter().all(|scale| (scale - 1.0).abs() < 1e-6) {
                    peniko::ImageQuality::Low
                } else {
                    peniko::ImageQuality::Medium
                };
                let transform =
                    scene_transform * Affine::scale_non_uniform(image_scale[0], image_scale[1]);
                draw_texture(scene, IMAGE_TEXTURE, quality, image.size(), transform);
            }
            // Cached ink already carries its shadows, so grouped previews draw their shadow
            // beneath it and only separate shadows above it.
            let (committed, preview_shadow) = if cache_key.is_some() {
                let grouped = previews.annotation_shadow == Shadow::Grouped;
                if shadows && grouped && !previews.annotations.is_empty() {
                    scene.set_transform(scene_transform);
                    scene.push_filter_layer(shadow_filter(2.0, true));
                    for geometry in previews.annotations {
                        replay_geometry(scene, geometry, is_srgb);
                    }
                    scene.pop_layer();
                    scene.set_transform(Affine::IDENTITY);
                }
                let quality = peniko::ImageQuality::Low;
                let cache = ANNOTATION_CACHE_TEXTURE;
                draw_texture(scene, cache, quality, size, Affine::IDENTITY);
                let shadow = if grouped {
                    Shadow::None
                } else {
                    previews.annotation_shadow
                };
                (&[][..], shadow)
            } else {
                (items, previews.annotation_shadow)
            };
            scene.set_transform(scene_transform);
            this.append_annotations(
                committed,
                previews.annotations,
                preview_shadow,
                scene_transform,
                shadows,
            );
            let scene = &mut this.main_scene;
            for contour in previews.contours {
                append_contour(scene, contour, is_srgb);
                if contour.cover {
                    replay_geometry(scene, &contour.ink, is_srgb);
                }
            }
            for geometry in previews.decorations {
                replay_geometry(scene, geometry, is_srgb);
            }
            if let Some(cursor) = &previews.cursor {
                let shadow = shadows && cursor_shadow;
                if shadow {
                    let bounds = cursor.bounds().unwrap_or_default();
                    let radius =
                        (bounds.width().min(bounds.height()) as f32 * 0.2).clamp(0.25, 2.0);
                    scene.push_filter_layer(shadow_filter(radius, false));
                }
                replay_geometry(scene, cursor, is_srgb);
                if shadow {
                    scene.pop_layer();
                }
            }

            if let Some(picker) = picker {
                let picker_state = this.picker.get_or_insert_with(|| {
                    PickerState::new(&this.device, this.surface_config.format)
                });
                picker_state.prepare(
                    &this.device,
                    &mut this.main_scene,
                    &mut this.texture_bindings,
                    &this.surface_config,
                    picker,
                    &viewport,
                )?;
                picker_state.render(&this.device, &this.queue, encoder)?;
            } else {
                this.release_picker();
            }

            this.main_scene.set_transform(scene_transform);
            let (text, mut target) = this.text_target();
            for item in items {
                if let SceneItem::Feedback(spec) = item {
                    spec.append_to_scene(&mut target, text);
                }
            }
            if cache_key.is_none() || cache_rebuilt {
                text.finish_frame(&mut target);
            }
            Ok(())
        })?;
        before_present();
        log::trace!("presenting annotation frame");
        output.present();
        log::trace!("annotation frame presented");
        Ok(true)
    }

    // Builds the main scene into `view` and submits it, retrying without shadows when filter
    // padding exceeds the hardware limit.
    fn render_scene(
        &mut self,
        [width, height]: [u16; 2],
        view: &wgpu::TextureView,
        mut build: impl FnMut(&mut Self, &mut wgpu::CommandEncoder, bool) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut shadows = true;
        loop {
            self.main_scene.reset_and_resize(width, height);
            let mut encoder = self.device.create_command_encoder(&Default::default());
            build(self, &mut encoder, shadows)?;
            let size = vello_hybrid::RenderSize {
                width: width.into(),
                height: height.into(),
            };
            match self.main_renderer.render(
                &self.main_scene,
                &mut self.main_resources,
                &self.device,
                &self.queue,
                &mut encoder,
                &size,
                view,
                &self.texture_bindings,
            ) {
                Ok(()) => {
                    log::trace!("submitting annotation frame");
                    self.queue.submit(Some(encoder.finish()));
                    return Ok(());
                }
                Err(vello_hybrid::RenderError::IntermediateTexture(
                    error @ vello_hybrid::IntermediateTextureError::TooLarge { .. },
                )) if shadows => {
                    log::debug!("rendering without shadows for this frame: {error}");
                    shadows = false;
                }
                Err(error) => return Err(format!("Vello annotation render failed: {error}")),
            }
        }
    }

    fn text_target(&mut self) -> (&mut TextState, text::TextTarget<'_>) {
        let target = text::TextTarget {
            scene: &mut self.main_scene,
            resources: &mut self.main_resources,
            texture_bindings: &mut self.texture_bindings,
            device: &self.device,
            queue: &self.queue,
            is_srgb: self.surface_config.format.is_srgb(),
        };
        (&mut self.text, target)
    }

    // Appends committed items and live previews. Grouped annotations share one shadow beneath
    // all of them, while separate ones cast theirs over annotations below. `shadows` false
    // disables both.
    fn append_annotations<'a>(
        &mut self,
        items: &[SceneItem<'a>],
        previews: &'a [Geometry],
        preview_shadow: Shadow,
        scene_transform: Affine,
        shadows: bool,
    ) {
        let previews: Vec<_> = previews
            .iter()
            .map(|geometry| {
                SceneItem::Geometry(Cow::Borrowed(geometry), [0.0; 2], 1.0, preview_shadow)
            })
            .collect();
        let all = || items.iter().chain(&previews);
        let shadow = |item: &SceneItem<'_>| item.shadow().filter(|_| shadows);
        let has_grouped = all().any(|item| shadow(item) == Some(Shadow::Grouped));
        let all_grouped = has_grouped
            && !all().any(|item| matches!(shadow(item), Some(Shadow::Separate | Shadow::None)));
        let (text, mut target) = self.text_target();
        if has_grouped {
            target
                .scene
                .push_filter_layer(shadow_filter(2.0, !all_grouped));
        }
        // Unless every annotation is grouped, the group casts its shadow in a pass beneath all.
        if has_grouped && !all_grouped {
            for item in all().filter(|item| shadow(item) == Some(Shadow::Grouped)) {
                append_item(&mut target, text, &mut None, item, scene_transform, false);
            }
            target.scene.pop_layer();
        }
        let mut contour = None;
        for item in all() {
            let separate = shadow(item) == Some(Shadow::Separate);
            append_item(
                &mut target,
                text,
                &mut contour,
                item,
                scene_transform,
                separate,
            );
        }
        if all_grouped {
            target.scene.pop_layer();
        }
    }

    pub(crate) fn release_picker(&mut self) {
        if let Some(picker) = &mut self.picker {
            picker.release(&mut self.texture_bindings);
        }
    }
}

// Appends an annotation, tracing it with a preceding contour item.
fn append_item<'a>(
    target: &mut text::TextTarget<'_>,
    text: &mut TextState,
    contour: &mut Option<&'a Contour>,
    item: &SceneItem<'a>,
    scene_transform: Affine,
    shadow: bool,
) {
    if let SceneItem::Contour(next) = item {
        *contour = Some(*next);
    }
    let (SceneItem::Geometry(_, _, opacity, _) | SceneItem::Text(_, opacity, _)) = item else {
        return;
    };
    let layer = annotation_layer(target.scene, *opacity, shadow);
    // Inside the annotation's layer so its own shadow does not cover the contour.
    if let Some(contour) = contour.take() {
        append_contour(target.scene, contour, target.is_srgb);
    }
    match item {
        SceneItem::Geometry(geometry, [0.0, 0.0], ..) => {
            replay_geometry(target.scene, geometry, target.is_srgb);
        }
        SceneItem::Geometry(geometry, [x, y], ..) => {
            let offset = Affine::translate((f64::from(*x), f64::from(*y)));
            target.scene.set_transform(scene_transform * offset);
            replay_geometry(target.scene, geometry, target.is_srgb);
            target.scene.set_transform(scene_transform);
        }
        SceneItem::Text(spec, ..) => spec.append_to_scene(target, text),
        SceneItem::Contour(_) | SceneItem::Feedback(_) => {}
    }
    if layer {
        target.scene.pop_layer();
    }
}

// Draws the contour shape, cutting translucent ink out of it. Covering ink is drawn by the caller.
fn append_contour(scene: &mut vello_hybrid::Scene, contour: &Contour, is_srgb: bool) {
    if !contour.cover {
        scene.push_opacity_layer(1.0);
    }
    replay_geometry(scene, &contour.shape, is_srgb);
    if !contour.cover {
        scene.push_blend_layer(peniko::Compose::DestOut.into());
        replay_geometry(scene, &contour.ink, is_srgb);
        scene.pop_layer();
        scene.pop_layer();
    }
}

fn annotation_layer(scene: &mut vello_hybrid::Scene, opacity: f32, shadow: bool) -> bool {
    if !shadow && opacity == 1.0 {
        return false;
    }
    let filter = shadow.then(|| shadow_filter(2.0, false));
    scene.push_layer(None, None, Some(opacity), None, filter);
    true
}

fn shadow_filter(radius: f32, only: bool) -> vello_common::filter_effects::Filter {
    use vello_common::filter_effects::{EdgeMode, Filter, FilterPrimitive};

    let color = peniko::Color::new([0.0, 0.0, 0.0, 0.5]);
    Filter::from_primitive(if only {
        FilterPrimitive::DropShadowOnly {
            dx: 0.0,
            dy: radius,
            std_deviation: radius,
            color,
            edge_mode: EdgeMode::None,
        }
    } else {
        FilterPrimitive::DropShadow {
            dx: 0.0,
            dy: radius,
            std_deviation: radius,
            color,
            edge_mode: EdgeMode::None,
        }
    })
}

fn create_renderer(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> (vello_hybrid::Renderer, vello_hybrid::Resources) {
    let target_config = vello_hybrid::RenderTargetConfig {
        format,
        width: 1,
        height: 1,
    };
    let mut main_settings = vello_hybrid::RenderSettings::default();
    // The glyph cache is the main scene's only atlas user; 1024px avoids a 64 MiB first-use allocation.
    main_settings.memory_settings.image_atlas_config.atlas_size = (1024, 1024);
    // A grouped shadow can span the entire output, including after a resize.
    let texture_limit = device
        .limits()
        .max_texture_dimension_2d
        .min(u16::MAX.into()) as u16;
    main_settings.memory_settings.layers_config.max_texture_size =
        vello_hybrid::SizeU16::new(texture_limit);
    vello_hybrid::Renderer::new_with(device, &target_config, main_settings)
}

fn checked_target_size(
    device: &wgpu::Device,
    size: [u32; 2],
    label: &str,
) -> Result<[u16; 2], String> {
    let limit = device
        .limits()
        .max_texture_dimension_2d
        .min(u32::from(u16::MAX));
    if size
        .iter()
        .any(|dimension| *dimension == 0 || *dimension > limit)
    {
        return Err(format!(
            "{label} target {}x{} must have dimensions in 1..={limit}",
            size[0], size[1]
        ));
    }
    Ok([size[0] as u16, size[1] as u16])
}

fn texture_descriptor(
    label: &str,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
    [width, height]: [u16; 2],
) -> wgpu::TextureDescriptor<'_> {
    wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: width.into(),
            height: height.into(),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    }
}

// An offscreen target that the main scene samples as a texture.
fn sampled_target(
    device: &wgpu::Device,
    label: &str,
    format: wgpu::TextureFormat,
    size: [u16; 2],
) -> wgpu::TextureView {
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    let texture = device.create_texture(&texture_descriptor(label, format, usage, size));
    texture.create_view(&Default::default())
}

fn draw_texture(
    scene: &mut vello_hybrid::Scene,
    texture: TextureId,
    quality: peniko::ImageQuality,
    [width, height]: [u16; 2],
    transform: Affine,
) {
    let source_region = RectU16::new(0, 0, width, height);
    let rect = vello_hybrid::SampleRect {
        source_region,
        transform,
    };
    scene.draw_texture_rects(texture, quality, [rect]);
}

fn replay_geometry(scene: &mut vello_hybrid::Scene, geometry: &Geometry, is_srgb: bool) {
    for DrawCommand { path, paint, color } in &geometry.commands {
        scene.set_paint(vello_color(*color, is_srgb));
        match paint {
            Paint::Fill(rule) => {
                scene.set_fill_rule(*rule);
                scene.fill_path(path);
            }
            Paint::Stroke(stroke) => {
                scene.set_stroke(stroke.clone());
                scene.stroke_path(path);
            }
        }
    }
}

fn srgb_to_linear(rgb: [f32; 3]) -> [f32; 3] {
    <color::Srgb as color::ColorSpace>::to_linear_srgb(rgb)
}

fn vello_color([red, green, blue, alpha]: [f32; 4], is_srgb: bool) -> peniko::Color {
    let [red, green, blue] = if is_srgb {
        srgb_to_linear([red, green, blue])
    } else {
        [red, green, blue]
    };
    peniko::Color::new([red, green, blue, alpha])
}
