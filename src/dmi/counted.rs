//! DMI, with a count of how it answers and how long that takes.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Answer, Dmi, Failure};
use crate::tally::Tally;

pub struct Counted<D> {
    dmi: D,
    tally: Arc<Tally>,
}

impl<D: Dmi> Counted<D> {
    pub fn new(dmi: D, tally: Arc<Tally>) -> Counted<D> {
        Counted { dmi, tally }
    }

    /// The time is what the client waits for, so it includes asking again when DMI fails.
    fn count(&self, service: &str, ask: impl FnOnce() -> Answer) -> Answer {
        let started = Instant::now();
        let answer = ask();

        let how = match answer {
            Ok(_) => "answered".to_owned(),
            Err(Failure::Refused(status)) => format!("refused {status}"),
            Err(Failure::Unreachable) => "unreachable".to_owned(),
        };
        self.tally.count("dmi", service, &how);
        self.tally.count("dmi_time", service, about(started.elapsed()));

        answer
    }
}

/// A time as one of a few, so that they can be counted.
fn about(time: Duration) -> &'static str {
    match time.as_millis() {
        0..100 => "under 0.1 s",
        100..300 => "under 0.3 s",
        300..1_000 => "under 1 s",
        1_000..3_000 => "under 3 s",
        3_000..10_000 => "under 10 s",
        _ => "10 s or more",
    }
}

impl<D: Dmi> Dmi for Counted<D> {
    fn stations(&self, bounds: &str, since: &str) -> Answer {
        self.count("stations", || self.dmi.stations(bounds, since))
    }

    fn observation(&self, station: &str, parameter: &str) -> Answer {
        self.count("observations", || self.dmi.observation(station, parameter))
    }

    fn forecast(&self, point: &str) -> Answer {
        self.count("forecast", || self.dmi.forecast(point))
    }

    fn climate(&self, station: &str, parameter: &str, resolution: &str, period: &str) -> Answer {
        self.count("climate", || self.dmi.climate(station, parameter, resolution, period))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::dmi::fake::Fake;
    use crate::testing;

    #[test]
    fn every_answer_of_dmi_is_counted_and_passed_on() {
        let fake = Fake::default();
        fake.answer("stations", json!({"features": []}));
        fake.answer("observation temp_dry", json!({}));
        fake.fail("observation wind_dir", Failure::Refused(429));
        fake.fail("forecast", Failure::Unreachable);
        fake.answer("climate mean_temp", json!({}));
        let tally = testing::tally();
        let dmi = Counted::new(fake, tally.clone());

        assert_eq!(dmi.stations("1,2,3,4", "2024"), Ok(json!({"features": []})));
        assert!(dmi.observation("06180", "temp_dry").is_ok());
        assert_eq!(dmi.observation("06180", "wind_dir"), Err(Failure::Refused(429)));
        assert_eq!(dmi.forecast("POINT(12 55)"), Err(Failure::Unreachable));
        assert!(dmi.climate("06180", "mean_temp", "day", "2024/2025").is_ok());

        assert_eq!(
            tally.counted(),
            [
                "dmi | climate | answered: 1",
                "dmi | forecast | unreachable: 1",
                "dmi | observations | answered: 1",
                "dmi | observations | refused 429: 1",
                "dmi | stations | answered: 1",
                "dmi_time | climate | under 0.1 s: 1",
                "dmi_time | forecast | under 0.1 s: 1",
                "dmi_time | observations | under 0.1 s: 2",
                "dmi_time | stations | under 0.1 s: 1",
            ]
        );
    }

    #[test]
    fn a_time_is_told_as_one_of_a_few() {
        let about = |milliseconds| about(Duration::from_millis(milliseconds));

        assert_eq!(about(0), "under 0.1 s");
        assert_eq!(about(99), "under 0.1 s");
        assert_eq!(about(100), "under 0.3 s");
        assert_eq!(about(999), "under 1 s");
        assert_eq!(about(1_000), "under 3 s");
        assert_eq!(about(9_999), "under 10 s");
        assert_eq!(about(30_000), "10 s or more");
    }
}
