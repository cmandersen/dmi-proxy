# DMI Weather API

A JSON API for the weather in Denmark: what a station measures now, the forecast for the next hours, and the
weather of a period in the past. The data comes from the open data API of the Danish Meteorological Institute
(DMI).

## Routes

- `GET /api/weather/current/{location}` - what the closest station measured last
- `GET /api/weather/forecast/{location}` - the forecast, hour by hour
- `GET /api/weather/historical/{location}` - the weather of a period in the past
- `GET /` - the documentation, with a form to try each route
- `GET /up` - answers `OK` while the server runs

A `location` is the name of a Danish town or municipality (`copenhagen`, `aarhus`), a postal code (`2100`) or
coordinates in Denmark (`55.6761,12.5683`).

| Route | Parameter | Meaning |
| --- | --- | --- |
| current | `parameters[]` | Only these: `temperature`, `humidity`, `wind`, `pressure`. The default is all |
| forecast | `hours` | How many hours, from 1 to 72. The default is 48 |
| historical | `from`, `to` | The period, as ISO dates such as `2024-01-31` or `2024-01-31T12:00:00+01:00`. Required |
| historical | `resolution` | `hour`, `day` (the default), `month` or `year` |
| historical | `parameters[]` | Only these: `temperature`, `precipitation`, `wind`, `humidity`, `sunshine`. The default is the first three |

```bash
curl "http://localhost:8000/api/weather/historical/odense?from=2024-01-01&to=2024-01-31"
```

Wind chill is added where the temperature is at most 10 °C and the wind is above 1.3 m/s.

A problem is answered as JSON with an `error` and the `location` that was asked for: 400 for a place nobody
knows, 404 for a place without a station nearby, 502 when DMI refuses, and 503 with `Retry-After` when DMI is
busy or cannot be reached. A parameter that cannot be is a 422 with an `errors` block.

## Technical stack

One Rust program:

- Axum and Tokio for HTTP
- The places of Denmark are compiled into the program (`src/places.json`)
- What DMI answers is kept in memory: each station's measurement, each forecast and each parameter's climate
  records on their own, so that one answer from DMI serves every request that needs it

There is no database, cache or queue to run next to it. A restart empties what is kept, and the next requests
ask DMI again.

## Development setup

Everything runs through Docker Compose.

1. Copy `docker-compose.override.yml.example` to `docker-compose.override.yml`
2. Copy `.env.example` to `.env` and set the three keys from DMI
3. Build and start the API:
   ```bash
   docker compose up -d --build
   ```
4. Open http://localhost:8000

## Commands

The program takes one command:

- `serve` - serve the API (the default)
- `up` - check that the server answers

Tests and linting run in the `toolchain` service, which comes with `docker-compose.override.yml`:

- `docker compose run --rm toolchain cargo test`
- `docker compose run --rm toolchain cargo clippy --all-targets`
- `docker compose run --rm toolchain cargo fmt`

## Configuration

Copy `.env.example` to `.env` to change a setting. Docker Compose reads it and hands every setting in it to the
program.

| Setting | Meaning | Default |
| --- | --- | --- |
| `DMI_METOBS_KEY`, `DMI_CLIMATE_KEY`, `DMI_FORECAST_KEY` | The keys for DMI's three services | none |
| `DMI_CACHE_CURRENT` | Seconds a station's measurement is kept | 300 |
| `DMI_CACHE_FORECAST` | Seconds a forecast is kept | 1800 |
| `DMI_CACHE_FORECAST_LAST_GOOD` | Seconds the last forecast is kept for when DMI fails. It is answered with `stale: true` | 21600 |
| `DMI_CACHE_HISTORICAL` | Seconds climate records are kept | 86400 |
| `DMI_CACHE_STATIONS` | Seconds the closest station of a place is kept | 86400 |
| `TALLY_URL`, `TALLY_TOKEN` | Where the tally is, and its write token | none |

## Statistics

With `TALLY_URL` and `TALLY_TOKEN` set, the program counts how it is used. It sends the counts to the tally, which is
part of [server-dashboard](https://github.com/cmandersen/server-dashboard), every five minutes and when it stops:

| Event | Subject | Detail |
| --- | --- | --- |
| `request` | `current`, `forecast` or `historical` | The status it was answered with |
| `caller` | The site whose page asked, or `(none)` for a program | |
| `place` | The name of the place, `(coordinates)` or `(outside Denmark)` | |
| `search_empty` | A place nobody knows, as it was typed. The tally forgets it after 30 days | `places` |
| `dmi` | DMI's service: `stations`, `observations`, `forecast` or `climate` | `answered`, `refused 429` and the like, `unreachable`, `kept` when it did not have to be asked, or `stale` when an old forecast was served |
| `dmi_time` | DMI's service | How long it took, with the times it was asked again |

An address, a browser or coordinates are never sent, and nothing ties two counts to the same client. A request that a
browser answers from its own cache is not counted. When the tally does not answer, those counts are lost and the API
goes on. The documentation page loads the tally's script, which needs only `TALLY_URL`.

## History

This program replaced a Laravel application with a Redis in December 2026. The routes, parameters, JSON and
error messages are the ones that application served: both were sent the same 254 requests against a stand-in
for DMI, and their answers were compared byte by byte. These are the differences, all on purpose:

- Dates are ISO dates only. The earlier application also read `1 January 2024`, `01/02/2024`, `2024-W01`,
  `@1704067200` and names of time zones; those are now a 422
- Errors are always JSON. A client that sent no `Accept: application/json` used to get a redirect to the
  front page for a parameter that cannot be, and an HTML page for a path or a method that is not there
- A path that is not there answers `{"message":"Not Found"}`, a method that is not taken
  `{"message":"Method Not Allowed"}`, without Laravel's sentences. Several slashes at the end of a path are
  not found
- What is asked for no longer depends on who asked first. The earlier application kept whole answers, so the
  order of the fields, the name of the place and the timestamp could come from an earlier request for the
  same place
- A parameter that DMI failed to answer is asked for again at the next request, and not left out for as long
  as the answer was kept
- DMI is asked again after it cannot be reached or answers with a 429 or a 5xx, and not after another 4xx
- A station without a position is skipped (it was a 500), and a forecast that is not JSON is a 502 (it was
  a 500)
- JSON holds `/` and `ø` as they are, not as `\/` and `\u00f8`
- `/up` answers the text `OK`, not a page. `/robots.txt` and `/favicon.ico` may be kept for a day
- The front page says how long the closest station is kept, where it said how long geocoding was

The Laravel application is in the git history. `f023633` is its last commit on the main branch.

## Credits

- Weather data from the [Danish Meteorological Institute (DMI)](https://www.dmi.dk/)
- Places exported from DAWA (Danmarks Adressers Web API) before it shut down on 1 October 2026
- Names of postal codes from [GeoNames](https://www.geonames.org/), licensed under
  [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)

## Project structure

- `src/` - the program
  - `places.rs`, `places.json` - from the name of a place to its coordinates
  - `dmi/` - the calls to DMI, and a stand-in for the tests
  - `weather/` - the closest station, and the three kinds of weather with what is kept of each
  - `web/` - routes, parameters, answers and the documentation page
  - `numbers.rs`, `stamp.rs` - numbers and dates, written the way PHP wrote them
  - `cache.rs` - what is kept in memory, and for how long
  - `tally.rs` - what is counted of the use, and sending it to the tally
