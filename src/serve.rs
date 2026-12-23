//! The running server: it answers requests with what it asks DMI for, and keeps DMI's answers in memory.

use std::sync::Arc;

use anyhow::{Context, Result};

use crate::config::Config;
use crate::dmi::counted::Counted;
use crate::dmi::http::Http;
use crate::places::Places;
use crate::stamp::Clock;
use crate::tally::Tally;
use crate::weather::Weather;
use crate::web::{self, App, Shared};

pub fn run(config: Config) -> Result<()> {
    for key in config.missing_keys() {
        tracing::warn!("{key} is not set: DMI will refuse the requests that need it");
    }

    let clock = Clock::system();
    let tally = Arc::new(Tally::new(&config));
    let app: Shared = Arc::new(App {
        weather: Weather::new(
            Arc::new(Counted::new(Http::new(&config.dmi, config.keys), tally.clone())),
            Places::bundled()?,
            clock.clone(),
            config.keep,
            tally.clone(),
        ),
        keep: config.keep,
        clock,
        tally: tally.clone(),
        tally_url: config.tally_url,
    });

    if tally.is_on() {
        let tally = tally.clone();
        std::thread::Builder::new()
            .name("tally".to_owned())
            .spawn(move || tally.keep_telling())?;
    }

    let served = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async move {
            let listener = tokio::net::TcpListener::bind(config.listen)
                .await
                .with_context(|| format!("could not listen on {}", config.listen))?;
            tracing::info!(address = %config.listen, dmi = config.dmi, "listening");

            axum::serve(listener, web::router(app))
                .with_graceful_shutdown(shutdown())
                .await?;

            Ok(())
        });
    // What was counted since the last time would otherwise be lost with every deployment.
    tally.tell();

    served
}

/// Wait until the server is asked to stop, with Ctrl-C or by the container being stopped.
async fn shutdown() {
    let interrupt = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }

    tracing::info!("shutting down");
}
