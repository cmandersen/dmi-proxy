//! Numbers, rounded and written the way PHP did.
//!
//! Clients compare and store what this API answers, so `5.25` must not become `5.3` where PHP made it `5.2`,
//! and a temperature of ten degrees stays `10`, not `10.0`.

use serde_json::{Number, Value};

/// The powers of ten that a float holds exactly.
const POWERS: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20,
    1e21, 1e22,
];

fn power_of_ten(power: i32) -> f64 {
    match usize::try_from(power) {
        Ok(power) if power < POWERS.len() => POWERS[power],
        _ => 10f64.powi(power),
    }
}

/// Round half away from zero.
fn nearest(value: f64) -> f64 {
    if value >= 0.0 {
        (value + 0.5).floor()
    } else {
        (value - 0.5).ceil()
    }
}

/// PHP 8.3's `round()`: half away from zero, on the number as it is written in decimal.
///
/// A float cannot hold 1.005; it holds a little less. PHP first rounds to the 15 digits a float can be trusted
/// for, so that 1.005 is rounded as 1.005 and becomes 1.01. This does the same steps in the same order.
pub fn round(value: f64, places: i32) -> f64 {
    if !value.is_finite() || value == 0.0 {
        return value;
    }

    let trusted_places = 14 - value.abs().log10().floor() as i32;
    let scale = power_of_ten(places.abs());

    let scaled = if trusted_places > places && trusted_places - 15 < places {
        let moved = if trusted_places >= 0 {
            value * power_of_ten(trusted_places)
        } else {
            value / power_of_ten(-trusted_places)
        };

        nearest(moved) / power_of_ten(trusted_places - places)
    } else {
        let scaled = if places >= 0 { value * scale } else { value / scale };
        // Nothing is left to round beyond what a float holds.
        if scaled.abs() >= 1e15 {
            return value;
        }

        scaled
    };

    if places > 0 {
        nearest(scaled) / scale
    } else {
        nearest(scaled) * scale
    }
}

/// The digits of a number and where its decimal point is: `0.<digits> × 10^point`.
struct Decimal {
    negative: bool,
    digits: String,
    point: i32,
}

impl Decimal {
    /// The fewest digits that read back as the same float.
    fn shortest(value: f64) -> Decimal {
        Decimal::read(&format!("{value:e}"))
    }

    /// The number rounded to this many digits.
    fn with_digits(value: f64, digits: usize) -> Decimal {
        Decimal::read(&format!("{value:.*e}", digits - 1))
    }

    /// Read Rust's `1.2345e-7`.
    fn read(text: &str) -> Decimal {
        let (negative, text) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let (mantissa, exponent) = text.split_once('e').expect("the format has an exponent");
        let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
        let digits = digits.trim_end_matches('0');

        Decimal {
            negative,
            digits: if digits.is_empty() { "0" } else { digits }.to_owned(),
            point: exponent.parse::<i32>().expect("the exponent is a number") + 1,
        }
    }

    /// Write the number as C's `%g` does with this many digits at most, which is what PHP builds on.
    /// PHP's JSON writes the `e` small, its texts write it large.
    fn write(&self, most_digits: i32, exponent: char) -> String {
        let mut text = String::new();
        if self.negative {
            text.push('-');
        }

        if self.digits == "0" {
            text.push('0');
        } else if self.point < -3 || self.point > most_digits {
            let (first, rest) = self.digits.split_at(1);
            let power = self.point - 1;
            text.push_str(first);
            text.push('.');
            text.push_str(if rest.is_empty() { "0" } else { rest });
            text.push(exponent);
            text.push(if power < 0 { '-' } else { '+' });
            text.push_str(&power.abs().to_string());
        } else if self.point <= 0 {
            text.push_str("0.");
            text.push_str(&"0".repeat(self.point.unsigned_abs() as usize));
            text.push_str(&self.digits);
        } else {
            let point = self.point as usize;
            if self.digits.len() <= point {
                text.push_str(&self.digits);
                text.push_str(&"0".repeat(point - self.digits.len()));
            } else {
                text.push_str(&self.digits[..point]);
                text.push('.');
                text.push_str(&self.digits[point..]);
            }
        }

        text
    }
}

