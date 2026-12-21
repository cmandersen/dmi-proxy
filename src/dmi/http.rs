//! DMI's open data API, over HTTPS.

use std::thread::sleep;
use std::time::Duration;

use serde_json::Value;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Proxy};

use super::{Answer, Dmi, Failure};
use crate::config::Secret;

/// The most that is read of one answer. A year of hourly records is a few megabytes.
const LARGEST_ANSWER: u64 = 32 * 1024 * 1024;

/// The parameters of the forecast that are asked for, in the order the answers are written in.
const FORECAST_PARAMETERS: &str =
    "temperature-2m,wind-speed-10m,wind-dir-10m,total-precipitation,fraction-of-cloud-cover";

/// How long one of DMI's services gets for an answer, and how long to wait before asking again when it fails.
struct Patience {
    timeout: Duration,
    waits: &'static [Duration],
}

const OBSERVATIONS: Patience = Patience {
    timeout: Duration::from_secs(10),
    waits: &[Duration::from_millis(100), Duration::from_millis(100)],
};
const CLIMATE: Patience = Patience {
    timeout: Duration::from_secs(30),
    waits: &[Duration::from_millis(200), Duration::from_millis(200)],
};
const FORECAST: Patience = Patience {
    timeout: Duration::from_secs(30),
    waits: &[Duration::from_millis(500), Duration::from_millis(1500)],
};

/// DMI gives a key for each of its three services.
#[derive(Debug)]
pub struct Keys {
    pub observations: Secret,
    pub climate: Secret,
    pub forecast: Secret,
}

pub struct Http {
    agent: Agent,
    address: String,
    keys: Keys,
}

impl Http {
    /// A client for DMI at `address`. A proxy is used if the environment names one.
    pub fn new(address: &str, keys: Keys) -> Http {
        Http::with(address, keys, Proxy::try_from_env())
    }

    fn with(address: &str, keys: Keys, proxy: Option<Proxy>) -> Http {
        let config = Agent::config_builder()
            // A refusal is an answer, not an error: it is read below.
            .http_status_as_error(false)
            // The certificates of the system are trusted, not a list that was built into the program.
            .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
            .proxy(proxy)
            .build();

        Http {
            agent: config.into(),
            address: address.trim_end_matches('/').to_owned(),
            keys,
        }
    }

    /// Ask, and ask again when DMI is busy or broken or cannot be reached. A refusal is final.
    fn ask(
        &self,
        path: &str,
        query: &[(&str, &str)],
        key: &Secret,
        accept: Option<&str>,
        patience: &Patience,
    ) -> Answer {
        let mut waits = patience.waits.iter();

        loop {
            let answer = self.ask_once(path, query, key, accept, patience.timeout);
            let again = matches!(&answer, Err(failure) if failure.is_temporary());

            match waits.next() {
                Some(wait) if again => sleep(*wait),
                _ => return answer,
            }
        }
    }

