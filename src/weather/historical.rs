//! The weather in the past, from DMI's climate records.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::chill::wind_chill;
use super::{Problem, Weather, location, once, together};
use crate::numbers;
use crate::stamp::Stamp;

/// How long the stretch of time is that one record is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Resolution {
    Hour,
    Day,
    Month,
    Year,
}

impl Resolution {
    pub const ALL: [Resolution; 4] = [Resolution::Hour, Resolution::Day, Resolution::Month, Resolution::Year];

    pub fn name(self) -> &'static str {
        match self {
            Resolution::Hour => "hour",
            Resolution::Day => "day",
            Resolution::Month => "month",
            Resolution::Year => "year",
        }
    }
}

/// What DMI is asked for in one request: a parameter at a station, by a resolution, from one second to another.
pub type Asked = (String, &'static str, Resolution, i64, i64);

/// The records of one parameter. For each time there is one, the first DMI listed.
pub type Records = Vec<Record>;

#[derive(Debug, PartialEq)]
pub struct Record {
    /// The start of the time the record is about, as DMI wrote it.
    from: String,
    value: Value,
    /// The unit DMI names, if it names one.
    unit: Value,
}

impl Weather {
    /// The records of the station closest to a place, over a period.
    ///
    /// `parameters` are DMI's names for what the client asked for. A parameter DMI fails to answer is
    /// left out, and so is a time no parameter has a record for.
    pub fn historical(
        &self,
        place: &str,
        from: Stamp,
        to: Stamp,
        resolution: Resolution,
        parameters: &[&'static str],
    ) -> Result<Value, Problem> {
        let at = self.find(place)?;
        let station = self.station(at)?;
        let parameters = once(parameters);

        let answers = together(&parameters, |parameter| {
            self.records(&station.id, parameter, resolution, from, to)
        });
        let records: Vec<(&str, Arc<Records>)> = parameters
            .iter()
            .zip(answers)
            .filter_map(|(parameter, records)| Some((*parameter, records?)))
            .collect();

        Ok(json!({
            "location": location(place, station.lat, station.lon, Some(&station.name)),
            "period": {"from": from.iso(), "to": to.iso(), "resolution": resolution.name()},
            "data": by_time(&records),
        }))
    }

    /// The records of one parameter. `None` when DMI failed, which is not kept: DMI is asked again the next
    /// time. What DMI did answer is kept for a day, because the past does not change.
    fn records(
        &self,
        station: &str,
        parameter: &'static str,
        resolution: Resolution,
        from: Stamp,
        to: Stamp,
    ) -> Option<Arc<Records>> {
        let key = (station.to_owned(), parameter, resolution, from.seconds, to.seconds);
        if let Some(kept) = self.records.get(&key, self.clock.now()) {
            self.count_kept("climate");

            return Some(kept);
        }

        let period = format!("{}/{}", from.iso(), to.iso());
        let answer = self.dmi.climate(station, parameter, resolution.name(), &period).ok()?;
        let records = Arc::new(read(&answer["features"]));
        self.records.put(
            key,
            records.clone(),
            records.len().max(1),
            self.clock.now(),
            self.keep.historical,
        );

        Some(records)
    }
}

fn read(features: &Value) -> Records {
    let mut seen = HashSet::new();
    let mut records = Vec::new();

    for feature in features.as_array().into_iter().flatten() {
        let properties = &feature["properties"];
        let Some(from) = properties["from"]
            .as_str()
            .filter(|from| !from.is_empty() && *from != "0")
        else {
            continue;
        };

        if seen.insert(from) {
            records.push(Record {
                from: from.to_owned(),
                value: properties["value"].clone(),
                unit: properties["unit"].clone(),
            });
        }
    }

    records
}

/// Put the records of all parameters together: one point for each time, the earliest first, with what
/// each parameter has for it.
fn by_time(records: &[(&str, Arc<Records>)]) -> Vec<Value> {
    let times: BTreeSet<&str> = records
        .iter()
        .flat_map(|(_, records)| records.iter().map(|record| record.from.as_str()))
        .collect();
    let records: Vec<(&str, HashMap<&str, &Record>)> = records
        .iter()
        .map(|(parameter, records)| {
            (
                *parameter,
                records.iter().map(|record| (record.from.as_str(), record)).collect(),
            )
        })
        .collect();

    times
        .into_iter()
        .map(|time| {
            let mut point = Map::new();
            point.insert("timestamp".to_owned(), json!(time));
            point.insert("timestamp_unit".to_owned(), json!("iso8601"));

            for (parameter, records) in &records {
                if let Some(record) = records.get(time) {
                    let unit = if record.unit.is_null() {
                        json!(unit(parameter))
                    } else {
                        record.unit.clone()
                    };
                    point.insert(name(parameter).to_owned(), json!({"value": record.value, "unit": unit}));
                }
            }

            let measured = |name: &str| point.get(name).and_then(|measured| measured["value"].as_f64());
            if let Some(chill) = measured("temperature")
                .zip(measured("wind_speed"))
                .and_then(|(celsius, wind)| wind_chill(celsius, wind))
            {
                point.insert(
                    "wind_chill".to_owned(),
                    json!({"value": numbers::value(chill), "unit": "celsius"}),
                );
            }

            Value::Object(point)
        })
        .collect()
}

/// What a parameter of DMI is called in an answer.
fn name(parameter: &str) -> &str {
    match parameter {
        "mean_temp" => "temperature",
        "acc_precip" => "precipitation",
        "mean_wind_speed" => "wind_speed",
        "mean_wind_dir" => "wind_direction",
        "mean_relative_hum" => "humidity",
        "bright_sunshine" => "sunshine_hours",
        other => other,
    }
}

/// The unit of a parameter, for when DMI does not name it.
fn unit(parameter: &str) -> &'static str {
    match parameter {
        "mean_temp" => "celsius",
        "acc_precip" => "millimeters",
        "mean_wind_speed" => "meters_per_second",
        "mean_wind_dir" => "degrees",
        "mean_relative_hum" => "percent",
        "bright_sunshine" => "hours",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::dmi::Failure;
    use crate::dmi::fake::Fake;
    use crate::testing::{self, NOON, recorded};
    use crate::weather::{HISTORICAL, HISTORICAL_BY_DEFAULT};

    const DAY: Resolution = Resolution::Day;

    fn stamp(date: &str) -> Stamp {
        Stamp::parse(date).unwrap()
    }

    fn january() -> (Stamp, Stamp) {
        (stamp("2024-01-01"), stamp("2024-01-05"))
    }

    /// Let DMI answer every parameter, with no records.
    fn without_records(dmi: &Fake) {
        for parameter in HISTORICAL.iter().flat_map(|parameter| parameter.ids) {
            dmi.answer(&format!("climate {parameter}"), recorded(&[]));
        }
    }

    fn ask(weather: &Weather, parameters: &[&'static str]) -> Value {
        let (from, to) = january();

        weather.historical("copenhagen", from, to, DAY, parameters).unwrap()
    }

    #[test]
    fn the_past_is_what_the_closest_station_recorded() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer(
            "climate mean_temp",
            recorded(&[
                ("2024-01-01T00:00:00+00:00", json!(2.5)),
                ("2024-01-02T00:00:00+00:00", json!(-1)),
            ]),
        );
        dmi.answer(
            "climate acc_precip",
            recorded(&[("2024-01-01T00:00:00+00:00", json!(0.0))]),
        );
        dmi.answer(
            "climate mean_wind_speed",
            recorded(&[
                ("2024-01-01T00:00:00+00:00", json!(6.2)),
                ("2024-01-02T00:00:00+00:00", json!(1.0)),
            ]),
        );

        let answer = ask(&weather, HISTORICAL_BY_DEFAULT);

        assert_eq!(
            numbers::write(&answer),
            concat!(
                r#"{"location":{"name":"copenhagen","coordinates":{"lat":55.6861,"lon":12.5439},"#,
                r#""station":"Landbohøjskolen"},"#,
                r#""period":{"from":"2024-01-01T00:00:00+00:00","to":"2024-01-05T00:00:00+00:00","resolution":"day"},"#,
                r#""data":[{"timestamp":"2024-01-01T00:00:00+00:00","timestamp_unit":"iso8601","#,
                r#""temperature":{"value":2.5,"unit":"celsius"},"precipitation":{"value":0,"unit":"millimeters"},"#,
                r#""wind_speed":{"value":6.2,"unit":"meters_per_second"},"wind_chill":{"value":-2.4,"unit":"celsius"}},"#,
                r#"{"timestamp":"2024-01-02T00:00:00+00:00","timestamp_unit":"iso8601","#,
                r#""temperature":{"value":-1,"unit":"celsius"},"wind_speed":{"value":1,"unit":"meters_per_second"}}]}"#
            )
        );
    }

    #[test]
    fn each_parameter_is_asked_for_at_the_closest_station_over_the_period() {
        let (dmi, weather, _clock) = testing::weather();

        ask(&weather, HISTORICAL_BY_DEFAULT);

        let period = "for 2024-01-01T00:00:00+00:00/2024-01-05T00:00:00+00:00";
        assert_eq!(
            dmi.asked_for_data(),
            [
                format!("climate acc_precip at 06186 by day {period}"),
                format!("climate mean_temp at 06186 by day {period}"),
                format!("climate mean_wind_speed at 06186 by day {period}"),
            ]
        );
    }

    #[test]
    fn the_period_is_asked_for_and_answered_in_the_zone_it_was_given_in() {
        let (dmi, weather, _clock) = testing::weather();
        let from = stamp("2024-01-01T12:00:00+02:00");
        let to = stamp("2024-01-05T12:00:00+02:00");

        let answer = weather
            .historical("copenhagen", from, to, Resolution::Hour, &["mean_temp"])
            .unwrap();

        assert_eq!(
            answer["period"],
            json!({"from": "2024-01-01T12:00:00+02:00", "to": "2024-01-05T12:00:00+02:00", "resolution": "hour"})
        );
        assert_eq!(
            dmi.asked_for_data(),
            ["climate mean_temp at 06186 by hour for 2024-01-01T12:00:00+02:00/2024-01-05T12:00:00+02:00"]
        );
    }

    #[test]
    fn the_times_are_in_order_and_each_is_there_once() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer(
            "climate mean_temp",
            recorded(&[
                ("2024-01-03T00:00:00+00:00", json!(3)),
                ("2024-01-01T00:00:00+00:00", json!(1)),
                ("2024-01-03T00:00:00+00:00", json!(33)),
            ]),
        );
        dmi.answer(
            "climate acc_precip",
            recorded(&[
                ("2024-01-02T00:00:00+00:00", json!(2)),
                ("2024-01-01T00:00:00+00:00", json!(0.5)),
            ]),
        );

        let answer = ask(&weather, &["mean_temp", "acc_precip"]);
        let data = answer["data"].as_array().unwrap();

        assert_eq!(data.len(), 3);
        assert_eq!(data[0]["timestamp"], json!("2024-01-01T00:00:00+00:00"));
        assert_eq!(data[0]["temperature"]["value"], json!(1));
        assert_eq!(data[0]["precipitation"]["value"], json!(0.5));
        assert_eq!(data[1]["timestamp"], json!("2024-01-02T00:00:00+00:00"));
        assert_eq!(data[1].get("temperature"), None);
        assert_eq!(data[2]["timestamp"], json!("2024-01-03T00:00:00+00:00"));
        // The first record DMI listed for a time is the one that counts.
        assert_eq!(data[2]["temperature"]["value"], json!(3));
    }

    #[test]
    fn parameters_are_answered_in_the_order_they_were_asked_for_under_their_own_names() {
        let (dmi, weather, _clock) = testing::weather();
        for parameter in [
            "mean_temp",
            "acc_precip",
            "mean_wind_speed",
            "mean_wind_dir",
            "mean_relative_hum",
            "bright_sunshine",
        ] {
            dmi.answer(
                &format!("climate {parameter}"),
                recorded(&[("2024-01-01T00:00:00+00:00", json!(20))]),
            );
        }

        let answer = ask(
            &weather,
            &[
                "bright_sunshine",
                "mean_relative_hum",
                "mean_wind_speed",
                "mean_wind_dir",
                "acc_precip",
                "mean_temp",
            ],
        );

        assert_eq!(
            numbers::write(&answer["data"]),
            concat!(
                r#"[{"timestamp":"2024-01-01T00:00:00+00:00","timestamp_unit":"iso8601","#,
                r#""sunshine_hours":{"value":20,"unit":"hours"},"humidity":{"value":20,"unit":"percent"},"#,
                r#""wind_speed":{"value":20,"unit":"meters_per_second"},"wind_direction":{"value":20,"unit":"degrees"},"#,
                r#""precipitation":{"value":20,"unit":"millimeters"},"temperature":{"value":20,"unit":"celsius"}}]"#
            )
        );
    }

    #[test]
    fn the_unit_dmi_names_is_used_when_it_names_one() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer(
            "climate mean_temp",
            json!({"features": [
                {"properties": {"from": "2024-01-01T00:00:00+00:00", "value": 35.6, "unit": "fahrenheit"}},
                {"properties": {"from": "2024-01-02T00:00:00+00:00", "value": 2.0, "unit": null}},
            ]}),
        );

        let answer = ask(&weather, &["mean_temp"]);

        assert_eq!(
            answer["data"][0]["temperature"],
            json!({"value": 35.6, "unit": "fahrenheit"})
        );
        assert_eq!(
            answer["data"][1]["temperature"],
            json!({"value": 2.0, "unit": "celsius"})
        );
    }

    #[test]
    fn the_wind_chill_is_there_when_temperature_and_wind_are_and_it_is_cold_and_windy() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer(
            "climate mean_temp",
            recorded(&[
                ("2024-01-01T00:00:00+00:00", json!(0.0)),
                ("2024-01-02T00:00:00+00:00", json!(20.0)),
                ("2024-01-03T00:00:00+00:00", json!(0.0)),
                ("2024-01-04T00:00:00+00:00", json!(null)),
            ]),
        );
        dmi.answer(
            "climate mean_wind_speed",
            recorded(&[
                ("2024-01-01T00:00:00+00:00", json!(5.0)),
                ("2024-01-02T00:00:00+00:00", json!(5.0)),
                ("2024-01-04T00:00:00+00:00", json!(5.0)),
            ]),
        );

        let answer = ask(&weather, &["mean_temp", "mean_wind_speed"]);

        assert_eq!(
            answer["data"][0]["wind_chill"],
            json!({"value": -4.9, "unit": "celsius"})
        );
        assert_eq!(answer["data"][1].get("wind_chill"), None);
        assert_eq!(answer["data"][2].get("wind_chill"), None);
        // A record without a value is answered as it is.
        assert_eq!(
            answer["data"][3]["temperature"],
            json!({"value": null, "unit": "celsius"})
        );
        assert_eq!(answer["data"][3].get("wind_chill"), None);
    }

    #[test]
    fn records_are_kept_for_a_day() {
        let (dmi, weather, clock) = testing::weather();
        dmi.answer(
            "climate mean_temp",
            recorded(&[("2024-01-01T00:00:00+00:00", json!(2.5))]),
        );

        let first = ask(&weather, &["mean_temp"]);
        clock.set(NOON + 86_399);
        let second = ask(&weather, &["mean_temp"]);

        assert_eq!(first, second);
        assert_eq!(dmi.asked_for_data().len(), 1);

        clock.set(NOON + 86_400);
        ask(&weather, &["mean_temp"]);

        assert_eq!(dmi.asked_for_data().len(), 2);
    }

    #[test]
    fn a_request_for_some_of_it_does_not_decide_what_a_request_for_more_gets() {
        let (dmi, weather, _clock) = testing::weather();
        for parameter in HISTORICAL_BY_DEFAULT {
            dmi.answer(
                &format!("climate {parameter}"),
                recorded(&[("2024-01-01T00:00:00+00:00", json!(7))]),
            );
        }

        let some = ask(&weather, &["mean_temp"]);
        let more = ask(&weather, HISTORICAL_BY_DEFAULT);

        assert_eq!(some["data"][0].get("precipitation"), None);
        assert_eq!(more["data"][0]["precipitation"]["value"], json!(7));
        assert_eq!(more["data"][0]["wind_speed"]["value"], json!(7));
        // The temperature was already there, so only the other two are asked for.
        assert_eq!(dmi.asked_for_data().len(), 3);
    }

    #[test]
    fn a_request_for_more_does_not_decide_what_a_request_for_some_of_it_gets() {
        let (dmi, weather, _clock) = testing::weather();
        for parameter in HISTORICAL_BY_DEFAULT {
            dmi.answer(
                &format!("climate {parameter}"),
                recorded(&[("2024-01-01T00:00:00+00:00", json!(7))]),
            );
        }

        ask(&weather, HISTORICAL_BY_DEFAULT);
        dmi.forget_what_was_asked();
        let some = ask(&weather, &["acc_precip"]);

        assert_eq!(
            numbers::write(&some["data"]),
            r#"[{"timestamp":"2024-01-01T00:00:00+00:00","timestamp_unit":"iso8601","precipitation":{"value":7,"unit":"millimeters"}}]"#
        );
        assert_eq!(dmi.asked(), [] as [&str; 0]);
    }

    #[test]
    fn the_order_parameters_are_asked_for_in_does_not_matter_for_what_is_kept() {
        let (dmi, weather, _clock) = testing::weather();
        without_records(&dmi);

        ask(&weather, &["mean_temp", "mean_wind_speed", "mean_wind_dir"]);
        ask(
            &weather,
            &["mean_wind_dir", "mean_wind_speed", "mean_temp", "mean_temp"],
        );

        assert_eq!(dmi.asked_for_data().len(), 3);
    }

    #[test]
    fn another_period_or_resolution_is_asked_for_on_its_own() {
        let (dmi, weather, _clock) = testing::weather();
        without_records(&dmi);
        let (from, to) = january();
        let ask = |from, to, resolution| {
            weather
                .historical("copenhagen", from, to, resolution, &["mean_temp"])
                .unwrap();
        };

        ask(from, to, DAY);
        ask(from, to, Resolution::Hour);
        ask(from, stamp("2024-01-06"), DAY);
        ask(stamp("2023-12-31"), to, DAY);
        assert_eq!(dmi.asked_for_data().len(), 4);

        // The same seconds in another zone are the same period.
        ask(
            stamp("2024-01-01T01:00:00+01:00"),
            stamp("2024-01-05T01:00:00+01:00"),
            DAY,
        );
        assert_eq!(dmi.asked_for_data().len(), 4);
    }

    #[test]
    fn the_place_is_named_as_it_was_asked_for_even_when_the_records_were_kept_for_another() {
        let (dmi, weather, _clock) = testing::weather();
        without_records(&dmi);
        let (from, to) = january();

        weather.historical("copenhagen", from, to, DAY, &["mean_temp"]).unwrap();
        let answer = weather
            .historical("55.68,12.57", from, to, DAY, &["mean_temp"])
            .unwrap();

        assert_eq!(answer["location"]["name"], json!("55.68,12.57"));
        assert_eq!(answer["location"]["station"], json!("Landbohøjskolen"));
        // Both places have the same closest station, so its records are asked for once.
        assert_eq!(dmi.asked_for_data().len(), 1);
    }

    #[test]
    fn a_parameter_dmi_fails_to_answer_is_left_out_and_is_asked_for_again_the_next_time() {
        let (dmi, weather, _clock) = testing::weather();
        dmi.answer(
            "climate mean_temp",
            recorded(&[("2024-01-01T00:00:00+00:00", json!(2.5))]),
        );
        dmi.fail("climate acc_precip", Failure::Refused(500));
        dmi.fail("climate mean_wind_speed", Failure::Unreachable);

        let answer = ask(&weather, HISTORICAL_BY_DEFAULT);

        assert_eq!(
            numbers::write(&answer["data"]),
            r#"[{"timestamp":"2024-01-01T00:00:00+00:00","timestamp_unit":"iso8601","temperature":{"value":2.5,"unit":"celsius"}}]"#
        );

        dmi.answer(
            "climate acc_precip",
            recorded(&[("2024-01-01T00:00:00+00:00", json!(4))]),
        );
        dmi.forget_what_was_asked();
        let answer = ask(&weather, HISTORICAL_BY_DEFAULT);

        assert_eq!(answer["data"][0]["precipitation"]["value"], json!(4));
        assert_eq!(dmi.asked_for_data().len(), 2);
    }

    #[test]
    fn there_is_no_data_when_dmi_fails_every_parameter_or_has_no_records() {
        let (dmi, weather, _clock) = testing::weather();

        assert_eq!(ask(&weather, HISTORICAL_BY_DEFAULT)["data"], json!([]));

        for answer in [json!({"features": []}), json!(null), json!({"features": "none"})] {
            dmi.answer("climate mean_temp", answer);
        }

        assert_eq!(ask(&weather, &["mean_temp"])["data"], json!([]));
    }

    #[test]
    fn a_record_that_does_not_say_what_time_it_is_about_is_skipped() {
        let records = read(&json!([
            {"properties": {"value": 1}},
            {"properties": {"from": null, "value": 2}},
            {"properties": {"from": "", "value": 3}},
            {"properties": {"from": 2024, "value": 4}},
            "not a record",
            {"properties": {"from": "2024-01-01T00:00:00+00:00", "value": 5, "unit": "C"}},
        ]));

        assert_eq!(
            records,
            [Record {
                from: "2024-01-01T00:00:00+00:00".to_owned(),
                value: json!(5),
                unit: json!("C"),
            }]
        );
    }

    #[test]
    fn there_are_no_records_without_a_place_or_a_station() {
        let (dmi, weather, _clock) = testing::weather();
        let (from, to) = january();

        assert_eq!(
            weather
                .historical("atlantis", from, to, DAY, &["mean_temp"])
                .unwrap_err()
                .status,
            400
        );

        dmi.answer("stations", json!({"features": []}));

        assert_eq!(
            weather.historical("copenhagen", from, to, DAY, &["mean_temp"]),
            Err(Problem::new(404, "No active stations found nearby"))
        );
        assert_eq!(dmi.asked_for_data(), [] as [&str; 0]);
    }

    #[test]
    fn every_resolution_has_a_name() {
        assert_eq!(Resolution::ALL.map(Resolution::name), ["hour", "day", "month", "year"]);
    }
}
