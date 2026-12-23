//! The tally counts how the sites on the server are used, and lives next to the server's dashboard. This adds up
//! what the API is asked for, and tells the tally of it every few minutes.
//!
//! Only counts are told, and nothing of who asked: no address, no browser, and no coordinates, which can be where
//! somebody is. The API never waits for the tally. What the tally does not take is lost.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Proxy};

use crate::config::{Config, Secret};

/// The name the tally knows this API by.
const SITE: &str = "dmi.cma.dk";

const TELL_EVERY: Duration = Duration::from_secs(300);
/// Docker gives a program that is asked to stop ten seconds, and the last counts are sent in those.
const TIMEOUT: Duration = Duration::from_secs(5);

/// The most the tally takes at once.
const MOST_AT_ONCE: usize = 500;
/// The most different things that are counted between two times of telling. Anyone can ask for anything, so there is
/// an end to it. What is new after that is counted together, without what it was about.
const MOST_THINGS: usize = 2_000;
/// The longest texts the tally keeps, in letters.
const LONGEST_SUBJECT: usize = 200;
const LONGEST_DETAIL: usize = 40;

/// An event, what it was about, and a detail of it.
type Thing = (&'static str, String, String);

pub struct Tally {
    /// Without it nothing is counted.
    to: Option<To>,
    counts: Mutex<HashMap<Thing, u32>>,
}

/// Where the counts go.
struct To {
    agent: Agent,
    address: String,
    token: Secret,
}

impl Tally {
    /// Counts when the settings name both the tally and the token to tell it with. A proxy is used if the
    /// environment names one.
    pub fn new(config: &Config) -> Tally {
        Tally::with(config, Proxy::try_from_env())
    }

    fn with(config: &Config, proxy: Option<Proxy>) -> Tally {
        let url = config.tally_url.as_ref().filter(|_| !config.tally_token.is_empty());

        Tally {
            to: url.map(|url| To {
                agent: Agent::config_builder()
                    .timeout_global(Some(TIMEOUT))
                    // The certificates of the system are trusted, not a list that was built into the program.
                    .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
                    .proxy(proxy)
                    .build()
                    .into(),
                address: format!("{url}/counts"),
                token: config.tally_token.clone(),
            }),
            counts: Mutex::default(),
        }
    }

    pub fn is_on(&self) -> bool {
        self.to.is_some()
    }

    /// Count something that happened.
    pub fn count(&self, event: &'static str, subject: &str, detail: &str) {
        if !self.is_on() {
            return;
        }

        let cut = |text: &str, longest: usize| text.chars().take(longest).collect::<String>();
        let mut thing = (event, cut(subject, LONGEST_SUBJECT), cut(detail, LONGEST_DETAIL));

        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        if counts.len() >= MOST_THINGS && !counts.contains_key(&thing) {
            thing = (event, String::new(), String::new());
        }
        *counts.entry(thing).or_default() += 1;
    }

    /// Tell the tally what was counted since the last time. When that fails it is only written down.
    pub fn tell(&self) {
        let Some(to) = &self.to else { return };

        let counts = self.take();
        for counts in counts.chunks(MOST_AT_ONCE) {
            if let Err(error) = to.send(counts) {
                tracing::warn!(
                    error = to.token.hidden_in(&format!("{error:#}")),
                    "the tally could not be told what was counted"
                );
                // The rest would most likely fail as well, after as long a wait.
                return;
            }
        }
    }

    /// Tell the tally every few minutes, for as long as the program runs.
    pub fn keep_telling(&self) {
        loop {
            std::thread::sleep(TELL_EVERY);
            self.tell();
        }
    }

    /// What was counted, which is then forgotten here.
    fn take(&self) -> Vec<(Thing, u32)> {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);

        std::mem::take(&mut *counts).into_iter().collect()
    }

    /// What was counted, in order, as `event | subject | detail: count`.
    #[cfg(test)]
    pub fn counted(&self) -> Vec<String> {
        let mut counted: Vec<String> = self
            .take()
            .into_iter()
            .map(|((event, subject, detail), count)| format!("{event} | {subject} | {detail}: {count}"))
            .collect();
        counted.sort();

        counted
    }
}

