//! The weather of Denmark as an API, from the open data of DMI, the Danish Meteorological Institute.
//!
//! It is one program without a database: what DMI answers is kept in memory for a while.

mod cache;
mod config;
mod dmi;
mod health;
mod numbers;
mod places;
mod serve;
mod stamp;
mod tally;
#[cfg(test)]
mod testing;
mod weather;
mod web;

use anyhow::{Result, bail};
use mimalloc::MiMalloc;

use crate::config::Config;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let config = Config::from_env()?;
    let command = std::env::args().nth(1).unwrap_or_else(|| "serve".to_owned());

    match command.as_str() {
        "serve" => serve::run(config),
        // For the container's health check, which has no other program to ask with.
        "up" => health::check(health::on_this_machine(config.listen)),
        other => bail!("unknown command `{other}`: use `serve` or `up`"),
    }
}
