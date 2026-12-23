//! Requests through the whole router, against the stand-in for DMI.

use axum::body::Body;
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_MAX_AGE,
    ALLOW, CACHE_CONTROL, CONTENT_TYPE, RETRY_AFTER, VARY,
};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::dmi::Failure;
use crate::testing::{self, NOON};
use crate::weather::{CURRENT, HISTORICAL, Resolution};
use crate::web::{Shared, router};

const NOT_KEPT: &str = "no-cache, private";

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Answer {
    fn header(&self, name: impl axum::http::header::AsHeaderName) -> &str {
        self.headers
            .get(name)
            .map(|value| value.to_str().unwrap())
            .unwrap_or_default()
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

async fn send_to(app: &Shared, method: Method, path: &str, headers: &[(&str, &str)]) -> Answer {
    let mut request = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }

    let response = router(app.clone())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();

    Answer {
        status: response.status(),
        headers: response.headers().clone(),
        body: axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    }
}

async fn get_from(app: &Shared, path: &str) -> Answer {
    send_to(app, Method::GET, path, &[]).await
}

/// Ask an application whose DMI measures everything now, and knows nothing else.
async fn send(method: Method, path: &str, headers: &[(&str, &str)]) -> Answer {
    let (dmi, app, _clock) = testing::app();
    testing::measure_everything(&dmi);

    send_to(&app, method, path, headers).await
}

async fn get(path: &str) -> Answer {
    send(Method::GET, path, &[]).await
}

/// The place is named after the station that measured, and whole numbers have no decimals.
const COPENHAGEN_NOW: &str = concat!(
    r#"{"location":{"name":"Landbohøjskolen","coordinates":{"lat":55.6861,"lon":12.5439},"#,
    r#""station":"Landbohøjskolen"},"#,
    r#""timestamp":"2024-01-15T11:50:00+00:00","#,
    r#""temperature":{"value":5.5,"unit":"celsius"},"#,
    r#""humidity":94.28,"#,
    r#""wind":{"speed":4,"direction":240,"unit":"meters_per_second","chill":2.5,"chill_unit":"celsius"},"#,
    r#""pressure":{"value":1012.3,"unit":"hectopascals"}}"#
);

#[tokio::test]
async fn the_health_check_answers_ok() {
    let answer = get("/up").await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.text(), "OK");
    assert_eq!(answer.header(CONTENT_TYPE), "text/plain; charset=utf-8");
    assert_eq!(answer.header(ACCESS_CONTROL_ALLOW_ORIGIN), "");
}

#[tokio::test]
async fn the_front_page_documents_every_parameter_and_resolution() {
    let answer = get("/").await;
    let page = answer.text();

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.header(CONTENT_TYPE), "text/html; charset=utf-8");
    assert_eq!(answer.header(CACHE_CONTROL), NOT_KEPT);
    assert_eq!(answer.header(ACCESS_CONTROL_ALLOW_ORIGIN), "");
    for parameter in CURRENT.iter().chain(HISTORICAL) {
        assert!(page.contains(parameter.name), "{} is not documented", parameter.name);
    }
    for resolution in Resolution::ALL {
        assert!(
            page.contains(resolution.name()),
            "{} is not documented",
            resolution.name()
        );
    }
    for path in [
        "/api/weather/current/",
        "/api/weather/forecast/",
        "/api/weather/historical/",
    ] {
        assert!(page.contains(path), "{path} is not documented");
    }
}

#[tokio::test]
async fn the_front_page_tells_for_how_long_answers_are_kept_and_which_year_it_is() {
    let page = get("/").await;
    let page = page.text();

    assert!(page.contains("5 minutes"));
    assert!(page.contains("30 minutes"));
    assert!(page.contains("24 hours"));
    assert!(page.contains("2024"));
    assert!(!page.contains("%%"), "a mark was left in the page");
}

