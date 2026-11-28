use std::collections::BTreeMap;
use std::marker::PhantomData;

use gloo_render::{AnimationFrame, request_animation_frame};
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, UnwrapThrowExt};

mod map_point;
pub use map_point::{
    MapPointData, PointsRenderArgs, render_info_default, render_point_default, render_point_ping,
    render_point_shares, render_tooltip_default,
};

mod zoom_info;
use zoom_info::ZoomInfo;

use crate::client_to_svg_coords;
use crate::dom::align::{AlignOptions, align_to, align_to_xy};
use crate::prelude::*;
use crate::touch::{GestureDetector, GestureDragEvent, GesturePhase, GesturePinchZoomEvent};
use crate::widget::canvas::{Canvas, Circle, Group, Path, Text};
use crate::widget::charts::map::zoom_info::ZoomAction;
use crate::widget::{Button, Card, Column, Container, Row, SizeObserver, Tooltip};
use pwt_macros::{builder, widget};

/// x and y coordinates to represent a position
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coordinates {
    pub x: f64,
    pub y: f64,
}

/// Represents a point on the map.
#[derive(Clone, PartialEq)]
pub struct MapPoint<T> {
    /// The coordinates of the point on a [Map].
    pub coordinates: Coordinates,
    pub data: T,
}

impl<T> MapPoint<T> {
    /// Create a new [MapPoint] with the given data and coordinates.
    pub fn new(coordinates: Coordinates, data: T) -> Self {
        Self { coordinates, data }
    }
}

/// A directed connection between two points of a [Map].
///
/// It is drawn as a curve between the clusters that contain the two points, so connections
/// inside of a single cluster are not shown. All connections between the same two clusters share
/// one curve, with their labels and tooltips combined.
#[derive(Clone, PartialEq)]
pub struct MapConnection {
    /// Index of the start point in the list of points of the map.
    pub from: usize,
    /// Index of the end point in the list of points of the map.
    pub to: usize,
    /// A short text that is shown on the connection, for example what kind of connection it is.
    pub label: Option<AttrValue>,
    /// The details that are shown when hovering the connection.
    pub tooltip: Option<Html>,
}

impl MapConnection {
    /// Create a new connection between the points with the given indices.
    pub fn new(from: usize, to: usize) -> Self {
        Self {
            from,
            to,
            label: None,
            tooltip: None,
        }
    }

    /// Builder style method to set the label.
    pub fn label(mut self, label: impl Into<AttrValue>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Builder style method to set the tooltip.
    pub fn tooltip(mut self, tooltip: impl Into<Html>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }
}

/// Returns the label for curves shared by connections.
///
/// Each distinct label is listed once, with the number of its occurrences if there are several.
fn connection_label(connections: &[&MapConnection]) -> Option<String> {
    let mut labels_map: BTreeMap<&AttrValue, usize> = BTreeMap::new();

    for connection in connections {
        let Some(label) = &connection.label else {
            continue;
        };

        *labels_map.entry(label).or_insert(0) += 1;
    }

    if labels_map.is_empty() {
        return None;
    }

    let labels: Vec<String> = labels_map
        .into_iter()
        .map(|(label, count)| match count {
            1 => label.to_string(),
            count => tr!("number and label of connections" => "{0}x {1}", count, label),
        })
        .collect();
    Some(labels.join(", "))
}

// how far a connection bends away from the straight line, relative to its length
const CONNECTION_CURVATURE: f64 = 0.2;

// the length of the arrow head of a connection in screen pixels
const CONNECTION_ARROW_SIZE: f64 = 9.0;

// How much the shadow of a connection bends, relative to the connection itself. The flatter
// shadow lets the connection look like it rises above the map.
const CONNECTION_SHADOW_BEND: f64 = 0.5;

// A pulse of a connection is drawn as several parts on top of each other that all end at its
// head. These are their lengths relative to the whole pulse. The style sheet draws the shorter
// ones stronger, so that the pulse fades out towards its tail.
const CONNECTION_PULSE_PARTS: [f64; 3] = [1.0, 0.6, 0.25];

// A label only fits on a connection that is a few times as long as the label. The width of the
// label is estimated from the number of its characters, in screen pixels.
const CONNECTION_LABEL_CHAR_WIDTH: f64 = 7.0;
const CONNECTION_LABEL_MIN_LENGTH_FACTOR: f64 = 2.0;

/// Whether a label fits on a connection with the given length in screen pixels.
///
/// A label on a short connection would hide most of it.
fn connection_label_fits(label: &str, length: f64) -> bool {
    let width = label.chars().count() as f64 * CONNECTION_LABEL_CHAR_WIDTH;
    length >= width * CONNECTION_LABEL_MIN_LENGTH_FACTOR
}

// The room a label of a point needs is estimated from the number of its characters and these
// sizes of a character in screen pixels.
const POINT_LABEL_CHAR_WIDTH: f64 = 6.5;
const POINT_LABEL_HEIGHT: f64 = 14.0;

// how far the drawing of a point reaches, relative to its radius
const POINT_REACH: f64 = 1.6;

// How fast the shown view follows a change of the view: after this time in milliseconds it has
// covered about two thirds of the way, after three times as long nearly all of it.
const VIEW_ANIMATION_TIME_CONSTANT: f64 = 70.0;

// The first frame of an animation has no frame before it to measure the time from, so assume the
// frame time of a common display.
const FIRST_FRAME_TIME: f64 = 1000.0 / 60.0;

/// A quadratic curve between two circles.
///
/// It starts and ends on the circles instead of on their centers.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ConnectionCurve {
    start: Coordinates,
    control: Coordinates,
    end: Coordinates,
}

impl ConnectionCurve {
    /// Returns the curve between the two circles, or `None` if they are too close for one.
    ///
    /// The curve bends upwards like the arc of a flight route. If `separate` is set, it bends to
    /// the left of its direction instead, so that it does not overlap with a curve in the opposite
    /// direction.
    fn new(
        from: Coordinates,
        from_radius: f64,
        to: Coordinates,
        to_radius: f64,
        separate: bool,
    ) -> Option<Self> {
        let dx = to.x - from.x;
        let dy = to.y - from.y;
        if (dx * dx + dy * dy) <= (from_radius + to_radius).powi(2) {
            return None;
        }

        // The left of the direction is the upper side when going to the right. A vertical curve
        // has no upper side, so it bends to the left of the map.
        let side = if separate || dx > 0.0 || (dx == 0.0 && dy < 0.0) {
            CONNECTION_CURVATURE
        } else {
            -CONNECTION_CURVATURE
        };
        let control = Coordinates {
            x: (from.x + to.x) / 2.0 + dy * side,
            y: (from.y + to.y) / 2.0 - dx * side,
        };

        // The curve leaves and enters the points in the direction of the control point. A circle
        // that reaches the control point leaves no room for a curve that still shows a direction.
        let towards_control = |point: Coordinates, radius: f64| {
            let dx = control.x - point.x;
            let dy = control.y - point.y;
            let length = (dx * dx + dy * dy).sqrt();
            (radius < length).then(|| Coordinates {
                x: point.x + dx / length * radius,
                y: point.y + dy / length * radius,
            })
        };

        Some(Self {
            start: towards_control(from, from_radius)?,
            control,
            end: towards_control(to, to_radius)?,
        })
    }

