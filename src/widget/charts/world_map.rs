use std::collections::BTreeMap;
use std::fmt::Write;
use std::marker::PhantomData;
use std::rc::Rc;

use derivative::Derivative;
use geojson::{Feature, GeoJson, Geometry};
use gloo_timers::callback::Interval;
use yew::prelude::*;
use yew::virtual_dom::{VComp, VNode};

use crate::prelude::*;
use crate::props::{IntoStorageLocation, StorageLocation};
use crate::state::PersistentState;
use crate::widget::canvas::{Group, Path};
use crate::widget::charts::alpha_image::alpha_image_data_url;
use crate::widget::charts::{Coordinates, Map, MapConnection, MapPoint, MapPointData};
use crate::widget::{Button, Tooltip};
use pwt_macros::{builder, widget};

// the constant size of the svg viewport. also use to project lon/lat to svg coordinates
const WIDTH: f64 = 3600.0; // use 10 units per longitude
// Aspect ratio of the equirectangular projection; it equals 2*cos(standard parallel), the
// latitude drawn at true proportions. 1.65 keeps that near 34 degrees, so latitudes poleward
// of it (most of Europe) stretch east-west and those toward the equator compress. Lower the
// ratio to move the true latitude poleward.
const WIDTH_RATIO: f64 = 1.65;

// how many units the radius of the earth has, so that the equator is as long as the map is wide
const EARTH_RADIUS: f64 = WIDTH / std::f64::consts::TAU;

// The coefficients of the polynomial of the Patterson projection, as PROJ has them, and how far
// it puts the poles from the equator in radii of the earth.
const PATTERSON_K1: f64 = 1.0148;
const PATTERSON_K2: f64 = 0.23185;
const PATTERSON_K3: f64 = -0.14499;
const PATTERSON_K4: f64 = 0.02406;
const PATTERSON_POLE: f64 = 1.790_857_183_253_272_3;

// The side length of the regions that the shapes of the map are split into. A browser skips the
// paths outside of the area it has to draw, which is much cheaper than clipping one huge path.
const REGION_SIZE: f64 = WIDTH / 12.0;

// the distance between the lines of the graticule in degrees
const GRATICULE_STEP: usize = 30;

// The size of the image that shades the night, which has one pixel per two degrees. It is
// stretched over the map, which makes the already soft edge of the night even smoother. It shows
// the world twice, to also cover the space to the left and right of the map in a wide container.
const NIGHT_IMAGE_WIDTH: usize = 360;
const NIGHT_IMAGE_HEIGHT: usize = 90;

// where the image that shades the night starts and how wide it is on the map
const NIGHT_IMAGE_X: f64 = -WIDTH / 2.0;
const NIGHT_IMAGE_SPAN: f64 = WIDTH * 2.0;

// The sine of how far the sun is below the horizon when it is as dark as it gets on the map, in
// between is twilight. 12 degrees are the end of the nautical twilight.
const NIGHT_SIN_DEPTH: f64 = 0.2079;

// how often the night moves on in milliseconds, the sun does a quarter of a degree per minute
const NIGHT_UPDATE_INTERVAL: u32 = 60_000;

/// Represents a Location in the world using the geographic coordinate system.
#[derive(Clone, Copy, PartialEq)]
pub struct Location {
    pub longitude: f64,
    pub latitude: f64,
}

impl Location {
    /// Create a new location from longitude and latitude
    pub fn new(longitude: f64, latitude: f64) -> Self {
        Self {
            longitude,
            latitude,
        }
    }
}

/// Projects the location as a [WorldMap] with the default [Projection] does.
impl From<Location> for Coordinates {
    fn from(value: Location) -> Self {
        Projection::default().project(value)
    }
}

/// How a [WorldMap] draws the surface of the earth on a flat map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Projection {
    /// Longitude and latitude in even steps, with the map 1.65 times as wide as high. Shapes are
    /// true at about 34 degrees north and south, closer to the equator they are too narrow and
    /// further away too wide.
    #[default]
    Equirectangular,
    /// The cylindrical projection by Tom Patterson, Bojan Šavrič and Bernhard Jenny, made for
    /// maps of the whole world. Shapes are true at the equator and get wider away from it, by
    /// 13% at 45 degrees and 45% at 60 degrees. Areas grow toward the poles, but much less
    /// than in the Mercator projection. The map is 1.75 times as wide as high.
    Patterson,
}

