//! The rules for the parameters of each endpoint, with the messages Laravel gave when one is broken.
//!
//! Clients show these messages and act on the fields they name, so both are kept as they were.

use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Map, json};

use crate::numbers;
use crate::stamp::{self, Stamp};
use crate::weather::{CURRENT, CURRENT_BY_DEFAULT, HISTORICAL, HISTORICAL_BY_DEFAULT, Parameter, Resolution};
use crate::web::params::{Params, Value};
use crate::web::{JSON, respond};

/// The hours of forecast that are answered when none are asked for, and the most that can be.
pub const HOURS_BY_DEFAULT: usize = 48;
pub const MOST_HOURS: usize = 72;

/// What is wrong with a request: for each parameter, in the order of the rules, the rules it broke.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Errors(Vec<(String, Vec<String>)>);

impl Errors {
    fn add(&mut self, field: &str, message: String) {
        match self.0.iter_mut().find(|(known, _)| known == field) {
            Some((_, messages)) => messages.push(message),
            None => self.0.push((field.to_owned(), vec![message])),
        }
    }

    fn result<T>(self, value: T) -> Result<T, Errors> {
        if self.0.is_empty() { Ok(value) } else { Err(self) }
    }

    pub fn respond(&self) -> Response {
        let count: usize = self.0.iter().map(|(_, messages)| messages.len()).sum();
        let mut message = self.0[0].1[0].clone();
        match count - 1 {
            0 => {}
            1 => message.push_str(" (and 1 more error)"),
            more => message.push_str(&format!(" (and {more} more errors)")),
        }

        let errors: Map<_, _> = self
            .0
            .iter()
            .map(|(field, messages)| (field.clone(), json!(messages)))
            .collect();

        respond(
            StatusCode::UNPROCESSABLE_ENTITY,
            JSON,
            json!({ "message": message, "errors": errors }).to_string(),
        )
    }
}

/// What a request for the weather in the past asks for.
#[derive(Debug, PartialEq, Eq)]
pub struct Period {
    pub from: Stamp,
    pub to: Stamp,
    pub resolution: Resolution,
    /// DMI's names for the parameters.
    pub parameters: Vec<&'static str>,
}

/// Check a request for the weather now. The answer is DMI's names for the parameters that are asked for.
pub fn current(params: &Params) -> Result<Vec<&'static str>, Errors> {
    let mut errors = Errors::default();
    let parameters = parameters(params, CURRENT, CURRENT_BY_DEFAULT, &mut errors);

    errors.result(parameters)
}

/// Check a request for a forecast. The answer is the number of hours that are asked for.
pub fn forecast(params: &Params) -> Result<usize, Errors> {
    const FIELD: &str = "hours";
    let mut errors = Errors::default();
    let least = || "The hours field must be at least 1.".to_owned();
    let most = || format!("The hours field must not be greater than {MOST_HOURS}.");

    let hours = match params.get(FIELD) {
        None => HOURS_BY_DEFAULT,
        Some(given) => match whole(given) {
            Some(hours) => {
                if hours < 1 {
                    errors.add(FIELD, least());
                }
                if hours > MOST_HOURS as i64 {
                    errors.add(FIELD, most());
                }

                usize::try_from(hours).unwrap_or_default()
            }
            None => {
                errors.add(FIELD, "The hours field must be an integer.".to_owned());

                // Laravel still measured what is not an integer: a number by its value, a text by its
                // length, a list by how many it holds, and nothing as nothing.
                let size = match given {
                    Value::Blank => 0.0,
                    Value::Text(text) => numbers::numeric(text).unwrap_or(text.chars().count() as f64),
                    Value::List(items) => items.len() as f64,
                };
                if size < 1.0 {
                    errors.add(FIELD, least());
                }
                if size > MOST_HOURS as f64 {
                    errors.add(FIELD, most());
                }

                0
            }
        },
    };

    errors.result(hours)
}

