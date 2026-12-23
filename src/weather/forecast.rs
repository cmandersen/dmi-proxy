//! The weather in the coming hours, from DMI's forecast model.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::chill::wind_chill;
use super::{Problem, Weather, location, place};
use crate::numbers;
use crate::places::Coordinates;
use crate::stamp::Stamp;

/// DMI forecasts the temperature in kelvin.
const FREEZING_IN_KELVIN: f64 = 273.15;

/// A forecast as DMI gave it for a place.
#[derive(Debug, PartialEq)]
pub struct Forecast {
    /// When DMI was asked.
    generated_at: Stamp,
    hours: Vec<Hour>,
}

/// What is forecast for one point in time.
#[derive(Debug, PartialEq)]
struct Hour {
    at: i64,
    /// The time as DMI wrote it, which is how it is answered.
    timestamp: String,
    celsius: Option<f64>,
    wind_speed: Value,
    wind_direction: Value,
    precipitation: Value,
    cloud_cover: Value,
    wind_chill: Option<f64>,
}

impl Weather {
    /// The forecast for a place: at most `hours` points in time, all of them still to come.
    ///
    /// When DMI fails, the last forecast it gave for the place is answered instead, and marked as stale.
    pub fn forecast(&self, place_name: &str, hours: usize) -> Result<Value, Problem> {
        let at = self.find(place_name)?;
        let key = place(at);

        let (forecast, stale) = match self.forecasts.get(&key, self.clock.now()) {
            Some(forecast) => {
                self.count_kept("forecast");

                (forecast, false)
            }
            None => match self.ask_for_forecast(at) {
                Ok(forecast) => {
                    let forecast = Arc::new(forecast);
                    let now = self.clock.now();
                    self.forecasts.put(key, forecast.clone(), 1, now, self.keep.forecast);
                    self.last_good_forecasts
                        .put(key, forecast.clone(), 1, now, self.keep.forecast_last_good);

                    (forecast, false)
                }
                Err(problem) => match self.last_good_forecasts.get(&key, self.clock.now()) {
                    Some(forecast) => {
                        self.tally.count("dmi", "forecast", "stale");

                        (forecast, true)
                    }
                    None => return Err(problem),
                },
            },
        };

        // A forecast is kept for a while, and hours pass in the meantime.
        let now = self.clock.now();
        let upcoming: Vec<Value> = forecast
            .hours
            .iter()
            .filter(|hour| hour.at > now)
            .take(hours)
            .map(Hour::answer)
            .collect();

        Ok(json!({
            "location": location(place_name, at.lat, at.lon, None),
            "generated_at": forecast.generated_at.iso(),
            "forecast": upcoming,
            "stale": stale,
        }))
    }

    fn ask_for_forecast(&self, at: Coordinates) -> Result<Forecast, Problem> {
        const FAILED: &str = "Failed to fetch forecast data";

        let point = format!("POINT({} {})", numbers::text(at.lon), numbers::text(at.lat));
        let answer = self
            .dmi
            .forecast(&point)
            .map_err(|failure| Problem::upstream(failure, FAILED))?;
        // DMI answers with a web page when it is being worked on.
        if !answer.is_object() && !answer.is_array() {
            return Err(Problem::new(502, FAILED));
        }

        let now = self.clock.now();

        Ok(Forecast {
            generated_at: Stamp::utc(now),
            hours: read(&answer, now),
        })
    }
}

/// Read DMI's answer. It has the points in time in one list and each parameter's values in another, in
/// the same order. Points in time that have passed are left out.
fn read(answer: &Value, now: i64) -> Vec<Hour> {
    let values = |parameter: &str| &answer["ranges"][parameter]["values"];
    let kelvin = values("temperature-2m");
    let wind_speed = values("wind-speed-10m");
    let wind_direction = values("wind-dir-10m");
    let precipitation = values("total-precipitation");
    let cloud_cover = values("fraction-of-cloud-cover");

    let timestamps = answer["domain"]["axes"]["t"]["values"].as_array();
    let mut hours = Vec::new();

    for (index, timestamp) in timestamps.into_iter().flatten().enumerate() {
        let Some(timestamp) = timestamp.as_str() else {
            continue;
        };
        let Some(at) = Stamp::parse(timestamp).filter(|at| at.seconds > now) else {
            continue;
        };

        let celsius = kelvin[index]
            .as_f64()
            .map(|kelvin| numbers::round(kelvin - FREEZING_IN_KELVIN, 1));

        hours.push(Hour {
            at: at.seconds,
            timestamp: timestamp.to_owned(),
            celsius,
            wind_speed: wind_speed[index].clone(),
            wind_direction: wind_direction[index].clone(),
            precipitation: precipitation[index].clone(),
            cloud_cover: cloud_cover[index].clone(),
            wind_chill: celsius
                .zip(wind_speed[index].as_f64())
                .and_then(|(celsius, wind)| wind_chill(celsius, wind)),
        });
    }

    hours
}