#[tokio::test]
async fn requests_are_counted_by_the_kind_of_weather_and_the_site_that_asked() {
    let (dmi, app, _clock) = testing::app();
    testing::measure_everything(&dmi);
    let now = "/api/weather/current/odense?parameters[]=temperature";
    let from = |name, site| [(name, site)];

    send_to(&app, Method::GET, now, &from("Origin", "https://www.cma.dk")).await;
    send_to(&app, Method::GET, now, &from("Referer", "https://DMI.cma.dk/?a=b")).await;
    send_to(&app, Method::GET, now, &from("Origin", "null")).await;
    get_from(&app, "/api/weather/forecast/odense?hours=0").await;
    // None of these is a request for the weather.
    send_to(&app, Method::OPTIONS, now, &[]).await;
    get_from(&app, "/api/weather/tomorrow/odense").await;
    get_from(&app, "/up").await;

    let counted: Vec<String> = app
        .tally
        .counted()
        .into_iter()
        .filter(|counted| counted.starts_with("caller") || counted.starts_with("request"))
        .collect();
    assert_eq!(
        counted,
        [
            "caller | (none) | : 2",
            "caller | cma.dk | : 1",
            "caller | dmi.cma.dk | : 1",
            "request | current | 200: 3",
            "request | forecast | 422: 1",
        ]
    );
}

#[tokio::test]
async fn the_front_page_loads_the_script_of_the_tally() {
    let page = get("/").await;

    assert!(
        page.text()
            .contains("<script async src=\"http://tally.test/tally.js\"></script>")
    );
}

#[tokio::test]
async fn the_files_of_a_website_are_there_and_may_be_kept_for_a_day() {
    let robots = get("/robots.txt").await;
    let icon = get("/favicon.ico").await;

    assert_eq!(robots.status, StatusCode::OK);
    assert_eq!(robots.text(), "User-agent: *\nDisallow:\n");
    assert_eq!(robots.header(CONTENT_TYPE), "text/plain; charset=utf-8");
    assert_eq!(robots.header(CACHE_CONTROL), "max-age=86400, public");
    assert_eq!(icon.status, StatusCode::OK);
    assert_eq!(icon.text(), "");
    assert_eq!(icon.header(CONTENT_TYPE), "image/vnd.microsoft.icon");
}

#[tokio::test]
async fn a_path_that_is_not_there_is_not_found_as_json() {
    for path in [
        "/nothing",
        "/api",
        "/api/weather",
        "/api/weather/current",
        "/api/v1/weather/current/odense",
    ] {
        let answer = get(path).await;

        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(answer.text(), r#"{"message":"Not Found"}"#, "{path}");
        assert_eq!(answer.header(CONTENT_TYPE), "application/json", "{path}");
        assert_eq!(answer.header(CACHE_CONTROL), NOT_KEPT, "{path}");
    }
}

#[tokio::test]
async fn a_method_that_is_not_taken_is_refused_with_the_methods_that_are() {
    for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
        for path in ["/", "/up", "/api/weather/current/copenhagen"] {
            let answer = send(method.clone(), path, &[]).await;

            assert_eq!(answer.status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
            assert_eq!(answer.text(), r#"{"message":"Method Not Allowed"}"#, "{method} {path}");
            assert_eq!(answer.header(ALLOW), "GET, HEAD", "{method} {path}");
        }
    }
}

#[tokio::test]
async fn a_head_request_gets_the_headers_without_the_weather() {
    let answer = send(Method::HEAD, "/api/weather/current/copenhagen", &[]).await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.text(), "");
    assert_eq!(answer.header(CONTENT_TYPE), "application/json");
    assert_eq!(answer.header(CACHE_CONTROL), "max-age=300, public");
}

#[tokio::test]
async fn the_weather_now_is_answered_the_way_php_wrote_it() {
    let answer = get("/api/weather/current/copenhagen").await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.text(), COPENHAGEN_NOW);
    assert_eq!(answer.header(CONTENT_TYPE), "application/json");
    assert_eq!(answer.header(CACHE_CONTROL), "max-age=300, public");
    assert_eq!(answer.header(ACCESS_CONTROL_ALLOW_ORIGIN), "*");
}

