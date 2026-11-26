use kurbo::{Affine, BezPath, ParamCurve, ParamCurveNearest, PathSeg, Rect, Shape, Stroke};
use peniko::Fill;

use crate::config::SvgIcon;

#[derive(Debug, Clone)]
pub enum Paint {
    Fill(Fill),
    Stroke(Stroke),
}

impl From<Fill> for Paint {
    fn from(rule: Fill) -> Self {
        Self::Fill(rule)
    }
}

impl From<Stroke> for Paint {
    fn from(stroke: Stroke) -> Self {
        Self::Stroke(stroke)
    }
}

#[derive(Debug, Clone)]
pub(super) struct DrawCommand {
    pub path: BezPath,
    pub paint: Paint,
    pub color: [f32; 4],
}

#[derive(Debug, Clone, Default)]
pub struct Geometry {
    pub(super) commands: Vec<DrawCommand>,
}

/// `shape` traced around `ink`.
#[derive(Debug)]
pub struct Contour {
    pub shape: Geometry,
    pub ink: Geometry,
    /// Repaints opaque `ink` over `shape` so its anti-aliased edge blends onto the contour.
    /// Otherwise `ink` is cut out of `shape` so translucent ink does not blend twice.
    pub cover: bool,
}

pub struct LocalGeometry<'a> {
    pub(super) geometry: Geometry,
    pub(super) svg_icons: Vec<(&'a SvgIcon, kurbo::Vec2)>,
    pub(super) origin: [f32; 2],
    pub(super) size: [u32; 2],
}

impl<'a> LocalGeometry<'a> {
    pub fn new(
        geometry: Geometry,
        svg_icons: Vec<(&'a SvgIcon, kurbo::Vec2)>,
        origin: [f32; 2],
        size: [u32; 2],
    ) -> Self {
        Self {
            geometry,
            svg_icons,
            origin,
            size,
        }
    }
}

impl Geometry {
    pub fn bounds(&self) -> Option<kurbo::Rect> {
        self.commands
            .iter()
            .map(|DrawCommand { path, paint, .. }| match paint {
                Paint::Fill(_) => path.control_box(),
                Paint::Stroke(stroke) => {
                    let expansion = stroke.width * 0.5 * stroke.miter_limit.max(1.0);
                    path.control_box().inflate(expansion, expansion)
                }
            })
            .reduce(|first, second| first.union(second))
    }

    pub fn new(path: BezPath, paint: impl Into<Paint>, color: [f32; 4]) -> Self {
        let mut geometry = Self::default();
        geometry.push(path, paint, color);
        geometry
    }

    pub fn push(&mut self, path: BezPath, paint: impl Into<Paint>, color: [f32; 4]) {
        let paint = paint.into();
        self.commands.push(DrawCommand { path, paint, color });
    }

    /// Covers every painted area grown by `amount` on each side, in `color`.
    pub fn dilated(&self, amount: f64, color: [f32; 4]) -> Self {
        // New strokes have round joins and caps.
        let grown = |width: f64| Stroke::new(width + 2.0 * amount);
        let mut geometry = Self::default();
        for DrawCommand { path, paint, .. } in &self.commands {
            match paint {
                Paint::Fill(rule) => {
                    geometry.push(path.clone(), *rule, color);
                    geometry.push(path.clone(), grown(0.0), color);
                }
                Paint::Stroke(stroke) => geometry.push(path.clone(), grown(stroke.width), color),
            }
        }
        geometry
    }

    pub fn transform(&mut self, transform: Affine) {
        if transform != Affine::IDENTITY {
            for command in &mut self.commands {
                command.path.apply_affine(transform);
            }
        }
    }

    pub fn set_color(&mut self, color: [f32; 4]) {
        for command in &mut self.commands {
            command.color = color;
        }
    }

    pub fn swept_hit_test(&self, line: kurbo::Line, radius: f64) -> bool {
        let delta = line.p1 - line.p0;
        let length = delta.hypot();
        let to_local =
            Affine::rotate(-delta.y.atan2(delta.x)) * Affine::translate(-line.p0.to_vec2());
        self.commands.iter().any(|DrawCommand { path, paint, .. }| {
            let (tolerance, fill_rule) = match paint {
                Paint::Fill(rule) => (radius, Some(rule)),
                Paint::Stroke(stroke) => (radius + stroke.width * 0.5, None),
            };
            let bounds = line.bounding_box().inflate(tolerance, tolerance);
            let hit_edge = path.segments().any(|segment| {
                let other = control_box(segment);
                bounds.overlaps(other)
                    && if length == 0.0 {
                        segment.nearest(line.p0, 0.1).distance_sq <= tolerance * tolerance
                    } else {
                        let local = to_local * segment;
                        // A closest pair lies at an endpoint, a perpendicular extremum,
                        // or an intersection. Curve parameter tolerances are not pixels.
                        !segment.intersect_line(line).is_empty()
                            || kurbo::ParamCurveExtrema::extrema(&local)
                                .into_iter()
                                .chain([0.0, 1.0])
                                .any(|t| {
                                    let point = local.eval(t);
                                    point.y.powi(2) + (point.x - point.x.clamp(0.0, length)).powi(2)
                                        <= tolerance * tolerance
                                })
                            || [kurbo::Point::ZERO, kurbo::Point::new(length, 0.0)]
                                .into_iter()
                                .any(|point| {
                                    local.nearest(point, 0.1).distance_sq <= tolerance * tolerance
                                })
                    }
            });
            hit_edge || fill_rule.is_some_and(|rule| contains(path, *rule, line.p0))
        })
    }