impl To {
    fn send(&self, counts: &[(Thing, u32)]) -> Result<()> {
        let counts: Vec<Value> = counts
            .iter()
            .map(|((event, subject, detail), count)| {
                json!({"event": event, "subject": subject, "detail": detail, "count": count})
            })
            .collect();

        self.agent
            .post(&self.address)
            .header("Authorization", format!("Bearer {}", self.token.reveal()))
            .header("Content-Type", "application/json")
            .send(json!({"site": SITE, "counts": counts}).to_string())?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    use super::*;

    fn tally(url: &str, token: &str) -> Tally {
        let config = Config::with(&[("TALLY_URL", url), ("TALLY_TOKEN", token)]).unwrap();

        Tally::with(&config, None)
    }

    /// A stand-in for the tally that takes this many requests, gives each this status, and tells what it was sent.
    fn server(requests: usize, status: u16) -> (String, JoinHandle<Vec<(String, Value)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let sent = std::thread::spawn(move || {
            (0..requests)
                .map(|_| {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut request = Vec::new();
                    // The body is JSON and comes last, so the request ends where the list in it does.
                    while !request.ends_with(b"]}") {
                        let mut part = [0; 4096];
                        let length = stream.read(&mut part).unwrap();
                        assert!(length > 0, "the request stopped halfway");
                        request.extend_from_slice(&part[..length]);
                    }
                    write!(
                        stream,
                        "HTTP/1.1 {status} Answer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();

                    let request = String::from_utf8(request).unwrap();
                    let (head, body) = request.split_once("\r\n\r\n").unwrap();
                    (head.to_lowercase(), serde_json::from_str(body).unwrap())
                })
                .collect()
        });

        (url, sent)
    }

    #[test]
    fn what_was_counted_is_told_with_how_often_it_happened() {
        let (url, sent) = server(1, 204);
        let tally = tally(&url, "secret-token");
        tally.count("request", "current", "200");
        tally.count("request", "current", "200");
        tally.tell();

        let (head, body) = sent.join().unwrap().remove(0);
        assert!(head.starts_with("post /counts "), "{head}");
        assert!(head.contains("authorization: bearer secret-token"), "{head}");
        assert_eq!(
            body,
            json!({"site": "dmi.cma.dk", "counts": [
                {"event": "request", "subject": "current", "detail": "200", "count": 2},
            ]})
        );
        // It is told once.
        assert_eq!(tally.counted(), Vec::<String>::new());
    }

    #[test]
    fn more_than_the_tally_takes_at_once_is_told_in_parts() {
        let (url, sent) = server(2, 204);
        let tally = tally(&url, "secret-token");
        for number in 0..=MOST_AT_ONCE {
            tally.count("place", &number.to_string(), "");
        }
        tally.tell();

        let mut told: Vec<usize> = sent
            .join()
            .unwrap()
            .iter()
            .map(|(_, body)| body["counts"].as_array().unwrap().len())
            .collect();
        told.sort_unstable();
        assert_eq!(told, [1, MOST_AT_ONCE]);
    }

    #[test]
    fn a_tally_that_refuses_is_not_asked_again_until_the_next_time() {
        // A second request would find nobody, and make this test wait for nothing.
        let (url, sent) = server(1, 403);
        let tally = tally(&url, "secret-token");
        for number in 0..=MOST_AT_ONCE {
            tally.count("place", &number.to_string(), "");
        }
        tally.tell();

        assert_eq!(sent.join().unwrap().len(), 1);
        assert_eq!(tally.counted(), Vec::<String>::new());
    }

    #[test]
    fn nothing_is_counted_without_a_tally_or_without_the_token_for_it() {
        for (url, token) in [("", ""), ("http://tally.test", ""), ("", "secret-token")] {
            let tally = tally(url, token);
            tally.count("request", "current", "200");

            assert_eq!(tally.counted(), Vec::<String>::new(), "{url} {token}");
        }
    }

    #[test]
    fn too_many_different_things_are_counted_together() {
        let tally = tally("http://tally.test", "secret-token");
        for number in 0..MOST_THINGS + 3 {
            tally.count("place", &number.to_string(), "");
        }
        tally.count("place", "0", "");
        let counted = tally.counted();

        assert_eq!(counted.len(), MOST_THINGS + 1);
        assert!(counted.contains(&"place |  | : 3".to_owned()));
        assert!(counted.contains(&"place | 0 | : 2".to_owned()));
    }

    #[test]
    fn a_long_text_is_cut_to_what_the_tally_keeps() {
        let tally = tally("http://tally.test", "secret-token");
        tally.count("search_empty", &"å".repeat(300), &"ø".repeat(300));

        assert_eq!(
            tally.counted(),
            [format!("search_empty | {} | {}: 1", "å".repeat(200), "ø".repeat(40))]
        );
    }
}
