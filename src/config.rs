//! Settings, all read from the environment.

use std::net::SocketAddr;

use anyhow::{Context, Result};

use crate::dmi::http::Keys;

#[derive(Debug)]
pub struct Config {
    pub listen: SocketAddr,
    /// Where DMI's API is, without a slash at the end.
    pub dmi: String,
    /// The keys DMI asks for. Without them it refuses every request.
    pub keys: Keys,
    pub keep: Keep,
    /// Where the tally is, which counts how the API is used, without a slash at the end. The documentation page tells
    /// it of itself.
    pub tally_url: Option<String>,
    /// What the tally asks of a program that tells it something. Without it the requests are not counted.
    pub tally_token: Secret,
}

/// For how many seconds each kind of answer from DMI is kept before it is asked for again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keep {
    /// What a station measured last.
    pub current: i64,
    pub forecast: i64,
    /// The last forecast DMI gave, which is served when DMI fails.
    pub forecast_last_good: i64,
    /// Climate records. They are about the past and do not change.
    pub historical: i64,
    /// Which station is closest to a place.
    pub stations: i64,
}

/// A setting that must not end up in a log.
#[derive(Clone, Default)]
pub struct Secret(String);

impl Secret {
    #[cfg(test)]
    pub fn new(secret: &str) -> Secret {
        Secret(secret.to_owned())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The secret itself, to send to the one it is shared with.
    pub fn reveal(&self) -> &str {
        &self.0
    }

    /// A text that may hold the secret, without it.
    pub fn hidden_in(&self, text: &str) -> String {
        if self.0.is_empty() {
            text.to_owned()
        } else {
            text.replace(&self.0, "[key]")
        }
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(if self.0.is_empty() { "[not set]" } else { "[hidden]" })
    }
}

impl Config {
    pub fn from_env() -> Result<Config> {
        Config::from_lookup(|name| std::env::var(name).ok())
    }