    fn ask_once(
        &self,
        path: &str,
        query: &[(&str, &str)],
        key: &Secret,
        accept: Option<&str>,
        timeout: Duration,
    ) -> Answer {
        let mut request = self
            .agent
            .get(format!("{}{path}", self.address))
            .config()
            .timeout_global(Some(timeout))
            .build();
        if !key.is_empty() {
            request = request.header("X-Gravitee-Api-Key", key.reveal());
        }
        if let Some(accept) = accept {
            request = request.header("Accept", accept);
        }
        for (name, value) in query {
            request = request.query(name, value);
        }

        let mut response = request.call().map_err(|error| self.unreachable(path, key, &error))?;
        if !response.status().is_success() {
            tracing::warn!(path, status = response.status().as_u16(), "DMI refused a request");

            return Err(Failure::Refused(response.status().as_u16()));
        }

        let body = response
            .body_mut()
            .with_config()
            .limit(LARGEST_ANSWER)
            .read_to_vec()
            .map_err(|error| self.unreachable(path, key, &error))?;

        Ok(serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    /// The failure for a request that got no answer. The key must not be in the log.
    fn unreachable(&self, path: &str, key: &Secret, error: &ureq::Error) -> Failure {
        tracing::warn!(path, error = key.hidden_in(&error.to_string()), "could not reach DMI");

        Failure::Unreachable
    }
}

impl Dmi for Http {
    fn stations(&self, bounds: &str, since: &str) -> Answer {
        self.ask(
            "/v2/metObs/collections/station/items",
            &[
                ("status", "Active"),
                ("type", "Synop"),
                ("bbox", bounds),
                ("datetime", &format!("{since}/..")),
                ("limit", "10"),
            ],
            &self.keys.observations,
            Some("application/geo+json"),
            &OBSERVATIONS,
        )
    }

    fn observation(&self, station: &str, parameter: &str) -> Answer {
        self.ask(
            "/v2/metObs/collections/observation/items",
            &[
                ("stationId", station),
                ("parameterId", parameter),
                ("period", "latest"),
                ("limit", "1"),
            ],
            &self.keys.observations,
            Some("application/geo+json"),
            &OBSERVATIONS,
        )
    }

    fn forecast(&self, point: &str) -> Answer {
        self.ask(
            "/v1/forecastedr/collections/harmonie_dini_sf/position",
            &[("coords", point), ("parameter-name", FORECAST_PARAMETERS)],
            &self.keys.forecast,
            None,
            &FORECAST,
        )
    }

    fn climate(&self, station: &str, parameter: &str, resolution: &str, period: &str) -> Answer {
        self.ask(
            "/v2/climateData/collections/stationValue/items",
            &[
                ("stationId", station),
                ("parameterId", parameter),
                ("timeResolution", resolution),
                ("datetime", period),
                ("limit", "10000"),
            ],
            &self.keys.climate,
            Some("application/geo+json"),
            &CLIMATE,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};

    use serde_json::json;

    use super::*;

    const KEY: &str = "0123456789abcdef-observations";

    fn keys() -> Keys {
        Keys {
            observations: Secret::new(KEY),
            climate: Secret::new("the-climate-key"),
            forecast: Secret::new("the-forecast-key"),
        }
    }

    /// What a server was asked: the path with its query, and the headers.
    struct Asked {
        target: String,
        headers: Vec<String>,
    }

    impl Asked {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .filter_map(|line| line.split_once(": "))
                .find(|(known, _)| known.eq_ignore_ascii_case(name))
                .map(|(_, value)| value)
        }
    }

    /// A server on this machine that gives these answers, one for each request, and tells what was asked.
    fn server(answers: &[(u16, &'static str)]) -> (Http, Receiver<Asked>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (asked, requests) = channel();
        let answers = answers.to_vec();

        std::thread::spawn(move || {
            for (status, body) in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();

                let first = lines.next().unwrap().unwrap();
                let headers = lines
                    .by_ref()
                    .map(Result::unwrap)
                    .take_while(|line| !line.is_empty())
                    .collect();
                asked
                    .send(Asked {
                        target: decoded(first.split(' ').nth(1).unwrap()),
                        headers,
                    })
                    .unwrap();

                write!(
                    stream,
                    "HTTP/1.1 {status} Answer\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });

        (Http::with(&address, keys(), None), requests)
    }

    /// A path and query with `%20` and the like read back as the characters they stand for.
    fn decoded(target: &str) -> String {
        let target = target.as_bytes();
        let mut decoded = Vec::new();
        let mut at = 0;

        while at < target.len() {
            if target[at] == b'%' {
                let hex = std::str::from_utf8(&target[at + 1..at + 3]).unwrap();
                decoded.push(u8::from_str_radix(hex, 16).unwrap());
                at += 3;
            } else {
                decoded.push(target[at]);
                at += 1;
            }
        }

        String::from_utf8(decoded).unwrap()
    }

    #[test]
    fn stations_are_asked_for_the_way_php_did() {
        let (dmi, requests) = server(&[(200, r#"{"features": [{"id": 1}]}"#)]);

        let answer = dmi.stations("11.69,55.24,13.28,56.15", "2026-12-20T07:40:00+00:00");
        let asked = requests.recv().unwrap();

        assert_eq!(answer, Ok(json!({"features": [{"id": 1}]})));
        assert_eq!(
            asked.target,
            "/v2/metObs/collections/station/items?status=Active&type=Synop&bbox=11.69,55.24,13.28,56.15\
             &datetime=2026-12-20T07:40:00+00:00/..&limit=10"
        );
        assert_eq!(asked.header("X-Gravitee-Api-Key"), Some(KEY));
        assert_eq!(asked.header("Accept"), Some("application/geo+json"));
    }

    #[test]
    fn an_observation_is_asked_for_the_way_php_did() {
        let (dmi, requests) = server(&[(200, r#"{"features": []}"#)]);

        let answer = dmi.observation("06180", "temp_dry");
        let asked = requests.recv().unwrap();

        assert_eq!(answer, Ok(json!({"features": []})));
        assert_eq!(
            asked.target,
            "/v2/metObs/collections/observation/items?stationId=06180&parameterId=temp_dry&period=latest&limit=1"
        );
        assert_eq!(asked.header("X-Gravitee-Api-Key"), Some(KEY));
    }

    #[test]
    fn the_forecast_is_asked_for_the_way_php_did() {
        let (dmi, requests) = server(&[(200, r#"{"ranges": {}}"#)]);

        let answer = dmi.forecast("POINT(12.57 55.68)");
        let asked = requests.recv().unwrap();

        assert_eq!(answer, Ok(json!({"ranges": {}})));
        assert_eq!(
            asked.target,
            "/v1/forecastedr/collections/harmonie_dini_sf/position?coords=POINT(12.57 55.68)\
             &parameter-name=temperature-2m,wind-speed-10m,wind-dir-10m,total-precipitation,fraction-of-cloud-cover"
        );
        assert_eq!(asked.header("X-Gravitee-Api-Key"), Some("the-forecast-key"));
    }

    #[test]
    fn climate_records_are_asked_for_the_way_php_did() {
        let (dmi, requests) = server(&[(200, r#"{"features": []}"#)]);

        let answer = dmi.climate(
            "06180",
            "mean_temp",
            "day",
            "2024-01-01T00:00:00+00:00/2024-01-31T00:00:00+00:00",
        );
        let asked = requests.recv().unwrap();

        assert_eq!(answer, Ok(json!({"features": []})));
        assert_eq!(
            asked.target,
            "/v2/climateData/collections/stationValue/items?stationId=06180&parameterId=mean_temp&timeResolution=day\
             &datetime=2024-01-01T00:00:00+00:00/2024-01-31T00:00:00+00:00&limit=10000"
        );
        assert_eq!(asked.header("X-Gravitee-Api-Key"), Some("the-climate-key"));
        assert_eq!(asked.header("Accept"), Some("application/geo+json"));
    }

    #[test]
    fn a_blank_key_is_not_sent() {
        let (mut dmi, requests) = server(&[(200, "{}")]);
        dmi.keys.forecast = Secret::new("");

        dmi.forecast("POINT(12.57 55.68)").unwrap();

        assert_eq!(requests.recv().unwrap().header("X-Gravitee-Api-Key"), None);
    }

    #[test]
    fn an_answer_that_is_not_json_is_null() {
        let (dmi, _requests) = server(&[(200, "<html>Maintenance</html>")]);

        assert_eq!(dmi.observation("06180", "temp_dry"), Ok(Value::Null));
    }

    #[test]
    fn a_refusal_is_final() {
        let (dmi, requests) = server(&[(403, "Forbidden"), (200, "{}")]);

        assert_eq!(dmi.observation("06180", "temp_dry"), Err(Failure::Refused(403)));
        assert!(requests.recv().is_ok());
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn being_told_to_slow_down_is_asked_again() {
        let (dmi, requests) = server(&[(429, "Too Many Requests"), (200, r#"{"ranges": {}}"#)]);

        assert_eq!(dmi.forecast("POINT(12.57 55.68)"), Ok(json!({"ranges": {}})));
        assert_eq!(requests.iter().take(2).count(), 2);
    }

    #[test]
    fn a_forecast_is_asked_three_times_and_no_more_when_dmi_is_busy() {
        let (dmi, requests) = server(&[
            (429, "Too Many Requests"),
            (429, "Too Many Requests"),
            (429, "Too Many Requests"),
            (200, "{}"),
        ]);

        assert_eq!(dmi.forecast("POINT(12.57 55.68)"), Err(Failure::Refused(429)));
        assert_eq!(requests.iter().take(3).count(), 3);
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn dmi_is_asked_again_when_it_is_broken() {
        let (dmi, requests) = server(&[(500, "Oops"), (503, "Busy"), (200, r#"{"features": []}"#)]);

        assert_eq!(dmi.observation("06180", "temp_dry"), Ok(json!({"features": []})));
        assert_eq!(requests.iter().take(3).count(), 3);
    }

    #[test]
    fn dmi_is_asked_three_times_and_no_more() {
        let (dmi, requests) = server(&[(500, "Oops"), (502, "Oops"), (503, "Busy"), (200, "{}")]);

        assert_eq!(
            dmi.climate("06180", "mean_temp", "day", "a/b"),
            Err(Failure::Refused(503))
        );
        assert_eq!(requests.iter().take(3).count(), 3);
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn it_is_a_failure_when_dmi_cannot_be_reached() {
        let closed = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", listener.local_addr().unwrap())
        };
        let dmi = Http::with(&closed, keys(), None);

        assert_eq!(dmi.observation("06180", "temp_dry"), Err(Failure::Unreachable));
    }

    #[test]
    fn it_is_a_failure_when_the_answer_stops_halfway() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}

                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: 500\r\nConnection: close\r\n\r\n{{\"features\""
                )
                .unwrap();
            }
        });

        assert_eq!(
            Http::with(&address, keys(), None).observation("06180", "temp_dry"),
            Err(Failure::Unreachable)
        );
    }

    #[test]
    fn asking_again_can_help_when_dmi_is_busy_but_not_when_it_refuses() {
        assert!(Failure::Unreachable.is_temporary());
        assert!(Failure::Refused(429).is_temporary());
        assert!(Failure::Refused(500).is_temporary());
        assert!(Failure::Refused(503).is_temporary());
        assert!(!Failure::Refused(400).is_temporary());
        assert!(!Failure::Refused(404).is_temporary());
    }
}