/// A number as PHP's `is_numeric` knows it: `55`, `55.6`, `.5`, `5.`, `+5`, `-5`, `5.6e1`, with blanks around.
/// Not `0x38`, `nan` or `1,5`.
pub fn numeric(text: &str) -> Option<f64> {
    let blank = [' ', '\t', '\n', '\r', '\u{b}', '\u{c}'];
    let text = text.trim_matches(blank);
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (&unsigned[..at], Some(&unsigned[at + 1..])),
        None => (unsigned, None),
    };

    let all_digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && fraction.is_empty() || !all_digits(whole) || !all_digits(fraction) {
        return None;
    }
    if let Some(exponent) = exponent {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        if exponent.is_empty() || !all_digits(exponent) {
            return None;
        }
    }

    text.parse().ok()
}

/// A float as PHP's `json_encode` writes it: `10`, `-0`, `0.1`, `1.0e+25`.
pub fn json(value: f64) -> String {
    Decimal::shortest(value).write(17, 'e')
}

/// A float as PHP writes it inside a text, with 14 digits: `11.690657269882`.
pub fn text(value: f64) -> String {
    Decimal::with_digits(value, 14).write(14, 'E')
}

/// A float as a JSON value. Anything that is not a number, which JSON cannot hold, is `null`.
pub fn value(number: f64) -> Value {
    Number::from_f64(number).map_or(Value::Null, Value::Number)
}

/// Write JSON with every number written as PHP wrote it.
pub fn write(value: &Value) -> String {
    let mut text = String::new();
    write_into(&mut text, value);

    text
}

fn write_into(text: &mut String, value: &Value) {
    match value {
        Value::Null => text.push_str("null"),
        Value::Bool(true) => text.push_str("true"),
        Value::Bool(false) => text.push_str("false"),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => text.push_str(&whole.to_string()),
            // What does not fit PHP's integers was a float there.
            None => text.push_str(&json(number.as_f64().unwrap_or_default())),
        },
        Value::String(string) => write_string(text, string),
        Value::Array(items) => {
            text.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    text.push(',');
                }
                write_into(text, item);
            }
            text.push(']');
        }
        Value::Object(fields) => {
            text.push('{');
            for (index, (name, field)) in fields.iter().enumerate() {
                if index > 0 {
                    text.push(',');
                }
                write_string(text, name);
                text.push(':');
                write_into(text, field);
            }
            text.push('}');
        }
    }
}

