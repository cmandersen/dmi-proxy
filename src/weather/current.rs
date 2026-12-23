//! The weather now: what the closest station measured last.

use serde_json::{Value, json};

use super::chill::wind_chill;
use super::{Problem, Weather, location, once, together};
use crate::numbers;
use crate::stamp::Stamp;

/// What a station measured last of one parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Observation {
    value: Option<f64>,
    /// When it was measured.
    at: Option<Stamp>,
}

impl Weather {
    /// The weather now at the station closest to a place.
    ///
    /// `parameters` are DMI's names for what the client asked for. What was not asked for is `null` in the
    /// answer, and so is what the station does not measure or DMI failed to answer.
    pub fn current(&self, place: &str, parameters: &[&'static str]) -> Result<Value, Problem> {
        let at = self.find(place)?;
        let station = self.station(at)?;
        let parameters = once(parameters);

        let observations = together(&parameters, |parameter| self.observation(&station.id, parameter));
        let measured = |wanted: &str| {
            parameters
                .iter()
                .zip(&observations)
                .find(|(parameter, _)| **parameter == wanted)
                .and_then(|(_, observation)| observation.as_ref())
                .and_then(|observation| observation.value)
        };

        // The answer is as old as the first measurement that says when it was made.
        let timestamp = observations
            .iter()
            .flatten()
            .find_map(|observation| observation.at)
            .unwrap_or_else(|| Stamp::utc(self.clock.now()));

        let temperature = measured("temp_dry");
        let wind_speed = measured("wind_speed_past1h");
        let mut wind = json!({
            "speed": wind_speed.map(numbers::value),
            "direction": measured("wind_dir").map(numbers::value),
            "unit": "meters_per_second",
        });
        if let (Some(temperature), Some(wind_speed)) = (temperature, wind_speed)
            && let Some(chill) = wind_chill(temperature, wind_speed)
        {
            wind["chill"] = numbers::value(chill);
            wind["chill_unit"] = json!("celsius");
        }

        Ok(json!({
            "location": location(&station.name, station.lat, station.lon, Some(&station.name)),
            "timestamp": timestamp.iso(),
            "temperature": {"value": temperature.map(numbers::value), "unit": "celsius"},
            "humidity": measured("humidity_past1h").map(numbers::value),
            "wind": wind,
            "pressure": {"value": measured("pressure_at_sea").map(numbers::value), "unit": "hectopascals"},
        }))
    }

    /// What a station measured last of one parameter. `None` when it measured nothing, or when DMI failed.
    /// A failure is not kept, so DMI is asked again the next time.
    fn observation(&self, station: &str, parameter: &'static str) -> Option<Observation> {
        let key = (station.to_owned(), parameter);
        if let Some(kept) = self.observations.get(&key, self.clock.now()) {
            self.count_kept("observations");

            return kept;
        }

        let answer = self.dmi.observation(station, parameter).ok()?;
        let observation = read(&answer["features"][0]["properties"]);
        self.observations
            .put(key, observation, 1, self.clock.now(), self.keep.current);

        observation
    }
}

/// Read the properties of a measurement. `None` when there are none.
fn read(properties: &Value) -> Option<Observation> {
    let properties = properties.as_object()?;
    let time = ["observed", "from"]
        .into_iter()
        .filter_map(|name| properties.get(name))
        .find(|time| !time.is_null());

    Some(Observation {
        value: properties.get("value").and_then(Value::as_f64),
        at: time.and_then(Value::as_str).and_then(Stamp::parse),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::dmi::Failure;
    use crate::testing::{self, NOON, observed, seconds};
    use crate::weather::CURRENT_BY_DEFAULT;

    const EVERYTHING: &[&str] = CURRENT_BY_DEFAULT;

    #[test]
    fn the_weather_now_is_what_the_closest_station_measured() {
        let (dmi, weather, _clock) = testing::weather();
        testing::measure_everything(&dmi);

        let answer = weather.current("copenhagen", EVERYTHING).unwrap();

        assert_eq!(
            numbers::write(&answer),
            concat!(
                r#"{"location":{"name":"Landbohøjskolen","coordinates":{"lat":55.6861,"lon":12.5439},"#,
                r#""station":"Landbohøjskolen"},"timestamp":"2024-01-15T11:50:00+00:00","#,
                r#""temperature":{"value":5.5,"unit":"celsius"},"humidity":94.28,"#,
                r#""wind":{"speed":4,"direction":240,"unit":"meters_per_second","chill":2.5,"chill_unit":"celsius"},"#,
                r#""pressure":{"value":1012.3,"unit":"hectopascals"}}"#
            )
        );
    }

    #[test]
    fn each_parameter_is_asked_for_at_the_closest_station() {
        let (dmi, weather, _clock) = testing::weather();
        testing::measure_everything(&dmi);

        weather.current("55.68,12.57", EVERYTHING).unwrap();

        assert_eq!(
            dmi.asked_for_data(),
            [
                "observation humidity_past1h at 06186",
                "observation pressure_at_sea at 06186",
                "observation temp_dry at 06186",
                "observation wind_dir at 06186",
                "observation wind_speed_past1h at 06186",
            ]
        );
    }

    #[test]
    fn what_was_not_asked_for_is_null_and_is_not_asked_of_dmi() {
        let (dmi, weather, _clock) = testing::weather();
        testing::measure_everything(&dmi);

        let answer = weather.current("copenhagen", &["temp_dry"]).unwrap();

        assert_eq!(answer["temperature"], json!({"value": 5.5, "unit": "celsius"}));
        assert_eq!(answer["humidity"], json!(null));
        assert_eq!(
            answer["wind"],
            json!({"speed": null, "direction": null, "unit": "meters_per_second"})
        );
        assert_eq!(answer["pressure"], json!({"value": null, "unit": "hectopascals"}));
        assert_eq!(dmi.asked_for_data(), ["observation temp_dry at 06186"]);
    }

    #[test]
    fn a_measurement_is_kept_for_five_minutes() {
        let (dmi, weather, clock) = testing::weather();
        testing::measure_everything(&dmi);

        let first = weather.current("copenhagen", EVERYTHING).unwrap();
        dmi.answer("observation temp_dry", observed(json!(-2.0), "2024-01-15T12:00:00Z"));
        clock.set(NOON + 299);
        let second = weather.current("copenhagen", EVERYTHING).unwrap();

        assert_eq!(first, second);
        assert_eq!(dmi.asked_for_data().len(), 5);

        clock.set(NOON + 300);
        let third = weather.current("copenhagen", EVERYTHING).unwrap();

        assert_eq!(third["temperature"]["value"], json!(-2.0));
        assert_eq!(third["timestamp"], json!("2024-01-15T12:00:00+00:00"));
        assert_eq!(dmi.asked_for_data().len(), 10);
    }

    #[test]
    fn a_request_for_some_of_it_does_not_decide_what_a_request_for_everything_gets() {
        let (dmi, weather, _clock) = testing::weather();
        testing::measure_everything(&dmi);

        let some = weather.current("copenhagen", &["temp_dry"]).unwrap();
        let everything = weather.current("copenhagen", EVERYTHING).unwrap();

        assert_eq!(some["humidity"], json!(null));
        assert_eq!(everything["humidity"], json!(94.28));
        assert_eq!(everything["pressure"]["value"], json!(1012.3));
        // The temperature was already there, so only the other four are asked for.
        assert_eq!(dmi.asked_for_data().len(), 5);
    }

    #[test]
    fn a_request_for_everything_does_not_decide_what_a_request_for_some_of_it_gets() {
        let (dmi, weather, _clock) = testing::weather();
        testing::measure_everything(&dmi);

        weather.current("copenhagen", EVERYTHING).unwrap();
        dmi.forget_what_was_asked();
        let some = weather.current("copenhagen", &["humidity_past1h"]).unwrap();

        assert_eq!(some["humidity"], json!(94.28));
        assert_eq!(some["temperature"]["value"], json!(null));
        assert_eq!(
            some["wind"],
            json!({"speed": null, "direction": null, "unit": "meters_per_second"})
        );
        // Nothing new had to be asked for.
        assert_eq!(dmi.asked(), [] as [&str; 0]);
    }

    #[test]
    fn the_order_parameters_are_asked_for_in_does_not_matter_for_what_is_kept() {
        let (dmi, weather, _clock) = testing::weather();
        testing::measure_everything(&dmi);

        let one = weather.current("copenhagen", &["temp_dry", "pressure_at_sea"]).unwrap();
        let other = weather
            .current("copenhagen", &["pressure_at_sea", "temp_dry", "temp_dry"])
            .unwrap();

        assert_eq!(one, other);
        assert_eq!(dmi.asked_for_data().len(), 2);
    }

    #[test]
    fn places_with_the_same_closest_station_share_its_measurements() {
        let (dmi, weather, _clock) = testing::weather();
        testing::measure_everything(&dmi);

        weather.current("copenhagen", EVERYTHING).unwrap();
        weather.current("55.68,12.57", EVERYTHING).unwrap();

        assert_eq!(dmi.asked_for_data().len(), 5);
    }

    #[test]
    fn a_parameter_dmi_fails_to_answer_is_null_and_is_asked_for_again_the_next_time() {
        let (dmi, weather, _clock) = testing::weather();
        testing::measure_everything(&dmi);
        dmi.fail("observation humidity_past1h", Failure::Refused(500));
        dmi.fail("observation pressure_at_sea", Failure::Unreachable);

        let answer = weather.current("copenhagen", EVERYTHING).unwrap();

        assert_eq!(answer["humidity"], json!(null));
        assert_eq!(answer["pressure"]["value"], json!(null));
        assert_eq!(answer["temperature"]["value"], json!(5.5));

        testing::measure_everything(&dmi);
        dmi.forget_what_was_asked();
        let answer = weather.current("copenhagen", EVERYTHING).unwrap();

        assert_eq!(answer["humidity"], json!(94.28));
        assert_eq!(answer["pressure"]["value"], json!(1012.3));
        assert_eq!(
            dmi.asked_for_data(),
            [
                "observation humidity_past1h at 06186",
                "observation pressure_at_sea at 06186"
            ]
        );
    }

    #[test]
    fn a_parameter_the_station_does_not_measure_is_null_and_that_is_kept() {
        let (dmi, weather, _clock) = testing::weather();
        testing::measure_everything(&dmi);
        dmi.answer("observation pressure_at_sea", json!({"features": []}));
        dmi.answer("observation humidity_past1h", json!(null));

        let answer = weather.current("copenhagen", EVERYTHING).unwrap();
        weather.current("copenhagen", EVERYTHING).unwrap();

        assert_eq!(answer["pressure"]["value"], json!(null));
        assert_eq!(answer["humidity"], json!(null));
        assert_eq!(dmi.asked_for_data().len(), 5);
    }

    #[test]
    fn a_measurement_without_a_value_is_null() {
        let (dmi, weather, _clock) = testing::weather();
        testing::measure_everything(&dmi);
        dmi.answer("observation temp_dry", observed(json!(null), "2024-01-15T11:50:00Z"));
        dmi.answer(
            "observation wind_dir",
            json!({"features": [{"properties": {"observed": "2024-01-15T11:50:00Z"}}]}),
        );

        let answer = weather.current("copenhagen", EVERYTHING).unwrap();

        assert_eq!(answer["temperature"]["value"], json!(null));
        assert_eq!(answer["wind"]["direction"], json!(null));
        // Without a temperature there is no wind chill.
        assert_eq!(answer["wind"].get("chill"), None);
    }

    #[test]
    fn there_is_no_wind_chill_when_it_is_warm_or_calm() {
        let (dmi, weather, clock) = testing::weather();
        testing::measure_everything(&dmi);
        dmi.answer("observation temp_dry", observed(json!(18.4), "2024-01-15T11:50:00Z"));

        let warm = weather.current("copenhagen", EVERYTHING).unwrap();

        assert_eq!(
            warm["wind"],
            json!({"speed": 4.0, "direction": 240.0, "unit": "meters_per_second"})
        );

        clock.set(NOON + 600);
        dmi.answer("observation temp_dry", observed(json!(2.0), "2024-01-15T12:00:00Z"));
        dmi.answer(
            "observation wind_speed_past1h",
            observed(json!(0.5), "2024-01-15T12:00:00Z"),
        );

        let calm = weather.current("copenhagen", EVERYTHING).unwrap();

        assert_eq!(calm["wind"].get("chill"), None);
    }

    #[test]
    fn the_answer_is_as_old_as_the_first_measurement_that_was_asked_for() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer("observation temp_dry", observed(json!(5.5), "2024-01-15T11:50:00Z"));
        dmi.answer(
            "observation pressure_at_sea",
            observed(json!(1012.3), "2024-01-15T11:40:00+01:00"),
        );

        let temperature_first = weather.current("copenhagen", &["temp_dry", "pressure_at_sea"]).unwrap();
        let pressure_first = weather.current("copenhagen", &["pressure_at_sea", "temp_dry"]).unwrap();

        assert_eq!(temperature_first["timestamp"], json!("2024-01-15T11:50:00+00:00"));
        // The zone DMI names is kept.
        assert_eq!(pressure_first["timestamp"], json!("2024-01-15T11:40:00+01:00"));
    }

    #[test]
    fn a_measurement_over_a_period_is_as_old_as_the_start_of_the_period() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer(
            "observation temp_dry",
            json!({"features": [{"properties": {"value": 5.5, "from": "2024-01-15T11:00:00.000Z", "to": "2024-01-15T12:00:00Z"}}]}),
        );

        let answer = weather.current("copenhagen", &["temp_dry"]).unwrap();

        assert_eq!(answer["timestamp"], json!("2024-01-15T11:00:00+00:00"));
    }

    #[test]
    fn a_measurement_that_does_not_say_when_it_was_made_leaves_that_to_the_next() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer(
            "observation temp_dry",
            json!({"features": [{"properties": {"value": 5.5}}]}),
        );
        dmi.answer("observation humidity_past1h", json!({"features": []}));
        dmi.answer(
            "observation pressure_at_sea",
            observed(json!(1012.3), "2024-01-15T11:40:00Z"),
        );

        let answer = weather
            .current("copenhagen", &["temp_dry", "humidity_past1h", "pressure_at_sea"])
            .unwrap();

        assert_eq!(answer["timestamp"], json!("2024-01-15T11:40:00+00:00"));
    }

