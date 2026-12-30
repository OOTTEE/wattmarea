use std::{net::SocketAddr, time::Duration};

use anyhow::{Context, bail};
use sqlx::postgres::PgPoolOptions;
use tracing_subscriber::EnvFilter;
use wattmarea::{AppState, MIGRATOR, VERSION, api, config::Config, jobs};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let mut role = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" | "-V" => {
                println!("wattmarea {VERSION}");
                return Ok(());
            }
            "--role" => role = Some(args.next().context("--role needs a value")?),
            _ => match arg.strip_prefix("--role=") {
                Some(r) => role = Some(r.to_owned()),
                None => bail!("unknown option: {arg}"),
            },
        }
    }
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let config = Config::from_env(role)?;
    let db = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(10))
        .connect(&config.database_url)
        .await
        .context("could not connect to PostgreSQL")?;
    MIGRATOR.run(&db).await?;

    let (bind, role) = (config.bind, config.role);
    let closed = config.registration_open && !config.accepts_accounts();
    let state = AppState::new(db, config)?;
    // They stop when this is dropped, at the end.
    let _jobs = jobs::spawn_all(&state);

    if closed && role.serves_web() {
        tracing::warn!(
            "registration is closed: with http and a public address, passwords would travel unencrypted. \
             Use https in PUBLIC_URL, or set REGISTRATION_OPEN=false to remove this warning"
        );
    }
    if !role.serves_web() {
        tracing::info!(version = VERSION, ?role, "Wattmarea is running, without the web app");
        shutdown().await;
        return Ok(());
    }

    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(version = VERSION, ?role, %bind, "Wattmarea is running");
    axum::serve(listener, api::router(state).into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

async fn shutdown() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}
