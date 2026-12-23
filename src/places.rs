//! Where a place in Denmark is: by name, by postal code, or by the coordinates themselves.
//!
//! The names and postal codes come from a file that was exported from DAWA, the Danish address register,
//! before it was shut down. The file is built into the program.

use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::numbers;

/// The part of the world that is answered for. Bornholm is the far east of it.
const LATITUDES: (f64, f64) = (54.0, 58.0);
const LONGITUDES: (f64, f64) = (7.5, 15.5);

/// Coordinates are rounded to this many decimals, about a kilometre, so that places close to each other
/// share what is kept about them.
const DECIMALS: i32 = 2;

/// A name is suggested when it is at most this many changed, added or removed bytes from what was asked for.
const CLOSE: usize = 2;
const MOST_SUGGESTIONS: usize = 3;

const DATASET: &str = include_str!("places.json");

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coordinates {
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Unknown {
    /// The coordinates are not in or around Denmark.
    Outside,
    /// No place has this name. The names that are close to it are suggested.
    Name(Vec<String>),
}

pub struct Places {
    /// Other names for a place, such as `copenhagen` for `københavn`.
    aliases: HashMap<String, String>,
    /// The names in the order of the file, which is the order they are suggested in.
    names: Vec<String>,
    coordinates: HashMap<String, Coordinates>,
}

impl Places {
    /// The places of Denmark.
    pub fn bundled() -> Result<Places> {
        Places::read(DATASET)
    }

    pub fn read(json: &str) -> Result<Places> {
        let data: Value = serde_json::from_str(json).context("the places are not JSON")?;
        let mut places = Places {
            aliases: HashMap::new(),
            names: Vec::new(),
            coordinates: HashMap::new(),
        };

        for (alias, name) in data["aliases"].as_object().into_iter().flatten() {
            let name = name
                .as_str()
                .with_context(|| format!("the alias {alias} names no place"))?;
            places.aliases.insert(alias.clone(), name.to_owned());
        }
        for (name, at) in data["locations"].as_object().into_iter().flatten() {
            let (Some(lat), Some(lon)) = (at[0].as_f64(), at[1].as_f64()) else {
                bail!("the place {name} has no coordinates");
            };
            places.names.push(name.clone());
            places.coordinates.insert(name.clone(), Coordinates { lat, lon });
        }

        Ok(places)
    }

    /// Find a place. What is asked for is coordinates when it is two numbers with a comma between them,
    /// and a name or postal code otherwise.
    pub fn find(&self, location: &str) -> Result<Coordinates, Unknown> {
        if let Some((lat, lon)) = coordinates(location) {
            if lat < LATITUDES.0 || lat > LATITUDES.1 || lon < LONGITUDES.0 || lon > LONGITUDES.1 {
                return Err(Unknown::Outside);
            }

            return Ok(rounded(lat, lon));
        }

        match self.known(location) {
            Some((_, at)) => Ok(rounded(at.lat, at.lon)),
            None => Err(Unknown::Name(self.suggest(&normalize(location)))),
        }
    }

    /// What the file calls the place that is asked for by a name, however it was written. `None` for coordinates, and
    /// for a name nobody has.
    pub fn name(&self, location: &str) -> Option<&str> {
        self.known(location).map(|(name, _)| name.as_str())
    }

    fn known(&self, location: &str) -> Option<(&String, &Coordinates)> {
        let name = normalize(location);
        let name = self.aliases.get(&name).unwrap_or(&name);

        self.coordinates.get_key_value(name)
    }

    /// The names that are close to a name nobody has, the closest first.
    fn suggest(&self, name: &str) -> Vec<String> {
        if name.chars().count() < 3 {
            return Vec::new();
        }

        let mut close: Vec<(usize, &String)> = self
            .names
            .iter()
            // A name that is more than two bytes longer or shorter cannot be two changes away.
            .filter(|known| known.len().abs_diff(name.len()) <= CLOSE)
            .map(|known| (distance(name.as_bytes(), known.as_bytes()), known))
            .filter(|(distance, _)| *distance <= CLOSE)
            .collect();
        // Names that are as close as each other stay in the order of the file.
        close.sort_by_key(|(distance, _)| *distance);

        close
            .into_iter()
            .take(MOST_SUGGESTIONS)
            .map(|(_, known)| known.clone())
            .collect()
    }

    #[cfg(test)]
    fn names(&self) -> &[String] {
        &self.names
    }
}

fn rounded(lat: f64, lon: f64) -> Coordinates {
    Coordinates {
        lat: numbers::round(lat, DECIMALS),
        lon: numbers::round(lon, DECIMALS),
    }
}

/// A name as the file has it: trimmed and in small letters.
fn normalize(name: &str) -> String {
    trim(name).to_lowercase()
}

/// What PHP's `trim` takes off.
fn trim(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\n', '\r', '\0', '\u{b}'])
}

/// The two numbers of `55.67,12.57`. `None` when the text is something else, which is then a name.
fn coordinates(location: &str) -> Option<(f64, f64)> {
    let (lat, lon) = location.split_once(',')?;
    if lon.contains(',') {
        return None;
    }

    Some((numbers::numeric(trim(lat))?, numbers::numeric(trim(lon))?))
}

/// How many bytes must be changed, added or removed to make one text of the other. PHP's `levenshtein`
/// counts bytes, not letters, so `ø` is two. The suggestions were made with it and stay the same.
fn distance(from: &[u8], to: &[u8]) -> usize {
    let mut row: Vec<usize> = (0..=to.len()).collect();

    for (index, byte) in from.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = index + 1;

        for (column, other) in to.iter().enumerate() {
            let changed = diagonal + usize::from(byte != other);
            diagonal = row[column + 1];
            row[column + 1] = changed.min(row[column] + 1).min(diagonal + 1);
        }
    }

    row[to.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A handful of places, as the tests of the PHP application had them.
    fn places() -> Places {
        Places::read(include_str!("places.test.json")).unwrap()
    }

    fn at(lat: f64, lon: f64) -> Result<Coordinates, Unknown> {
        Ok(Coordinates { lat, lon })
    }

    fn suggestions(location: &str) -> Vec<String> {
        match places().find(location) {
            Err(Unknown::Name(suggestions)) => suggestions,
            other => panic!("{location} was found: {other:?}"),
        }
    }

    #[test]
    fn coordinates_are_taken_as_they_are() {
        assert_eq!(places().find("55.67,12.57"), at(55.67, 12.57));
        assert_eq!(places().find("55.67, 12.57"), at(55.67, 12.57));
        assert_eq!(places().find("  55.67  ,  12.57  "), at(55.67, 12.57));
    }

    #[test]
    fn coordinates_are_rounded_to_two_decimals() {
        assert_eq!(places().find("55.676098,12.568337"), at(55.68, 12.57));
        assert_eq!(places().find("55.675,12.565"), at(55.68, 12.57));
        // Places close to each other become the same place.
        assert_eq!(places().find("55.6761,12.5683"), places().find("55.6799,12.5701"));
    }

    #[test]
    fn coordinates_can_be_written_as_php_read_numbers() {
        assert_eq!(places().find("5.6e1,1e1"), at(56.0, 10.0));
        assert_eq!(places().find("56.,10."), at(56.0, 10.0));
        assert_eq!(places().find("+56,+10"), at(56.0, 10.0));
        assert_eq!(places().find("56 ,10"), at(56.0, 10.0));
        assert_eq!(places().find("56,1E1"), at(56.0, 10.0));
    }

    #[test]
    fn coordinates_outside_denmark_are_refused() {
        let outside = [
            "53.99,10.0",
            "58.01,10.0",
            "56.0,7.49",
            "56.0,15.51",
            "0,0",
            "-56,10",
            "56,-10",
            "48.85,2.35",
            "1e999,10",
            ".5,10",
        ];

        for location in outside {
            assert_eq!(places().find(location), Err(Unknown::Outside), "{location}");
        }
    }

    #[test]
    fn coordinates_at_the_edges_and_on_bornholm_are_taken() {
        assert_eq!(places().find("54.0,7.5"), at(54.0, 7.5));
        assert_eq!(places().find("58.0,15.5"), at(58.0, 15.5));
        assert_eq!(places().find("55.1,14.7"), at(55.1, 14.7));
    }

    #[test]
    fn a_place_is_found_by_its_name() {
        assert_eq!(places().find("aarhus"), at(56.16, 10.1));
        assert_eq!(places().find("københavn"), at(55.7, 12.49));
        assert_eq!(places().find("odense"), at(55.39, 10.3));
    }

    #[test]
    fn a_place_is_found_by_its_postal_code() {
        assert_eq!(places().find("8000"), at(56.15, 10.28));
        assert_eq!(places().find("1050"), at(55.68, 12.59));
        assert_eq!(places().find("9999"), Err(Unknown::Name(vec![])));
    }

    #[test]
    fn a_place_is_found_by_another_name_for_it() {
        assert_eq!(places().find("copenhagen"), places().find("københavn"));
        assert_eq!(places().find("århus"), places().find("aarhus"));
    }

    #[test]
    fn large_letters_and_blanks_around_a_name_do_not_matter() {
        assert_eq!(places().find("  AARHUS  "), places().find("aarhus"));
        assert_eq!(places().find("KØBENHAVN"), places().find("københavn"));
        assert_eq!(places().find("Århus"), places().find("aarhus"));
        assert_eq!(places().find("Copenhagen\n"), places().find("københavn"));
    }

    #[test]
    fn a_place_has_one_name_whatever_it_is_asked_for_by() {
        assert_eq!(places().name(" Copenhagen"), Some("københavn"));
        assert_eq!(places().name("københavn"), Some("københavn"));
        assert_eq!(places().name("8000"), Some("8000"));
        assert_eq!(places().name("55.67,12.57"), None);
        assert_eq!(places().name("atlantis"), None);
    }

    #[test]
    fn a_name_nobody_has_is_unknown() {
        assert_eq!(places().find("atlantis"), Err(Unknown::Name(vec![])));
        assert_eq!(places().find(""), Err(Unknown::Name(vec![])));
    }

    #[test]
    fn what_looks_like_coordinates_but_is_not_is_a_name() {
        let names = [
            "abc,def",
            "55.67,12.57,1",
            "55.7,",
            ",12.5",
            "0x38,10",
            "nan,10",
            "56,10abc",
            "56,1e",
            "5 6,10",
            ".,10",
        ];

        for name in names {
            assert_eq!(places().find(name), Err(Unknown::Name(vec![])), "{name}");
        }
    }

    #[test]
    fn names_that_are_close_are_suggested() {
        assert_eq!(suggestions("arhus"), ["aarhus"]);
        assert_eq!(suggestions("odens"), ["odense"]);
        assert_eq!(suggestions("Vejl"), ["vejle"]);
        // `ø` is two bytes, so a missing `a` and an `o` for the `ø` are too far apart.
        assert_eq!(suggestions("kobenhvn"), Vec::<String>::new());
        assert_eq!(suggestions("københvn"), ["københavn"]);
    }

    #[test]
    fn the_closest_names_are_suggested_first_and_three_at_most() {
        let places = Places::read(
            r#"{"locations": {"abcd": [55, 10], "abce": [55, 10], "abcde": [55, 10], "abc": [55, 10], "abcf": [55, 10]}}"#,
        )
        .unwrap();

        // `abc` is one change away. The others are two away and stay in the order of the file; the fourth is cut off.
        assert_eq!(
            places.find("abx"),
            Err(Unknown::Name(vec!["abc".into(), "abcd".into(), "abce".into()]))
        );
    }

    #[test]
    fn nothing_is_suggested_for_one_or_two_letters() {
        assert_eq!(suggestions("ve"), Vec::<String>::new());
        assert_eq!(suggestions("åø"), Vec::<String>::new());
    }

    #[test]
    fn the_distance_between_two_texts_is_counted_in_bytes() {
        assert_eq!(distance(b"kitten", b"sitting"), 3);
        assert_eq!(distance(b"", b"abc"), 3);
        assert_eq!(distance(b"abc", b""), 3);
        assert_eq!(distance(b"same", b"same"), 0);
        assert_eq!(distance("ø".as_bytes(), b"o"), 2);
        assert_eq!(distance(b"8001", b"8000"), 1);
    }

    #[test]
    fn the_places_of_denmark_are_all_there() {
        let places = Places::bundled().unwrap();
        let postal_codes = places
            .names()
            .iter()
            .filter(|name| name.len() == 4 && name.bytes().all(|byte| byte.is_ascii_digit()))
            .count();

        assert!(postal_codes > 1000);
        assert!(places.names().len() - postal_codes > 8000);
    }

    #[test]
    fn every_place_is_in_denmark_and_written_as_it_is_looked_up() {
        let places = Places::bundled().unwrap();

        for name in places.names() {
            let at = places.coordinates[name];

            assert!(
                (54.0..=58.0).contains(&at.lat) && (7.5..=15.5).contains(&at.lon),
                "{name}"
            );
            assert_eq!(&normalize(name), name);
        }
    }

    #[test]
    fn every_other_name_is_for_a_place_and_is_not_a_place_itself() {
        let places = Places::bundled().unwrap();

        for (alias, name) in &places.aliases {
            assert!(
                places.coordinates.contains_key(name),
                "{alias} is for {name}, which is no place"
            );
            assert!(!places.coordinates.contains_key(alias), "{alias} is also a place");
        }
    }

    #[test]
    fn well_known_places_are_found() {
        let places = Places::bundled().unwrap();

        for location in [
            "København",
            "Copenhagen",
            "Århus",
            "Rønne",
            "1050",
            "6950",
            "3740",
            "Skagen",
        ] {
            assert!(places.find(location).is_ok(), "{location}");
        }
    }

    #[test]
    fn the_suggestions_are_the_ones_php_made() {
        let places = Places::bundled().unwrap();
        let suggested = |location: &str| match places.find(location) {
            Err(Unknown::Name(suggestions)) => suggestions,
            other => panic!("{location} was found: {other:?}"),
        };

        assert_eq!(suggested("8001"), ["1001", "8000", "0800"]);
        assert_eq!(suggested("800"), ["0800", "1800", "2800"]);
        assert_eq!(suggested("odens"), ["odense", "oens", "boden"]);
        assert_eq!(suggested("københvn"), ["københavn"]);
        assert_eq!(suggested("kobenhvn"), Vec::<String>::new());
    }

    #[test]
    fn places_that_cannot_be_read_are_an_error() {
        assert!(Places::read("not json").is_err());
        assert!(Places::read(r#"{"locations": {"a": [55]}}"#).is_err());
        assert!(Places::read(r#"{"aliases": {"a": 5}}"#).is_err());
    }
}