/// Check a request for the weather in the past.
pub fn historical(params: &Params) -> Result<Period, Errors> {
    let mut errors = Errors::default();

    // The rules are checked in the order Laravel had them, so that the messages come in the same order.
    let from = date(params, "from", &mut errors);
    let to = date(params, "to", &mut errors);

    // The end is compared with the start when both can be read, even when one of them is not a real day.
    // An end that cannot be read is not after anything.
    let read = |name: &str| match params.get(name) {
        Some(Value::Text(text)) => stamp::read(text).map(|given| given.stamp.seconds),
        _ => None,
    };
    if matches!(params.get("to"), Some(Value::Text(_) | Value::List(_))) {
        let after = match (read("from"), read("to")) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some(from), Some(to)) => to > from,
        };
        if !after {
            errors.add("to", "The to field must be a date after from.".to_owned());
        }
    }

    let resolution = match params.get("resolution") {
        None => Some(Resolution::Day),
        Some(Value::Text(text)) => Resolution::ALL.into_iter().find(|resolution| resolution.name() == text),
        Some(_) => None,
    };
    if resolution.is_none() {
        errors.add("resolution", "The selected resolution is invalid.".to_owned());
    }

    let parameters = parameters(params, HISTORICAL, HISTORICAL_BY_DEFAULT, &mut errors);

    match (from, to, resolution) {
        (Some(from), Some(to), Some(resolution)) => errors.result(Period {
            from,
            to,
            resolution,
            parameters,
        }),
        _ => Err(errors),
    }
}

/// A date that must be given.
fn date(params: &Params, name: &str, errors: &mut Errors) -> Option<Stamp> {
    let date = match params.get(name) {
        None | Some(Value::Blank) => {
            errors.add(name, format!("The {name} field is required."));

            return None;
        }
        Some(Value::Text(text)) => Stamp::parse(text),
        Some(Value::List(_)) => None,
    };
    if date.is_none() {
        errors.add(name, format!("The {name} field must be a valid date."));
    }

    date
}

/// The `parameters[]` of a request: a list of names. The answer is DMI's names for them, in the order they
/// were asked for, or the default when none are.
fn parameters(
    params: &Params,
    known: &[Parameter],
    default: &[&'static str],
    errors: &mut Errors,
) -> Vec<&'static str> {
    let items = match params.get("parameters") {
        None => return default.to_vec(),
        Some(Value::List(items)) => items,
        Some(_) => {
            errors.add("parameters", "The parameters field must be an array.".to_owned());

            return Vec::new();
        }
    };

    let mut ids = Vec::new();
    for (key, item) in items {
        let parameter = match item {
            Value::Text(name) => known.iter().find(|parameter| parameter.name == name),
            _ => None,
        };
        match parameter {
            Some(parameter) => ids.extend_from_slice(parameter.ids),
            None => errors.add(
                &format!("parameters.{key}"),
                format!("The selected parameters.{key} is invalid."),
            ),
        }
    }

    ids
}