#[tokio::test]
async fn a_path_answers_with_and_without_a_slash_at_the_end() {
    let (dmi, app, _clock) = testing::app();
    testing::measure_everything(&dmi);
    dmi.answer("forecast", testing::forecast_from(NOON, 3));

    for path in [
        "/api/weather/current/copenhagen",
        "/api/weather/forecast/copenhagen?hours=1",
        "/api/weather/historical/copenhagen?from=2024-01-01&to=2024-01-02",
    ] {
        let (place, query) = path.split_once('?').unwrap_or((path, ""));
        let without = get_from(&app, path).await;
        let with = get_from(&app, &format!("{place}/?{query}")).await;

        assert_eq!(without.status, StatusCode::OK, "{path}");
        assert_eq!(with.status, StatusCode::OK, "{path}");
        assert_eq!(with.text(), without.text(), "{path}");
    }
}

#[tokio::test]
async fn a_place_is_read_from_the_path_as_the_client_wrote_it() {
    let (dmi, app, _clock) = testing::app();
    testing::measure_everything(&dmi);

    for path in [
        "/api/weather/current/K%C3%B8benhavn",
        "/api/weather/current/København",
        "/api/weather/current/%20K%c3%b8benhavn%20",
        "/api/weather/current/55.7,12.49",
        "/api/weather/current/55.7%2C%2012.49",
    ] {
        let answer = get_from(&app, path).await;

        assert_eq!(answer.status, StatusCode::OK, "{path}");
        assert_eq!(answer.text(), COPENHAGEN_NOW, "{path}");
    }
    for (path, place) in [
        ("/api/weather/current/Sm%C3%B8rum%20Nedre", "Smørum Nedre"),
        ("/api/weather/current/a+b", "a+b"),
        ("/api/weather/current/100%25", "100%"),
        ("/api/weather/current/50%", "50%"),
        ("/api/weather/current/%FF", "\u{fffd}"),
    ] {
        let answer = get_from(&app, path).await;

        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(answer.json()["location"], json!(place), "{path}");
    }
}

#[tokio::test]
async fn a_place_with_a_slash_in_it_is_not_found() {
    for path in [
        "/api/weather/current/a%2Fb",
        "/api/weather/current/a/b",
        "/api/weather/current/%2F",
    ] {
        let answer = get(path).await;

        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(answer.text(), r#"{"message":"Not Found"}"#, "{path}");
    }
}

#[tokio::test]
async fn a_place_without_a_name_is_not_found() {
    for path in [
        "/api/weather/current//",
        "/api/weather/forecast//",
        "/api/weather/historical//",
    ] {
        let answer = get(path).await;

        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(answer.text(), r#"{"message":"Not Found"}"#, "{path}");
    }
}

#[tokio::test]
async fn only_the_parameters_that_are_asked_for_are_measured_and_the_others_are_empty() {
    let (dmi, app, _clock) = testing::app();
    testing::measure_everything(&dmi);

    let answer = get_from(
        &app,
        "/api/weather/current/copenhagen?parameters[]=pressure&parameters[]=temperature",
    )
    .await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(
        answer.text(),
        concat!(
            r#"{"location":{"name":"Landbohøjskolen","coordinates":{"lat":55.6861,"lon":12.5439},"#,
            r#""station":"Landbohøjskolen"},"#,
            r#""timestamp":"2024-01-15T11:50:00+00:00","#,
            r#""temperature":{"value":5.5,"unit":"celsius"},"#,
            r#""humidity":null,"#,
            r#""wind":{"speed":null,"direction":null,"unit":"meters_per_second"},"#,
            r#""pressure":{"value":1012.3,"unit":"hectopascals"}}"#
        )
    );
    assert_eq!(dmi.asked_for_data().len(), 2);
}

#[tokio::test]
async fn a_place_nobody_knows_is_a_bad_request_that_names_the_place() {
    let answer = get("/api/weather/current/arhus").await;

    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer.json(),
        json!({
            "error": "Unable to geocode location: arhus. Try using a Danish city name, postal code, or \
                      lat,lon coordinates. Did you mean: aarhus?",
            "location": "arhus",
        })
    );
    assert_eq!(answer.header(CONTENT_TYPE), "application/json");
    assert_eq!(answer.header(CACHE_CONTROL), NOT_KEPT);
    assert_eq!(answer.header(RETRY_AFTER), "");
    assert_eq!(answer.header(ACCESS_CONTROL_ALLOW_ORIGIN), "*");
}

#[tokio::test]
async fn a_place_without_a_station_nearby_is_not_found() {
    let (dmi, app, _clock) = testing::app();
    dmi.answer("stations", json!({"features": []}));

    let answer = get_from(&app, "/api/weather/current/odense").await;

    assert_eq!(answer.status, StatusCode::NOT_FOUND);
    assert_eq!(
        answer.text(),
        r#"{"error":"No active stations found nearby","location":"odense"}"#
    );
}

#[tokio::test]
async fn a_busy_dmi_asks_the_client_to_wait_a_minute() {
    for failure in [Failure::Unreachable, Failure::Refused(429), Failure::Refused(503)] {
        let (dmi, app, _clock) = testing::app();
        dmi.fail("stations", failure);

        let answer = get_from(&app, "/api/weather/current/odense").await;

        assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE, "{failure:?}");
        assert_eq!(answer.header(RETRY_AFTER), "60", "{failure:?}");
        assert_eq!(answer.header(CACHE_CONTROL), NOT_KEPT, "{failure:?}");
        assert_eq!(answer.json()["location"], json!("odense"), "{failure:?}");
    }
}