/// Holds a location and arbitrary data that implements [MapPointData]
///
/// Can be converted into a [MapPoint] (its location will be projected to
/// a coordinate system useful for [WorldMap] with the default [Projection])
#[derive(Clone, PartialEq)]
pub struct WorldPoint<T: MapPointData> {
    pub location: Location,
    pub data: T,
}

impl<T: MapPointData> From<WorldPoint<T>> for MapPoint<T> {
    fn from(value: WorldPoint<T>) -> Self {
        MapPoint {
            coordinates: value.location.into(),
            data: value.data,
        }
    }
}

/// A world map using GeoJSON data to draw SVG lines and polygons.
///
/// The features are drawn in their order, the polygons of a feature as areas and its line strings
/// as lines. Each feature has its `kind` property as `data-kind` attribute for the style sheet.
#[widget(pwt=crate,comp=WorldMapComp<T>, @element)]
#[builder]
#[derive(Properties, Derivative, Clone)]
#[derivative(PartialEq)]
pub struct WorldMap<T: MapPointData + 'static> {
    #[prop_or_default]
    /// A list of points to highlight on the map.
    points: Vec<WorldPoint<T>>,

    #[prop_or_default]
    #[builder]
    /// A list of connections to draw between the points of the map. Forwarded to the inner [Map].
    connections: Vec<MapConnection>,

    #[prop_or_default]
    #[builder]
    /// How the map draws the surface of the earth.
    projection: Projection,

    #[prop_or(30.0)]
    #[builder]
    /// The maximum zoom level that is allowed. Forwarded to the inner [Map].
    max_zoom_level: f64,

    #[prop_or(8.0)]
    #[builder]
    /// The radius for info points. Forwarded to the inner [Map].
    info_point_radius: f64,

    #[prop_or_default]
    #[builder]
    /// Shade the part of the world where it currently is night.
    ///
    /// The user can change that with a button on the map.
    show_night: bool,

    #[prop_or_default]
    /// Where to remember what the user changed on the map.
    ///
    /// A map that is created later with the same state ID restores it.
    state_id: Option<StorageLocation>,

    #[prop_or_default]
    #[builder]
    /// Show the labels of the points next to them. Forwarded to the inner [Map].
    show_labels: bool,

    #[prop_or_default]
    /// Shown in a corner of the map. Forwarded to the inner [Map].
    status: Option<Html>,

    // the map is big, and it would be compared for every render of the parent otherwise
    #[derivative(PartialEq(compare_with = "Rc::ptr_eq"))]
    map_data: Rc<GeoJson>,
}

impl<T: MapPointData> WorldMap<T> {
    /// Creates a new WorldMap, takes the necessary GeoJson as Rc to not copy data unnecessarily
    /// around
    pub fn new(map_data: Rc<GeoJson>) -> Self {
        yew::props!(Self { map_data })
    }

    /// Builder style method to set the persistent state ID.
    pub fn state_id(mut self, state_id: impl IntoStorageLocation) -> Self {
        self.set_state_id(state_id);
        self
    }

    /// Method to set the persistent state ID.
    pub fn set_state_id(&mut self, state_id: impl IntoStorageLocation) {
        self.state_id = state_id.into_storage_location();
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

    /// Set the points of the map.
    pub fn set_points(&mut self, points: impl Into<Vec<WorldPoint<T>>>) {
        self.points = points.into();
    }

    /// Builder style method to set the points of the map.
    pub fn points(mut self, points: impl Into<Vec<WorldPoint<T>>>) -> Self {
        self.set_points(points);
        self
    }
}

pub enum Msg {
    UpdateNight,
    ToggleNight,
}

pub struct WorldMapComp<T: MapPointData> {
    shapes: Rc<Vec<FeatureShapes>>,
    // what the user chose with the button, if anything
    show_night: Option<bool>,
    // the image that shades the night as data URL, with the timer that updates it
    night: Option<(AttrValue, Interval)>,
    _phantom_data: PhantomData<T>,
}

/// The shapes of a GeoJSON feature as SVG path commands, with one path per region of the map.
struct FeatureShapes {
    /// The `kind` property of the feature, so that a style sheet can tell the features apart.
    kind: Option<AttrValue>,
    /// The polygons of the feature.
    areas: Vec<AttrValue>,
    /// The line strings of the feature, which are not filled.
    lines: Vec<AttrValue>,
}

impl FeatureShapes {
    fn new(projection: Projection, kind: Option<&str>, geometry: &Geometry) -> Self {
        let mut areas = RegionPaths::default();
        let mut lines = RegionPaths::default();
        add_geometry(projection, geometry, &mut areas, &mut lines);
        Self {
            kind: kind.map(|kind| kind.to_owned().into()),
            areas: areas.into_paths(),
            lines: lines.into_paths(),
        }
    }