    /// Whether any painted area overlaps `rect`.
    pub fn intersects_rect(&self, rect: Rect) -> bool {
        self.intersects_geometry(&Self::new(rect.to_path(0.1), Fill::NonZero, [0.0; 4]))
    }

    /// Whether any painted areas of both overlap, treating stroke joins and caps as round.
    pub fn intersects_geometry(&self, other: &Self) -> bool {
        if !self
            .bounds()
            .zip(other.bounds())
            .is_some_and(|(first, second)| first.overlaps(second))
        {
            return false;
        }
        let other: Vec<_> = other.commands.iter().map(Polyline::new).collect();
        self.commands
            .iter()
            .map(Polyline::new)
            .any(|command| other.iter().any(|other| command.intersects(other)))
    }
}

/// A flattened path with the reach of its paint.
struct Polyline<'a> {
    path: &'a BezPath,
    fill_rule: Option<Fill>,
    reach: f64,
    segments: Vec<kurbo::Line>,
    starts: Vec<kurbo::Point>,
    bounds: Rect,
}

impl<'a> Polyline<'a> {
    fn new(DrawCommand { path, paint, .. }: &'a DrawCommand) -> Self {
        let (fill_rule, reach) = match paint {
            Paint::Fill(rule) => (Some(*rule), 0.0),
            Paint::Stroke(stroke) => (None, stroke.width * 0.5),
        };
        let (mut segments, mut starts) = (Vec::new(), Vec::<kurbo::Point>::new());
        let mut current = kurbo::Point::ZERO;
        let mut step = |element| {
            let start = starts.last().copied();
            let closing = start.filter(|&start| start != current);
            let (edge, next) = match element {
                // Fills close open subpaths implicitly.
                kurbo::PathEl::MoveTo(point) => {
                    starts.push(point);
                    (closing.filter(|_| fill_rule.is_some()), point)
                }
                kurbo::PathEl::LineTo(point) => (Some(point), point),
                kurbo::PathEl::ClosePath => (closing, start.unwrap_or(current)),
                _ => unreachable!("flattening only emits lines"),
            };
            segments.extend(edge.map(|edge| kurbo::Line::new(current, edge)));
            current = next;
        };
        kurbo::flatten(path, 0.5, &mut step);
        // Ends the last subpath like a following one would.
        step(kurbo::PathEl::MoveTo(kurbo::Point::ZERO));
        starts.pop();
        let bounds = segments
            .iter()
            .map(|segment| segment.bounding_box())
            .reduce(|first, second| first.union(second))
            .unwrap_or_default()
            .inflate(reach, reach);
        Self {
            path,
            fill_rule,
            reach,
            segments,
            starts,
            bounds,
        }
    }

    fn intersects(&self, other: &Self) -> bool {
        let reach = self.reach + other.reach;
        let reach_box = |segment: &kurbo::Line| segment.bounding_box().inflate(reach, reach);
        // Only segments near the other path's bounds can touch it.
        let theirs: Vec<_> = other
            .segments
            .iter()
            .filter(|segment| reach_box(segment).overlaps(self.bounds))
            .collect();
        let edges_touch = self.segments.iter().any(|first| {
            let bounds = reach_box(first);
            bounds.overlaps(other.bounds)
                && theirs.iter().any(|&&second| {
                    bounds.overlaps(second.bounding_box())
                        && segment_distance_sq(*first, second) <= reach * reach
                })
        });
        let covers = |filled: &Self, inner: &Self| {
            filled.fill_rule.is_some_and(|rule| {
                inner
                    .starts
                    .iter()
                    .any(|&point| contains(filled.path, rule, point))
            })
        };
        edges_touch || covers(self, other) || covers(other, self)
    }
}

fn segment_distance_sq(first: kurbo::Line, second: kurbo::Line) -> f64 {
    if !PathSeg::Line(first).intersect_line(second).is_empty() {
        return 0.0;
    }
    [
        (first.p0, second),
        (first.p1, second),
        (second.p0, first),
        (second.p1, first),
    ]
    .into_iter()
    .map(|(point, line)| line.nearest(point, 0.0).distance_sq)
    .fold(f64::INFINITY, f64::min)
}

fn contains(path: &BezPath, fill_rule: Fill, point: kurbo::Point) -> bool {
    let winding = path.winding(point);
    match fill_rule {
        Fill::NonZero => winding != 0,
        Fill::EvenOdd => winding % 2 != 0,
    }
}

/// Contains the segment like its exact bounding box, without solving for extrema.
fn control_box(segment: PathSeg) -> Rect {
    match segment {
        PathSeg::Line(line) => Rect::from_points(line.p0, line.p1),
        PathSeg::Quad(quad) => Rect::from_points(quad.p0, quad.p2).union_pt(quad.p1),
        PathSeg::Cubic(cubic) => Rect::from_points(cubic.p0, cubic.p3)
            .union_pt(cubic.p1)
            .union_pt(cubic.p2),
    }
}