#[tokio::test]
async fn a_dmi_that_refuses_is_a_bad_gateway_without_a_wait() {
    let (dmi, app, _clock) = testing::app();
    dmi.fail("stations", Failure::Refused(403));

    let answer = get_from(&app, "/api/weather/current/odense").await;

    assert_eq!(answer.status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        answer.text(),
        r#"{"error":"Failed to fetch stations","location":"odense"}"#
    );
    assert_eq!(answer.header(RETRY_AFTER), "");
}

#[tokio::test]
async fn a_parameter_nobody_knows_is_refused_before_dmi_is_asked() {
    let (dmi, app, _clock) = testing::app();

    let answer = get_from(&app, "/api/weather/current/copenhagen?parameters[]=sunshine").await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        answer.json(),
        json!({
            "message": "The selected parameters.0 is invalid.",
            "errors": {"parameters.0": ["The selected parameters.0 is invalid."]},
        })
    );
    assert_eq!(answer.header(CONTENT_TYPE), "application/json");
    assert_eq!(answer.header(CACHE_CONTROL), NOT_KEPT);
    assert_eq!(answer.header(ACCESS_CONTROL_ALLOW_ORIGIN), "*");
    assert_eq!(dmi.asked(), Vec::<String>::new());
}

#[tokio::test]
async fn a_forecast_has_as_many_hours_as_are_asked_for() {
    let (dmi, app, _clock) = testing::app();
    dmi.answer("forecast", testing::forecast_from(NOON, 60));

    let all = get_from(&app, "/api/weather/forecast/copenhagen").await;
    let two = get_from(&app, "/api/weather/forecast/copenhagen?hours=2").await;

    assert_eq!(all.status, StatusCode::OK);
    assert_eq!(all.header(CACHE_CONTROL), "max-age=1800, public");
    assert_eq!(all.json()["forecast"].as_array().unwrap().len(), 48);
    assert_eq!(
        two.text(),
        concat!(
            r#"{"location":{"name":"copenhagen","coordinates":{"lat":55.7,"lon":12.49},"station":null},"#,
            r#""generated_at":"2024-01-15T12:00:00+00:00","forecast":["#,
            r#"{"timestamp":"2024-01-15T13:00:00+00:00","temperature":2.1,"temperature_unit":"celsius","#,
            r#""wind_speed":3.1,"wind_direction":180.1,"wind_speed_unit":"meters_per_second","#,
            r#""precipitation":0.1,"precipitation_unit":"mm","cloud_cover":0.6,"cloud_cover_unit":"percent","#,
            r#""wind_chill":-1.1,"wind_chill_unit":"celsius"},"#,
            r#"{"timestamp":"2024-01-15T14:00:00+00:00","temperature":2.2,"temperature_unit":"celsius","#,
            r#""wind_speed":3.2,"wind_direction":180.2,"wind_speed_unit":"meters_per_second","#,
            r#""precipitation":0.2,"precipitation_unit":"mm","cloud_cover":0.7,"cloud_cover_unit":"percent","#,
            r#""wind_chill":-1,"wind_chill_unit":"celsius"}],"stale":false}"#
        )
    );
}