    /// The distance between the start and the end of the curve.
    fn span(&self) -> f64 {
        let dx = self.end.x - self.start.x;
        let dy = self.end.y - self.start.y;
        (dx * dx + dy * dy).sqrt()
    }

    /// The SVG path commands that draw the curve.
    fn path(&self) -> String {
        format!(
            "M{:.2},{:.2} Q{:.2},{:.2} {:.2},{:.2}",
            self.start.x, self.start.y, self.control.x, self.control.y, self.end.x, self.end.y
        )
    }

    /// The SVG path commands for the shadow of the curve, which bends less than the curve.
    fn shadow_path(&self) -> String {
        let bend = |from_chord: f64, control: f64| {
            from_chord + (control - from_chord) * CONNECTION_SHADOW_BEND
        };
        format!(
            "M{:.2},{:.2} Q{:.2},{:.2} {:.2},{:.2}",
            self.start.x,
            self.start.y,
            bend((self.start.x + self.end.x) / 2.0, self.control.x),
            bend((self.start.y + self.end.y) / 2.0, self.control.y),
            self.end.x,
            self.end.y
        )
    }

    /// The point halfway along the curve.
    fn center(&self) -> Coordinates {
        Coordinates {
            x: 0.25 * self.start.x + 0.5 * self.control.x + 0.25 * self.end.x,
            y: 0.25 * self.start.y + 0.5 * self.control.y + 0.25 * self.end.y,
        }
    }

    /// The SVG path commands for an arrow head of the given length at the end of the curve.
    fn arrow_head(&self, length: f64) -> String {
        // the curve arrives from the direction of the control point
        let dx = self.end.x - self.control.x;
        let dy = self.end.y - self.control.y;
        let scale = length / (dx * dx + dy * dy).sqrt();
        let (dx, dy) = (dx * scale, dy * scale);
        // the middle of the base of the arrow head, which is as wide as the head is long
        let (x, y) = (self.end.x - dx, self.end.y - dy);
        format!(
            "M{:.2},{:.2} L{:.2},{:.2} L{:.2},{:.2} Z",
            self.end.x,
            self.end.y,
            x - dy / 2.0,
            y + dx / 2.0,
            x + dy / 2.0,
            y - dx / 2.0,
        )
    }
}

/// An area on the map that something is drawn in.
#[derive(Clone, Copy)]
struct Area {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Area {
    fn around(center: Coordinates, half_width: f64, half_height: f64) -> Self {
        Self {
            left: center.x - half_width,
            top: center.y - half_height,
            right: center.x + half_width,
            bottom: center.y + half_height,
        }
    }

    fn overlaps(&self, other: &Area) -> bool {
        self.left < other.right
            && other.left < self.right
            && self.top < other.bottom
            && other.top < self.bottom
    }
}

/// Where the label of a point is drawn.
#[derive(Debug, PartialEq)]
struct PointLabel {
    text: AttrValue,
    /// The `text-anchor` of the label, so which part of it is at the position.
    anchor: &'static str,
    position: Coordinates,
}

/// Finds a place for the labels of points, each given as its center, radius and label.
///
/// A label is next to its point, where it does not cover a point or another label and is inside
/// of the map with the given size. Labels without such a place are left out. `pixel_size` is the
/// size of a screen pixel on the map.
fn place_point_labels(
    points: &[(Coordinates, f64, Option<AttrValue>)],
    pixel_size: f64,
    width: f64,
    height: f64,
) -> Vec<PointLabel> {
    let reach = |radius: f64| radius * POINT_REACH;
    let mut taken: Vec<Area> = points
        .iter()
        .map(|&(center, radius, _)| Area::around(center, reach(radius), reach(radius)))
        .collect();

    let mut labels = Vec::new();
    for (center, radius, text) in points {
        let Some(text) = text else {
            continue;
        };
        let half_width = text.chars().count() as f64 * POINT_LABEL_CHAR_WIDTH * pixel_size / 2.0;
        let half_height = POINT_LABEL_HEIGHT * pixel_size / 2.0;
        let distance = reach(*radius) + 2.0 * pixel_size;

        // to the right, to the left, below and above the point
        let candidates = [
            ("start", distance, 0.0, half_width),
            ("end", -distance, 0.0, -half_width),
            ("middle", 0.0, distance + half_height, 0.0),
            ("middle", 0.0, -distance - half_height, 0.0),
        ];
        let place = candidates
            .into_iter()
            .find_map(|(anchor, dx, dy, to_middle)| {
                let position = Coordinates {
                    x: center.x + dx,
                    y: center.y + dy,
                };
                let middle = Coordinates {
                    x: position.x + to_middle,
                    y: position.y,
                };
                let area = Area::around(middle, half_width, half_height);
                let inside = area.left >= 0.0
                    && area.top >= 0.0
                    && area.right <= width
                    && area.bottom <= height;
                let free = inside && !taken.iter().any(|other| area.overlaps(other));
                free.then_some((anchor, position, area))
            });
        if let Some((anchor, position, area)) = place {
            taken.push(area);
            labels.push(PointLabel {
                text: text.clone(),
                anchor,
                position,
            });
        }
    }
    labels
}

/// An interactive Map that handles interaction (zooming, panning) and draws
/// [MapPoint]s on top of the given SVG element.
///
/// Can handle touch and mouse input.
#[widget(pwt=crate,comp=MapComp<T>, @element)]
#[builder]
#[derive(Properties, PartialEq, Clone)]
pub struct Map<T: MapPointData + 'static = AttrValue> {
    /// The map as an SVG element.
    ///
    /// It is drawn in an SVG element of its own below the points and connections, and does not
    /// react to the pointer.
    map: Html,

    #[prop_or(1000.0)]
    #[builder]
    /// The width of the shown map. Used for coordinates and scaling.
    width: f64,

