mod transform;

pub(super) use transform::{
    ROTATION_SNAP, constrained_box, constrained_endpoint, drag_turn, resize, resize_text,
    snap_rotation, triangle_from_drag,
};

use super::scene::{
    Bounds, Element, ElementKind, Point, kurbo_point, local_bounds, pixel_aligned_point,
    rectangle_radius, rendered_segment_endpoints, rounded_corner,
};
use crate::render::{Contour, Geometry};
use kurbo::{BezPath, ParamCurve, ParamCurveDeriv, ParamCurveNearest, Vec2};
use peniko::Fill;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};

const ENDPOINT_HIT_RADIUS: f32 = 9.0;
/// Grab distance around the drawn handle polylines.
const OUTLINE_HIT_RADIUS: f32 = 8.0;
const CONTOUR_WIDTH: f64 = 2.0;
/// Handles follow the middle of the contour.
const HANDLE_OFFSET: f64 = CONTOUR_WIDTH * 0.5;
const HANDLE_WIDTH: f64 = 4.5;
const HANDLE_BACKING_WIDTH: f64 = 7.0;
const DOT_RADIUS: f64 = 5.5;
/// Contour length a traced handle covers on each side of its center.
const HANDLE_REACH: f64 = 10.0;
const EDGE_HANDLE_LENGTH: f64 = 16.0;
/// Path distance kept between handles, including their round caps.
const HANDLE_GAP: f64 = 14.0;
const ARC_STEPS: usize = 16;
/// How far contours and handles extend past their element.
pub(super) const OUTLINE_EXTENT: f32 = DOT_RADIUS
    .max(HANDLE_OFFSET + HANDLE_BACKING_WIDTH * 0.5)
    .max(CONTOUR_WIDTH) as f32;
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const CYAN: [f32; 4] = [0.1, 0.75, 1.0, 1.0];
const HANDLE_FILL: [f32; 4] = [0.04, 0.04, 0.04, 0.9];
const MARQUEE_FILL: [f32; 4] = [0.1, 0.75, 1.0, 0.12];
const MARQUEE_BORDER: [f32; 4] = [0.1, 0.75, 1.0, 0.8];
/// Also how far the border extends past the box, with half for pixel alignment.
pub(super) const MARQUEE_WIDTH: f32 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Handle {
    Start,
    End,
    Vertex(usize),
    /// The triangle edge from vertex `i` to the next one.
    Edge(usize),
    /// A side or corner of the bounds, with -1, 0 or 1 for each axis.
    Outline(i8, i8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CursorHint {
    Crosshair,
    Grab,
    Grabbing,
    NsResize,
    EwResize,
    NwseResize,
    NeswResize,
    Text,
}

pub(super) fn cursor(handle: Handle, kind: &ElementKind) -> CursorHint {
    // Handles move along their normal, so pick the resize axis closest to it.
    let normal_angle = match handle {
        Handle::Edge(index) => {
            let ElementKind::Triangle { vertices } = kind else {
                return CursorHint::Crosshair;
            };
            let edge = vertices[(index + 1) % 3] - vertices[index];
            edge.x.atan2(-edge.y)
        }
        Handle::Outline(x, y) => f32::from(y).atan2(f32::from(x)) + kind.rotation().0,
        Handle::Start | Handle::End | Handle::Vertex(_) => {
            return CursorHint::Crosshair;
        }
    };
    match ((normal_angle / std::f32::consts::FRAC_PI_4).round() as i32).rem_euclid(4) {
        0 => CursorHint::EwResize,
        1 => CursorHint::NwseResize,
        2 => CursorHint::NsResize,
        _ => CursorHint::NeswResize,
    }
}

/// The point a rotation gesture turns `kind` around, which is the center of its bounds.
pub(super) fn rotation_center(kind: &ElementKind, bounds: Bounds) -> Point {
    match kind {
        ElementKind::Rectangle { .. } | ElementKind::Ellipse { .. } => kind.rotation().1,
        // Arrowheads would pull the bounds center off the line.
        ElementKind::Segment {
            points: [start, end],
            ..
        } => start.midpoint(*end),
        _ => bounds.min.midpoint(bounds.max),
    }
}

pub(super) fn hit_handle(element: &Element, point: Point) -> Option<Handle> {
    rendered_segment_endpoints(&element.kind, element.style)
        .into_iter()
        .flat_map(|[start, end]| [(Handle::Start, start), (Handle::End, end)])
        .map(|(handle, center)| (handle, center.distance_squared(point)))
        .filter(|(_, distance)| *distance <= ENDPOINT_HIT_RADIUS * ENDPOINT_HIT_RADIUS)
        // Handles drawn later sit on top, so they win ties.
        .reduce(|best, next| if next.1 <= best.1 { next } else { best })
        .map(|(handle, _)| handle)
        .or_else(|| traced_handle(element, point))
}

/// Matches the drawn handles, which leave the bounds corners on rounded boxes.
fn traced_handle(element: &Element, point: Point) -> Option<Handle> {
    let point = kurbo_point(point);
    let radius = f64::from(OUTLINE_HIT_RADIUS);
    traced_handles(element)
        .into_iter()
        .find(|(_, points)| {
            points.windows(2).any(|pair| {
                kurbo::Line::new(pair[0], pair[1])
                    .nearest(point, 0.0)
                    .distance_sq
                    <= radius * radius
            })
        })
        .map(|(handle, _)| handle)
}

/// Traces `ink` with a touching contour. Covering repaints `ink` over the contour, which only
/// matches the annotation where it is drawn opaque.
pub(super) fn contour(mut ink: Geometry, ink_color: [f32; 4], cover: bool) -> Contour {
    let [color, _] = chrome_colors(ink_color);
    let shape = ink.dilated(CONTOUR_WIDTH, color);
    if !cover {
        // Opaque so the cut is complete even under translucent ink.
        ink.set_color([0.0, 0.0, 0.0, 1.0]);
    }
    Contour { shape, ink, cover }
}

/// Contour and handle colors for `ink_color`, swapped on white and light gray ink that would hide
/// a white contour.
fn chrome_colors([red, green, blue, _]: [f32; 4]) -> [[f32; 4]; 2] {
    let max = red.max(green).max(blue);
    let saturation = if max > 0.0 {
        (max - red.min(green).min(blue)) / max
    } else {
        0.0
    };
    let luminance = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
    if luminance >= 0.72 && saturation < 0.25 {
        [CYAN, WHITE]
    } else {
        [WHITE, CYAN]
    }
}

pub(super) fn marquee(start: Point, end: Point) -> Geometry {
    use kurbo::Shape;

    // A border centered on half pixels stays crisp at unit scale.
    let [start, end] =
        [start, end].map(|point| kurbo_point(pixel_aligned_point(point, MARQUEE_WIDTH)));
    let path = kurbo::Rect::from_points(start, end).to_path(0.1);
    let mut geometry = Geometry::new(path.clone(), Fill::NonZero, MARQUEE_FILL);
    let border = kurbo::Stroke::new(f64::from(MARQUEE_WIDTH)).with_join(kurbo::Join::Miter);
    geometry.push(path, border, MARQUEE_BORDER);
    geometry
}

/// Draws handles in the color the contour of `ink_color` leaves distinct from it.
pub(super) fn append_handles(element: &Element, ink_color: [f32; 4], output: &mut Vec<Geometry>) {
    use kurbo::Shape;

    let [_, handle_color] = chrome_colors(ink_color);
    let mut path = BezPath::new();
    for (_, points) in traced_handles(element) {
        let mut points = points.into_iter();
        if let Some(first) = points.next() {
            path.move_to(first);
        }
        points.for_each(|point| path.line_to(point));
    }
    let backing = kurbo::Stroke::new(HANDLE_BACKING_WIDTH);
    let mut geometry = Geometry::new(path.clone(), backing, HANDLE_FILL);
    geometry.push(path, kurbo::Stroke::new(HANDLE_WIDTH), handle_color);
    let endpoints = rendered_segment_endpoints(&element.kind, element.style);
    for center in endpoints.into_iter().flatten() {
        let center = kurbo_point(center);
        let inner = DOT_RADIUS - (HANDLE_BACKING_WIDTH - HANDLE_WIDTH) * 0.5;
        for (radius, color) in [(DOT_RADIUS, HANDLE_FILL), (inner, handle_color)] {
            let circle = kurbo::Circle::new(center, radius).to_path(0.05);
            geometry.push(circle, Fill::NonZero, color);
        }
    }
    output.push(geometry);
}

/// Polylines along the selected contour for each handle drawn there.
fn traced_handles(element: &Element) -> Vec<(Handle, Vec<kurbo::Point>)> {
    let style = element.style;
    let mut handles = match &element.kind {
        ElementKind::Ellipse { center, radii, .. } => ellipse_handles(*center, *radii, style.size),
        ElementKind::Triangle { vertices } => triangle_handles(vertices, style.roundness),
        _ => box_handles(element),
    };
    // Handles are traced around the unrotated shape and turned with it.
    let transform = element.kind.transform();
    if transform != kurbo::Affine::IDENTITY {
        for point in handles.iter_mut().flat_map(|(_, points)| points) {
            *point = transform * *point;
        }
    }
    handles
}

/// Corner handles around each rounded corner of the unrotated rectangle or text box, and bars on
/// edges with room between them.
fn box_handles(element: &Element) -> Vec<(Handle, Vec<kurbo::Point>)> {
    let style = element.style;
    let ink = kurbo::Rect::from(local_bounds(&element.kind, style));
    let radius = match &element.kind {
        ElementKind::Rectangle { min, max, .. } => {
            let [min, max] = [*min, *max].map(|point| pixel_aligned_point(point, style.size));
            rectangle_radius(min, max, style)
        }
        ElementKind::Text { .. } if style.filled => ink.height() as f32 * 0.5 * style.roundness,
        ElementKind::Text { .. } => 0.0,
        _ => return Vec::new(),
    };
    let radius = f64::from(radius).min(ink.width().min(ink.height()) * 0.5);
    let rect = ink.inflate(HANDLE_OFFSET, HANDLE_OFFSET);
    let radius = if radius > f64::EPSILON {
        radius + HANDLE_OFFSET
    } else {
        0.0
    };
    let center = rect.center();
    let half = Vec2::new(rect.width(), rect.height()) * 0.5;
    let arm = (HANDLE_REACH - radius * FRAC_PI_4).max(0.0);
    let bar = |half: f64| half - radius >= EDGE_HANDLE_LENGTH * 0.5 + HANDLE_GAP + arm;
    let bars = [bar(half.x), bar(half.y)];
    // Corner handles stop short of the bar or of the edge midpoint.
    let stop = (EDGE_HANDLE_LENGTH + HANDLE_GAP) * 0.5;
    let stops = bars.map(|bar| if bar { stop } else { 0.0 });
    let mut handles = Vec::new();
    for (x, y) in [(-1, -1), (1, -1), (1, 1), (-1, 1)] {
        let sign = Vec2::new(f64::from(x), f64::from(y));
        let corner = center + Vec2::new(sign.x * half.x, sign.y * half.y);
        let arc_center = corner - sign * radius;
        let side = |to: f64, end: kurbo::Point| -> Vec<kurbo::Point> {
            sample(FRAC_PI_4, to)
                .map(|angle| {
                    arc_center + Vec2::new(sign.x * angle.cos(), sign.y * angle.sin()) * radius
                })
                .chain([end])
                .collect()
        };
        let horizontal = kurbo::Point::new(center.x + sign.x * stops[0], corner.y);
        let vertical = kurbo::Point::new(corner.x, center.y + sign.y * stops[1]);
        let points = trace(&side(FRAC_PI_2, horizontal), &side(0.0, vertical));
        handles.push((Handle::Outline(x, y), points));
    }
    for (x, y) in [(0, -1), (-1, 0), (0, 1), (1, 0)] {
        if bars[usize::from(x != 0)] {
            let middle = center + Vec2::new(f64::from(x) * half.x, f64::from(y) * half.y);
            let along =
                Vec2::new(f64::from(y).abs(), f64::from(x).abs()) * EDGE_HANDLE_LENGTH * 0.5;
            handles.push((Handle::Outline(x, y), vec![middle - along, middle + along]));
        }
    }
    handles
}

/// Arcs around the cardinal points of the outer ellipse, and around the diagonal ones when every
/// handle keeps its full reach.
fn ellipse_handles(center: Point, radii: Point, width: f32) -> Vec<(Handle, Vec<kurbo::Point>)> {
    const FRAC_PI_8: f64 = PI / 8.0;
    let offset = f64::from(width) * 0.5 + HANDLE_OFFSET;
    let radii =
        Vec2::new(f64::from(radii.x.abs()), f64::from(radii.y.abs())) + Vec2::new(offset, offset);
    let center = kurbo_point(center);
    let side = |from: f64, to: f64| -> Vec<kurbo::Point> {
        sample(from, to)
            .map(|angle| center + Vec2::new(radii.x * angle.cos(), radii.y * angle.sin()))
            .collect()
    };
    // Slices of the first quadrant repeat around the ellipse by symmetry.
    let diagonals = (0..4).all(|slice| {
        let from = f64::from(slice) * FRAC_PI_8;
        length(&side(from, from + FRAC_PI_8)) >= HANDLE_REACH + HANDLE_GAP * 0.5
    });
    let slice = if diagonals { FRAC_PI_8 } else { FRAC_PI_4 };
    [
        (1, 0, 0.0),
        (0, 1, FRAC_PI_2),
        (-1, 0, PI),
        (0, -1, -FRAC_PI_2),
        (1, 1, FRAC_PI_4),
        (-1, 1, 3.0 * FRAC_PI_4),
        (-1, -1, -3.0 * FRAC_PI_4),
        (1, -1, -FRAC_PI_4),
    ]
    .into_iter()
    .take(if diagonals { 8 } else { 4 })
    .map(|(x, y, angle)| {
        let points = trace(&side(angle, angle - slice), &side(angle, angle + slice));
        (Handle::Outline(x, y), points)
    })
    .collect()
}

/// Rounded vertex handles that follow the quadratic corners of the outer triangle, and bars on
/// edges with room between them.
fn triangle_handles(vertices: &[Point; 3], roundness: f32) -> Vec<(Handle, Vec<kurbo::Point>)> {
    let points = vertices.map(kurbo_point);
    let cross = (points[1] - points[0]).cross(points[2] - points[0]);
    let sign = if cross < 0.0 { -1.0 } else { 1.0 };
    // Offsets outward from a direction along the vertex order, or by `fallback` where it vanishes.
    let offset = |direction: Vec2, fallback: Vec2| {
        let length = direction.hypot();
        if length <= f64::EPSILON {
            fallback
        } else {
            Vec2::new(direction.y, -direction.x) * (sign * HANDLE_OFFSET / length)
        }
    };
    let mut handles = Vec::new();
    // Contour lengths from each vertex handle center to the previous and next edge midpoints.
    let mut sides = [[0.0; 2]; 3];
    for index in 0..3 {
        let [previous, vertex, next] = [
            points[(index + 2) % 3],
            points[index],
            points[(index + 1) % 3],
        ];
        let (before, after) = rounded_corner(previous, vertex, next, f64::from(roundness));
        let curve = kurbo::QuadBez::new(before, vertex, after);
        let tangent = curve.deriv();
        let side = |neighbor: kurbo::Point, edge: Vec2, end: f64| -> Vec<kurbo::Point> {
            let normal = offset(edge, Vec2::ZERO);
            sample(0.5, end)
                .map(|t| curve.eval(t) + offset(tangent.eval(t).to_vec2(), normal))
                .chain([vertex.midpoint(neighbor) + normal])
                .collect()
        };
        let first = side(previous, vertex - previous, 0.0);
        let second = side(next, next - vertex, 1.0);
        sides[index] = [length(&first), length(&second)];
        handles.push((Handle::Vertex(index), trace(&first, &second)));
    }
    let bar = EDGE_HANDLE_LENGTH * 0.5;
    for index in 0..3 {
        let next = (index + 1) % 3;
        if sides[index][1].min(sides[next][0]) < HANDLE_REACH + HANDLE_GAP + bar {
            continue;
        }
        let edge = points[next] - points[index];
        let middle = points[index].midpoint(points[next]) + offset(edge, Vec2::ZERO);
        let half = edge * (bar / edge.hypot());
        handles.push((Handle::Edge(index), vec![middle - half, middle + half]));
    }
    handles
}

/// Evenly spaced values from `from` to `to`.
fn sample(from: f64, to: f64) -> impl Iterator<Item = f64> {
    (0..=ARC_STEPS).map(move |step| from + (to - from) * step as f64 / ARC_STEPS as f64)
}

/// Joins two polylines leaving the handle center in opposite directions, each cut to the handle
/// reach and kept clear of the next handle along the contour.
fn trace(first: &[kurbo::Point], second: &[kurbo::Point]) -> Vec<kurbo::Point> {
    let mut points = truncate(first);
    points.reverse();
    points.extend(truncate(second));
    points.dedup();
    points
}

fn length(points: &[kurbo::Point]) -> f64 {
    points.windows(2).map(|w| w[0].distance(w[1])).sum()
}

fn truncate(points: &[kurbo::Point]) -> Vec<kurbo::Point> {
    let mut remaining = HANDLE_REACH.min(length(points) - HANDLE_GAP * 0.5).max(0.0);
    let mut output = Vec::from_iter(points.first().copied());
    for pair in points.windows(2) {
        let length = pair[0].distance(pair[1]);
        if length <= f64::EPSILON {
            continue;
        }
        output.push(pair[0].lerp(pair[1], (remaining / length).min(1.0)));
        if length >= remaining {
            break;
        }
        remaining -= length;
    }
    output
}
