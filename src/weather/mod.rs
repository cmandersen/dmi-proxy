//! The weather for a place in Denmark: now, in the coming hours, and in the past.
//!
//! Every answer is put together from what DMI answered. What DMI answered is kept for a while, one answer
//! for each parameter, so that a parameter is asked for once whatever combination of them a client wants.

mod chill;
mod current;
mod forecast;
mod historical;
mod station;

use std::sync::Arc;

use serde_json::{Value, json};

use crate::cache::Cache;
use crate::config::Keep;
use crate::dmi::{Dmi, Failure};
use crate::places::{Coordinates, Places, Unknown};
use crate::stamp::Clock;
use crate::tally::Tally;

pub use historical::Resolution;

/// The most stations, measurements and forecasts that are kept. Each is small, but anyone can ask for any
/// place, so there is an end to it.
const MOST_STATIONS: usize = 50_000;
const MOST_OBSERVATIONS: usize = 20_000;
const MOST_FORECASTS: usize = 1_500;
/// The most climate records that are kept, counted in rows. A year of hourly records is 8,760 rows.
const MOST_RECORDS: usize = 400_000;

/// Something a client can ask for by name, and the parameters DMI has for it.
pub struct Parameter {
    pub name: &'static str,
    pub ids: &'static [&'static str],
}

/// What can be asked for about the weather now.
pub const CURRENT: &[Parameter] = &[
    Parameter {
        name: "temperature",
        ids: &["temp_dry"],
    },
    Parameter {
        name: "humidity",
        ids: &["humidity_past1h"],
    },
    Parameter {
        name: "wind",
        ids: &["wind_speed_past1h", "wind_dir"],
    },
    Parameter {
        name: "pressure",
        ids: &["pressure_at_sea"],
    },
];

/// What is answered about the weather now when nothing is asked for by name: everything.
pub const CURRENT_BY_DEFAULT: &[&str] = &[
    "temp_dry",
    "humidity_past1h",
    "wind_speed_past1h",
    "wind_dir",
    "pressure_at_sea",
];

/// What can be asked for about the weather in the past.
pub const HISTORICAL: &[Parameter] = &[
    Parameter {
        name: "temperature",
        ids: &["mean_temp"],
    },
    Parameter {
        name: "precipitation",
        ids: &["acc_precip"],
    },
    Parameter {
        name: "wind",
        ids: &["mean_wind_speed", "mean_wind_dir"],
    },
    Parameter {
        name: "humidity",
        ids: &["mean_relative_hum"],
    },
    Parameter {
        name: "sunshine",
        ids: &["bright_sunshine"],
    },
];

/// What is answered about the past when nothing is asked for by name.
pub const HISTORICAL_BY_DEFAULT: &[&str] = &["mean_temp", "acc_precip", "mean_wind_speed"];

/// Why there is no weather to answer with, and the HTTP status that says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub status: u16,
    pub message: String,
}

impl Problem {
    fn new(status: u16, message: &str) -> Problem {
        Problem {
            status,
            message: message.to_owned(),
        }
    }

    /// DMI failed. When asking again later can help, the client is told to: 503. Otherwise 502.
    fn upstream(failure: Failure, message: &str) -> Problem {
        match failure {
            Failure::Unreachable => Problem::new(503, "Weather service temporarily unavailable"),
            Failure::Refused(_) if failure.is_temporary() => Problem::new(503, message),
            Failure::Refused(_) => Problem::new(502, message),
        }
    }
}

pub struct Weather {
    dmi: Arc<dyn Dmi>,
    places: Places,
    clock: Clock,
    keep: Keep,
    tally: Arc<Tally>,
    stations: Cache<Place, Arc<station::Station>>,
    observations: Cache<(String, &'static str), Option<current::Observation>>,
    forecasts: Cache<Place, Arc<forecast::Forecast>>,
    /// The last forecast DMI gave for a place. It is served when DMI fails.
    last_good_forecasts: Cache<Place, Arc<forecast::Forecast>>,
    records: Cache<historical::Asked, Arc<historical::Records>>,
}

/// Coordinates in hundredths of a degree, which is how places are told apart.
type Place = (i64, i64);

fn place(at: Coordinates) -> Place {
    ((at.lat * 100.0).round() as i64, (at.lon * 100.0).round() as i64)
}

impl Weather {
    pub fn new(dmi: Arc<dyn Dmi>, places: Places, clock: Clock, keep: Keep, tally: Arc<Tally>) -> Weather {
        Weather {
            dmi,
            places,
            clock,
            keep,
            tally,
            stations: Cache::new(MOST_STATIONS),
            observations: Cache::new(MOST_OBSERVATIONS),
            forecasts: Cache::new(MOST_FORECASTS),
            last_good_forecasts: Cache::new(MOST_FORECASTS),
            records: Cache::new(MOST_RECORDS),
        }
    }

    /// Where a place is, or why it is not known.
    fn find(&self, location: &str) -> Result<Coordinates, Problem> {
        let found = self.places.find(location);
        match &found {
            Ok(_) => self
                .tally
                .count("place", self.places.name(location).unwrap_or("(coordinates)"), ""),
            Err(Unknown::Outside) => self.tally.count("place", "(outside Denmark)", ""),
            // Anything can be typed here. The tally forgets searches after a while, so it is told as one.
            Err(Unknown::Name(_)) => self.tally.count("search_empty", location, "places"),
        }

        found.map_err(|unknown| match unknown {
            Unknown::Outside => Problem::new(400, "Coordinates must be within Denmark."),
            Unknown::Name(suggestions) => {
                let mut message = format!(
                    "Unable to geocode location: {location}. Try using a Danish city name, postal code, or lat,lon \
                     coordinates."
                );
                if !suggestions.is_empty() {
                    message.push_str(&format!(" Did you mean: {}?", suggestions.join(", ")));
                }

                Problem { status: 400, message }
            }
        })
    }