impl Hour {
    fn answer(&self) -> Value {
        let mut answer = Map::new();
        answer.insert("timestamp".to_owned(), json!(self.timestamp));
        answer.insert("temperature".to_owned(), json!(self.celsius.map(numbers::value)));
        answer.insert("temperature_unit".to_owned(), json!("celsius"));
        answer.insert("wind_speed".to_owned(), self.wind_speed.clone());
        answer.insert("wind_direction".to_owned(), self.wind_direction.clone());
        answer.insert("wind_speed_unit".to_owned(), json!("meters_per_second"));
        answer.insert("precipitation".to_owned(), self.precipitation.clone());
        answer.insert("precipitation_unit".to_owned(), json!("mm"));
        answer.insert("cloud_cover".to_owned(), self.cloud_cover.clone());
        answer.insert("cloud_cover_unit".to_owned(), json!("percent"));
        if let Some(chill) = self.wind_chill {
            answer.insert("wind_chill".to_owned(), numbers::value(chill));
            answer.insert("wind_chill_unit".to_owned(), json!("celsius"));
        }

        Value::Object(answer)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::dmi::Failure;
    use crate::testing::{self, NOON, forecast_from, seconds};

    const HOUR: i64 = 3600;

    /// The times of the points in a forecast.
    fn times(answer: &Value) -> Vec<&str> {
        answer["forecast"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hour| hour["timestamp"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn the_forecast_is_what_dmi_forecasts_for_the_coming_hours() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer(
            "forecast",
            json!({
                "domain": {"axes": {"t": {"values": ["2024-01-15T13:00:00.000Z", "2024-01-15T14:00:00.000Z"]}}},
                "ranges": {
                    "temperature-2m": {"values": [273.35, 288.15]},
                    "wind-speed-10m": {"values": [4.61, 3]},
                    "wind-dir-10m": {"values": [112.5, 150.0]},
                    "total-precipitation": {"values": [1.5, 0]},
                    "fraction-of-cloud-cover": {"values": [0.99999, 1.0]},
                },
            }),
        );

        let answer = weather.forecast("copenhagen", 48).unwrap();

        assert_eq!(
            numbers::write(&answer),
            concat!(
                r#"{"location":{"name":"copenhagen","coordinates":{"lat":55.7,"lon":12.49},"station":null},"#,
                r#""generated_at":"2024-01-15T12:00:00+00:00","forecast":["#,
                r#"{"timestamp":"2024-01-15T13:00:00.000Z","temperature":0.2,"temperature_unit":"celsius","#,
                r#""wind_speed":4.61,"wind_direction":112.5,"wind_speed_unit":"meters_per_second","#,
                r#""precipitation":1.5,"precipitation_unit":"mm","cloud_cover":0.99999,"cloud_cover_unit":"percent","#,
                r#""wind_chill":-4.5,"wind_chill_unit":"celsius"},"#,
                r#"{"timestamp":"2024-01-15T14:00:00.000Z","temperature":15,"temperature_unit":"celsius","#,
                r#""wind_speed":3,"wind_direction":150,"wind_speed_unit":"meters_per_second","#,
                r#""precipitation":0,"precipitation_unit":"mm","cloud_cover":1,"cloud_cover_unit":"percent"}"#,
                r#"],"stale":false}"#
            )
        );
        assert_eq!(dmi.asked(), ["forecast POINT(12.49 55.7)"]);
    }

    #[test]
    fn the_place_is_named_as_it_was_asked_for() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer("forecast", forecast_from(NOON, 3));

        let answer = weather.forecast(" 55.676098 , 12.568337 ", 48).unwrap();

        assert_eq!(
            answer["location"],
            json!({"name": " 55.676098 , 12.568337 ", "coordinates": {"lat": 55.68, "lon": 12.57}, "station": null})
        );
        assert_eq!(dmi.asked(), ["forecast POINT(12.57 55.68)"]);
    }

    #[test]
    fn kelvin_becomes_celsius_with_one_decimal() {
        let read = read(
            &json!({
                "domain": {"axes": {"t": {"values": ["2024-01-15T13:00:00Z", "2024-01-15T14:00:00Z", "2024-01-15T15:00:00Z"]}}},
                "ranges": {"temperature-2m": {"values": [273.15, 283.15, 268.21]}},
            }),
            NOON,
        );

        assert_eq!(read[0].celsius, Some(0.0));
        assert_eq!(read[1].celsius, Some(10.0));
        assert_eq!(read[2].celsius, Some(-4.9));
    }

    #[test]
    fn hours_that_have_passed_are_left_out() {
        let (dmi, weather, _clock) = testing::weather();
        // The forecast starts two hours ago. Noon itself is not to come either.
        dmi.answer("forecast", forecast_from(NOON - 2 * HOUR, 6));

        let answer = weather.forecast("copenhagen", 48).unwrap();

        assert_eq!(
            times(&answer),
            [
                "2024-01-15T13:00:00+00:00",
                "2024-01-15T14:00:00+00:00",
                "2024-01-15T15:00:00+00:00"
            ]
        );
    }

    #[test]
    fn no_more_hours_are_answered_than_were_asked_for() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer("forecast", forecast_from(NOON, 60));

        assert_eq!(
            weather.forecast("copenhagen", 48).unwrap()["forecast"]
                .as_array()
                .unwrap()
                .len(),
            48
        );
        assert_eq!(
            weather.forecast("copenhagen", 72).unwrap()["forecast"]
                .as_array()
                .unwrap()
                .len(),
            59
        );
        assert_eq!(
            times(&weather.forecast("copenhagen", 2).unwrap()),
            ["2024-01-15T13:00:00+00:00", "2024-01-15T14:00:00+00:00"]
        );
    }

    #[test]
    fn the_forecast_is_asked_for_once_however_many_hours_are_wanted() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer("forecast", forecast_from(NOON, 60));

        weather.forecast("copenhagen", 6).unwrap();
        weather.forecast("copenhagen", 12).unwrap();
        weather.forecast("copenhagen", 24).unwrap();

        assert_eq!(dmi.asked().len(), 1);
    }

