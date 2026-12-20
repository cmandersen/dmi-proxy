//! A stand-in for DMI in tests. It answers what a test tells it to, and remembers what it was asked.

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::Value;

use super::{Answer, Dmi, Failure};

#[derive(Default)]
pub struct Fake {
    answers: Mutex<HashMap<String, Vec<Answer>>>,
    asked: Mutex<Vec<String>>,
}

impl Fake {
    /// Answer a question with this from now on. The question is `stations`, `forecast`,
    /// `observation temp_dry` or `climate mean_temp`.
    pub fn answer(&self, question: &str, answer: Value) {
        self.answers
            .lock()
            .unwrap()
            .insert(question.to_owned(), vec![Ok(answer)]);
    }

    /// Fail a question with this from now on.
    pub fn fail(&self, question: &str, failure: Failure) {
        self.answers
            .lock()
            .unwrap()
            .insert(question.to_owned(), vec![Err(failure)]);
    }

    /// Everything that was asked, in the order it was asked.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    /// What was asked, without the stations: those are asked for once and kept for a day.
    pub fn asked_for_data(&self) -> Vec<String> {
        let mut asked: Vec<String> = self
            .asked()
            .into_iter()
            .filter(|question| !question.starts_with("stations"))
            .collect();
        // The parameters of one request are asked for at the same time, in no fixed order.
        asked.sort();

        asked
    }

    pub fn forget_what_was_asked(&self) {
        self.asked.lock().unwrap().clear();
    }

    fn ask(&self, question: &str, details: &str) -> Answer {
        self.asked.lock().unwrap().push(format!("{question} {details}"));

        match self.answers.lock().unwrap().get(question) {
            Some(answers) => answers[0].clone(),
            // A question no test has an answer for is one DMI has no data for.
            None => Err(Failure::Refused(404)),
        }
    }
}

impl Dmi for Fake {
    fn stations(&self, bounds: &str, since: &str) -> Answer {
        self.ask("stations", &format!("{bounds} since {since}"))
    }

    fn observation(&self, station: &str, parameter: &str) -> Answer {
        self.ask(&format!("observation {parameter}"), &format!("at {station}"))
    }

    fn forecast(&self, point: &str) -> Answer {
        self.ask("forecast", point)
    }

    fn climate(&self, station: &str, parameter: &str, resolution: &str, period: &str) -> Answer {
        self.ask(
            &format!("climate {parameter}"),
            &format!("at {station} by {resolution} for {period}"),
        )
    }
}