    #[prop_or(1000.0)]
    #[builder]
    /// The height of the shown map. Used for coordinates and scaling.
    height: f64,

    #[prop_or_default]
    #[builder]
    /// A list of points to highlight on the map.
    points: Vec<MapPoint<T>>,

    #[prop_or_default]
    #[builder]
    /// A list of connections to draw between the points of the map.
    connections: Vec<MapConnection>,

    #[prop_or(30.0)]
    #[builder]
    /// The maximum zoom level that is allowed.
    max_zoom_level: f64,

    #[prop_or(8.0)]
    #[builder]
    /// The radius for info points.
    info_point_radius: f64,

    #[prop_or_default]
    #[builder]
    /// Additional buttons for the panel on the map, shown before the zoom buttons.
    tools: Vec<Html>,

    #[prop_or_default]
    #[builder]
    /// Show the labels of the points next to them, where there is room for it.
    show_labels: bool,

    #[prop_or_default]
    /// Shown in a corner of the map, for example a summary of what is on it.
    status: Option<Html>,
}

impl<T: MapPointData> Map<T> {
    /// Creates a new interactive map with the given background SVG map element
    pub fn new(map: impl Into<Html>) -> Self {
        yew::props!(Self { map: map.into() })
    }

    /// Builder style method to set what is shown in a corner of the map.
    pub fn status(mut self, status: impl Into<Html>) -> Self {
        self.set_status(status);
        self
    }

    /// Method to set what is shown in a corner of the map.
    pub fn set_status(&mut self, status: impl Into<Html>) {
        self.status = Some(status.into());
    }
}

pub enum Msg {
    WheelZoom(ZoomAction, i32, i32),
    ButtonZoom(ZoomAction),
    PinchZoom(GesturePinchZoomEvent),
    Resize(f64, f64),
    Tooltip(Option<(TooltipTarget, i32, i32)>),
    ToggleInfo(usize),
    CloseInfo,
    Drag(GestureDragEvent),
    UpdateInfoAlignment,
    PointerDown,
    /// An animation frame at the given time in milliseconds.
    AnimateView(f64),
}

/// What the tooltip is shown for.
#[derive(Clone, Copy, PartialEq)]
pub enum TooltipTarget {
    /// The cluster with the given index.
    Cluster(usize),
    /// The connections from the first to the second cluster.
    Connection(usize, usize),
}

// the connections that share one curve, because they are between the same two clusters
struct ConnectionGroup<'a> {
    from: usize,
    to: usize,
    connections: Vec<&'a MapConnection>,
}

#[derive(PartialEq, Clone)]
// cache to hold the clustering of the points, can change when the zoom or the fit scale changes
struct Cluster {
    center: Coordinates,
    indices: Vec<usize>,
}

impl Cluster {
    // the factor by which a cluster is drawn bigger than a single point
    fn radius_factor(&self) -> f64 {
        let len = self.indices.len() as f64;
        if len > 1.0 {
            // grow logarithmically but not too big
            1.0 + len.log2() * 0.3
        } else {
            1.0
        }
    }
}

/// Groups the connections by the clusters of their points, given the number of points.
///
/// Connections inside of a cluster or with a point that does not exist are left out.
fn group_connections<'a>(
    clusters: &[Cluster],
    point_count: usize,
    connections: &'a [MapConnection],
) -> Vec<ConnectionGroup<'a>> {
    let mut cluster_of_point = vec![None; point_count];
    for (cluster_index, cluster) in clusters.iter().enumerate() {
        for &point_index in &cluster.indices {
            cluster_of_point[point_index] = Some(cluster_index);
        }
    }
    let cluster_of_point = |index: usize| cluster_of_point.get(index).copied().flatten();

    let mut groups: Vec<ConnectionGroup> = Vec::new();
    for connection in connections {
        let (Some(from), Some(to)) = (
            cluster_of_point(connection.from),
            cluster_of_point(connection.to),
        ) else {
            continue;
        };
        if from == to {
            continue;
        }

        match groups.iter_mut().find(|g| g.from == from && g.to == to) {
            Some(group) => group.connections.push(connection),
            None => groups.push(ConnectionGroup {
                from,
                to,
                connections: vec![connection],
            }),
        }
    }
    groups
}

/// Whether the points of a cluster are the same in a new list of points.
///
/// Clusters refer to their points by index, so once a point before them is removed or added, these
/// indices belong to other points. A point counts as the same if it is still at the same place, so
/// that new data for the same points, such as a changed status, keeps them.
fn same_points<T>(cluster: &Cluster, old_points: &[MapPoint<T>], points: &[MapPoint<T>]) -> bool {
    cluster
        .indices
        .iter()
        .all(|&index| match (old_points.get(index), points.get(index)) {
            (Some(old), Some(new)) => old.coordinates == new.coordinates,
            _ => false,
        })
}

pub struct MapComp<T: Clone + PartialEq> {
    // the view the user asked for
    target_view: ZoomInfo,
    // the view that is shown, it follows the target view when a change is animated
    shown_view: ZoomInfo,
    // the next frame of the animation, while the shown view is on its way to the target view
    animation_frame: Option<AnimationFrame>,
    // the time of the last frame of the animation, its first frame has none
    last_frame_time: Option<f64>,
    pinch_start_scale: f64,
    pinch_last_center: Coordinates,
    fit_scale: f64,
    svg_ref: NodeRef,
    tooltip: Option<(TooltipTarget, i32, i32)>,
    tooltip_ref: NodeRef,
    info_anchor_ref: NodeRef,
    info_ref: NodeRef,
    info_visible: Option<usize>,
    grab_start: Option<(f64, f64)>,
    // set while a drag is in progress so the trailing synthetic click does not dismiss the info card
    dragged: bool,
    clusters: Vec<Cluster>,
    scroll_handler: Closure<dyn FnMut()>,
    _phantom_data: PhantomData<T>,
}

