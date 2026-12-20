//! How cold the wind makes it feel.

use crate::numbers;

/// The wind chill in degrees Celsius, by the formula North America has used since 2001:
///
/// ```text
/// 13.12 + 0.6215×T − 11.37×V^0.16 + 0.3965×T×V^0.16
/// ```
///
/// with the temperature `T` in degrees Celsius and the wind `V` in km/h. It only says something when it is
/// 10 degrees or colder and the wind is stronger than 4.8 km/h, so there is none otherwise.
pub fn wind_chill(celsius: f64, metres_per_second: f64) -> Option<f64> {
    let wind = metres_per_second * 3.6;
    if celsius > 10.0 || wind <= 4.8 {
        return None;
    }

    let chill = 13.12 + (0.6215 * celsius) - (11.37 * wind.powf(0.16)) + (0.3965 * celsius * wind.powf(0.16));

    Some(numbers::round(chill, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(chill: Option<f64>, expected: f64, within: f64) -> bool {
        chill.is_some_and(|chill| (chill - expected).abs() <= within)
    }

    #[test]
    fn the_wind_makes_freezing_weather_feel_colder() {
        assert_eq!(wind_chill(0.0, 5.0), Some(-4.9));
        assert!(close(wind_chill(-10.0, 10.0), -20.0, 0.5));
        assert!(close(wind_chill(2.0, 5.56), -2.7, 0.2));
    }

    #[test]
    fn there_is_no_wind_chill_above_ten_degrees() {
        assert_eq!(wind_chill(15.0, 5.0), None);
        assert_eq!(wind_chill(10.1, 5.0), None);
        assert!(close(wind_chill(10.0, 5.0), 7.6, 0.2));
    }

    #[test]
    fn there_is_no_wind_chill_when_the_wind_is_weak() {
        assert_eq!(wind_chill(0.0, 1.0), None);
        // 1.333 m/s is just under 4.8 km/h.
        assert_eq!(wind_chill(0.0, 1.333), None);
        assert!(wind_chill(0.0, 1.39).is_some());
    }

    #[test]
    fn the_wind_chill_has_one_decimal() {
        let chill = wind_chill(5.0, 10.0).unwrap();

        assert_eq!(chill, numbers::round(chill, 1));
        assert_eq!(chill, -0.4);
    }

    #[test]
    fn it_always_feels_colder_than_it_is_and_colder_the_more_wind_there_is() {
        for celsius in [-20.0, -5.0, 0.0, 5.0, 10.0] {
            let breeze = wind_chill(celsius, 5.0).unwrap();
            let gale = wind_chill(celsius, 10.0).unwrap();

            assert!(breeze < celsius);
            assert!(gale < breeze);
        }
    }
}