    #[test]
    fn a_forecast_is_kept_for_half_an_hour() {
        let (dmi, weather, clock) = testing::weather();
        dmi.answer("forecast", forecast_from(NOON, 6));

        let first = weather.forecast("copenhagen", 48).unwrap();
        clock.set(NOON + 1799);
        let second = weather.forecast("copenhagen", 48).unwrap();

        assert_eq!(first, second);
        assert_eq!(dmi.asked().len(), 1);

        clock.set(NOON + 1800);
        let third = weather.forecast("copenhagen", 48).unwrap();

        assert_eq!(third["generated_at"], json!("2024-01-15T12:30:00+00:00"));
        assert_eq!(dmi.asked().len(), 2);
    }

    #[test]
    fn a_kept_forecast_loses_the_hours_that_pass() {
        let (dmi, weather, clock) = testing::weather();
        dmi.answer("forecast", forecast_from(NOON, 6));

        // Asked at 12:45, and again at 13:01.
        clock.set(NOON + 45 * 60);
        let first = weather.forecast("copenhagen", 48).unwrap();
        clock.set(NOON + 61 * 60);
        let later = weather.forecast("copenhagen", 48).unwrap();

        assert_eq!(times(&first)[0], "2024-01-15T13:00:00+00:00");
        assert_eq!(times(&later)[0], "2024-01-15T14:00:00+00:00");
        assert_eq!(later["generated_at"], json!("2024-01-15T12:45:00+00:00"));
        assert_eq!(dmi.asked().len(), 1);
    }