impl<T: MapPointData + 'static> MapComp<T> {
    fn create_tooltip(&self, content: Html) -> Html {
        Container::new()
            .attribute("role", "tooltip")
            .attribute("aria-live", "polite")
            .attribute("data-show", Some(""))
            .class("pwt-tooltip")
            .class("pwt-tooltip-rich")
            .with_child(content)
            .into_html_with_ref(self.tooltip_ref.clone())
    }

    fn create_info(&self, args: &PointsRenderArgs<T>) -> Html {
        Card::new()
            .class("pwt-map-info")
            .with_child(T::render_info(args))
            .into_html_with_ref(self.info_ref.clone())
    }

    fn cluster_points(&mut self, ctx: &Context<Self>) {
        // simple algorithm to find overlapping points and cluster them together

        let points = &ctx.props().points;
        let mut indices: Vec<usize> = (0..ctx.props().points.len()).collect();

        let effective_radius = ctx.props().info_point_radius / self.fit_scale;
        let mut clusters = Vec::new();
        while let Some(index) = indices.pop() {
            let base = &points[index];
            let mut overlapping = Vec::new();
            let mut non_overlapping = Vec::new();
            let base_coordinates = self.shown_view.map_point(base.coordinates);

            // accumulate the cluster center while partitioning, starting from the base point
            let mut x_center = base.coordinates.x;
            let mut y_center = base.coordinates.y;
            for compare_index in indices.into_iter() {
                let p = &points[compare_index];
                let point_coordinates = self.shown_view.map_point(p.coordinates);
                let dx = base_coordinates.x - point_coordinates.x;
                let dy = base_coordinates.y - point_coordinates.y;
                if dx * dx + dy * dy < (2.0 * effective_radius).powi(2) {
                    x_center += p.coordinates.x;
                    y_center += p.coordinates.y;
                    overlapping.push(compare_index);
                } else {
                    non_overlapping.push(compare_index);
                }
            }
            indices = non_overlapping;
            overlapping.insert(0, index);

            let len = overlapping.len() as f64;
            clusters.push(Cluster {
                center: Coordinates {
                    x: x_center / len,
                    y: y_center / len,
                },
                indices: overlapping,
            });
        }

        // Keep the open card and the tooltip on the same set of points across re-clustering (the
        // center shifts with zoom, so match on membership), or reset them if a cluster is gone.
        let remap = |index: usize| {
            let indices = &self.clusters.get(index)?.indices;
            clusters
                .iter()
                .position(|cluster| &cluster.indices == indices)
        };
        self.info_visible = self.info_visible.and_then(remap);
        self.tooltip = self.tooltip.and_then(|(target, x, y)| {
            let target = match target {
                TooltipTarget::Cluster(index) => TooltipTarget::Cluster(remap(index)?),
                TooltipTarget::Connection(from, to) => {
                    TooltipTarget::Connection(remap(from)?, remap(to)?)
                }
            };
            Some((target, x, y))
        });
        self.clusters = clusters;
    }

    /// Closes the info card and the tooltip if their points are not the same in the new list.
    fn close_for_moved_points(&mut self, old_points: &[MapPoint<T>], points: &[MapPoint<T>]) {
        let unchanged = |cluster: usize| {
            self.clusters
                .get(cluster)
                .is_some_and(|cluster| same_points(cluster, old_points, points))
        };
        let info_unchanged = self.info_visible.is_none_or(unchanged);
        let tooltip_unchanged = match self.tooltip {
            None => true,
            Some((TooltipTarget::Cluster(index), _, _)) => unchanged(index),
            Some((TooltipTarget::Connection(from, to), _, _)) => unchanged(from) && unchanged(to),
        };
        if !info_unchanged {
            self.info_visible = None;
        }
        if !tooltip_unchanged {
            self.tooltip = None;
        }
    }

    /// Shows the target view at once.
    fn jump_to_target_view(&mut self, ctx: &Context<Self>) {
        // there is nothing left to do for a running animation
        self.animation_frame = None;
        let scale_changed = self.shown_view.get_zoom_level() != self.target_view.get_zoom_level();
        self.shown_view = self.target_view;
        // the points only overlap differently if the scale changes
        if scale_changed {
            self.cluster_points(ctx);
        }
    }

    /// Stops a running animation where it is, so that the shown view becomes the target view.
    fn stop_animation(&mut self) {
        self.animation_frame = None;
        self.target_view = self.shown_view;
    }

    /// Moves the shown view to the target view over the next animation frames.
    fn animate_to_target_view(&mut self, ctx: &Context<Self>) {
        if prefers_reduced_motion() {
            self.jump_to_target_view(ctx);
        } else if self.animation_frame.is_none() {
            self.last_frame_time = None;
            self.request_animation_frame(ctx);
        }
    }

    /// Asks for the next frame of the animation. The frame is cancelled if it gets dropped.
    fn request_animation_frame(&mut self, ctx: &Context<Self>) {
        let link = ctx.link().clone();
        self.animation_frame = Some(request_animation_frame(move |time| {
            link.send_message(Msg::AnimateView(time))
        }));
    }

    /// Moves the shown view a step towards the target view, for an animation frame at `time`.
    fn animate_view(&mut self, ctx: &Context<Self>, time: f64) {
        let elapsed = match self.last_frame_time {
            // never backwards, whatever the times of the frames are
            Some(last_frame_time) => (time - last_frame_time).max(0.0),
            None => FIRST_FRAME_TIME,
        };
        self.last_frame_time = Some(time);
        // in equal times the shown view covers the same share of the remaining way, whatever the
        // frame rate is
        let fraction = 1.0 - (-elapsed / VIEW_ANIMATION_TIME_CONSTANT).exp();

        let old_scale = self.shown_view.get_zoom_level();
        if self.shown_view.approach(&self.target_view, fraction) {
            self.animation_frame = None;
        } else {
            self.request_animation_frame(ctx);
        }
        if self.shown_view.get_zoom_level() != old_scale {
            self.cluster_points(ctx);
        }
    }

    fn align_tooltip(&self) {
        if let Some((_, x, y)) = self.tooltip
            && let Some(el) = self.tooltip_ref.get()
        {
            let _ = align_to_xy(
                el,
                (x as f64 + 10.0, y as f64 + 10.0),
                crate::dom::align::Point::TopStart,
            );
        }
    }

    /// Renders the connections, and the tooltip if one of them is hovered.
    fn render_connections(
        &self,
        ctx: &Context<Self>,
        effective_radius: f64,
    ) -> (Group, Option<Html>) {
        let link = ctx.link();

        let mut tooltip = None;
        let mut connections = Group::new();

        let props = ctx.props();
        let groups = group_connections(&self.clusters, props.points.len(), &props.connections);
        for group in &groups {
            let (from, to) = (&self.clusters[group.from], &self.clusters[group.to]);
            let has_opposite = groups
                .iter()
                .any(|other| other.from == group.to && other.to == group.from);
            let Some(curve) = ConnectionCurve::new(
                self.shown_view.map_point(from.center),
                effective_radius * from.radius_factor(),
                self.shown_view.map_point(to.center),
                effective_radius * to.radius_factor(),
                has_opposite,
            ) else {
                continue;
            };
            let path = curve.path();

            let mut connection = Group::new().class("pwt-map-connection").with_child(
                Path::new()
                    .class("pwt-map-connection-shadow")
                    .d(curve.shadow_path()),
            );

            let tooltips: Vec<Html> = group
                .connections
                .iter()
                .filter_map(|connection| connection.tooltip.clone())
                .collect();
            if !tooltips.is_empty() {
                let target = TooltipTarget::Connection(group.from, group.to);
                // the line itself is too thin to hover it comfortably
                connection.add_child(
                    Path::new()
                        .class("pwt-map-connection-hit-area")
                        .d(path.clone()),
                );
                connection = connection
                    .onpointermove(link.callback(move |event: PointerEvent| {
                        Msg::Tooltip(Some((target, event.client_x(), event.client_y())))
                    }))
                    .onpointerleave(link.callback(|_| Msg::Tooltip(None)));

                if matches!(self.tooltip, Some((hovered, _, _)) if hovered == target) {
                    let content = Column::new().gap(1).children(tooltips);
                    tooltip = Some(self.create_tooltip(content.into()));
                }
            }

            connection.add_child(Path::new().class("pwt-map-connection-line").d(path.clone()));
            for part in CONNECTION_PULSE_PARTS {
                connection.add_child(
                    Path::new()
                        .class("pwt-map-connection-pulse")
                        .style("--pwt-map-connection-pulse-part", part.to_string())
                        .d(path.clone()),
                );
            }
            connection.add_child(
                Path::new()
                    .class("pwt-map-connection-arrow")
                    .d(curve.arrow_head(CONNECTION_ARROW_SIZE / self.fit_scale)),
            );

            let length = curve.span() * self.fit_scale;
            if let Some(label) = connection_label(&group.connections)
                .filter(|label| connection_label_fits(label, length))
            {
                let center = curve.center();
                connection.add_child(
                    Text::new(label)
                        .class("pwt-map-connection-label")
                        .position(center.x as f32, center.y as f32),
                );
            }

            connections.add_child(connection);
        }

        (connections, tooltip)
    }

    fn update_info_alignment(&self, ctx: &Context<Self>) {
        if let (Some(_), Some(anchor), Some(el)) = (
            self.info_visible,
            self.info_anchor_ref.get(),
            self.info_ref.get(),
        ) {
            // A hidden map, for example on a page below the top one, has no layout to align to.
            // Keep the card where it is, so it is in place as soon as the map shows again.
            if let Some(anchor) = anchor.dyn_ref::<web_sys::Element>() {
                let rect = anchor.get_bounding_client_rect();
                if rect.width() == 0.0 && rect.height() == 0.0 {
                    return;
                }
            }
            let _ = align_to(
                anchor,
                el,
                Some(
                    AlignOptions::new(
                        crate::dom::align::Point::Top,
                        crate::dom::align::Point::Bottom,
                        crate::dom::align::GrowDirection::None,
                    )
                    .offset(0.0, ctx.props().info_point_radius * 2.0),
                ),
            );
        }
    }
}

