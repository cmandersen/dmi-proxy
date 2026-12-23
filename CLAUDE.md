# CLAUDE.md

## Development Commands

There is no Rust on the host. Everything runs through Docker Compose, in the `toolchain` service. That service is
in `docker-compose.override.yml`, copied from `docker-compose.override.yml.example`:

- `docker compose run --rm toolchain cargo test` - Run all tests
- `docker compose run --rm toolchain cargo clippy --all-targets` - Lint
- `docker compose run --rm toolchain cargo fmt` - Format
- `docker compose up -d --build web` - Build the image and run the API on http://localhost:8000

## Architecture

- One program, no database. `serve` answers requests, `up` is the health check of the image
- DMI is behind the trait `Dmi` in `src/dmi/`. `http.rs` is the real one, `fake.rs` the one for tests
- A place becomes coordinates from the bundled `src/places.json` (`src/places.rs`), then the closest station
  (`src/weather/station.rs`)
- What DMI answers is kept in memory per upstream call, never per response: a measurement per station and
  parameter, a forecast per place, climate records per station, parameter, resolution and period. Each request
  puts its answer together from those, so the `parameters[]` of one request never decide what another gets. A
  failed call is not kept
- The calls to DMI block (ureq). The web layer runs them with `spawn_blocking`, and the parameters of one
  request are asked for at the same time on scoped threads
- What the API is asked for is counted in memory and sent to the tally (`src/tally.rs`). It must never delay an
  answer, and never hold an address, coordinates or a key
- The compose service is named `web`: the deployment maps the domain to that name

## Code Style

- `cargo fmt` and `cargo clippy --all-targets` without warnings
- Every change is tested. Tests live next to the code in `mod tests` (or a `tests.rs` beside it), named as
  sentences in snake_case
- Tests never reach DMI: they use the fake in `src/dmi/fake.rs` and the clock of `src/testing.rs`
- Doc comments over comments inside functions, unless something is not obvious from the code
- The routes, parameters, JSON and error messages match what the earlier PHP application served. Keep them
  stable: clients depend on them. `README.md` (History) lists the known differences
- Numbers are written the way PHP's `json_encode` wrote them (`src/numbers.rs`): `4`, not `4.0`. Write JSON with
  `numbers::write`, and round with `numbers::round`
- The keys for DMI must not end up in a log or in an error: they are a `Secret`