    fn from_feature(projection: Projection, feature: &Feature) -> Option<Self> {
        let kind = feature.property("kind").and_then(|kind| kind.as_str());
        Some(Self::new(projection, kind, feature.geometry.as_ref()?))
    }
}

/// Collects path commands with one path per region of the map.
///
/// Shapes are not cut at the borders of the regions, so a path can reach into the neighboring
/// regions.
#[derive(Default)]
struct RegionPaths(BTreeMap<(i32, i32), String>);

impl RegionPaths {
    /// Adds lines to the path of the region with the center of the bounding box of the first one.
    ///
    /// The rings of a polygon have to stay together that way, since a hole only cuts out of the
    /// shapes of its own path.
    fn add(&mut self, projection: Projection, lines: &[Vec<Vec<f64>>], close: bool) {
        let lines: Vec<Vec<Coordinates>> = lines
            .iter()
            .map(|line| {
                line.iter()
                    .filter(|position| position.len() >= 2)
                    .map(|position| projection.project(Location::new(position[0], position[1])))
                    .collect()
            })
            .collect();
        let Some(first) = lines.iter().find(|line| !line.is_empty()) else {
            return;
        };

        let (mut min, mut max) = (first[0], first[0]);
        for point in first {
            min = Coordinates {
                x: min.x.min(point.x),
                y: min.y.min(point.y),
            };
            max = Coordinates {
                x: max.x.max(point.x),
                y: max.y.max(point.y),
            };
        }
        let region = (
            ((min.x + max.x) / 2.0 / REGION_SIZE) as i32,
            ((min.y + max.y) / 2.0 / REGION_SIZE) as i32,
        );

        let path = self.0.entry(region).or_default();
        for line in lines.iter().filter(|line| !line.is_empty()) {
            let mut command = 'M';
            for point in line {
                // writing to a String never fails
                let _ = write!(path, "{command}{:.2},{:.2}", point.x, point.y);
                command = 'L';
            }
            if close {
                path.push('Z');
            }
        }
    }