fn prefers_reduced_motion() -> bool {
    matches!(
        gloo_utils::window().match_media("(prefers-reduced-motion: reduce)"),
        Ok(Some(query)) if query.matches()
    )
}

impl<T: PartialEq + Clone> Drop for MapComp<T> {
    fn drop(&mut self) {
        gloo_utils::document()
            .remove_event_listener_with_callback_and_bool(
                "scroll",
                self.scroll_handler.as_ref().unchecked_ref(),
                true,
            )
            .unwrap_throw();
    }
}

impl<T: MapPointData + 'static> yew::Component for MapComp<T> {
    type Message = Msg;
    type Properties = Map<T>;

    fn create(ctx: &Context<Self>) -> Self {
        let props = ctx.props();
        let mut zoom = ZoomInfo::new(props.width, props.height, props.max_zoom_level);
        zoom.zoom_to_points(
            ctx.props().points.iter().map(|poi| poi.coordinates),
            2.0 * props.info_point_radius,
        );

        let link = ctx.link().clone();
        let scroll_handler = Closure::new(move || {
            link.send_message(Msg::UpdateInfoAlignment);
        });

        // capturing event handler, triggers for *all* scroll events on the page
        // even unrelated ones, but it's still cheaper than attaching an event handler
        // to every ancestor that might scroll
        gloo_utils::document()
            .add_event_listener_with_callback_and_bool(
                "scroll",
                scroll_handler.as_ref().unchecked_ref(),
                true,
            )
            .unwrap_throw();

        let mut this = Self {
            target_view: zoom,
            shown_view: zoom,
            animation_frame: None,
            last_frame_time: None,
            pinch_start_scale: 1.0,
            pinch_last_center: Coordinates { x: 0.0, y: 0.0 },
            svg_ref: NodeRef::default(),
            fit_scale: 1.0,
            tooltip: None,
            tooltip_ref: NodeRef::default(),
            info_anchor_ref: NodeRef::default(),
            info_ref: NodeRef::default(),
            info_visible: None,
            grab_start: None,
            dragged: false,
            clusters: Vec::new(),
            scroll_handler,
            _phantom_data: PhantomData::<T>,
        };

        this.cluster_points(ctx);

        this
    }

    fn update(&mut self, ctx: &Context<Self>, msg: Self::Message) -> bool {
        let props = ctx.props();
        let width = props.width;
        let height = props.height;
        match msg {
            Msg::WheelZoom(change, x, y) => {
                let Some(svg) = self.svg_ref.get() else {
                    return false;
                };
                let coords = client_to_svg_coords(&svg, x as f64, y as f64);
                if !self.target_view.update_zoom(change, coords[0], coords[1]) {
                    return false;
                }
                self.animate_to_target_view(ctx);
            }
            Msg::ButtonZoom(change) => {
                if !self
                    .target_view
                    .update_zoom(change, width / 2.0, height / 2.0)
                {
                    return false;
                }
                self.animate_to_target_view(ctx);
            }
            Msg::PinchZoom(event) => {
                let Some(svg) = self.svg_ref.get() else {
                    return false;
                };
                let coords = client_to_svg_coords(
                    &svg,
                    (event.point0.x + event.point1.x) as f64 / 2.0,
                    (event.point0.y + event.point1.y) as f64 / 2.0,
                );
                let x = coords[0];
                let y = coords[1];
                match event.phase {
                    GesturePhase::Start => {
                        // the gesture moves the map from where it is shown, not from where an
                        // animation is heading
                        self.stop_animation();
                        self.pinch_start_scale = self.target_view.get_zoom_level();
                        self.pinch_last_center = Coordinates { x, y };
                    }
                    GesturePhase::Update => {
                        self.target_view
                            .move_pan(x - self.pinch_last_center.x, y - self.pinch_last_center.y);
                        self.pinch_last_center = Coordinates { x, y };
                        self.target_view.update_zoom(
                            zoom_info::ZoomAction::Scale(self.pinch_start_scale * event.scale),
                            x,
                            y,
                        );
                        // the map has to stay under the fingers
                        self.jump_to_target_view(ctx);
                    }
                    GesturePhase::End => return false,
                }
            }
            Msg::Drag(event) => match event.phase {
                GesturePhase::Start => {
                    // GestureDetector only emits drag events past its tap tolerance, so any drag
                    // start means a real pan; remember it to suppress the trailing click below
                    self.dragged = true;
                    self.stop_animation();
                    self.grab_start = Some((event.x() as f64, event.y() as f64));
                }
                GesturePhase::Update => {
                    if let Some((start_x, start_y)) = self.grab_start {
                        let x = event.x() as f64;
                        let y = event.y() as f64;
                        self.target_view.move_pan(
                            (x - start_x) / self.fit_scale,
                            (y - start_y) / self.fit_scale,
                        );
                        self.grab_start = Some((x, y));
                        // the map has to stay under the pointer
                        self.jump_to_target_view(ctx);
                    }
                }
                GesturePhase::End => {
                    // re-render (fall through to `true`) so the cursor resets from "grabbing"
                    self.grab_start = None;
                }
            },
            Msg::Resize(real_width, real_height) => {
                // A hidden map reports a zero size, and the old size again once it shows. Neither
                // changes anything, and a render would align the info card while the map is
                // hidden, or while its page still animates in.
                if real_width <= 0.0 || real_height <= 0.0 {
                    return false;
                }
                // use the smaller scale so the whole map fits
                let fit_scale = (real_width / width).min(real_height / height);
                if fit_scale == self.fit_scale {
                    return false;
                }
                self.fit_scale = fit_scale;
                self.cluster_points(ctx);
            }
            Msg::Tooltip(tooltip) => {
                let target = |tooltip: Option<(TooltipTarget, i32, i32)>| Some(tooltip?.0);
                let same_target = target(self.tooltip) == target(tooltip);
                self.tooltip = tooltip;
                if same_target {
                    // only the pointer moved, which does not need a render
                    self.align_tooltip();
                    return false;
                }
            }
            Msg::ToggleInfo(index) => {
                if self.info_visible == Some(index) {
                    self.info_visible = None;
                } else {
                    self.info_visible = Some(index);
                    if let Some(cluster) = self.clusters.get(index) {
                        self.target_view.center_point(cluster.center);
                        self.tooltip = None;
                        self.animate_to_target_view(ctx);
                    }
                }
            }
            Msg::PointerDown => {
                // not every drag ends with a click to consume, a touch pan does not
                self.dragged = false;
                return false;
            }
            Msg::CloseInfo => {
                // a pan emits a trailing click; consume it here instead of dismissing the card
                if self.dragged {
                    self.dragged = false;
                    return false;
                }
                if self.info_visible.is_none() {
                    return false;
                }
                self.info_visible = None;
            }
            Msg::UpdateInfoAlignment => {
                self.update_info_alignment(ctx);
                return false;
            }
            Msg::AnimateView(time) => self.animate_view(ctx, time),
        }
        true
    }

    fn view(&self, ctx: &Context<Self>) -> Html {
        let props = ctx.props();
        let link = ctx.link();
        let width = props.width;
        let height = props.height;

        let effective_radius = props.info_point_radius / self.fit_scale;

        let zoom_level = self.target_view.get_zoom_level();
        let is_zoomed = zoom_level != 1.0;
        let fully_zoomed = zoom_level >= props.max_zoom_level;

        let view_box = format!("0 0 {width} {height}");

        // Only the content of the overlay changes while the map stands still, for example for
        // animations. Keeping the map itself in an element of its own saves drawing it again
        // each time.
        let background = Canvas::new()
            .class("pwt-map")
            .class("pwt-map-background")
            .attribute("viewBox", view_box.clone())
            .with_child(
                Group::new()
                    .with_child(props.map.clone())
                    .style("transform", self.shown_view.get_transform()),
            );

        let overlay = Canvas::new()
            .onwheel({
                let link = link.clone();
                move |event: WheelEvent| {
                    // don't scroll the remaining page when scrolling in map
                    event.prevent_default();
                    // ignore delta mode as we zoom in/out in 10% steps later anyway, only the
                    // direction is relevant here
                    let (delta, x, y) = (event.delta_y(), event.client_x(), event.client_y());
                    let action = if delta < 0.0 {
                        ZoomAction::In
                    } else {
                        ZoomAction::Out
                    };
                    link.send_message(Msg::WheelZoom(action, x, y));
                }
            })
            .style(
                "cursor",
                match (is_zoomed, self.grab_start.is_some()) {
                    (true, true) => Some("grabbing"),
                    (true, false) => Some("grab"),
                    (false, _) => None,
                },
            )
            // lets the style sheet size things in screen pixels, independent of the size of the map
            .style(
                "--pwt-map-pixel-size",
                format!("{:.3}px", 1.0 / self.fit_scale),
            )
            .class("pwt-map")
            .class("pwt-map-overlay")
            .attribute("viewBox", view_box);

        let (connections, mut tooltip) = self.render_connections(ctx, effective_radius);
        let mut points = Group::new();
        let mut info = None;
        // what the labels of the points have to make room for
        let mut label_points = Vec::new();

        for (index, cluster) in self.clusters.iter().enumerate() {
            let radius_factor = cluster.radius_factor();

            let points_of_interest: Vec<_> = cluster
                .indices
                .iter()
                .map(|index| &ctx.props().points[*index])
                .collect();

            let center = self.shown_view.map_point(cluster.center);

            // don't render points, tooltips and info boxes that are out of bounds
            if self.shown_view.is_out_of_bounds(center) {
                continue;
            }

            let args = PointsRenderArgs {
                points: &points_of_interest,
                center,
                selected: self.info_visible == Some(index),
                suggested_radius: effective_radius * radius_factor,
            };

            if props.show_labels {
                label_points.push((center, args.suggested_radius, T::render_label(&args)));
            }

            let point = T::render_point(&args)
                .onpointermove(link.callback(move |event: PointerEvent| {
                    let x = event.client_x();
                    let y = event.client_y();
                    Msg::Tooltip(Some((TooltipTarget::Cluster(index), x, y)))
                }))
                .onpointerleave(link.callback(move |_| Msg::Tooltip(None)))
                .onclick(link.callback(move |event: MouseEvent| {
                    // keep the click from reaching the background handler that closes the card
                    event.stop_propagation();
                    Msg::ToggleInfo(index)
                }));
            if self.info_visible == Some(index) {
                points.add_child(point);
                // ref for info-box
                points.add_child(
                    Circle::new()
                        .cx(center.x)
                        .cy(center.y)
                        .r(1)
                        .fill("transparent")
                        // purely a geometry probe for aligning the card; never a hit target
                        .attribute("pointer-events", "none")
                        .into_html_with_ref(self.info_anchor_ref.clone()),
                );
                info = Some(self.create_info(&args));
            } else {
                points.add_child(point);
            }

            match &self.tooltip {
                Some((TooltipTarget::Cluster(tooltip_idx), _, _)) if *tooltip_idx == index => {
                    tooltip = Some(self.create_tooltip(T::render_tooltip(&args)));
                }
                _ => {}
            }
        }

        let pixel_size = 1.0 / self.fit_scale;
        for label in place_point_labels(&label_points, pixel_size, width, height) {
            points.add_child(
                Text::new(label.text)
                    .class("pwt-map-location-label")
                    .attribute("text-anchor", label.anchor)
                    .position(label.position.x as f32, label.position.y as f32),
            );
        }

        let status = props
            .status
            .clone()
            .map(|status| Container::new().class("pwt-map-status").with_child(status));

        Container::new()
            .with_std_props(&props.std_props)
            .listeners(&props.listeners)
            .class("pwt-map-container")
            .with_child(SizeObserver::new(
                Container::new()
                    .class("pwt-map-layers")
                    // Clicking the map background (anything but a point, which stops
                    // propagation) dismisses an open info card. The click that ends a drag goes
                    // to the gesture detector instead of the map, so listen around both.
                    .onclick(link.callback(|_| Msg::CloseInfo))
                    .onpointerdown(link.callback(|_| Msg::PointerDown))
                    .with_child(background)
                    .with_child(
                        GestureDetector::new(
                            overlay
                                .with_child(connections)
                                .with_child(points)
                                .into_html_with_ref(self.svg_ref.clone()),
                        )
                        .on_drag(link.callback(Msg::Drag))
                        .on_pinch_zoom(link.callback(Msg::PinchZoom)),
                    ),
                {
                    let link = link.clone();
                    move |(_, _, width, height)| {
                        link.send_message(Msg::Resize(width, height));
                    }
                },
            ))
            .with_optional_child(tooltip)
            .with_optional_child(info)
            .with_optional_child(status)
            .with_child(
                Row::new()
                    .class("pwt-map-interaction-panel")
                    .children(props.tools.clone())
                    .with_child(
                        Tooltip::new(
                            Button::new_icon("fa fa-arrows-alt")
                                .aria_label(tr!("Show whole map"))
                                .disabled(!is_zoomed)
                                .on_activate(link.callback(|_| Msg::ButtonZoom(ZoomAction::Reset))),
                        )
                        .tip(tr!("Show whole map")),
                    )
                    .with_child(
                        Tooltip::new(
                            Button::new_icon("fa fa-minus")
                                .aria_label(tr!("Zoom out"))
                                .disabled(!is_zoomed)
                                .on_activate(link.callback(|_| Msg::ButtonZoom(ZoomAction::Out))),
                        )
                        .tip(tr!("Zoom out")),
                    )
                    .with_child(
                        Tooltip::new(
                            Button::new_icon("fa fa-plus")
                                .aria_label(tr!("Zoom in"))
                                .disabled(fully_zoomed)
                                .on_activate(link.callback(|_| Msg::ButtonZoom(ZoomAction::In))),
                        )
                        .tip(tr!("Zoom in")),
                    ),
            )
            .into()
    }

    fn changed(&mut self, ctx: &Context<Self>, old_props: &Self::Properties) -> bool {
        let props = ctx.props();
        let mut need_clustering = false;
        if props.width != old_props.width
            || props.height != old_props.height
            || props.max_zoom_level != old_props.max_zoom_level
        {
            self.target_view = ZoomInfo::new(props.width, props.height, props.max_zoom_level);
            self.shown_view = self.target_view;
            need_clustering = true;
        }
        if props.points != old_props.points {
            need_clustering = true;
            self.close_for_moved_points(&old_props.points, &props.points);
            if old_props.points.is_empty() && !props.points.is_empty() {
                self.target_view.zoom_to_points(
                    ctx.props().points.iter().map(|poi| poi.coordinates),
                    2.0 * props.info_point_radius,
                );
                self.shown_view = self.target_view;
            }
        }

        if need_clustering {
            self.cluster_points(ctx);
        }

        true
    }

    fn rendered(&mut self, ctx: &Context<Self>, _first_render: bool) {
        self.align_tooltip();
        self.update_info_alignment(ctx);
    }
}

