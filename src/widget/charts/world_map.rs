use std::marker::PhantomData;
use std::rc::Rc;

use derivative::Derivative;
use geojson::{Feature, GeoJson, Geometry};
use yew::prelude::*;

use crate::prelude::*;
use crate::widget::canvas::{Group, Path};
use crate::widget::charts::{Coordinates, Map, MapPoint, MapPointData};
use pwt_macros::{builder, widget};

// the constant size of the svg viewport. also use to project lon/lat to svg coordinates
const WIDTH: f64 = 3600.0; // use 10 units per longitude
// Aspect ratio of the equirectangular projection; it equals 2*cos(standard parallel), the
// latitude drawn at true proportions. 1.65 keeps that near 34 degrees, so latitudes poleward
// of it (most of Europe) stretch east-west and those toward the equator compress. Lower the
// ratio to move the true latitude poleward.
const WIDTH_RATIO: f64 = 1.65;
const HEIGHT: f64 = WIDTH / WIDTH_RATIO;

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

impl From<Location> for Coordinates {
    fn from(value: Location) -> Self {
        project(value)
    }
}

/// Holds a location and arbitrary data that implements [MapPointData]
///
/// Can be converted into a [MapPoint] (its location will be projected to
/// a coordinate system useful for [WorldMap])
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
    points: Vec<MapPoint<T>>,

    #[prop_or(30.0)]
    #[builder]
    /// The maximum zoom level that is allowed. Forwarded to the inner [Map].
    max_zoom_level: f64,

    #[prop_or(8.0)]
    #[builder]
    /// The radius for info points. Forwarded to the inner [Map].
    info_point_radius: f64,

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

    /// Set the points of the map. Converts the List into a list of [MapPoint].
    pub fn set_points(&mut self, points: impl Into<Vec<WorldPoint<T>>>) {
        self.points = points
            .into()
            .into_iter()
            .map(|point| point.into())
            .collect();
    }

    /// Builder style method to set the points of the map. Converts the List into a list of [MapPoint].
    pub fn points(mut self, points: impl Into<Vec<WorldPoint<T>>>) -> Self {
        self.set_points(points);
        self
    }
}

pub struct WorldMapComp<T: MapPointData> {
    shapes: Vec<FeatureShapes>,
    _phantom_data: PhantomData<T>,
}

/// The shapes of a GeoJSON feature as SVG path commands.
struct FeatureShapes {
    /// The `kind` property of the feature, so that a style sheet can tell the features apart.
    kind: Option<AttrValue>,
    /// The polygons of the feature.
    areas: AttrValue,
    /// The line strings of the feature, which are not filled.
    lines: AttrValue,
}

impl FeatureShapes {
    fn new(kind: Option<&str>, geometry: &Geometry) -> Self {
        let mut areas = Vec::new();
        let mut lines = Vec::new();
        parse_geometry(geometry, &mut areas, &mut lines);
        Self {
            kind: kind.map(|kind| kind.to_owned().into()),
            areas: areas.join(" ").into(),
            lines: lines.join(" ").into(),
        }
    }

    fn from_feature(feature: &Feature) -> Option<Self> {
        let kind = feature.property("kind").and_then(|kind| kind.as_str());
        Some(Self::new(kind, feature.geometry.as_ref()?))
    }
}

fn calculate_shapes(geojson: &GeoJson) -> Vec<FeatureShapes> {
    match geojson {
        GeoJson::Geometry(geometry) => vec![FeatureShapes::new(None, geometry)],
        GeoJson::Feature(feature) => FeatureShapes::from_feature(feature).into_iter().collect(),
        GeoJson::FeatureCollection(collection) => collection
            .into_iter()
            .filter_map(FeatureShapes::from_feature)
            .collect(),
    }
}

impl<T: MapPointData + 'static> yew::Component for WorldMapComp<T> {
    type Message = ();
    type Properties = WorldMap<T>;

    fn create(ctx: &Context<Self>) -> Self {
        Self {
            shapes: calculate_shapes(&ctx.props().map_data),
            _phantom_data: PhantomData::<T>,
        }
    }

    fn view(&self, ctx: &Context<Self>) -> Html {
        let props = ctx.props();
        let features = self.shapes.iter().map(|feature| {
            Group::new()
                .class("pwt-world-map-feature")
                .attribute("data-kind", feature.kind.clone())
                .with_child(Path::new().d(feature.areas.clone()))
                .with_child(Path::new().d(feature.lines.clone()).fill("none"))
                .into()
        });

        Map::new(Group::new().children(features))
            .with_std_props(&props.std_props)
            .listeners(&props.listeners)
            .class("pwt-world-map")
            .width(WIDTH)
            .height(HEIGHT)
            .max_zoom_level(props.max_zoom_level)
            .info_point_radius(props.info_point_radius)
            .points(props.points.clone())
            .into()
    }

    fn changed(&mut self, ctx: &Context<Self>, old_props: &Self::Properties) -> bool {
        let props = ctx.props();
        if !Rc::ptr_eq(&props.map_data, &old_props.map_data) {
            self.shapes = calculate_shapes(&props.map_data);
        }
        true
    }
}

// equirectangular projection, but with a separate scale per axis (longitude uses WIDTH/360,
// latitude uses HEIGHT/180) so the result looks closer to common maps instead of a flat 2:1 ratio
fn project(location: Location) -> Coordinates {
    Coordinates {
        x: (location.longitude + 180.0) * (WIDTH / 360.0),
        y: (90.0 - location.latitude) * (HEIGHT / 180.0),
    }
}

fn ring_to_path(coordinates: &[Vec<f64>]) -> String {
    let mut path = line_to_path(coordinates);
    path.push('Z');
    path
}

fn line_to_path(coordinates: &[Vec<f64>]) -> String {
    let mut path = String::new();
    let mut prefix = "M";
    for list in coordinates {
        if list.len() < 2 {
            continue;
        }
        let Coordinates { x, y } = project(Location::new(list[0], list[1]));
        path.push_str(&format!("{prefix}{:.2},{:.2}", x, y));
        prefix = "L";
    }
    path
}

fn parse_geometry(geometry: &Geometry, areas: &mut Vec<String>, lines: &mut Vec<String>) {
    match &geometry.value {
        geojson::Value::Polygon(polygon) => {
            areas.append(&mut polygon.iter().map(|ring| ring_to_path(ring)).collect());
        }
        geojson::Value::MultiPolygon(items) => {
            for poly in items {
                areas.append(&mut poly.iter().map(|ring| ring_to_path(ring)).collect())
            }
        }
        geojson::Value::LineString(line) => lines.push(line_to_path(line)),
        geojson::Value::MultiLineString(line) => {
            lines.append(&mut line.iter().map(|ring| line_to_path(ring)).collect())
        }
        geojson::Value::GeometryCollection(items) => {
            for geom in items {
                parse_geometry(geom, areas, lines);
            }
        }
        geojson::Value::Point(_) => {}
        geojson::Value::MultiPoint(_) => {}
    }
}