    #[test]
    fn an_answer_without_any_measurement_is_from_now() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer("observation temp_dry", json!({"features": []}));

        let answer = weather.current("copenhagen", &["temp_dry"]).unwrap();

        assert_eq!(answer["timestamp"], json!("2024-01-15T12:00:00+00:00"));
        assert_eq!(seconds("2024-01-15T12:00:00Z"), NOON);
    }

    #[test]
    fn whole_numbers_from_dmi_are_measurements_too() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer("observation temp_dry", observed(json!(5), "2024-01-15T11:50:00Z"));

        let answer = weather.current("copenhagen", &["temp_dry"]).unwrap();

        assert_eq!(
            numbers::write(&answer["temperature"]),
            r#"{"value":5,"unit":"celsius"}"#
        );
    }

    #[test]
    fn a_place_nobody_knows_is_not_asked_about() {
        let (dmi, weather, _clock) = testing::weather();

        let problem = weather.current("atlantis", EVERYTHING).unwrap_err();

        assert_eq!(problem.status, 400);
        assert_eq!(dmi.asked(), [] as [&str; 0]);
    }

    #[test]
    fn there_is_no_weather_without_a_station() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.fail("stations", Failure::Refused(503));

        assert_eq!(
            weather.current("copenhagen", EVERYTHING),
            Err(Problem::new(503, "Failed to fetch stations"))
        );
        assert_eq!(dmi.asked_for_data(), [] as [&str; 0]);
    }
}