#[cfg(test)]
mod test {
    use super::{
        Cluster, ConnectionCurve, Coordinates, MapConnection, MapPoint, connection_label,
        connection_label_fits, group_connections, place_point_labels, same_points,
    };

    #[test]
    fn test_connection_curve() {
        let left = Coordinates { x: 0.0, y: 100.0 };
        let right = Coordinates { x: 100.0, y: 100.0 };

        // bends upwards in both directions
        let curve = ConnectionCurve::new(left, 0.0, right, 0.0, false).unwrap();
        assert_eq!(curve.path(), "M0.00,100.00 Q50.00,80.00 100.00,100.00");
        assert_eq!(curve.center(), Coordinates { x: 50.0, y: 90.0 });
        let curve = ConnectionCurve::new(right, 0.0, left, 0.0, false).unwrap();
        assert_eq!(curve.path(), "M100.00,100.00 Q50.00,80.00 0.00,100.00");

        // unless opposite directions have to be kept apart
        let curve = ConnectionCurve::new(left, 0.0, right, 0.0, true).unwrap();
        assert_eq!(curve.path(), "M0.00,100.00 Q50.00,80.00 100.00,100.00");
        let curve = ConnectionCurve::new(right, 0.0, left, 0.0, true).unwrap();
        assert_eq!(curve.path(), "M100.00,100.00 Q50.00,120.00 0.00,100.00");

        // vertical curves bend to the left of the map, and start and end on the circles
        let top = Coordinates { x: 0.0, y: 0.0 };
        let bottom = Coordinates { x: 0.0, y: 100.0 };
        let curve = ConnectionCurve::new(top, 10.0, bottom, 20.0, false).unwrap();
        assert_eq!(curve.path(), "M-3.71,9.28 Q-20.00,50.00 -7.43,81.43");
        let curve = ConnectionCurve::new(bottom, 20.0, top, 10.0, false).unwrap();
        assert_eq!(curve.path(), "M-7.43,81.43 Q-20.00,50.00 -3.71,9.28");

        // nothing to draw between touching or overlapping circles
        assert_eq!(ConnectionCurve::new(top, 50.0, bottom, 50.0, false), None);
        assert_eq!(ConnectionCurve::new(top, 0.0, top, 0.0, false), None);
        // or if a circle is so big that the curve would end before it bends towards it
        assert_eq!(ConnectionCurve::new(top, 10.0, bottom, 55.0, false), None);
    }