    fn into_paths(self) -> Vec<AttrValue> {
        self.0.into_values().map(AttrValue::from).collect()
    }
}

fn add_geometry(
    projection: Projection,
    geometry: &Geometry,
    areas: &mut RegionPaths,
    lines: &mut RegionPaths,
) {
    match &geometry.value {
        geojson::Value::Polygon(rings) => areas.add(projection, rings, true),
        geojson::Value::MultiPolygon(polygons) => {
            for rings in polygons {
                areas.add(projection, rings, true);
            }
        }
        geojson::Value::LineString(line) => {
            lines.add(projection, std::slice::from_ref(line), false)
        }
        geojson::Value::MultiLineString(multi_line) => {
            for line in multi_line {
                lines.add(projection, std::slice::from_ref(line), false);
            }
        }
        geojson::Value::GeometryCollection(geometries) => {
            for geometry in geometries {
                add_geometry(projection, geometry, areas, lines);
            }
        }
        geojson::Value::Point(_) | geojson::Value::MultiPoint(_) => {}
    }
}

fn calculate_shapes(geojson: &GeoJson, projection: Projection) -> Vec<FeatureShapes> {
    match geojson {
        GeoJson::Geometry(geometry) => vec![FeatureShapes::new(projection, None, geometry)],
        GeoJson::Feature(feature) => FeatureShapes::from_feature(projection, feature)
            .into_iter()
            .collect(),
        GeoJson::FeatureCollection(collection) => collection
            .into_iter()
            .filter_map(|feature| FeatureShapes::from_feature(projection, feature))
            .collect(),
    }
}

/// The path commands for the lines of constant latitude and longitude.
fn graticule(projection: Projection) -> String {
    let height = projection.height();
    let mut path = String::new();
    for longitude in (GRATICULE_STEP..360).step_by(GRATICULE_STEP) {
        let x = projection
            .project(Location::new(longitude as f64 - 180.0, 0.0))
            .x;
        let _ = write!(path, "M{x:.2},0V{height:.2}");
    }
    for colatitude in (GRATICULE_STEP..180).step_by(GRATICULE_STEP) {
        let y = projection
            .project(Location::new(0.0, 90.0 - colatitude as f64))
            .y;
        let _ = write!(path, "M0,{y:.2}H{WIDTH:.2}");
    }
    path
}

/// Where on the world the sun is in the zenith.
struct Sun(Location);

impl Sun {
    /// The position of the sun at the given time in milliseconds since the Unix epoch.
    ///
    /// Uses the low precision formulas of the Astronomical Almanac, which are far more accurate
    /// than what one can see on a map of the world.
    fn at(time: f64) -> Self {
        // days since 2000-01-01 12:00 UTC
        let days = time / 86_400_000.0 - 10_957.5;

        let mean_longitude = (280.460 + 0.985_647_4 * days).to_radians();
        let mean_anomaly = (357.528 + 0.985_600_3 * days).to_radians();
        let ecliptic_longitude = mean_longitude
            + (1.915 * mean_anomaly.sin() + 0.020 * (2.0 * mean_anomaly).sin()).to_radians();
        let obliquity = (23.439 - 0.000_000_4 * days).to_radians();

        let declination = (obliquity.sin() * ecliptic_longitude.sin()).asin();
        let right_ascension =
            (obliquity.cos() * ecliptic_longitude.sin()).atan2(ecliptic_longitude.cos());
        // how far the earth has turned, as sidereal time of the prime meridian
        let rotation = (280.460_618_37 + 360.985_647_366_29 * days).to_radians();

        let longitude = (right_ascension - rotation).to_degrees();
        Self(Location::new(
            (longitude + 180.0).rem_euclid(360.0) - 180.0,
            declination.to_degrees(),
        ))
    }

    /// How dark it is everywhere on the world, from 0 for daylight to 255 for the night.
    ///
    /// Returns the rows of the night image from north to south, each from west to east.
    fn night_shade(&self, projection: Projection) -> Vec<u8> {
        let (sin_declination, cos_declination) = self.0.latitude.to_radians().sin_cos();
        // the cosine of the hour angle of each column, the angle between its meridian and the one
        // of the sun
        let cos_hour_angle: Vec<f64> = (0..NIGHT_IMAGE_WIDTH)
            .map(|column| {
                let x = NIGHT_IMAGE_X
                    + (column as f64 + 0.5) * (NIGHT_IMAGE_SPAN / NIGHT_IMAGE_WIDTH as f64);
                let longitude = projection.unproject(Coordinates { x, y: 0.0 }).longitude;
                (longitude - self.0.longitude).to_radians().cos()
            })
            .collect();

        let mut shade = Vec::with_capacity(NIGHT_IMAGE_WIDTH * NIGHT_IMAGE_HEIGHT);
        for row in 0..NIGHT_IMAGE_HEIGHT {
            // The image is stretched evenly over the map, so the latitude of a row is the one the
            // projection has there.
            let y = (row as f64 + 0.5) * (projection.height() / NIGHT_IMAGE_HEIGHT as f64);
            let latitude = projection.unproject(Coordinates { x: 0.0, y }).latitude;
            let (sin_latitude, cos_latitude) = latitude.to_radians().sin_cos();
            for cos_hour_angle in &cos_hour_angle {
                // the sine of the altitude of the sun, which is negative below the horizon
                let sin_altitude = sin_latitude * sin_declination
                    + cos_latitude * cos_declination * cos_hour_angle;
                let depth = (-sin_altitude / NIGHT_SIN_DEPTH).clamp(0.0, 1.0);
                // ease in and out of the twilight
                let depth = depth * depth * (3.0 - 2.0 * depth);
                shade.push((depth * 255.0).round() as u8);
            }
        }
        shade
    }

