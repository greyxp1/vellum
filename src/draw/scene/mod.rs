//! Annotation data, cached geometry and hit testing.

mod shapes;

pub(super) use shapes::{
    append_rounded_polygon, bounds_for, element_text_spec, geometry, local_bounds,
    pixel_aligned_point, pixel_aligned_points, rectangle_radius, rendered_segment_endpoints,
    rounded_corner, rounded_tip, text_spec,
};
use shapes::{pixel_aligned_segment, shape};

use crate::WorkspaceId;
use crate::render::Geometry;
pub(crate) use crate::tool::Shadow;
use peniko::Fill;
use std::borrow::Cow;
use std::sync::Arc;
use std::time::Instant;

use crate::config::{ErasePace, PenEffect, PresentationSettings};

pub type ElementId = u64;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub(crate) fn distance_squared(self, other: Self) -> f32 {
        (self.x - other.x).powi(2) + (self.y - other.y).powi(2)
    }

    pub(super) fn length(self) -> f32 {
        self.x.hypot(self.y)
    }

    pub(super) fn midpoint(self, other: Self) -> Self {
        (self + other) * 0.5
    }

    /// Turns the point clockwise by `angle` radians around `pivot`.
    pub(in crate::draw) fn rotated(self, angle: f32, pivot: Self) -> Self {
        if angle == 0.0 {
            return self;
        }
        let (sin, cos) = angle.sin_cos();
        let offset = self - pivot;
        pivot
            + Self::new(
                offset.x * cos - offset.y * sin,
                offset.x * sin + offset.y * cos,
            )
    }

    pub(crate) fn segment_distance_squared(self, start: Self, end: Self) -> f32 {
        let delta = end - start;
        let length_squared = delta.distance_squared(Self::default());
        if length_squared <= f32::EPSILON {
            return self.distance_squared(start);
        }
        let offset = self - start;
        let fraction = ((offset.x * delta.x + offset.y * delta.y) / length_squared).clamp(0.0, 1.0);
        self.distance_squared(start + delta * fraction)
    }
}

impl std::ops::Sub for Point {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self::Output {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl std::ops::Add for Point {
    type Output = Self;

