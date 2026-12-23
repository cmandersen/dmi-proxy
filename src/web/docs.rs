//! The page at `/`: the documentation of the API, with a form to try each endpoint.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;

use crate::stamp::Stamp;
use crate::web::{HTML, Shared, respond};

/// The page as the PHP application made it, with a mark in each place that depends on the settings or
/// the date.
const PAGE: &str = include_str!("docs.html");

pub async fn show(State(app): State<Shared>) -> Response {
    let year = &Stamp::utc(app.clock.now()).iso()[..4];
    let page = PAGE
        .replace("%%current%%", &length(app.keep.current))
        .replace("%%forecast%%", &length(app.keep.forecast))
        .replace("%%historical%%", &length(app.keep.historical))
        .replace("%%stations%%", &length(app.keep.stations))
        .replace("%%year%%", year)
        .replace("%%tally%%", &script(app.tally_url.as_deref()));

    respond(StatusCode::OK, HTML, page)
}

/// The script of the tally, which counts the visits to the page. It must not hold up the page.
fn script(tally: Option<&str>) -> String {
    tally.map_or_else(String::new, |url| {
        format!("    <script async src=\"{url}/tally.js\"></script>\n")
    })
}

/// A number of seconds in the largest unit that fits: `5 minutes`, `24 hours`.
fn length(seconds: i64) -> String {
    let (count, unit) = match seconds {
        3600.. => (seconds / 3600, "hour"),
        60.. => (seconds / 60, "minute"),
        _ => (seconds, "second"),
    };

    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_of_the_tally_is_only_there_when_there_is_a_tally() {
        assert_eq!(
            script(Some("https://tally.test")),
            "    <script async src=\"https://tally.test/tally.js\"></script>\n"
        );
        assert_eq!(script(None), "");
    }

    #[test]
    fn a_length_of_time_is_told_in_the_largest_unit_that_fits() {
        assert_eq!(length(0), "0 seconds");
        assert_eq!(length(1), "1 second");
        assert_eq!(length(59), "59 seconds");
        assert_eq!(length(60), "1 minute");
        assert_eq!(length(300), "5 minutes");
        assert_eq!(length(1800), "30 minutes");
        assert_eq!(length(3600), "1 hour");
        assert_eq!(length(21_600), "6 hours");
        assert_eq!(length(86_400), "24 hours");
        assert_eq!(length(90_000), "25 hours");
    }
}