    /// Renders the shade of the night as black image and returns it as data URL.
    fn night_image(&self, projection: Projection) -> AttrValue {
        let shade = self.night_shade(projection);
        alpha_image_data_url(NIGHT_IMAGE_WIDTH, NIGHT_IMAGE_HEIGHT, &shade).into()
    }
}

/// The background of a [WorldMap].
///
/// The shapes are big, and a [Map] renders a lot while it is panned and zoomed. Comparing them
/// by reference lets yew skip them then.
#[derive(Properties, Clone, Derivative)]
#[derivative(PartialEq)]
struct WorldMapShapes {
    #[derivative(PartialEq(compare_with = "Rc::ptr_eq"))]
    shapes: Rc<Vec<FeatureShapes>>,
    night: Option<AttrValue>,
    projection: Projection,
}

struct WorldMapShapesComp;

impl Component for WorldMapShapesComp {
    type Message = ();
    type Properties = WorldMapShapes;

    fn create(_ctx: &Context<Self>) -> Self {
        Self
    }

    fn view(&self, ctx: &Context<Self>) -> Html {
        let props = ctx.props();
        let features = props.shapes.iter().map(|feature| {
            Group::new()
                .class("pwt-world-map-feature")
                .attribute("data-kind", feature.kind.clone())
                .children(
                    feature
                        .areas
                        .iter()
                        .map(|path| Path::new().d(path.clone()).into()),
                )
                .children(
                    feature
                        .lines
                        .iter()
                        .map(|path| Path::new().d(path.clone()).fill("none").into()),
                )
                .into()
        });

        let night = props.night.clone().map(|night| {
            html! {
                <image
                    class="pwt-world-map-night"
                    href={night}
                    x={NIGHT_IMAGE_X.to_string()}
                    width={NIGHT_IMAGE_SPAN.to_string()}
                    height={props.projection.height().to_string()}
                    preserveAspectRatio="none"
                />
            }
        });

        Group::new()
            .with_child(
                Path::new()
                    .class("pwt-world-map-graticule")
                    .d(graticule(props.projection)),
            )
            .children(features)
            .with_optional_child(night)
            .into()
    }
}

impl From<WorldMapShapes> for VNode {
    fn from(val: WorldMapShapes) -> Self {
        VComp::new::<WorldMapShapesComp>(Rc::new(val), None).into()
    }
}

impl<T: MapPointData + 'static> WorldMapComp<T> {
    fn show_night(&self, ctx: &Context<Self>) -> bool {
        self.show_night.unwrap_or(ctx.props().show_night)
    }

    // Maps only read the choice of the user from the storage when they are created or get another
    // state ID or default. Others that are already shown with the same state ID keep their own
    // choice.
    fn load_show_night(&mut self, ctx: &Context<Self>) {
        self.show_night = match &ctx.props().state_id {
            Some(state_id) => *PersistentState::<Option<bool>>::new(state_id.clone()),
            None => None,
        };
    }

    fn update_night(&mut self, ctx: &Context<Self>) {
        self.night = if self.show_night(ctx) {
            let image = Sun::at(js_sys::Date::now()).night_image(ctx.props().projection);
            let timer = match self.night.take() {
                Some((_, timer)) => timer,
                None => {
                    let link = ctx.link().clone();
                    Interval::new(NIGHT_UPDATE_INTERVAL, move || {
                        link.send_message(Msg::UpdateNight)
                    })
                }
            };
            Some((image, timer))
        } else {
            None
        };
    }
}