    #[test]
    fn test_arrow_head() {
        // arrives going down, so the arrow head points down
        let curve = ConnectionCurve {
            start: Coordinates { x: 0.0, y: 0.0 },
            control: Coordinates { x: 50.0, y: 0.0 },
            end: Coordinates { x: 50.0, y: 100.0 },
        };
        assert_eq!(
            curve.arrow_head(10.0),
            "M50.00,100.00 L45.00,90.00 L55.00,90.00 Z"
        );
        assert_eq!(curve.span(), (50.0f64 * 50.0 + 100.0 * 100.0).sqrt());

        // the shadow bends less, so its control point is closer to the middle of both ends
        assert_eq!(curve.shadow_path(), "M0.00,0.00 Q37.50,25.00 50.00,100.00");
    }

    #[test]
    fn test_group_connections() {
        let connections = [
            MapConnection::new(0, 1).label("there"),
            MapConnection::new(1, 0).label("back"),
            MapConnection::new(0, 2).label("further"),
            MapConnection::new(0, 3).label("nowhere"),
        ];
        let groups = |clusters: &[&[usize]]| -> Vec<(usize, usize, Vec<String>)> {
            let clusters: Vec<Cluster> = clusters
                .iter()
                .map(|indices| Cluster {
                    center: Coordinates { x: 0.0, y: 0.0 },
                    indices: indices.to_vec(),
                })
                .collect();
            group_connections(&clusters, 3, &connections)
                .into_iter()
                .map(|group| {
                    let labels = group.connections.iter();
                    let labels = labels.filter_map(|c| c.label.as_ref().map(|l| l.to_string()));
                    (group.from, group.to, labels.collect())
                })
                .collect()
        };

        // each direction on its own, and nothing inside of a cluster or to a missing point
        assert_eq!(
            groups(&[&[0, 2], &[1]]),
            [(0, 1, vec!["there".into()]), (1, 0, vec!["back".into()])]
        );
        // a connection shows up once its points are apart
        assert_eq!(
            groups(&[&[2], &[1], &[0]]),
            [
                (2, 1, vec!["there".into()]),
                (1, 2, vec!["back".into()]),
                (2, 0, vec!["further".into()])
            ]
        );
        // and shares the curve with others between the same clusters
        assert_eq!(
            groups(&[&[0], &[1, 2]]),
            [
                (0, 1, vec!["there".into(), "further".into()]),
                (1, 0, vec!["back".into()])
            ]
        );
    }

