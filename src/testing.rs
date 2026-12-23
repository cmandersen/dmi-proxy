//! What the tests share: a clock that stands still, a stand-in for DMI, and answers it can give.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::config::Config;
use crate::dmi::fake::Fake;
use crate::places::Places;
use crate::stamp::{self, Clock, Stamp};
use crate::tally::Tally;
use crate::weather::Weather;
use crate::web::{App, Shared};

/// 15 January 2024 at 12:00 UTC, which is when the tests run.
pub const NOON: i64 = 1_705_320_000;

/// The weather service at noon, with a handful of places, and a DMI that knows two stations near
/// Copenhagen and nothing else.
pub fn weather() -> (Arc<Fake>, Weather, Clock) {
    let dmi = Arc::new(Fake::default());
    dmi.answer("stations", stations());
    let clock = Clock::at(NOON);
    let places = Places::read(include_str!("places.test.json")).expect("the places of the tests can be read");
    let keep = Config::with(&[]).expect("the defaults are valid").keep;

    (
        dmi.clone(),
        Weather::new(dmi, places, clock.clone(), keep, tally()),
        clock,
    )
}

/// A tally that counts, but is never told of it.
pub fn tally() -> Arc<Tally> {
    let settings = [("TALLY_URL", "http://tally.test"), ("TALLY_TOKEN", "secret-token")];

    Arc::new(Tally::new(&Config::with(&settings).expect("the settings are valid")))
}

/// The whole application at noon, around the weather service of the tests.
pub fn app() -> (Arc<Fake>, Shared, Clock) {
    let (dmi, weather, clock) = weather();
    let keep = Config::with(&[]).expect("the defaults are valid").keep;

    (
        dmi,
        Arc::new(App {
            weather,
            keep,
            clock: clock.clone(),
            tally: tally(),
            tally_url: Some("http://tally.test".to_owned()),
        }),
        clock,
    )
}

/// The seconds of a date, which is easier to read in a test.
pub fn seconds(date: &str) -> i64 {
    stamp::read(date).expect("a test names a date").stamp.seconds
}

/// DMI's answer with the airport of Copenhagen and a station in the city. The one in the city is closer
/// to the places the tests ask for.
pub fn stations() -> Value {
    json!({"features": [
        {
            "geometry": {"type": "Point", "coordinates": [12.6455, 55.614]},
            "properties": {"stationId": "06180", "name": "Københavns Lufthavn"},
        },
        {
            "geometry": {"type": "Point", "coordinates": [12.5439, 55.6861]},
            "properties": {"stationId": "06186", "name": "Landbohøjskolen"},
        },
    ]})
}

/// DMI's answer with one measurement.
pub fn observed(value: Value, at: &str) -> Value {
    json!({"features": [{"properties": {"value": value, "observed": at}}]})
}

/// Let DMI answer every parameter of the weather now: 5.5 degrees with a wind of 4 m/s.
pub fn measure_everything(dmi: &Fake) {
    let at = "2024-01-15T11:50:00Z";

    dmi.answer("observation temp_dry", observed(json!(5.5), at));
    dmi.answer("observation humidity_past1h", observed(json!(94.28), at));
    dmi.answer("observation wind_speed_past1h", observed(json!(4.0), at));
    dmi.answer("observation wind_dir", observed(json!(240.0), at));
    dmi.answer("observation pressure_at_sea", observed(json!(1012.3), at));
}

/// DMI's answer with a forecast of this many hours, the first at `start`.
pub fn forecast_from(start: i64, hours: usize) -> Value {
    let times: Vec<String> = (0..hours as i64)
        .map(|hour| Stamp::utc(start + hour * 3600).iso())
        .collect();
    let values = |first: f64| -> Vec<f64> { (0..hours).map(|hour| first + hour as f64 / 10.0).collect() };

    json!({
        "domain": {"axes": {"t": {"values": times}}},
        "ranges": {
            "temperature-2m": {"values": values(275.15)},
            "wind-speed-10m": {"values": values(3.0)},
            "wind-dir-10m": {"values": values(180.0)},
            "total-precipitation": {"values": values(0.0)},
            "fraction-of-cloud-cover": {"values": values(0.5)},
        },
    })
}

/// DMI's answer with climate records: the start of the time each is about, and its value.
pub fn recorded(records: &[(&str, Value)]) -> Value {
    let features: Vec<Value> = records
        .iter()
        .map(|(from, value)| json!({"properties": {"from": from, "value": value}}))
        .collect();

    json!({"features": features})
}
