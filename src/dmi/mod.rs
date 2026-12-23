//! DMI's open data: the stations, what they measured, the forecast and the climate records.
//!
//! DMI answers one parameter for each request, so a question for the weather is several requests.

pub mod counted;
#[cfg(test)]
pub mod fake;
pub mod http;

use serde_json::Value;

/// Why DMI gave no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// DMI answered with this status instead of data.
    Refused(u16),
    /// No answer came: the connection failed, or it took too long.
    Unreachable,
}

impl Failure {
    /// Whether asking again later can help: DMI is busy or broken, not refusing what was asked.
    pub fn is_temporary(self) -> bool {
        match self {
            Failure::Refused(status) => status == 429 || status >= 500,
            Failure::Unreachable => true,
        }
    }
}

/// What DMI answered, as JSON. An answer that is not JSON is `null`.
pub type Answer = Result<Value, Failure>;

pub trait Dmi: Send + Sync {
    /// The active weather stations inside a box of `west,south,east,north`, that are active since `since`.
    fn stations(&self, bounds: &str, since: &str) -> Answer;

    /// The latest measurement of one parameter at a station.
    fn observation(&self, station: &str, parameter: &str) -> Answer;

    /// The forecast for a point, written as `POINT(lon lat)`.
    fn forecast(&self, point: &str) -> Answer;

    /// The records of one parameter at a station over a period, written as `from/to`.
    fn climate(&self, station: &str, parameter: &str, resolution: &str, period: &str) -> Answer;
}