    #[test]
    fn the_last_forecast_is_answered_when_dmi_is_overloaded() {
        let (dmi, weather, clock) = testing::weather();
        dmi.answer("forecast", forecast_from(NOON, 12));
        weather.forecast("copenhagen", 48).unwrap();

        clock.set(NOON + 1800);
        dmi.fail("forecast", Failure::Refused(429));
        let answer = weather.forecast("copenhagen", 48).unwrap();

        assert_eq!(answer["stale"], json!(true));
        assert_eq!(answer["generated_at"], json!("2024-01-15T12:00:00+00:00"));
        assert_eq!(times(&answer).len(), 11);
    }

    #[test]
    fn the_last_forecast_is_answered_when_dmi_cannot_be_reached_or_answers_nonsense() {
        let (dmi, weather, clock) = testing::weather();
        dmi.answer("forecast", forecast_from(NOON, 12));
        weather.forecast("copenhagen", 48).unwrap();
        clock.set(NOON + 1800);

        dmi.fail("forecast", Failure::Unreachable);
        assert_eq!(weather.forecast("copenhagen", 48).unwrap()["stale"], json!(true));

        dmi.answer("forecast", json!(null));
        assert_eq!(weather.forecast("copenhagen", 48).unwrap()["stale"], json!(true));
    }

    #[test]
    fn a_stale_forecast_does_not_have_the_hours_that_have_passed() {
        let (dmi, weather, clock) = testing::weather();
        dmi.answer("forecast", forecast_from(NOON, 12));
        weather.forecast("copenhagen", 48).unwrap();

        clock.set(NOON + 3 * HOUR);
        dmi.fail("forecast", Failure::Refused(503));
        let answer = weather.forecast("copenhagen", 48).unwrap();

        assert_eq!(answer["stale"], json!(true));
        assert_eq!(times(&answer)[0], "2024-01-15T16:00:00+00:00");
        assert_eq!(times(&answer).len(), 8);
    }

    #[test]
    fn a_stale_forecast_is_not_kept_as_a_fresh_one() {
        let (dmi, weather, clock) = testing::weather();
        dmi.answer("forecast", forecast_from(NOON, 12));
        weather.forecast("copenhagen", 48).unwrap();
        clock.set(NOON + 1800);
        dmi.fail("forecast", Failure::Refused(503));

        weather.forecast("copenhagen", 48).unwrap();
        weather.forecast("copenhagen", 48).unwrap();

        // DMI is asked each time, so that the forecast is fresh again as soon as DMI answers.
        assert_eq!(dmi.asked().len(), 3);

        dmi.answer("forecast", forecast_from(NOON, 12));
        let answer = weather.forecast("copenhagen", 48).unwrap();

        assert_eq!(answer["stale"], json!(false));
        assert_eq!(answer["generated_at"], json!("2024-01-15T12:30:00+00:00"));
    }

    #[test]
    fn a_failure_does_not_replace_the_last_forecast() {
        let (dmi, weather, clock) = testing::weather();
        dmi.answer("forecast", forecast_from(NOON, 12));
        weather.forecast("copenhagen", 48).unwrap();
        dmi.fail("forecast", Failure::Refused(500));

        for minutes in [30, 60, 90] {
            clock.set(NOON + minutes * 60);
            let answer = weather.forecast("copenhagen", 48).unwrap();

            assert_eq!(answer["stale"], json!(true));
            assert_eq!(answer["generated_at"], json!("2024-01-15T12:00:00+00:00"));
        }
    }

    #[test]
    fn the_last_forecast_is_too_old_after_six_hours() {
        let (dmi, weather, clock) = testing::weather();
        dmi.answer("forecast", forecast_from(NOON, 12));
        weather.forecast("copenhagen", 48).unwrap();
        dmi.fail("forecast", Failure::Refused(500));

        clock.set(NOON + 6 * HOUR - 1);
        assert!(weather.forecast("copenhagen", 48).is_ok());

        clock.set(NOON + 6 * HOUR);
        assert_eq!(
            weather.forecast("copenhagen", 48),
            Err(Problem::new(503, "Failed to fetch forecast data"))
        );
    }