#[tokio::test]
async fn a_number_of_hours_that_cannot_be_is_refused() {
    for (hours, message) in [
        ("0", "The hours field must be at least 1."),
        ("73", "The hours field must not be greater than 72."),
        ("soon", "The hours field must be an integer."),
    ] {
        let answer = get(&format!("/api/weather/forecast/copenhagen?hours={hours}")).await;

        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY, "{hours}");
        assert_eq!(answer.json()["errors"]["hours"][0], json!(message), "{hours}");
    }
}

#[tokio::test]
async fn the_last_good_forecast_is_answered_when_dmi_fails_and_says_that_it_is_old() {
    let (dmi, app, clock) = testing::app();
    dmi.answer("forecast", testing::forecast_from(NOON, 6));
    let fresh = get_from(&app, "/api/weather/forecast/copenhagen?hours=1").await;

    clock.set(NOON + 3600);
    dmi.fail("forecast", Failure::Refused(500));
    let old = get_from(&app, "/api/weather/forecast/copenhagen?hours=1").await;

    assert_eq!(fresh.json()["stale"], json!(false));
    assert_eq!(old.status, StatusCode::OK);
    assert_eq!(old.json()["stale"], json!(true));
    assert_eq!(
        old.json()["forecast"][0]["timestamp"],
        json!("2024-01-15T14:00:00+00:00")
    );
}

#[tokio::test]
async fn a_forecast_that_dmi_cannot_give_is_a_problem_when_none_is_kept() {
    let (dmi, app, _clock) = testing::app();
    dmi.fail("forecast", Failure::Unreachable);

    let answer = get_from(&app, "/api/weather/forecast/copenhagen").await;

    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        answer.text(),
        r#"{"error":"Weather service temporarily unavailable","location":"copenhagen"}"#
    );
    assert_eq!(answer.header(RETRY_AFTER), "60");
}

#[tokio::test]
async fn the_weather_of_a_period_is_answered_the_way_php_wrote_it() {
    let (dmi, app, _clock) = testing::app();
    dmi.answer(
        "climate mean_temp",
        testing::recorded(&[
            ("2024-01-02T00:00:00+00:00", json!(1.25)),
            ("2024-01-01T00:00:00+00:00", json!(-3.0)),
        ]),
    );
    dmi.answer(
        "climate mean_wind_speed",
        testing::recorded(&[("2024-01-01T00:00:00+00:00", json!(5.0))]),
    );
    dmi.answer("climate acc_precip", testing::recorded(&[]));

    let answer = get_from(&app, "/api/weather/historical/copenhagen?from=2024-01-01&to=2024-01-03").await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.header(CONTENT_TYPE), "application/json");
    assert_eq!(answer.header(CACHE_CONTROL), "max-age=86400, public");
    assert_eq!(
        answer.text(),
        concat!(
            r#"{"location":{"name":"copenhagen","coordinates":{"lat":55.6861,"lon":12.5439},"#,
            r#""station":"Landbohøjskolen"},"#,
            r#""period":{"from":"2024-01-01T00:00:00+00:00","to":"2024-01-03T00:00:00+00:00","resolution":"day"},"#,
            r#""data":["#,
            r#"{"timestamp":"2024-01-01T00:00:00+00:00","timestamp_unit":"iso8601","#,
            r#""temperature":{"value":-3,"unit":"celsius"},"wind_speed":{"value":5,"unit":"meters_per_second"},"#,
            r#""wind_chill":{"value":-8.7,"unit":"celsius"}},"#,
            r#"{"timestamp":"2024-01-02T00:00:00+00:00","timestamp_unit":"iso8601","#,
            r#""temperature":{"value":1.25,"unit":"celsius"}}]}"#
        )
    );
}