fn write_string(text: &mut String, string: &str) {
    text.push_str(&serde_json::to_string(string).expect("a text can always be written as JSON"));
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn halves_are_rounded_away_from_zero() {
        assert_eq!(round(0.5, 0), 1.0);
        assert_eq!(round(-0.5, 0), -1.0);
        assert_eq!(round(2.5, 0), 3.0);
        assert_eq!(round(55.675, 2), 55.68);
        assert_eq!(round(-3.25, 1), -3.3);
    }

    #[test]
    fn a_number_is_rounded_as_it_is_written_and_not_as_the_float_holds_it() {
        // These are a little below the half as floats. PHP 8.3 answered for each what is on the right.
        assert_eq!(round(1.005, 2), 1.01);
        assert_eq!(round(5.055, 2), 5.06);
        assert_eq!(round(1.45, 1), 1.5);
        assert_eq!(round(12.345, 2), 12.35);
        assert_eq!(round(56.155, 2), 56.16);
        assert_eq!(round(0.285, 2), 0.29);
        assert_eq!(round(-7.45, 1), -7.5);
        assert_eq!(round(283.15 - 273.15, 1), 10.0);
        assert_eq!(round(275.25 - 273.15, 1), 2.1);
        assert_eq!(round(1.955, 2), 1.96);
    }

    #[test]
    fn rounding_leaves_numbers_alone_that_have_nothing_to_round() {
        assert_eq!(round(0.0, 2), 0.0);
        assert_eq!(round(12.57, 2), 12.57);
        assert_eq!(round(1e20, 2), 1e20);
        assert_eq!(round(1234.5678, -2), 1200.0);
        assert!(round(f64::NAN, 1).is_nan());
        assert_eq!(round(f64::INFINITY, 1), f64::INFINITY);
    }

    #[test]
    fn floats_are_written_in_json_as_php_wrote_them() {
        let written = [
            (10.0, "10"),
            (-0.0, "-0"),
            (0.0, "0"),
            (0.1 + 0.2, "0.30000000000000004"),
            (-3.4, "-3.4"),
            (1013.25, "1013.25"),
            (0.0001, "0.0001"),
            (0.00012345, "0.00012345"),
            (1e-5, "1.0e-5"),
            (1.5e-7, "1.5e-7"),
            (1e15, "1000000000000000"),
            (12345678901234567.0, "12345678901234568"),
            (1e17, "1.0e+17"),
            (1e20, "1.0e+20"),
            (1e25, "1.0e+25"),
            (1.2345e-10, "1.2345e-10"),
            (-2.5e30, "-2.5e+30"),
        ];

        for (float, text) in written {
            assert_eq!(json(float), text);
        }
    }

    #[test]
    fn floats_are_written_in_a_text_with_fourteen_digits() {
        let written = [
            (11.690657269882123, "11.690657269882"),
            (55.24954954954955, "55.24954954955"),
            (12.57, "12.57"),
            (100000.0, "100000"),
            (-0.0, "-0"),
            (0.0001, "0.0001"),
            (0.00001, "1.0E-5"),
            (1e14, "1.0E+14"),
            (123_456_789_012_345.67, "1.2345678901235E+14"),
            (9.9999999999999, "9.9999999999999"),
            (9.99999999999999, "10"),
        ];

        for (float, expected) in written {
            assert_eq!(text(float), expected);
        }
    }

    #[test]
    fn json_keeps_whole_numbers_whole_and_the_order_of_the_fields() {
        let value = json!({
            "b": 5,
            "a": [5.0, 5.5, null, true, "æ/ø"],
            "big": 18446744073709551615u64,
            "nested": {"z": -1, "y": false},
        });

        assert_eq!(
            write(&value),
            r#"{"b":5,"a":[5,5.5,null,true,"æ/ø"],"big":1.8446744073709552e+19,"nested":{"z":-1,"y":false}}"#
        );
    }

    #[test]
    fn a_float_that_is_no_number_is_null() {
        assert_eq!(value(f64::NAN), Value::Null);
        assert_eq!(value(2.5), json!(2.5));
    }

    /// What PHP 8.3 answered for numbers picked at random: the float, the places, the rounded float, and the
    /// float as JSON and as a text.
    #[test]
    fn rounding_and_writing_agree_with_what_php_answered() {
        let vectors = match std::env::var("ROUND_VECTORS") {
            Ok(path) => std::fs::read_to_string(path).unwrap(),
            Err(_) => include_str!("numbers.php.txt").to_owned(),
        };
        let float = |hex: &str| f64::from_bits(u64::from_str_radix(hex, 16).unwrap());

        for line in vectors.lines() {
            let fields: Vec<&str> = line.split(' ').collect();
            let given = float(fields[0]);

            assert_eq!(
                round(given, fields[1].parse().unwrap()).to_bits(),
                float(fields[2]).to_bits(),
                "{line}"
            );
            assert_eq!(json(given), fields[3], "{line}");
            assert_eq!(text(given), fields[4], "{line}");
        }
    }

    #[test]
    fn a_text_is_a_number_when_php_says_it_is() {
        let numbers = [
            ("55", 55.0),
            ("55.6", 55.6),
            (".5", 0.5),
            ("5.", 5.0),
            ("+5", 5.0),
            ("-5", -5.0),
            ("5.6e1", 56.0),
            ("1E-1", 0.1),
            ("1e+2", 100.0),
            (" 7", 7.0),
            ("7 ", 7.0),
            ("007", 7.0),
        ];
        for (text, number) in numbers {
            assert_eq!(numeric(text), Some(number), "{text}");
        }
        assert_eq!(numeric("1e999"), Some(f64::INFINITY));

        for text in [
            "", " ", ".", "+", "e5", "1e", "1e+", "0x38", "nan", "inf", "infinity", "1,5", "5 6", "--5", "5abc",
            "1.2.3", "٥",
        ] {
            assert_eq!(numeric(text), None, "{text}");
        }
    }
}