    #[test]
    fn without_a_last_forecast_a_failure_of_dmi_is_passed_on() {
        let (dmi, weather, _clock) = testing::weather();
        let failed = |status| Err(Problem::new(status, "Failed to fetch forecast data"));

        dmi.fail("forecast", Failure::Refused(429));
        assert_eq!(weather.forecast("copenhagen", 48), failed(503));

        dmi.fail("forecast", Failure::Refused(500));
        assert_eq!(weather.forecast("copenhagen", 48), failed(503));

        dmi.fail("forecast", Failure::Refused(400));
        assert_eq!(weather.forecast("copenhagen", 48), failed(502));

        dmi.answer("forecast", json!(null));
        assert_eq!(weather.forecast("copenhagen", 48), failed(502));

        dmi.fail("forecast", Failure::Unreachable);
        assert_eq!(
            weather.forecast("copenhagen", 48),
            Err(Problem::new(503, "Weather service temporarily unavailable"))
        );
    }

    #[test]
    fn the_last_forecast_of_one_place_is_not_answered_for_another() {
        let (dmi, weather, clock) = testing::weather();
        dmi.answer("forecast", forecast_from(NOON, 12));
        weather.forecast("copenhagen", 48).unwrap();
        clock.set(NOON + 1800);
        dmi.fail("forecast", Failure::Refused(503));

        assert!(weather.forecast("aarhus", 48).is_err());
        assert!(weather.forecast("københavn", 48).is_ok());
    }

    #[test]
    fn an_answer_without_a_forecast_is_an_empty_forecast() {
        let (dmi, weather, _clock) = testing::weather();

        for answer in [json!({}), json!([]), json!({"domain": {"axes": {}}, "ranges": null})] {
            dmi.answer("forecast", answer);
            let answer = weather.forecast("copenhagen", 48).unwrap();

            assert_eq!(answer["forecast"], json!([]));
            assert_eq!(answer["stale"], json!(false));
        }
    }

    #[test]
    fn what_dmi_leaves_out_is_null() {
        let read = read(
            &json!({
                "domain": {"axes": {"t": {"values": ["2024-01-15T13:00:00Z", "2024-01-15T14:00:00Z"]}}},
                "ranges": {
                    "temperature-2m": {"values": [null]},
                    "wind-speed-10m": {"values": [8.0]},
                    "total-precipitation": {"values": [0.5, null]},
                },
            }),
            NOON,
        );

        assert_eq!(
            read[0].answer(),
            json!({
                "timestamp": "2024-01-15T13:00:00Z",
                "temperature": null,
                "temperature_unit": "celsius",
                "wind_speed": 8.0,
                "wind_direction": null,
                "wind_speed_unit": "meters_per_second",
                "precipitation": 0.5,
                "precipitation_unit": "mm",
                "cloud_cover": null,
                "cloud_cover_unit": "percent",
            })
        );
        assert_eq!(read[1].wind_speed, json!(null));
        assert_eq!(read[1].precipitation, json!(null));
    }

    #[test]
    fn a_point_in_time_that_cannot_be_read_is_left_out() {
        let read = read(
            &json!({
                "domain": {"axes": {"t": {"values": ["soon", 1705323600, null, "2024-01-15T16:00:00Z"]}}},
                "ranges": {"temperature-2m": {"values": [280.0, 281.0, 282.0, 283.15]}},
            }),
            NOON,
        );

        assert_eq!(read.len(), 1);
        assert_eq!(read[0].at, seconds("2024-01-15T16:00:00Z"));
        assert_eq!(read[0].celsius, Some(10.0));
    }

    #[test]
    fn the_wind_chill_is_only_there_when_it_is_cold_and_windy() {
        let read = read(
            &json!({
                "domain": {"axes": {"t": {"values": ["2024-01-15T13:00:00Z", "2024-01-15T14:00:00Z", "2024-01-15T15:00:00Z"]}}},
                "ranges": {
                    "temperature-2m": {"values": [273.15, 293.15, 273.15]},
                    "wind-speed-10m": {"values": [5.0, 5.0, 0.5]},
                },
            }),
            NOON,
        );

        assert_eq!(read[0].wind_chill, Some(-4.9));
        assert_eq!(read[1].wind_chill, None);
        assert_eq!(read[2].wind_chill, None);
        assert_eq!(read[1].answer().get("wind_chill"), None);
        assert_eq!(read[0].answer()["wind_chill_unit"], json!("celsius"));
    }
}
