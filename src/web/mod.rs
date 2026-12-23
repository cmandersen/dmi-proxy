//! The HTTP side: routing, and how answers are sent.

mod docs;
mod params;
#[cfg(test)]
mod tests;
mod validation;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{RawQuery, Request, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_MAX_AGE,
    ACCESS_CONTROL_REQUEST_HEADERS, ACCESS_CONTROL_REQUEST_METHOD, ALLOW, CACHE_CONTROL, CONTENT_TYPE, ORIGIN, REFERER,
    RETRY_AFTER, VARY,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use serde_json::{Value, json};

use crate::config::Keep;
use crate::numbers;
use crate::stamp::Clock;
use crate::tally::Tally;
use crate::weather::{Problem, Weather};
use crate::web::params::Params;

pub const JSON: &str = "application/json";
pub const TEXT: &str = "text/plain; charset=utf-8";
pub const HTML: &str = "text/html; charset=utf-8";

/// Answers that are made for one request and must not be kept: errors, and the pages.
const DO_NOT_KEEP: &str = "no-cache, private";

/// How long a browser or a proxy may keep the weather, which is as long as it is kept here by default.
const KEEP_CURRENT: &str = "max-age=300, public";
const KEEP_FORECAST: &str = "max-age=1800, public";
const KEEP_HISTORICAL: &str = "max-age=86400, public";

/// The paths that pages on other sites may read. They are the API.
const API: &str = "/api/";

/// What every request shares.
pub struct App {
    pub weather: Weather,
    /// For how long answers from DMI are kept, for the documentation.
    pub keep: Keep,
    pub clock: Clock,
    pub tally: Arc<Tally>,
    /// Where the tally is, for the script of the documentation.
    pub tally_url: Option<String>,
}

pub type Shared = Arc<App>;

pub fn router(app: Shared) -> Router {
    let mut router = Router::new()
        .route("/", page(get(docs::show)))
        .route("/up", page(get(async || respond(StatusCode::OK, TEXT, "OK"))))
        // The two files that the PHP application had next to its pages. Browsers and crawlers ask for them.
        .route("/favicon.ico", get(async || file("image/vnd.microsoft.icon", "")))
        .route("/robots.txt", get(async || file(TEXT, "User-agent: *\nDisallow:\n")))
        .fallback(async || not_found());

    router = both(router, "/api/weather/current/{location}", page(get(current)));
    router = both(router, "/api/weather/forecast/{location}", page(get(forecast)));
    router = both(router, "/api/weather/historical/{location}", page(get(historical)));

    router
        .method_not_allowed_fallback(method_not_allowed)
        .layer(axum::middleware::from_fn(cors))
        .layer(axum::middleware::from_fn_with_state(app.clone(), counted))
        .with_state(app)
}

/// A page also tells which methods it takes when it is asked with `OPTIONS`, as it did in PHP.
fn page(route: MethodRouter<Shared>) -> MethodRouter<Shared> {
    route.options(async || {
        // The body is empty. PHP named this type for it, so it stays.
        let mut response = respond(StatusCode::OK, HTML, Body::empty());
        response
            .headers_mut()
            .insert(ALLOW, HeaderValue::from_static("GET,HEAD"));

        response
    })
}

/// A path answers with and without a slash at the end, as it did in PHP.
fn both(router: Router<Shared>, path: &str, route: MethodRouter<Shared>) -> Router<Shared> {
    router.route(path, route.clone()).route(&format!("{path}/"), route)
}

/// A file that does not change. The icon is empty, as it was.
fn file(content_type: &'static str, content: &'static str) -> Response {
    let mut response = respond(StatusCode::OK, content_type, content);
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("max-age=86400, public"));

    response
}

async fn current(State(app): State<Shared>, uri: Uri, RawQuery(query): RawQuery) -> Response {
    let Some(place) = place(uri.path()) else {
        return not_found();
    };
    let parameters = match validation::current(&Params::parse(query.as_deref().unwrap_or_default())) {
        Ok(parameters) => parameters,
        Err(errors) => return errors.respond(),
    };

    answer(app, place, KEEP_CURRENT, move |weather, place| {
        weather.current(place, &parameters)
    })
    .await
}

async fn forecast(State(app): State<Shared>, uri: Uri, RawQuery(query): RawQuery) -> Response {
    let Some(place) = place(uri.path()) else {
        return not_found();
    };
    let hours = match validation::forecast(&Params::parse(query.as_deref().unwrap_or_default())) {
        Ok(hours) => hours,
        Err(errors) => return errors.respond(),
    };

    answer(app, place, KEEP_FORECAST, move |weather, place| {
        weather.forecast(place, hours)
    })
    .await
}

async fn historical(State(app): State<Shared>, uri: Uri, RawQuery(query): RawQuery) -> Response {
    let Some(place) = place(uri.path()) else {
        return not_found();
    };
    let period = match validation::historical(&Params::parse(query.as_deref().unwrap_or_default())) {
        Ok(period) => period,
        Err(errors) => return errors.respond(),
    };

    answer(app, place, KEEP_HISTORICAL, move |weather, place| {
        weather.historical(place, period.from, period.to, period.resolution, &period.parameters)
    })
    .await
}

/// The place at the end of a path such as `/api/weather/current/K%C3%B8benhavn`, as the client wrote it.
/// `None` when it is empty or holds a slash: PHP found no route for `current//`, and looked for one
/// after reading `%2F`.
fn place(path: &str) -> Option<String> {
    let path = path.strip_suffix('/').unwrap_or(path);
    let place = decode(path.rsplit('/').next().unwrap_or_default());

    (!place.is_empty() && !place.contains('/')).then_some(place)
}