    fn add(self, rhs: Self) -> Self::Output {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl std::ops::Mul<f32> for Point {
    type Output = Self;

    fn mul(self, rhs: f32) -> Self::Output {
        Self::new(self.x * rhs, self.y * rhs)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Bounds {
    pub min: Point,
    pub max: Point,
}

impl Bounds {
    pub(super) fn from_points(points: impl IntoIterator<Item = Point>) -> Self {
        let mut points = points.into_iter();
        let Some(first) = points.next() else {
            return Self::default();
        };
        let mut bounds = Self {
            min: first,
            max: first,
        };
        for point in points {
            bounds.min.x = bounds.min.x.min(point.x);
            bounds.min.y = bounds.min.y.min(point.y);
            bounds.max.x = bounds.max.x.max(point.x);
            bounds.max.y = bounds.max.y.max(point.y);
        }
        bounds
    }

    pub(super) fn expanded(self, amount: f32) -> Self {
        Self {
            min: Point::new(self.min.x - amount, self.min.y - amount),
            max: Point::new(self.max.x + amount, self.max.y + amount),
        }
    }

    pub(super) fn translated(self, offset: Point) -> Self {
        Self {
            min: self.min + offset,
            max: self.max + offset,
        }
    }

    pub(super) fn union(self, other: Self) -> Self {
        Self::from_points([self.min, self.max, other.min, other.max])
    }

    pub fn contains(self, point: Point) -> bool {
        point.x >= self.min.x
            && point.x <= self.max.x
            && point.y >= self.min.y
            && point.y <= self.max.y
    }

    pub(super) fn intersects(self, other: Self) -> bool {
        self.min.x <= other.max.x
            && self.max.x >= other.min.x
            && self.min.y <= other.max.y
            && self.max.y >= other.min.y
    }
}

impl From<Bounds> for kurbo::Rect {
    fn from(bounds: Bounds) -> Self {
        Self::from_points(kurbo_point(bounds.min), kurbo_point(bounds.max))
    }
}

impl From<kurbo::Rect> for Bounds {
    fn from(rect: kurbo::Rect) -> Self {
        Self {
            min: Point::new(rect.x0 as f32, rect.y0 as f32),
            max: Point::new(rect.x1 as f32, rect.y1 as f32),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub size: f32,
    pub color: crate::Rgba,
    pub roundness: f32,
    pub filled: bool,
    pub shadow: Shadow,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ElementKind {
    Freehand {
        points: Vec<Point>,
        timing: Vec<(f32, f32)>,
    },
    Segment {
        points: [Point; 2],
        arrow: bool,
    },
    Triangle {
        vertices: [Point; 3],
    },
    /// Rotations are clockwise radians around the pivot `rotation` returns.
    Rectangle {
        min: Point,
        max: Point,
        rotation: f32,
    },
    Ellipse {
        center: Point,
        radii: Point,
        rotation: f32,
    },
    Text {
        origin: Point,
        text: crate::text::Text,
        scale: [f32; 2],
        rotation: f32,
    },
}

impl ElementKind {
    pub(in crate::draw) fn prepare(&mut self, style: Style) {
        if let Self::Text { text, .. } = self {
            text.set_size(style.size);
        }
    }

    /// Builds an unrotated rectangle or the ellipse inscribed in it.
    pub(in crate::draw) fn boxed(ellipse: bool, min: Point, max: Point) -> Self {
        if ellipse {
            Self::Ellipse {
                center: min.midpoint(max),
                radii: (max - min) * 0.5,
                rotation: 0.0,
            }
        } else {
            Self::Rectangle {
                min,
                max,
                rotation: 0.0,
            }
        }
    }

    /// Returns the unrotated box of a rectangle or ellipse.
    pub(in crate::draw) fn corners(&self) -> Option<(Point, Point)> {
        match *self {
            Self::Rectangle { min, max, .. } => Some((min, max)),
            Self::Ellipse { center, radii, .. } => Some((center - radii, center + radii)),
            _ => None,
        }
    }

    /// The rotation and the point it turns around. Text turns around its origin so typing and
    /// font size changes keep its first line in place.
    pub(in crate::draw) fn rotation(&self) -> (f32, Point) {
        match *self {
            Self::Rectangle { min, max, rotation } => (rotation, min.midpoint(max)),
            Self::Ellipse {
                center, rotation, ..
            } => (rotation, center),
            Self::Text {
                origin, rotation, ..
            } => (rotation, origin),
            _ => (0.0, Point::default()),
        }
    }

    fn rotation_mut(&mut self) -> Option<&mut f32> {
        match self {
            Self::Rectangle { rotation, .. }
            | Self::Ellipse { rotation, .. }
            | Self::Text { rotation, .. } => Some(rotation),
            _ => None,
        }
    }

    /// Maps the unrotated shape onto the canvas.
    pub(in crate::draw) fn transform(&self) -> kurbo::Affine {
        let (rotation, pivot) = self.rotation();
        if rotation == 0.0 {
            return kurbo::Affine::IDENTITY;
        }
        kurbo::Affine::rotate_about(f64::from(rotation), kurbo_point(pivot))
    }

    /// Maps a canvas point into the unrotated shape.
    pub(in crate::draw) fn to_local(&self, point: Point) -> Point {
        let (rotation, pivot) = self.rotation();
        point.rotated(-rotation, pivot)
    }

    /// Turns the shape around `center` until its rotation is `rotation`. Shapes without one turn
    /// their points from zero instead.
    pub(in crate::draw) fn with_rotation(&self, rotation: f32, center: Point) -> Self {
        let (current, pivot) = self.rotation();
        let mut turned = self.clone();
        if let Some(angle) = turned.rotation_mut() {
            *angle = rotation;
            let delta = pivot.rotated(rotation - current, center) - pivot;
            turned.map_points(|point| point + delta);
        } else {
            turned.map_points(|point| point.rotated(rotation, center));
        }
        turned
    }

    /// Gives a shape resized in the unrotated frame of `original` its rotation, moving it so every
    /// point resizing kept in place stays where `original` showed it.
    pub(in crate::draw) fn rotated_like(mut self, original: &Self) -> Self {
        let (rotation, pivot) = original.rotation();
        let Some(angle) = self.rotation_mut().filter(|_| rotation != 0.0) else {
            return self;
        };
        *angle = rotation;
        let resized = self.rotation().1;
        let delta = resized.rotated(rotation, pivot) - resized;
        self.map_points(|point| point + delta);
        self
    }

    /// Layout bounds exclude glyph ink overhangs, so text allows one em around them.
    pub(in crate::draw) fn ink_overhang(&self, style: Style) -> f32 {
        match self {
            Self::Text { scale, .. } => text_overhang(style, *scale),
            _ => 0.0,
        }
    }

    pub(super) fn translated(&self, delta: Point) -> Self {
        let mut translated = self.clone();
        translated.map_points(|point| point + delta);
        translated
    }

    /// Moves the points that place the shape.
    fn map_points(&mut self, map: impl Fn(Point) -> Point) {
        let points: &mut [Point] = match self {
            Self::Freehand { points, .. } => points,
            Self::Segment { points, .. } => points,
            Self::Triangle { vertices } => vertices,
            Self::Rectangle { min, max, .. } => {
                (*min, *max) = (map(*min), map(*max));
                return;
            }
            Self::Ellipse { center, .. } => std::slice::from_mut(center),
            Self::Text { origin, .. } => std::slice::from_mut(origin),
        };
        for point in points {
            *point = map(*point);
        }
    }
}

pub(in crate::draw) fn text_overhang(style: Style, [x, y]: [f32; 2]) -> f32 {
    style.size * x.abs().max(y.abs())
}

#[derive(Debug, Clone)]
pub struct Element {
    pub id: ElementId,
    /// Stacking position, unique like `id`.
    pub order: i64,
    pub preset: Arc<str>,
    pub kind: ElementKind,
    pub style: Style,
    pub bounds: Bounds,
    pub geometry: Geometry,
    pub fade_started_at: Option<std::time::Instant>,
    /// The only workspace showing the element, or `None` for all of them.
    pub workspace: Option<WorkspaceId>,
}

impl Element {
    pub(super) fn remaining(
        &self,
        now: Instant,
        settings: PresentationSettings,
        protected: bool,
    ) -> f32 {
        let Some(started) = self.fade_started_at else {
            return 1.0;
        };
        if protected {
            return 1.0;
        }
        let elapsed = now.saturating_duration_since(started);
        let duration = match &self.kind {
            ElementKind::Freehand { timing, .. } if settings.pen_effect == PenEffect::Erase => {
                match (settings.erase_duration, timing.last()) {
                    (Some(duration), _) => duration.as_secs_f32(),
                    (None, Some(&(duration, _))) => duration,
                    _ => settings.fade_duration.as_secs_f32(),
                }
            }
            _ => settings.fade_duration.as_secs_f32(),
        };
        1.0 - (elapsed.saturating_sub(settings.hold).as_secs_f32() / duration).min(1.0)
    }

    pub(super) fn presentation_geometry(
        &self,
        remaining: f32,
        settings: PresentationSettings,
    ) -> (Cow<'_, Geometry>, f32) {
        if let ElementKind::Freehand { points, timing } = &self.kind
            && settings.pen_effect == PenEffect::Erase
            && remaining < 1.0
        {
            let timing = if settings.erase_pace == ErasePace::Recorded {
                timing.as_slice()
            } else {
                &[]
            };
            return (
                Cow::Owned(super::freehand::erasing_geometry(
                    points, timing, self.style, remaining,
                )),
                1.0,
            );
        }
        (Cow::Borrowed(&self.geometry), remaining)
    }

    pub(super) fn new(
        id: ElementId,
        preset: Arc<str>,
        mut kind: ElementKind,
        style: Style,
        geometry: Option<Geometry>,
    ) -> Self {
        kind.prepare(style);
        let (bounds, geometry) = match geometry {
            Some(geometry) => (bounds_for(&kind, style), geometry),
            None => shape(&kind, style),
        };
        Self {
            id,
            order: id as i64,
            preset,
            kind,
            style,
            bounds,
            geometry,
            fade_started_at: None,
            workspace: None,
        }
    }

    pub(super) fn replace(&mut self, mut kind: ElementKind, style: Style) -> (ElementKind, Style) {
        self.restart_fade();
        kind.prepare(style);
        let same_shape = self.kind == kind
            && self.style.size == style.size
            && self.style.roundness == style.roundness
            && self.style.filled == style.filled;
        let kind = std::mem::replace(&mut self.kind, kind);
        let style = std::mem::replace(&mut self.style, style);
        if same_shape {
            self.geometry.set_color(self.style.color);
        } else {
            (self.bounds, self.geometry) = shape(&self.kind, self.style);
        }
        (kind, style)
    }

    pub(super) fn translate(&mut self, offset: Point) {
        self.kind = self.kind.translated(offset);
        (self.bounds, self.geometry) = shape(&self.kind, self.style);
    }

    pub(super) fn restart_fade(&mut self) {
        self.fade_started_at = self.fade_started_at.map(|_| std::time::Instant::now());
    }

    pub(super) fn erase_hit_test(
        &self,
        start: Point,
        end: Point,
        radius: f32,
        remaining: f32,
        settings: PresentationSettings,
    ) -> bool {
        let swept_bounds = Bounds::from_points([start, end]).expanded(radius);
        if remaining <= 0.0 || !self.bounds.intersects(swept_bounds) {
            return false;
        }
        let line = kurbo::Line::new(kurbo_point(start), kurbo_point(end));
        if let Some(outline) = self.text_outline() {
            return outline.swept_hit_test(line, f64::from(radius));
        }
        self.presentation_geometry(remaining, settings)
            .0
            .swept_hit_test(line, f64::from(radius))
    }

    /// Whether the annotation overlaps `area` at all, beyond only its bounds.
    pub(super) fn intersects(
        &self,
        area: Bounds,
        remaining: f32,
        settings: PresentationSettings,
    ) -> bool {
        if remaining <= 0.0 || !self.bounds.intersects(area) {
            return false;
        }
        match self.text_outline() {
            Some(_) if self.kind.rotation().0 == 0.0 => true,
            Some(outline) => outline.intersects_rect(area.into()),
            None => self
                .presentation_geometry(remaining, settings)
                .0
                .intersects_rect(area.into()),
        }
    }

    /// The layout box of text, turned with it.
    fn text_outline(&self) -> Option<Geometry> {
        use kurbo::Shape;
        let spec = element_text_spec(&self.kind, self.style)?;
        let path = spec.transform() * spec.bounds().to_path(0.1);
        Some(Geometry::new(path, Fill::NonZero, self.style.color))
    }

    /// The painted shape stacking overlaps compare, covering text with its box.
    pub(super) fn overlap_geometry(
        &self,
        remaining: f32,
        settings: PresentationSettings,
    ) -> Cow<'_, Geometry> {
        if let Some(spec) = element_text_spec(&self.kind, self.style) {
            return Cow::Owned(Geometry::new(
                spec.box_path(),
                Fill::NonZero,
                self.style.color,
            ));
        }
        self.presentation_geometry(remaining, settings).0
    }

    pub(super) fn hit_test(
        &self,
        point: Point,
        slop: f32,
        remaining: f32,
        settings: PresentationSettings,
    ) -> bool {
        if remaining <= 0.0 || !self.bounds.expanded(slop).contains(point) {
            return false;
        }
        let tolerance = self.style.size * 0.5 + slop;
        match &self.kind {
            ElementKind::Segment {
                points: [start, end],
                arrow: false,
            } => {
                let (start, end) = pixel_aligned_segment(*start, *end, self.style.size);
                point.segment_distance_squared(start, end) <= tolerance * tolerance
            }
            ElementKind::Freehand { .. }
            | ElementKind::Segment { arrow: true, .. }
            | ElementKind::Rectangle { .. }
            | ElementKind::Triangle { .. } => self
                .presentation_geometry(remaining, settings)
                .0
                .swept_hit_test(
                    kurbo::Line::new(kurbo_point(point), kurbo_point(point)),
                    f64::from(slop),
                ),
            ElementKind::Ellipse { center, radii, .. } => {
                let local = self.kind.to_local(point) - *center;
                (self.style.filled
                    && radii.x > 0.0
                    && radii.y > 0.0
                    && (local.x / radii.x).powi(2) + (local.y / radii.y).powi(2) <= 1.0)
                    || ellipse_distance(local, *radii) <= tolerance
            }
            ElementKind::Text { .. } => {
                local_bounds(&self.kind, self.style).contains(self.kind.to_local(point))
            }
        }
    }
}

fn ellipse_distance(point: Point, radii: Point) -> f32 {
    let (x, y, a, b) = if radii.x >= radii.y {
        (point.x.abs(), point.y.abs(), radii.x, radii.y)
    } else {
        (point.y.abs(), point.x.abs(), radii.y, radii.x)
    };
    if b <= f32::EPSILON {
        return (x - a).max(0.0).hypot(y);
    }
    let (x, y, a, b) = (f64::from(x), f64::from(y), f64::from(a), f64::from(b));
    let (a2, b2) = (a * a, b * b);
    let (nearest_x, nearest_y) = if y == 0.0 {
        let difference = a2 - b2;
        if a * x < difference {
            let nearest_x = a2 * x / difference;
            (nearest_x, b * (1.0 - (nearest_x / a).powi(2)).sqrt())
        } else {
            (a, 0.0)
        }
    } else if x == 0.0 {
        (0.0, b)
    } else {
        // The nearest point satisfies the ellipse equation with one scalar multiplier.
        // Its residual decreases monotonically above -b², so bisection stays bounded.
        let mut low = b * (y - b);
        let mut high = (a * x + b * y).max(0.0);
        for _ in 0..64 {
            let t = (low + high) * 0.5;
            let residual = (a * x / (t + a2)).powi(2) + (b * y / (t + b2)).powi(2);
            if residual > 1.0 {
                low = t;
            } else {
                high = t;
            }
        }
        let t = (low + high) * 0.5;
        (a2 * x / (t + a2), b2 * y / (t + b2))
    };
    (x - nearest_x).hypot(y - nearest_y) as f32
}

pub(super) fn kurbo_point(point: Point) -> kurbo::Point {
    kurbo::Point::new(f64::from(point.x), f64::from(point.y))
}

pub(super) fn tool_for(kind: &ElementKind) -> crate::tool::Primitive {
    use crate::tool::Primitive;

    match kind {
        ElementKind::Freehand { .. } => Primitive::Pen,
        ElementKind::Segment { arrow: true, .. } => Primitive::Arrow,
        ElementKind::Segment { arrow: false, .. } => Primitive::Line,
        ElementKind::Triangle { .. } => Primitive::Triangle,
        ElementKind::Rectangle { .. } => Primitive::Rectangle,
        ElementKind::Ellipse { .. } => Primitive::Ellipse,
        ElementKind::Text { .. } => Primitive::Text,
    }
}