/// A whole number as PHP's `FILTER_VALIDATE_INT` knows it: `5`, `+5`, `-5`, but not `05`, `5.0` or `1e1`.
fn whole(value: &Value) -> Option<i64> {
    let Value::Text(text) = value else {
        return None;
    };
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty()
        || !digits.bytes().all(|byte| byte.is_ascii_digit())
        || (digits.len() > 1 && digits.starts_with('0'))
    {
        return None;
    }

    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors(found: &[(&str, &[&str])]) -> Errors {
        Errors(
            found
                .iter()
                .map(|(field, messages)| {
                    (
                        (*field).to_owned(),
                        messages.iter().map(|message| (*message).to_owned()).collect(),
                    )
                })
                .collect(),
        )
    }

    fn hours(query: &str) -> Result<usize, Errors> {
        forecast(&Params::parse(query))
    }

    fn period(query: &str) -> Result<Period, Errors> {
        historical(&Params::parse(query))
    }

    const INTEGER: &str = "The hours field must be an integer.";
    const LEAST: &str = "The hours field must be at least 1.";
    const MOST: &str = "The hours field must not be greater than 72.";
    const FROM_DATE: &str = "The from field must be a valid date.";
    const TO_DATE: &str = "The to field must be a valid date.";
    const AFTER: &str = "The to field must be a date after from.";

    #[test]
    fn everything_is_answered_about_the_weather_now_unless_parameters_are_named() {
        assert_eq!(current(&Params::parse("")), Ok(CURRENT_BY_DEFAULT.to_vec()));
        assert_eq!(current(&Params::parse("other=1")), Ok(CURRENT_BY_DEFAULT.to_vec()));
    }

    #[test]
    fn named_parameters_become_the_names_dmi_has_for_them() {
        assert_eq!(
            current(&Params::parse("parameters[]=temperature")),
            Ok(vec!["temp_dry"])
        );
        assert_eq!(
            current(&Params::parse("parameters[]=wind&parameters[]=temperature")),
            Ok(vec!["wind_speed_past1h", "wind_dir", "temp_dry"])
        );
        assert_eq!(
            current(&Params::parse(
                "parameters[]=temperature&parameters[]=humidity&parameters[]=wind&parameters[]=pressure"
            )),
            Ok(CURRENT_BY_DEFAULT.to_vec())
        );
        assert_eq!(
            current(&Params::parse("parameters[a]=pressure&parameters[b]=%20humidity%20")),
            Ok(vec!["pressure_at_sea", "humidity_past1h"])
        );
    }

    #[test]
    fn parameters_must_be_a_list() {
        let not_a_list = errors(&[("parameters", &["The parameters field must be an array."])]);

        assert_eq!(current(&Params::parse("parameters=temperature")), Err(not_a_list));
        assert_eq!(
            current(&Params::parse("parameters=")),
            Err(errors(&[("parameters", &["The parameters field must be an array."])]))
        );
    }

    #[test]
    fn a_parameter_nobody_knows_is_named_by_its_place_in_the_list() {
        assert_eq!(
            current(&Params::parse(
                "parameters[]=temperature&parameters[]=sunshine&parameters[]=Wind"
            )),
            Err(errors(&[
                ("parameters.1", &["The selected parameters.1 is invalid."]),
                ("parameters.2", &["The selected parameters.2 is invalid."]),
            ]))
        );
        assert_eq!(
            current(&Params::parse("parameters[5]=wind&parameters[]=bogus")),
            Err(errors(&[("parameters.6", &["The selected parameters.6 is invalid."])]))
        );
        assert_eq!(
            current(&Params::parse("parameters[]=&parameters[][]=wind")),
            Err(errors(&[
                ("parameters.0", &["The selected parameters.0 is invalid."]),
                ("parameters.1", &["The selected parameters.1 is invalid."]),
            ]))
        );
    }

    #[test]
    fn a_forecast_is_for_48_hours_unless_hours_are_named() {
        assert_eq!(hours(""), Ok(48));
        assert_eq!(hours("hours=1"), Ok(1));
        assert_eq!(hours("hours=72"), Ok(72));
        assert_eq!(hours("hours=+5"), Ok(5));
        assert_eq!(hours("hours=%205%20"), Ok(5));
        assert_eq!(hours("hours=5&hours=6"), Ok(6));
    }

    #[test]
    fn hours_are_between_1_and_72() {
        for query in [
            "hours=0",
            "hours=-0",
            "hours=+0",
            "hours=-1",
            "hours=-9223372036854775808",
        ] {
            assert_eq!(hours(query), Err(errors(&[("hours", &[LEAST])])), "{query}");
        }
        for query in ["hours=73", "hours=1000000", "hours=9223372036854775807"] {
            assert_eq!(hours(query), Err(errors(&[("hours", &[MOST])])), "{query}");
        }
    }

    #[test]
    fn hours_are_a_whole_number() {
        for query in [
            "hours=abc",
            "hours=05",
            "hours=1e1",
            "hours=7.0",
            "hours=0x10",
            "hours=5%206",
            "hours=--5",
        ] {
            assert_eq!(hours(query), Err(errors(&[("hours", &[INTEGER])])), "{query}");
        }
    }

    #[test]
    fn what_is_not_a_whole_number_is_still_measured_as_laravel_measured_it() {
        // A number by its value.
        assert_eq!(hours("hours=0.5"), Err(errors(&[("hours", &[INTEGER, LEAST])])));
        assert_eq!(hours("hours=-2.5"), Err(errors(&[("hours", &[INTEGER, LEAST])])));
        assert_eq!(hours("hours=72.5"), Err(errors(&[("hours", &[INTEGER, MOST])])));
        assert_eq!(hours("hours=1e3"), Err(errors(&[("hours", &[INTEGER, MOST])])));
        assert_eq!(
            hours("hours=99999999999999999999"),
            Err(errors(&[("hours", &[INTEGER, MOST])]))
        );
        // A text by its length.
        assert_eq!(
            hours(&format!("hours={}", "a".repeat(73))),
            Err(errors(&[("hours", &[INTEGER, MOST])]))
        );
        assert_eq!(
            hours(&format!("hours={}", "a".repeat(72))),
            Err(errors(&[("hours", &[INTEGER])]))
        );
        // Nothing as nothing, and a list by how many it holds.
        assert_eq!(hours("hours="), Err(errors(&[("hours", &[INTEGER, LEAST])])));
        assert_eq!(hours("hours[]=5"), Err(errors(&[("hours", &[INTEGER])])));
    }

    #[test]
    fn the_past_is_asked_for_from_one_date_to_another() {
        assert_eq!(
            period("from=2024-01-01&to=2024-01-05"),
            Ok(Period {
                from: Stamp::utc(1_704_067_200),
                to: Stamp::utc(1_704_412_800),
                resolution: Resolution::Day,
                parameters: HISTORICAL_BY_DEFAULT.to_vec(),
            })
        );
    }

    #[test]
    fn the_resolution_and_the_parameters_can_be_named() {
        let asked =
            period("from=2024-01-01&to=2024-01-05&resolution=hour&parameters[]=wind&parameters[]=sunshine").unwrap();

        assert_eq!(asked.resolution, Resolution::Hour);
        assert_eq!(
            asked.parameters,
            ["mean_wind_speed", "mean_wind_dir", "bright_sunshine"]
        );

        for (name, resolution) in [
            ("day", Resolution::Day),
            ("month", Resolution::Month),
            ("year", Resolution::Year),
        ] {
            let asked = period(&format!("from=2024-01-01&to=2024-01-05&resolution={name}")).unwrap();

            assert_eq!(asked.resolution, resolution);
        }
    }

    #[test]
    fn both_dates_must_be_given() {
        let from = ("from", &["The from field is required."][..]);
        let to = ("to", &["The to field is required."][..]);

        assert_eq!(period(""), Err(errors(&[from, to])));
        assert_eq!(period("from=&to="), Err(errors(&[from, to])));
        assert_eq!(period("from=2024-01-01"), Err(errors(&[to])));
        assert_eq!(period("to=2024-01-05"), Err(errors(&[from])));
    }

    #[test]
    fn both_dates_must_be_dates() {
        assert_eq!(period("from=abc&to=2024-01-05"), Err(errors(&[("from", &[FROM_DATE])])));
        assert_eq!(
            period("from=2024-01-01&to=abc"),
            Err(errors(&[("to", &[TO_DATE, AFTER])]))
        );
        assert_eq!(
            period("from=abc&to=def"),
            Err(errors(&[("from", &[FROM_DATE]), ("to", &[TO_DATE, AFTER])]))
        );
        assert_eq!(
            period("from[]=2024-01-01&to=2024-01-05"),
            Err(errors(&[("from", &[FROM_DATE])]))
        );
        assert_eq!(
            period("from=2024-01-01&to[]=2024-01-05"),
            Err(errors(&[("to", &[TO_DATE, AFTER])]))
        );
        assert_eq!(
            period("from=2024-13-01&to=2024-12-31"),
            Err(errors(&[("from", &[FROM_DATE])]))
        );
        assert_eq!(
            period("from=tomorrow&to=2099-01-01"),
            Err(errors(&[("from", &[FROM_DATE])]))
        );
    }

    #[test]
    fn the_end_must_be_after_the_start() {
        let not_after = Err(errors(&[("to", &[AFTER])]));

        assert_eq!(period("from=2024-01-10&to=2024-01-01"), not_after);
        assert_eq!(period("from=2024-01-01&to=2024-01-01"), not_after);
        assert_eq!(period("from=2024-01-05&to=2024-01-01T00:00:00Z"), not_after);
        // One o'clock in Copenhagen is midnight in UTC.
        assert_eq!(
            period("from=2024-01-01T01:00:00%2B01:00&to=2024-01-01T00:00:00Z"),
            not_after
        );
        assert!(period("from=2024-01-01T00:00:00Z&to=2024-01-01T00:00:01Z").is_ok());
        assert!(period("from=2024-01-01T00:00:00-01:00&to=2024-01-01T00:00:00-02:00").is_ok());
    }

    #[test]
    fn a_day_that_does_not_exist_is_not_a_date_but_is_still_compared() {
        assert_eq!(
            period("from=2024-02-30&to=2024-03-05"),
            Err(errors(&[("from", &[FROM_DATE])]))
        );
        // 29 February 2023 is read as 1 March, which the end is not after.
        assert_eq!(
            period("from=2023-02-29&to=2023-03-01"),
            Err(errors(&[("from", &[FROM_DATE]), ("to", &[AFTER])]))
        );
        assert!(period("from=2024-02-29&to=2024-03-01").is_ok());
    }

    #[test]
    fn the_zone_of_a_date_is_kept() {
        let asked = period("from=2024-01-01T12:00:00%2B02:00&to=2024-01-05").unwrap();

        assert_eq!(asked.from.iso(), "2024-01-01T12:00:00+02:00");
        assert_eq!(asked.to.iso(), "2024-01-05T00:00:00+00:00");
    }

    #[test]
    fn the_resolution_is_one_of_four() {
        let invalid = Err(errors(&[("resolution", &["The selected resolution is invalid."])]));

        for resolution in ["resolution=week", "resolution=", "resolution=DAY", "resolution[]=day"] {
            assert_eq!(
                period(&format!("from=2024-01-01&to=2024-01-05&{resolution}")),
                invalid,
                "{resolution}"
            );
        }
    }

    #[test]
    fn the_parameters_of_the_past_are_not_those_of_the_weather_now() {
        assert_eq!(
            period("from=2024-01-01&to=2024-01-05&parameters[]=pressure"),
            Err(errors(&[("parameters.0", &["The selected parameters.0 is invalid."])]))
        );
        assert_eq!(
            period("from=2024-01-01&to=2024-01-05&parameters=wind"),
            Err(errors(&[("parameters", &["The parameters field must be an array."])]))
        );
        assert_eq!(
            period("from=2024-01-01&to=2024-01-05&parameters[]=temperature&parameters[]=precipitation&parameters[]=wind&parameters[]=humidity&parameters[]=sunshine")
                .unwrap()
                .parameters,
            ["mean_temp", "acc_precip", "mean_wind_speed", "mean_wind_dir", "mean_relative_hum", "bright_sunshine"]
        );
    }

    #[test]
    fn everything_that_is_wrong_is_told_in_the_order_of_the_rules() {
        assert_eq!(
            period("parameters=y&resolution=x&to=def&from=abc"),
            Err(errors(&[
                ("from", &[FROM_DATE]),
                ("to", &[TO_DATE, AFTER]),
                ("resolution", &["The selected resolution is invalid."]),
                ("parameters", &["The parameters field must be an array."]),
            ]))
        );
    }
}