/// Read `%C3%B8` as the character it stands for. A `+` stays a `+` in a path.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|byte| char::from(*byte).to_digit(16));

        match (bytes[index], hex(index + 1), hex(index + 2)) {
            (b'%', Some(high), Some(low)) => {
                decoded.push((high * 16 + low) as u8);
                index += 2;
            }
            (byte, _, _) => decoded.push(byte),
        }
        index += 1;
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

/// Ask for the weather and send it. Asking DMI blocks, so it is done off the threads that take requests.
async fn answer(
    app: Shared,
    place: String,
    keep: &'static str,
    ask: impl FnOnce(&Weather, &str) -> Result<Value, Problem> + Send + 'static,
) -> Response {
    let asked = place.clone();

    match tokio::task::spawn_blocking(move || ask(&app.weather, &asked)).await {
        Ok(Ok(weather)) => {
            let mut response = respond(StatusCode::OK, JSON, numbers::write(&weather));
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static(keep));

            response
        }
        Ok(Err(problem)) => problem_with(&problem, &place),
        Err(error) => {
            tracing::error!(%error, "could not answer a request");

            message(StatusCode::INTERNAL_SERVER_ERROR, "Server Error")
        }
    }
}

/// Tell why there is no weather, and for which place. When DMI is busy, the client is asked to wait a minute.
fn problem_with(problem: &Problem, place: &str) -> Response {
    let status = StatusCode::from_u16(problem.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = respond(
        status,
        JSON,
        json!({ "error": problem.message, "location": place }).to_string(),
    );
    if status == StatusCode::SERVICE_UNAVAILABLE {
        response
            .headers_mut()
            .insert(RETRY_AFTER, HeaderValue::from_static("60"));
    }

    response
}

/// Count what is asked for: the kind of weather with how it was answered, and the site that asked.
async fn counted(State(app): State<Shared>, request: Request, next: Next) -> Response {
    let kind = (request.method() == Method::GET)
        .then(|| kind(request.uri().path()))
        .flatten();
    let Some(kind) = kind.filter(|_| app.tally.is_on()) else {
        return next.run(request).await;
    };

    app.tally.count("caller", &caller(request.headers()), "");
    let response = next.run(request).await;
    app.tally.count("request", kind, response.status().as_str());

    response
}

/// The kind of weather that a path asks for.
fn kind(path: &str) -> Option<&'static str> {
    let kind = path.strip_prefix("/api/weather/")?.split('/').next()?;

    ["current", "forecast", "historical"]
        .into_iter()
        .find(|known| *known == kind)
}

/// The site whose page sent a request, which its browser tells. A program tells nothing.
fn caller(headers: &HeaderMap) -> String {
    [ORIGIN, REFERER]
        .into_iter()
        .filter_map(|name| headers.get(name)?.to_str().ok()?.split_once("://"))
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or_default().to_lowercase())
        .map(|host| host.strip_prefix("www.").unwrap_or(&host).to_owned())
        .find(|host| !host.is_empty())
        .unwrap_or_else(|| "(none)".to_owned())
}

/// Let pages on any site read the API, the way the PHP application's CORS settings did.
async fn cors(request: Request, next: Next) -> Response {
    if !request.uri().path().starts_with(API) {
        return next.run(request).await;
    }

    let asked_for = request.headers().get(ACCESS_CONTROL_REQUEST_METHOD).cloned();
    let mut response = match asked_for {
        // A browser asks first whether it may send the real request. It may, whatever the request is.
        Some(method) if request.method() == Method::OPTIONS => {
            let mut response = respond(StatusCode::NO_CONTENT, JSON, Body::empty());
            let headers = response.headers_mut();
            headers.remove(CONTENT_TYPE);
            headers.insert(ACCESS_CONTROL_ALLOW_METHODS, method);
            headers.insert(ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("0"));
            headers.insert(
                VARY,
                HeaderValue::from_static("Access-Control-Request-Method, Access-Control-Request-Headers"),
            );
            if let Some(wanted) = request.headers().get(ACCESS_CONTROL_REQUEST_HEADERS) {
                headers.insert(ACCESS_CONTROL_ALLOW_HEADERS, wanted.clone());
            }

            response
        }
        _ => {
            let options = request.method() == Method::OPTIONS;
            let mut response = next.run(request).await;
            if options {
                response
                    .headers_mut()
                    .insert(VARY, HeaderValue::from_static("Access-Control-Request-Method"));
            }

            response
        }
    };

    response
        .headers_mut()
        .insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));

    response
}

/// An answer that is made for this request alone.
pub fn respond(status: StatusCode, content_type: &'static str, body: impl Into<Body>) -> Response {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .header(CACHE_CONTROL, DO_NOT_KEEP)
        .body(body.into())
        .expect("the headers are valid")
}

/// An error, as JSON whatever the client asked for: this is an API.
pub fn message(status: StatusCode, message: &str) -> Response {
    respond(status, JSON, json!({ "message": message }).to_string())
}

pub fn not_found() -> Response {
    message(StatusCode::NOT_FOUND, "Not Found")
}

async fn method_not_allowed() -> Response {
    let mut response = message(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
    response
        .headers_mut()
        .insert(ALLOW, HeaderValue::from_static("GET, HEAD"));

    response
}
