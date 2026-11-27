use std::collections::BTreeMap;
use std::fmt::Write;
use std::marker::PhantomData;
use std::rc::Rc;

use derivative::Derivative;
use geojson::{Feature, GeoJson, Geometry};
use yew::prelude::*;
use yew::virtual_dom::{VComp, VNode};

use crate::prelude::*;
use crate::widget::canvas::{Group, Path};
use crate::widget::charts::{Coordinates, Map, MapConnection, MapPoint, MapPointData};
use pwt_macros::{builder, widget};

// the constant size of the svg viewport. also use to project lon/lat to svg coordinates
const WIDTH: f64 = 3600.0; // use 10 units per longitude
// Aspect ratio of the equirectangular projection; it equals 2*cos(standard parallel), the
// latitude drawn at true proportions. 1.65 keeps that near 34 degrees, so latitudes poleward
// of it (most of Europe) stretch east-west and those toward the equator compress. Lower the
// ratio to move the true latitude poleward.
const WIDTH_RATIO: f64 = 1.65;
const HEIGHT: f64 = WIDTH / WIDTH_RATIO;

// The side length of the regions that the shapes of the map are split into. A browser skips the
// paths outside of the area it has to draw, which is much cheaper than clipping one huge path.
const REGION_SIZE: f64 = WIDTH / 12.0;

// the distance between the lines of the graticule in degrees
const GRATICULE_STEP: usize = 30;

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

    #[prop_or_default]
    #[builder]
    /// A list of connections to draw between the points of the map. Forwarded to the inner [Map].
    connections: Vec<MapConnection>,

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
    shapes: Rc<Vec<FeatureShapes>>,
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
    fn new(kind: Option<&str>, geometry: &Geometry) -> Self {
        let mut areas = RegionPaths::default();
        let mut lines = RegionPaths::default();
        add_geometry(geometry, &mut areas, &mut lines);
        Self {
            kind: kind.map(|kind| kind.to_owned().into()),
            areas: areas.into_paths(),
            lines: lines.into_paths(),
        }
    }

    fn from_feature(feature: &Feature) -> Option<Self> {
        let kind = feature.property("kind").and_then(|kind| kind.as_str());
        Some(Self::new(kind, feature.geometry.as_ref()?))
    }
}

/// Collects path commands, grouped by the region of the map they draw in.
#[derive(Default)]
struct RegionPaths(BTreeMap<(i32, i32), String>);

impl RegionPaths {
    /// Adds lines to the path of the region that the first one is in.
    ///
    /// The rings of a polygon have to stay together that way, since a hole only cuts out of the
    /// shapes of its own path.
    fn add(&mut self, lines: &[Vec<Vec<f64>>], close: bool) {
        let lines: Vec<Vec<Coordinates>> = lines
            .iter()
            .map(|line| {
                line.iter()
                    .filter(|position| position.len() >= 2)
                    .map(|position| project(Location::new(position[0], position[1])))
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

fn add_geometry(geometry: &Geometry, areas: &mut RegionPaths, lines: &mut RegionPaths) {
    match &geometry.value {
        geojson::Value::Polygon(rings) => areas.add(rings, true),
        geojson::Value::MultiPolygon(polygons) => {
            for rings in polygons {
                areas.add(rings, true);
            }
        }
        geojson::Value::LineString(line) => lines.add(std::slice::from_ref(line), false),
        geojson::Value::MultiLineString(multi_line) => {
            for line in multi_line {
                lines.add(std::slice::from_ref(line), false);
            }
        }
        geojson::Value::GeometryCollection(geometries) => {
            for geometry in geometries {
                add_geometry(geometry, areas, lines);
            }
        }
        geojson::Value::Point(_) | geojson::Value::MultiPoint(_) => {}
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

/// The path commands for the lines of constant latitude and longitude.
fn graticule() -> String {
    let mut path = String::new();
    for longitude in (GRATICULE_STEP..360).step_by(GRATICULE_STEP) {
        let x = longitude as f64 * (WIDTH / 360.0);
        let _ = write!(path, "M{x:.2},0V{HEIGHT:.2}");
    }
    for latitude in (GRATICULE_STEP..180).step_by(GRATICULE_STEP) {
        let y = latitude as f64 * (HEIGHT / 180.0);
        let _ = write!(path, "M0,{y:.2}H{WIDTH:.2}");
    }
    path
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

        Group::new()
            .with_child(Path::new().class("pwt-world-map-graticule").d(graticule()))
            .children(features)
            .into()
    }
}

impl From<WorldMapShapes> for VNode {
    fn from(val: WorldMapShapes) -> Self {
        VComp::new::<WorldMapShapesComp>(Rc::new(val), None).into()
    }
}

impl<T: MapPointData + 'static> yew::Component for WorldMapComp<T> {
    type Message = ();
    type Properties = WorldMap<T>;

    fn create(ctx: &Context<Self>) -> Self {
        Self {
            shapes: Rc::new(calculate_shapes(&ctx.props().map_data)),
            _phantom_data: PhantomData::<T>,
        }
    }

    fn view(&self, ctx: &Context<Self>) -> Html {
        let props = ctx.props();
        let shapes = Rc::clone(&self.shapes);

        Map::new(WorldMapShapes { shapes })
            .with_std_props(&props.std_props)
            .listeners(&props.listeners)
            .class("pwt-world-map")
            .width(WIDTH)
            .height(HEIGHT)
            .max_zoom_level(props.max_zoom_level)
            .info_point_radius(props.info_point_radius)
            .points(props.points.clone())
            .connections(props.connections.clone())
            .into()
    }

    fn changed(&mut self, ctx: &Context<Self>, old_props: &Self::Properties) -> bool {
        let props = ctx.props();
        if !Rc::ptr_eq(&props.map_data, &old_props.map_data) {
            self.shapes = Rc::new(calculate_shapes(&props.map_data));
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

#[cfg(test)]
mod test {
    use geojson::{Geometry, Value};

    use super::FeatureShapes;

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
        let shapes = FeatureShapes::new(None, &Geometry::new(value));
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
}