    /// Read the settings from wherever `lookup` finds them. A missing or blank setting takes its default.
    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Config> {
        let var = |name: &str| {
            lookup(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let seconds = |name: &str, default: i64| -> Result<i64> {
            match var(name) {
                Some(value) => value
                    .parse::<i64>()
                    .ok()
                    .filter(|seconds| *seconds >= 0)
                    .with_context(|| format!("{name} is a number of seconds, not `{value}`")),
                None => Ok(default),
            }
        };

        let host = var("SERVER_HOST").unwrap_or_else(|| "127.0.0.1".to_owned());
        let port = var("SERVER_PORT").unwrap_or_else(|| "8000".to_owned());

        Ok(Config {
            listen: format!("{host}:{port}")
                .parse()
                .with_context(|| format!("SERVER_HOST and SERVER_PORT: {host}:{port}"))?,
            dmi: var("DMI_BASE_URL")
                .unwrap_or_else(|| "https://opendataapi.dmi.dk".to_owned())
                .trim_end_matches('/')
                .to_owned(),
            keys: Keys {
                observations: Secret(var("DMI_METOBS_KEY").unwrap_or_default()),
                climate: Secret(var("DMI_CLIMATE_KEY").unwrap_or_default()),
                forecast: Secret(var("DMI_FORECAST_KEY").unwrap_or_default()),
            },
            keep: Keep {
                current: seconds("DMI_CACHE_CURRENT", 300)?,
                forecast: seconds("DMI_CACHE_FORECAST", 1800)?,
                forecast_last_good: seconds("DMI_CACHE_FORECAST_LAST_GOOD", 21_600)?,
                historical: seconds("DMI_CACHE_HISTORICAL", 86_400)?,
                stations: seconds("DMI_CACHE_STATIONS", 86_400)?,
            },
            tally_url: var("TALLY_URL").map(|url| url.trim_end_matches('/').to_owned()),
            tally_token: Secret(var("TALLY_TOKEN").unwrap_or_default()),
        })
    }

    /// The settings a test names, and the default for every other one.
    #[cfg(test)]
    pub fn with(settings: &[(&str, &str)]) -> Result<Config> {
        Config::from_lookup(|name| {
            settings
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    /// The keys that are not set, by the names they are set with.
    pub fn missing_keys(&self) -> Vec<&'static str> {
        [
            ("DMI_METOBS_KEY", &self.keys.observations),
            ("DMI_FORECAST_KEY", &self.keys.forecast),
            ("DMI_CLIMATE_KEY", &self.keys.climate),
        ]
        .into_iter()
        .filter(|(_, key)| key.is_empty())
        .map(|(name, _)| name)
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(settings: &[(&str, &str)]) -> Result<Config> {
        Config::with(settings)
    }

    #[test]
    fn nothing_has_to_be_set() {
        let config = config(&[]).unwrap();

        assert_eq!(config.listen, "127.0.0.1:8000".parse().unwrap());
        assert_eq!(config.dmi, "https://opendataapi.dmi.dk");
        assert_eq!(
            config.keep,
            Keep {
                current: 300,
                forecast: 1800,
                forecast_last_good: 21_600,
                historical: 86_400,
                stations: 86_400,
            }
        );
    }

    #[test]
    fn a_blank_setting_counts_as_missing() {
        let config = config(&[("SERVER_PORT", "  "), ("DMI_BASE_URL", ""), ("DMI_CACHE_CURRENT", " ")]).unwrap();

        assert_eq!(config.listen.port(), 8000);
        assert_eq!(config.dmi, "https://opendataapi.dmi.dk");
        assert_eq!(config.keep.current, 300);
    }

    #[test]
    fn the_settings_are_taken_from_the_environment() {
        let config = config(&[
            ("SERVER_HOST", "0.0.0.0"),
            ("SERVER_PORT", " 80 "),
            ("DMI_BASE_URL", "http://dmi.test/"),
            ("DMI_CACHE_CURRENT", "60"),
            ("DMI_CACHE_FORECAST", "120"),
            ("DMI_CACHE_FORECAST_LAST_GOOD", "0"),
            ("DMI_CACHE_HISTORICAL", "3600"),
            ("DMI_CACHE_STATIONS", "7200"),
        ])
        .unwrap();

        assert_eq!(config.listen, "0.0.0.0:80".parse().unwrap());
        assert_eq!(config.dmi, "http://dmi.test");
        assert_eq!(
            config.keep,
            Keep {
                current: 60,
                forecast: 120,
                forecast_last_good: 0,
                historical: 3600,
                stations: 7200,
            }
        );
    }

    #[test]
    fn the_keys_for_dmi_are_not_shown_with_the_other_settings() {
        let without = config(&[]).unwrap();
        assert_eq!(without.keys.forecast.reveal(), "");
        assert!(format!("{without:?}").contains("forecast: [not set]"));
        assert_eq!(
            without.missing_keys(),
            ["DMI_METOBS_KEY", "DMI_FORECAST_KEY", "DMI_CLIMATE_KEY"]
        );

        let with = config(&[
            ("DMI_METOBS_KEY", " key-for-observations "),
            ("DMI_CLIMATE_KEY", "key-for-climate"),
            ("DMI_FORECAST_KEY", "key-for-forecast"),
        ])
        .unwrap();
        let shown = format!("{with:?}");

        assert_eq!(with.keys.observations.reveal(), "key-for-observations");
        assert_eq!(with.keys.climate.reveal(), "key-for-climate");
        assert_eq!(with.keys.forecast.reveal(), "key-for-forecast");
        assert!(shown.contains("observations: [hidden]"));
        assert!(!shown.contains("key-for"));
        assert!(with.missing_keys().is_empty());
    }

    #[test]
    fn the_tally_is_optional_and_its_token_is_not_shown() {
        let without = config(&[]).unwrap();
        assert_eq!(without.tally_url, None);
        assert!(without.tally_token.is_empty());

        let with = config(&[("TALLY_URL", "https://tally.test/"), ("TALLY_TOKEN", " secret-token ")]).unwrap();
        assert_eq!(with.tally_url.as_deref(), Some("https://tally.test"));
        assert_eq!(with.tally_token.reveal(), "secret-token");
        assert!(!format!("{with:?}").contains("secret-token"));
    }

    #[test]
    fn a_key_is_taken_out_of_a_text_for_the_log() {
        let key = Secret::new("abc123");

        assert_eq!(
            key.hidden_in("GET /items?key=abc123 failed"),
            "GET /items?key=[key] failed"
        );
        assert_eq!(Secret::new("").hidden_in("nothing to hide"), "nothing to hide");
    }

    #[test]
    fn a_setting_that_cannot_be_used_is_named_in_the_error() {
        let error = config(&[("SERVER_PORT", "eighty")]).unwrap_err();
        assert_eq!(error.to_string(), "SERVER_HOST and SERVER_PORT: 127.0.0.1:eighty");

        let error = config(&[("DMI_CACHE_FORECAST", "half an hour")]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "DMI_CACHE_FORECAST is a number of seconds, not `half an hour`"
        );

        assert!(config(&[("DMI_CACHE_CURRENT", "-5")]).is_err());
    }
}