    #[test]
    fn test_same_points() {
        let point = |x: f64, data: &'static str| MapPoint::new(Coordinates { x, y: 0.0 }, data);
        let cluster = |indices: &[usize]| Cluster {
            center: Coordinates { x: 0.0, y: 0.0 },
            indices: indices.to_vec(),
        };
        let old = [point(1.0, "a"), point(2.0, "b")];

        // new data at the same place, and points added after them, keep them
        let new = [point(1.0, "a, changed"), point(2.0, "b"), point(3.0, "c")];
        assert!(same_points(&cluster(&[0, 1]), &old, &new));
        // after removing the first point, its index belongs to the second one
        let new = [point(2.0, "b")];
        assert!(!same_points(&cluster(&[0]), &old, &new));
        assert!(!same_points(&cluster(&[1]), &old, &new));
    }

    #[test]
    fn test_connection_label() {
        let plain = MapConnection::new(0, 1);
        let migration = MapConnection::new(0, 1).label("Migration");
        let sync = MapConnection::new(0, 1).label("Sync");

        assert_eq!(connection_label(&[&plain]), None);
        assert_eq!(
            connection_label(&[&migration, &plain]).as_deref(),
            Some("Migration")
        );
        assert_eq!(
            connection_label(&[&migration, &sync, &migration]).as_deref(),
            Some("2x Migration, Sync")
        );

        // 9 characters need a connection of 126 pixels
        assert!(connection_label_fits("Migration", 126.0));
        assert!(!connection_label_fits("Migration", 125.0));
    }

    #[test]
    fn test_place_point_labels() {
        let point = |x: f64, y: f64, label: &'static str| {
            (
                Coordinates { x, y },
                10.0,
                Some(yew::AttrValue::from(label)),
            )
        };
        let place = |points: &[_]| -> Vec<(&'static str, f64, f64)> {
            place_point_labels(points, 1.0, 1000.0, 500.0)
                .into_iter()
                .map(|label| (label.anchor, label.position.x, label.position.y))
                .collect()
        };

        // to the right of the point, or to the left if the map ends there
        assert_eq!(
            place(&[point(100.0, 100.0, "one")]),
            [("start", 118.0, 100.0)]
        );
        assert_eq!(
            place(&[point(990.0, 100.0, "one")]),
            [("end", 972.0, 100.0)]
        );

        // below if there are points on both sides, or above if the map ends below
        let neighbors = [point(60.0, 100.0, "left"), point(140.0, 100.0, "right")];
        let mut points = vec![point(100.0, 100.0, "one")];
        points.extend(neighbors.clone());
        assert_eq!(place(&points)[0], ("middle", 100.0, 125.0));
        points[0] = point(100.0, 480.0, "one");
        points[1].0.y = 480.0;
        points[2].0.y = 480.0;
        assert_eq!(place(&points)[0], ("middle", 100.0, 455.0));

        // a label without room is left out
        let points = [
            point(30.0, 100.0, "one"),
            point(30.0, 200.0, "far too long for this map"),
        ];
        let labels = place_point_labels(&points, 1.0, 80.0, 500.0);
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].text, "one");
    }
}