    /// Count that one of DMI's services did not have to be asked, because its last answer was still kept.
    fn count_kept(&self, service: &str) {
        self.tally.count("dmi", service, "kept");
    }
}

/// The place an answer is about.
fn location(name: &str, lat: f64, lon: f64, station: Option<&str>) -> Value {
    json!({
        "name": name,
        "coordinates": {"lat": lat, "lon": lon},
        "station": station,
    })
}

/// Ask for several things at the same time. The answers come in the order of the questions.
fn together<T: Sync, R: Send>(items: &[T], ask: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if items.len() < 2 {
        return items.iter().map(ask).collect();
    }

    let ask = &ask;
    std::thread::scope(|scope| {
        let asking: Vec<_> = items.iter().map(|item| scope.spawn(move || ask(item))).collect();

        asking
            .into_iter()
            .map(|thread| thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
            .collect()
    })
}

/// The names of DMI's parameters without the ones that are named twice, in the order they were asked for.
fn once(parameters: &[&'static str]) -> Vec<&'static str> {
    let mut once = Vec::with_capacity(parameters.len());
    for parameter in parameters {
        if !once.contains(parameter) {
            once.push(*parameter);
        }
    }

    once
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn a_place_nobody_knows_is_a_bad_request() {
        let (_dmi, weather, _clock) = testing::weather();

        assert_eq!(
            weather.find("atlantis"),
            Err(Problem::new(
                400,
                "Unable to geocode location: atlantis. Try using a Danish city name, postal code, or lat,lon \
                 coordinates."
            ))
        );
    }

    #[test]
    fn the_names_that_are_close_are_suggested_and_the_place_is_named_as_it_was_asked_for() {
        let (_dmi, weather, _clock) = testing::weather();

        assert_eq!(
            weather.find(" Arhus"),
            Err(Problem::new(
                400,
                "Unable to geocode location:  Arhus. Try using a Danish city name, postal code, or lat,lon \
                 coordinates. Did you mean: aarhus?"
            ))
        );
    }

    #[test]
    fn coordinates_outside_denmark_are_a_bad_request() {
        let (_dmi, weather, _clock) = testing::weather();

        assert_eq!(
            weather.find("48.85,2.35"),
            Err(Problem::new(400, "Coordinates must be within Denmark."))
        );
    }

    #[test]
    fn places_are_counted_by_name_and_never_by_where_they_are() {
        let (_dmi, weather, _clock) = testing::weather();
        for location in ["Copenhagen", "københavn", "55.6761,12.5683", "48.85,2.35", "Arhus"] {
            let _ = weather.find(location);
        }

        assert_eq!(
            weather.tally.counted(),
            [
                "place | (coordinates) | : 1",
                "place | (outside Denmark) | : 1",
                "place | københavn | : 2",
                "search_empty | Arhus | places: 1",
            ]
        );
    }

    #[test]
    fn what_was_kept_is_counted_for_each_service_and_so_is_a_stale_forecast() {
        let (dmi, weather, clock) = testing::weather();
        testing::measure_everything(&dmi);
        dmi.answer("forecast", testing::forecast_from(testing::NOON, 3));
        dmi.answer("climate mean_temp", testing::recorded(&[]));
        let ask = || {
            let day = |date: &str| crate::stamp::Stamp::utc(testing::seconds(date));
            weather.current("odense", &["temp_dry", "wind_dir"]).unwrap();
            weather.forecast("odense", 2).unwrap();
            let (from, to) = (day("2024-01-01"), day("2024-01-02"));
            weather
                .historical("odense", from, to, Resolution::Day, &["mean_temp"])
                .unwrap();
        };

        ask();
        weather.tally.counted();
        ask();
        assert_eq!(
            weather.tally.counted(),
            [
                "dmi | climate | kept: 1",
                "dmi | forecast | kept: 1",
                "dmi | observations | kept: 2",
                "dmi | stations | kept: 2",
                "place | odense | : 3",
            ]
        );

        clock.set(testing::NOON + 1800);
        dmi.fail("forecast", Failure::Unreachable);
        weather.forecast("odense", 2).unwrap();
        assert_eq!(
            weather.tally.counted(),
            ["dmi | forecast | stale: 1", "place | odense | : 1"]
        );
    }

    #[test]
    fn a_failure_of_dmi_is_a_problem_the_client_can_act_on() {
        assert_eq!(
            Problem::upstream(Failure::Refused(500), "Failed to fetch stations"),
            Problem::new(503, "Failed to fetch stations")
        );
        assert_eq!(
            Problem::upstream(Failure::Refused(429), "Failed to fetch stations"),
            Problem::new(503, "Failed to fetch stations")
        );
        assert_eq!(
            Problem::upstream(Failure::Refused(400), "Failed to fetch stations"),
            Problem::new(502, "Failed to fetch stations")
        );
        assert_eq!(
            Problem::upstream(Failure::Unreachable, "Failed to fetch stations"),
            Problem::new(503, "Weather service temporarily unavailable")
        );
    }

    #[test]
    fn several_things_are_asked_for_together_and_answered_in_order() {
        assert_eq!(together(&[1, 2, 3], |number| number * 2), [2, 4, 6]);
        assert_eq!(together(&[7], |number| number + 1), [8]);
        assert_eq!(together(&[] as &[i32], |number| number + 1), [] as [i32; 0]);
    }

    #[test]
    fn a_parameter_that_is_named_twice_is_asked_for_once() {
        assert_eq!(once(&["b", "a", "b", "c", "a"]), ["b", "a", "c"]);
    }
}
