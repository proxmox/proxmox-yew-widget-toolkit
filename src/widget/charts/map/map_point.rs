use crate::prelude::*;
use crate::widget::canvas::{Circle, Group, Text};
use crate::widget::charts::map::{Coordinates, MapPoint};
use crate::widget::{Column, container::span};

/// Contains the points rendered together on the map due to clustering,
/// and suggested properties such as the radius (calculated from clustering)
/// as well if the cluster is selected and where it's center is.
#[derive(Clone)]
pub struct PointsRenderArgs<'a, T: MapPointData> {
    pub points: &'a [&'a MapPoint<T>],
    pub center: Coordinates,
    pub selected: bool,
    pub suggested_radius: f64,
}

/// The default renderer for a map cluster.
///
/// Draws a dot with a halo around it. A cluster of several points shows their number, and a
/// selected one gets a pulsing ring.
pub fn render_point_default<T: MapPointData>(args: &PointsRenderArgs<T>) -> Group {
    let circle = |class: &'static str| {
        Circle::new()
            .class(class)
            .cx(args.center.x)
            .cy(args.center.y)
    };
    let count = args.points.len();

    Group::new()
        .class("pwt-map-location")
        .style(
            "--pwt-map-location-radius",
            format!("{:.3}px", args.suggested_radius),
        )
        .with_optional_child(args.selected.then(|| circle("pwt-map-location-animated")))
        .with_child(circle("pwt-map-location-halo"))
        .with_child(circle("pwt-map-location-dot"))
        .with_optional_child((count > 1).then(|| {
            Text::new(count.to_string())
                .class("pwt-map-location-count")
                .position(args.center.x as f32, args.center.y as f32)
        }))
}

/// Renders a ring that shows how the points of a cluster are divided, for example by their state.
///
/// Each share is a number of points and the CSS color to draw them in, starting at the top and
/// going clockwise. Add the ring to what [render_point_default] returns.
pub fn render_point_shares<T: MapPointData>(
    args: &PointsRenderArgs<T>,
    shares: &[(usize, AttrValue)],
) -> Group {
    let total: usize = shares.iter().map(|(count, _)| count).sum();
    let mut ring = Group::new().class("pwt-map-location-shares");
    let mut start = 0;
    for (count, color) in shares.iter().filter(|(count, _)| *count > 0) {
        ring.add_child(
            Circle::new()
                .cx(args.center.x)
                .cy(args.center.y)
                // with the circumference as 1, a share is a dash with the length of its fraction
                .attribute("pathLength", "1")
                .style("stroke", color.clone())
                .style(
                    "stroke-dasharray",
                    format!("{:.4} 1", *count as f64 / total as f64),
                )
                .style(
                    "stroke-dashoffset",
                    format!("{:.4}", -(start as f64 / total as f64)),
                ),
        );
        start += count;
    }
    ring
}

/// Renders a slow ping around a cluster, to draw attention to it.
///
/// Add it to what [render_point_default] returns.
pub fn render_point_ping<T: MapPointData>(args: &PointsRenderArgs<T>) -> Circle {
    Circle::new()
        .class("pwt-map-location-ping")
        .cx(args.center.x)
        .cy(args.center.y)
}

/// The default info renderer for a map cluster.
pub fn render_info_default<T: MapPointData>(args: &PointsRenderArgs<T>) -> Html {
    Column::new()
        .gap(1)
        .children(
            args.points
                .iter()
                .map(|point| span(point.data.render_title()).into()),
        )
        .into()
}

/// The default tooltip renderer for a map cluster.
pub fn render_tooltip_default<T: MapPointData>(args: &PointsRenderArgs<T>) -> Html {
    let count = args.points.len();
    if count > 3 {
        Column::new()
            .gap(1)
            .with_child(tr!(
                "{0} and {1} more",
                args.points[0].data.render_title(),
                count - 1
            ))
            .into()
    } else {
        Column::new()
            .gap(1)
            .children(
                args.points
                    .iter()
                    .map(|point| span(point.data.render_title()).into()),
            )
            .into()
    }
}

/// Data attached to a [MapPoint], providing the title and the render hooks used to draw a
/// point (or cluster of points), its info box, and its tooltip on a map.
pub trait MapPointData: PartialEq + Clone {
    /// Get the title of the map point
    fn render_title(&self) -> AttrValue;

    /// Render the map icon for a cluster of points.
    ///
    /// Uses [render_point_default] by default.
    fn render_point(args: &PointsRenderArgs<Self>) -> Group {
        render_point_default(args)
    }

    /// The label that is shown next to a cluster of points, if there is room for it.
    ///
    /// By default that is the title of a single point, clusters of several points have none.
    fn render_label(args: &PointsRenderArgs<Self>) -> Option<AttrValue> {
        match args.points {
            [point] => Some(point.data.render_title()),
            _ => None,
        }
    }

    /// Render the info box for a cluster of points.
    ///
    /// Uses [render_info_default] by default.
    fn render_info(args: &PointsRenderArgs<Self>) -> Html {
        render_info_default(args)
    }

    /// Render the tooltip for a cluster of points.
    ///
    /// Uses [render_tooltip_default] by default.
    fn render_tooltip(args: &PointsRenderArgs<Self>) -> Html {
        render_tooltip_default(args)
    }
}

impl MapPointData for AttrValue {
    fn render_title(&self) -> AttrValue {
        self.clone()
    }
}

impl MapPointData for String {
    fn render_title(&self) -> AttrValue {
        self.clone().into()
    }
}
