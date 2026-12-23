//! Which of DMI's weather stations is closest to a place.

use std::sync::Arc;

use serde_json::Value;

use super::{Problem, Weather, place};
use crate::numbers;
use crate::places::Coordinates;
use crate::stamp::Stamp;

/// Stations are looked for this far from a place.
const REACH_IN_KM: f64 = 50.0;
/// One degree of latitude.
const DEGREE_IN_KM: f64 = 111.0;
const EARTH_RADIUS_IN_KM: f64 = 6371.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Station {
    pub id: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

impl Weather {
    /// The station closest to a place. It is asked for once and then kept, because stations rarely move.
    pub(super) fn station(&self, at: Coordinates) -> Result<Arc<Station>, Problem> {
        if let Some(station) = self.stations.get(&place(at), self.clock.now()) {
            self.count_kept("stations");

            return Ok(station);
        }

        let since = Stamp::utc(self.clock.now()).iso();
        let answer = self
            .dmi
            .stations(&bounds(at), &since)
            .map_err(|failure| Problem::upstream(failure, "Failed to fetch stations"))?;

        // No station is not kept: one may be there the next time.
        let station = closest(&answer["features"], at)
            .map(Arc::new)
            .ok_or_else(|| Problem::new(404, "No active stations found nearby"))?;
        self.stations
            .put(place(at), station.clone(), 1, self.clock.now(), self.keep.stations);

        Ok(station)
    }
}

/// PHP's `deg2rad`, with the steps in the same order so that the last digit is the same.
fn radians(degrees: f64) -> f64 {
    (degrees / 180.0) * std::f64::consts::PI
}

/// The box around a place that stations are looked for in, as `west,south,east,north`.
fn bounds(at: Coordinates) -> String {
    let north_south = REACH_IN_KM / DEGREE_IN_KM;
    // Degrees of longitude are shorter the further north they are.
    let east_west = REACH_IN_KM / (DEGREE_IN_KM * radians(at.lat).cos());

    [
        at.lon - east_west,
        at.lat - north_south,
        at.lon + east_west,
        at.lat + north_south,
    ]
    .map(numbers::text)
    .join(",")
}

/// The station that is closest to a place, of the ones DMI listed. One that is not written the way DMI
/// writes stations is skipped.
fn closest(features: &Value, at: Coordinates) -> Option<Station> {
    let mut closest: Option<(f64, Station)> = None;

    for feature in features.as_array().into_iter().flatten() {
        let Some(station) = read(feature) else {
            continue;
        };
        let distance = distance(at.lat, at.lon, station.lat, station.lon);

        // Of two stations that are as close as each other, the first one DMI listed stays.
        if closest.as_ref().is_none_or(|(least, _)| distance < *least) {
            closest = Some((distance, station));
        }
    }

    closest.map(|(_, station)| station)
}

fn read(feature: &Value) -> Option<Station> {
    let coordinates = &feature["geometry"]["coordinates"];
    let properties = &feature["properties"];

    Some(Station {
        id: match &properties["stationId"] {
            Value::String(id) => id.clone(),
            Value::Number(id) => id.to_string(),
            _ => return None,
        },
        name: properties["name"].as_str()?.to_owned(),
        lon: coordinates[0].as_f64()?,
        lat: coordinates[1].as_f64()?,
    })
}

/// The distance in km between two points on the earth, as the crow flies.
fn distance(lat: f64, lon: f64, other_lat: f64, other_lon: f64) -> f64 {
    let north_south = radians(other_lat - lat);
    let east_west = radians(other_lon - lon);

    let a = (north_south / 2.0).sin() * (north_south / 2.0).sin()
        + radians(lat).cos() * radians(other_lat).cos() * (east_west / 2.0).sin() * (east_west / 2.0).sin();

    EARTH_RADIUS_IN_KM * (2.0 * a.sqrt().atan2((1.0 - a).sqrt()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::dmi::Failure;
    use crate::testing::{self, NOON};

    const COPENHAGEN: Coordinates = Coordinates { lat: 55.68, lon: 12.57 };

    fn feature(id: &str, name: &str, lon: f64, lat: f64) -> Value {
        json!({
            "geometry": {"coordinates": [lon, lat]},
            "properties": {"stationId": id, "name": name},
        })
    }

    #[test]
    fn the_distance_between_copenhagen_and_aarhus_is_about_157_km() {
        let km = distance(55.6761, 12.5683, 56.1629, 10.2039);

        assert!((km - 157.0).abs() < 5.0, "{km}");
    }

    #[test]
    fn the_distance_from_a_point_to_itself_is_nothing() {
        assert_eq!(distance(55.6761, 12.5683, 55.6761, 12.5683), 0.0);
    }

    #[test]
    fn the_distance_is_the_same_in_both_directions() {
        let there = distance(55.6761, 12.5683, 56.1629, 10.2039);
        let back = distance(56.1629, 10.2039, 55.6761, 12.5683);

        assert!((there - back).abs() < 1e-9);
    }

    #[test]
    fn distances_are_measured_across_the_equator_and_around_the_world() {
        // Copenhagen to Sydney and to New York.
        assert!((distance(55.6761, 12.5683, -33.8688, 151.2093) - 16_000.0).abs() < 500.0);
        assert!((distance(55.6761, 12.5683, 40.7128, -74.0060) - 6_200.0).abs() < 200.0);
    }

    #[test]
    fn short_distances_are_measured_too() {
        // A thousandth of a degree north is about 111 metres.
        let km = distance(55.6761, 12.5683, 55.6771, 12.5683);

        assert!((km - 0.111).abs() < 0.01, "{km}");
    }

    #[test]
    fn stations_are_looked_for_fifty_km_in_each_direction() {
        // What PHP asked DMI for around Copenhagen.
        assert_eq!(
            bounds(Coordinates { lat: 55.7, lon: 12.49 }),
            "11.690657269882,55.24954954955,13.289342730118,56.15045045045"
        );
    }

    #[test]
    fn the_box_is_wider_in_degrees_the_further_north_it_is() {
        let width = |lat: f64| {
            let bounds = bounds(Coordinates { lat, lon: 10.0 });
            let edges: Vec<f64> = bounds.split(',').map(|edge| edge.parse().unwrap()).collect();

            (edges[2] - edges[0], edges[3] - edges[1])
        };
        let (wide_at_equator, high_at_equator) = width(0.0);
        let (wide_in_denmark, high_in_denmark) = width(56.0);

        assert!((wide_at_equator - high_at_equator).abs() < 1e-9);
        assert!((high_in_denmark - high_at_equator).abs() < 1e-9);
        assert!(wide_in_denmark > wide_at_equator * 1.7);
    }

    #[test]
    fn the_closest_station_is_picked() {
        let features = json!([
            feature("06180", "Københavns Lufthavn", 12.6455, 55.614),
            feature("06186", "Landbohøjskolen", 12.5439, 55.6861),
            feature("06070", "Aarhus Lufthavn", 10.619, 56.3083),
        ]);

        assert_eq!(
            closest(&features, COPENHAGEN),
            Some(Station {
                id: "06186".to_owned(),
                name: "Landbohøjskolen".to_owned(),
                lat: 55.6861,
                lon: 12.5439,
            })
        );
    }

    #[test]
    fn a_single_station_is_the_closest() {
        let features = json!([feature("06070", "Aarhus Lufthavn", 10.619, 56.3083)]);

        assert_eq!(closest(&features, COPENHAGEN).unwrap().id, "06070");
    }

    #[test]
    fn of_two_stations_at_the_same_distance_the_first_is_picked() {
        let features = json!([
            feature("east", "East", 12.67, 55.68),
            feature("west", "West", 12.47, 55.68),
        ]);

        assert_eq!(closest(&features, COPENHAGEN).unwrap().id, "east");
    }

    #[test]
    fn a_station_that_cannot_be_read_is_skipped() {
        let features = json!([
            {"geometry": {"coordinates": [12.57]}, "properties": {"stationId": "half", "name": "Half"}},
            {"geometry": null, "properties": {"stationId": "nowhere", "name": "Nowhere"}},
            {"geometry": {"coordinates": [12.57, 55.68]}, "properties": {"name": "No id"}},
            {"geometry": {"coordinates": [12.57, 55.68]}, "properties": {"stationId": "nameless"}},
            "not a station",
            feature("06070", "Aarhus Lufthavn", 10.619, 56.3083),
        ]);

        assert_eq!(closest(&features, COPENHAGEN).unwrap().id, "06070");
        assert_eq!(closest(&json!([{"properties": {}}]), COPENHAGEN), None);
        assert_eq!(closest(&json!(null), COPENHAGEN), None);
        assert_eq!(closest(&json!({"not": "a list"}), COPENHAGEN), None);
    }

    #[test]
    fn a_station_id_can_be_a_number_and_coordinates_can_be_whole() {
        let features =
            json!([{"geometry": {"coordinates": [12, 56]}, "properties": {"stationId": 6180, "name": "Whole"}}]);

        assert_eq!(
            closest(&features, COPENHAGEN),
            Some(Station {
                id: "6180".to_owned(),
                name: "Whole".to_owned(),
                lat: 56.0,
                lon: 12.0,
            })
        );
    }

    #[test]
    fn the_station_is_asked_for_once_and_then_kept_for_a_day() {
        let (dmi, weather, clock) = testing::weather();

        let first = weather.station(COPENHAGEN).unwrap();
        clock.set(NOON + 86_399);
        let second = weather.station(COPENHAGEN).unwrap();

        assert_eq!(first, second);
        assert_eq!(first.id, "06186");
        assert_eq!(
            dmi.asked(),
            ["stations 11.771066044813,55.22954954955,13.368933955187,56.13045045045 since 2024-01-15T12:00:00+00:00"]
        );

        clock.set(NOON + 86_400);
        weather.station(COPENHAGEN).unwrap();

        assert_eq!(dmi.asked().len(), 2);
        assert!(dmi.asked()[1].ends_with("since 2024-01-16T12:00:00+00:00"));
    }

    #[test]
    fn places_that_are_not_the_same_have_their_own_station() {
        let (dmi, weather, _clock) = testing::weather();

        weather.station(COPENHAGEN).unwrap();
        weather.station(Coordinates { lat: 55.68, lon: 12.58 }).unwrap();
        weather.station(Coordinates { lat: 55.68, lon: 12.58 }).unwrap();

        assert_eq!(dmi.asked().len(), 2);
    }

    #[test]
    fn no_station_nearby_is_not_found_and_is_asked_for_again_the_next_time() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer("stations", json!({"features": []}));

        assert_eq!(
            weather.station(COPENHAGEN),
            Err(Problem::new(404, "No active stations found nearby"))
        );

        dmi.answer("stations", testing::stations());

        assert_eq!(weather.station(COPENHAGEN).unwrap().id, "06186");
        assert_eq!(dmi.asked().len(), 2);
    }

    #[test]
    fn an_answer_without_stations_is_not_found() {
        let (dmi, weather, _clock) = testing::weather();

        for answer in [
            json!(null),
            json!({}),
            json!({"features": null}),
            json!({"features": "none"}),
        ] {
            dmi.answer("stations", answer);

            assert_eq!(weather.station(COPENHAGEN).unwrap_err().status, 404);
        }
    }

    #[test]
    fn a_failure_of_dmi_is_passed_on_and_not_kept() {
        let (dmi, weather, _clock) = testing::weather();

        dmi.fail("stations", Failure::Refused(500));
        assert_eq!(
            weather.station(COPENHAGEN),
            Err(Problem::new(503, "Failed to fetch stations"))
        );

        dmi.fail("stations", Failure::Refused(403));
        assert_eq!(
            weather.station(COPENHAGEN),
            Err(Problem::new(502, "Failed to fetch stations"))
        );

        dmi.fail("stations", Failure::Unreachable);
        assert_eq!(
            weather.station(COPENHAGEN),
            Err(Problem::new(503, "Weather service temporarily unavailable"))
        );

        dmi.answer("stations", testing::stations());
        assert!(weather.station(COPENHAGEN).is_ok());
    }
}