impl<T: MapPointData + 'static> yew::Component for WorldMapComp<T> {
    type Message = Msg;
    type Properties = WorldMap<T>;

    fn create(ctx: &Context<Self>) -> Self {
        let mut this = Self {
            shapes: Rc::new(calculate_shapes(
                &ctx.props().map_data,
                ctx.props().projection,
            )),
            show_night: None,
            night: None,
            _phantom_data: PhantomData::<T>,
        };
        this.load_show_night(ctx);
        this.update_night(ctx);
        this
    }

    fn update(&mut self, ctx: &Context<Self>, msg: Self::Message) -> bool {
        match msg {
            Msg::UpdateNight => self.update_night(ctx),
            Msg::ToggleNight => {
                let show_night = Some(!self.show_night(ctx));
                self.show_night = show_night;
                if let Some(state_id) = &ctx.props().state_id {
                    PersistentState::<Option<bool>>::new(state_id.clone()).update(show_night);
                }
                self.update_night(ctx);
            }
        }
        true
    }

    fn view(&self, ctx: &Context<Self>) -> Html {
        let props = ctx.props();
        let shapes = Rc::clone(&self.shapes);
        let night = self.night.as_ref().map(|(image, _)| image.clone());

        let show_night = self.show_night(ctx);
        let night_label = tr!("Show where it is night");
        let night_button = Tooltip::new(
            Button::new_icon("fa fa-moon-o")
                .aria_label(night_label.clone())
                .pressed(show_night)
                .attribute("aria-pressed", show_night.to_string())
                .on_activate(ctx.link().callback(|_| Msg::ToggleNight)),
        )
        .tip(night_label);

        let mut map = Map::new(WorldMapShapes {
            shapes,
            night,
            projection: props.projection,
        });
        if let Some(status) = &props.status {
            map.set_status(status.clone());
        }

        map.with_std_props(&props.std_props)
            .listeners(&props.listeners)
            .class("pwt-world-map")
            .tools(vec![night_button.into()])
            .show_labels(props.show_labels)
            .width(WIDTH)
            .height(props.projection.height())
            .max_zoom_level(props.max_zoom_level)
            .info_point_radius(props.info_point_radius)
            .points(
                props
                    .points
                    .iter()
                    .map(|point| {
                        let coordinates = props.projection.project(point.location);
                        MapPoint::new(coordinates, point.data.clone())
                    })
                    .collect::<Vec<_>>(),
            )
            .connections(props.connections.clone())
            .into()
    }

    fn changed(&mut self, ctx: &Context<Self>, old_props: &Self::Properties) -> bool {
        let props = ctx.props();
        let projection_changed = props.projection != old_props.projection;
        if !Rc::ptr_eq(&props.map_data, &old_props.map_data) || projection_changed {
            self.shapes = Rc::new(calculate_shapes(&props.map_data, props.projection));
        }
        if props.show_night != old_props.show_night || props.state_id != old_props.state_id {
            self.load_show_night(ctx);
            self.update_night(ctx);
        } else if projection_changed {
            // the rows of the image are placed with the projection
            self.update_night(ctx);
        }
        true
    }
}

impl Projection {
    /// The height of the map, which is always `WIDTH` wide.
    fn height(self) -> f64 {
        match self {
            Projection::Equirectangular => WIDTH / WIDTH_RATIO,
            Projection::Patterson => 2.0 * PATTERSON_POLE * EARTH_RADIUS,
        }
    }

    /// Where the map shows the given location. Longitude is the same for every projection.
    fn project(self, location: Location) -> Coordinates {
        let y = match self {
            Projection::Equirectangular => (90.0 - location.latitude) * (self.height() / 180.0),
            Projection::Patterson => {
                (PATTERSON_POLE - patterson_y(location.latitude)) * EARTH_RADIUS
            }
        };
        Coordinates {
            x: (location.longitude + 180.0) * (WIDTH / 360.0),
            y,
        }
    }

    /// The location that the map shows at the given coordinates.
    fn unproject(self, coordinates: Coordinates) -> Location {
        let latitude = match self {
            Projection::Equirectangular => 90.0 - coordinates.y * (180.0 / self.height()),
            Projection::Patterson => {
                patterson_latitude(PATTERSON_POLE - coordinates.y / EARTH_RADIUS)
            }
        };
        Location {
            longitude: coordinates.x * (360.0 / WIDTH) - 180.0,
            latitude,
        }
    }
}

// how far the Patterson projection puts a latitude from the equator, in radii of the earth
fn patterson_y(latitude: f64) -> f64 {
    let phi = latitude.to_radians();
    let phi2 = phi * phi;
    phi * (PATTERSON_K1
        + phi2 * phi2 * (PATTERSON_K2 + phi2 * (PATTERSON_K3 + PATTERSON_K4 * phi2)))
}

// The latitude that the Patterson projection puts at the given distance from the equator. The
// polynomial has no inverse of its own, so this finds it with Newton's method like PROJ does,
// which takes a few steps as the polynomial grows steadily.
fn patterson_latitude(y: f64) -> f64 {
    let y = y.clamp(-PATTERSON_POLE, PATTERSON_POLE);
    let mut phi = y;
    for _ in 0..100 {
        let phi2 = phi * phi;
        let phi4 = phi2 * phi2;
        let value = phi
            * (PATTERSON_K1 + phi4 * (PATTERSON_K2 + PATTERSON_K3 * phi2 + PATTERSON_K4 * phi4))
            - y;
        let slope = PATTERSON_K1
            + phi4 * (5.0 * PATTERSON_K2 + 7.0 * PATTERSON_K3 * phi2 + 9.0 * PATTERSON_K4 * phi4);
        let step = value / slope;
        phi -= step;
        if step.abs() < 1e-12 {
            break;
        }
    }
    phi.to_degrees().clamp(-90.0, 90.0)
}