#[tokio::test]
async fn a_period_without_its_dates_is_refused_with_every_error() {
    let answer = get("/api/weather/historical/copenhagen?resolution=week").await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        answer.json(),
        json!({
            "message": "The from field is required. (and 2 more errors)",
            "errors": {
                "from": ["The from field is required."],
                "to": ["The to field is required."],
                "resolution": ["The selected resolution is invalid."],
            },
        })
    );
}

#[tokio::test]
async fn a_date_that_is_not_written_the_iso_way_is_refused() {
    let answer = get("/api/weather/historical/copenhagen?from=1%20January%202024&to=2024-01-05").await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        answer.json()["errors"]["from"][0],
        json!("The from field must be a valid date.")
    );
}

#[tokio::test]
async fn pages_on_other_sites_may_read_the_api_and_nothing_else() {
    let origin = [("Origin", "https://example.com")];

    for path in [
        "/api/weather/current/copenhagen",
        "/api/weather/current/nowhere",
        "/api/nothing",
    ] {
        let answer = send(Method::GET, path, &origin).await;

        assert_eq!(answer.header(ACCESS_CONTROL_ALLOW_ORIGIN), "*", "{path}");
    }
    for path in ["/", "/up", "/robots.txt", "/nothing"] {
        let answer = send(Method::GET, path, &origin).await;

        assert_eq!(answer.header(ACCESS_CONTROL_ALLOW_ORIGIN), "", "{path}");
    }
}

#[tokio::test]
async fn a_browser_that_asks_first_is_told_that_it_may_send_the_request() {
    let (dmi, app, _clock) = testing::app();
    let answer = send_to(
        &app,
        Method::OPTIONS,
        "/api/weather/current/copenhagen",
        &[
            ("Origin", "https://example.com"),
            ("Access-Control-Request-Method", "GET"),
            ("Access-Control-Request-Headers", "x-requested-with"),
        ],
    )
    .await;

    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(answer.text(), "");
    assert_eq!(answer.header(ACCESS_CONTROL_ALLOW_ORIGIN), "*");
    assert_eq!(answer.header(ACCESS_CONTROL_ALLOW_METHODS), "GET");
    assert_eq!(answer.header(ACCESS_CONTROL_ALLOW_HEADERS), "x-requested-with");
    assert_eq!(answer.header(ACCESS_CONTROL_MAX_AGE), "0");
    assert_eq!(
        answer.header(VARY),
        "Access-Control-Request-Method, Access-Control-Request-Headers"
    );
    assert_eq!(answer.header(CONTENT_TYPE), "");
    assert_eq!(dmi.asked(), Vec::<String>::new());
}

#[tokio::test]
async fn a_page_asked_for_its_options_names_its_methods() {
    for path in ["/", "/up", "/api/weather/forecast/copenhagen"] {
        let answer = send(Method::OPTIONS, path, &[]).await;

        assert_eq!(answer.status, StatusCode::OK, "{path}");
        assert_eq!(answer.text(), "", "{path}");
        assert_eq!(answer.header(ALLOW), "GET,HEAD", "{path}");
    }

    let api = send(Method::OPTIONS, "/api/weather/forecast/copenhagen", &[]).await;

    assert_eq!(api.header(VARY), "Access-Control-Request-Method");
    assert_eq!(api.header(ACCESS_CONTROL_ALLOW_ORIGIN), "*");
}

#[tokio::test]
async fn a_long_decimal_from_dmi_is_read_as_exactly_the_number_it_is() {
    // Read loosely, this number is 7.35 and rounds to 7.4. It is a hair above, as PHP read it.
    let exact: Value = serde_json::from_str("7.3500000000000005").unwrap();
    let below: Value = serde_json::from_str("0.30000000000000004").unwrap();

    assert_eq!(exact.as_f64(), Some(7.350_000_000_000_000_5));
    assert_ne!(exact.as_f64(), Some(7.35));
    assert_eq!(below.as_f64(), Some(0.1 + 0.2));
}