#[cfg(test)]
mod test {
    use geojson::{Geometry, Value};

    use super::{
        EARTH_RADIUS, FeatureShapes, Location, NIGHT_IMAGE_HEIGHT, NIGHT_IMAGE_SPAN,
        NIGHT_IMAGE_WIDTH, NIGHT_IMAGE_X, PATTERSON_POLE, Projection, Sun, WIDTH, graticule,
        patterson_y,
    };

    const PROJECTIONS: [Projection; 2] = [Projection::Equirectangular, Projection::Patterson];

    // a square with the given corner and side length in degrees
    fn square(longitude: f64, latitude: f64, size: f64) -> Vec<Vec<f64>> {
        vec![
            vec![longitude, latitude],
            vec![longitude + size, latitude],
            vec![longitude + size, latitude + size],
            vec![longitude, latitude + size],
            vec![longitude, latitude],
        ]
    }

    fn shapes(value: Value) -> (Vec<String>, Vec<String>) {
        let shapes = FeatureShapes::new(Projection::default(), None, &Geometry::new(value));
        let strings = |paths: &[yew::AttrValue]| -> Vec<String> {
            paths.iter().map(|path| path.to_string()).collect()
        };
        (strings(&shapes.areas), strings(&shapes.lines))
    }

    #[test]
    fn test_split_by_region() {
        let europe = square(10.0, 40.0, 10.0);
        let australia = square(130.0, -30.0, 10.0);
        let europe_path =
            "M1900.00,606.06L2000.00,606.06L2000.00,484.85L1900.00,484.85L1900.00,606.06";

        // far apart, so they end up in a path each
        let polygons = vec![vec![europe.clone()], vec![australia.clone()]];
        let (areas, lines) = shapes(Value::MultiPolygon(polygons));
        assert_eq!(areas.len(), 2);
        assert_eq!(areas[0], format!("{europe_path}Z"));
        assert!(lines.is_empty());

        // a hole has to be in the path of its polygon, even if it is in another region
        let hole = square(-170.0, -80.0, 1.0);
        let polygons = vec![vec![europe.clone(), hole], vec![australia.clone()]];
        let (with_hole, _) = shapes(Value::MultiPolygon(polygons));
        assert_eq!(with_hole.len(), 2);
        assert!(with_hole[0].starts_with(&areas[0]));
        assert!(with_hole[0].len() > areas[0].len() && with_hole[0].ends_with('Z'));
        assert_eq!(with_hole[1], areas[1]);

        // lines are not closed and each one is on its own
        let (areas, lines) = shapes(Value::MultiLineString(vec![europe, australia]));
        assert!(areas.is_empty());
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], europe_path);
    }

    #[test]
    fn test_unproject() {
        let locations = [
            (0.0, 0.0),
            (16.37, 48.21),
            (-122.42, 37.77),
            (174.76, -36.85),
            (18.96, 69.65),
            (-180.0, 90.0),
            (180.0, -90.0),
        ];
        for projection in PROJECTIONS {
            for (longitude, latitude) in locations {
                let location =
                    projection.unproject(projection.project(Location::new(longitude, latitude)));
                let message = format!("{projection:?} {longitude} {latitude}");
                assert!((location.longitude - longitude).abs() < 1e-9, "{message}");
                assert!((location.latitude - latitude).abs() < 1e-9, "{message}");
            }
        }
    }

    #[test]
    fn test_patterson() {
        let projection = Projection::Patterson;
        let equator = projection.height() / 2.0;

        // how far PROJ puts these latitudes from the equator, in radii of the earth
        let distances = [
            (30.0, 0.538_979),
            (48.21, 0.913_454),
            (59.33, 1.174_703),
            (69.65, 1.419_785),
            (84.0, 1.700_208),
            (-60.0, -1.190_878),
        ];
        for (latitude, distance) in distances {
            let y = projection.project(Location::new(0.0, latitude)).y;
            let got = (equator - y) / EARTH_RADIUS;
            assert!((got - distance).abs() < 1e-6, "{latitude}: {got}");
        }
        assert!((patterson_y(90.0) - PATTERSON_POLE).abs() < 1e-12);

        // the poles are the edges of the map
        let north_west = projection.project(Location::new(-180.0, 90.0));
        assert!(north_west.x.abs() < 1e-9 && north_west.y.abs() < 1e-9);
        let south_east = projection.project(Location::new(180.0, -90.0));
        assert!((south_east.x - WIDTH).abs() < 1e-9);
        assert!((south_east.y - projection.height()).abs() < 1e-9);
        assert!((WIDTH / projection.height() - 1.754).abs() < 1e-3);

        // How long a small step north is on the map, compared to the same distance east. Shapes
        // are almost true at the equator and 13% too wide at 45 degrees.
        for (latitude, expected) in [(0.0, 1.0148), (45.0, 0.8832)] {
            let start = projection.project(Location::new(0.0, latitude));
            let north = projection.project(Location::new(0.0, latitude + 0.001));
            let east_step = 0.001 / f64::cos(latitude.to_radians());
            let east = projection.project(Location::new(east_step, latitude));
            let ratio = (start.y - north.y) / (east.x - start.x);
            assert!((ratio - expected).abs() < 1e-3, "{latitude}: {ratio}");
        }
    }

    #[test]
    fn test_graticule() {
        let cases = [
            (
                Projection::Equirectangular,
                "M1800.00,0V2181.82",
                "M0,1090.91H3600.00",
            ),
            (
                Projection::Patterson,
                "M1800.00,0V2052.17",
                "M0,1026.09H3600.00",
            ),
        ];
        for (projection, prime_meridian, equator) in cases {
            let path = graticule(projection);
            assert!(path.contains(prime_meridian), "{path}");
            assert!(path.contains(equator), "{path}");
            // 11 meridians and 5 parallels, the edges of the map have none
            assert_eq!(path.matches('M').count(), 16);
        }
    }

    #[test]
    fn test_sun() {
        let close = |a: f64, b: f64| (a - b).abs() < 0.2;

        // 2026-06-21 12:00 UTC, the day of the solstice. The sun is a bit late then.
        let sun = Sun::at(1_782_043_200_000.0);
        assert!(close(sun.0.latitude, 23.44), "{}", sun.0.latitude);
        assert!(close(sun.0.longitude, 0.46), "{}", sun.0.longitude);

        // 2026-11-03 12:00 UTC, when the sun is the most ahead of the clock
        let sun = Sun::at(1_793_707_200_000.0);
        assert!(close(sun.0.latitude, -15.1), "{}", sun.0.latitude);
        assert!(close(sun.0.longitude, -4.1), "{}", sun.0.longitude);

        // 2026-03-20 14:46 UTC, the equinox
        let sun = Sun::at(1_774_017_960_000.0);
        assert!(close(sun.0.latitude, 0.0), "{}", sun.0.latitude);
    }

    #[test]
    fn test_night_shade() {
        for projection in PROJECTIONS {
            // noon at the prime meridian at the solstice
            let shade = Sun::at(1_782_043_200_000.0).night_shade(projection);
            assert_eq!(shade.len(), NIGHT_IMAGE_WIDTH * NIGHT_IMAGE_HEIGHT);
            // the pixel of the image that is shown at the given location
            let at = |longitude: i32, latitude: i32| {
                let point = projection.project(Location::new(longitude as f64, latitude as f64));
                let column =
                    (point.x - NIGHT_IMAGE_X) / NIGHT_IMAGE_SPAN * NIGHT_IMAGE_WIDTH as f64;
                let row = point.y / projection.height() * NIGHT_IMAGE_HEIGHT as f64;
                shade[row as usize * NIGHT_IMAGE_WIDTH + column as usize]
            };

            // day where the sun is, and at the north pole all around
            assert_eq!(at(0, 23), 0, "{projection:?}");
            assert_eq!(at(179, 89), 0, "{projection:?}");
            // night on the other side, and at the south pole all around
            assert_eq!(at(-180, -23), 255, "{projection:?}");
            assert_eq!(at(0, -89), 255, "{projection:?}");
            // twilight where the sun just went down
            let twilight = at(95, 0);
            assert!(twilight > 0 && twilight < 255, "{projection:?} {twilight}");
            // the same once around the world
            assert_eq!(at(95 - 360, 0), twilight, "{projection:?}");
        }
    }
}
