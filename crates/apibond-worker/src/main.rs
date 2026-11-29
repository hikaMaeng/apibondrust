//! `apibond-worker --config apibond.json`: the worker program.

use apibond_config::{AdminConfig, ProcessEnv, secret};
use apibond_worker::{ApibondWorker, routing::RoutingTable};
use clap::Parser;
use ruvent_client::link::Tcp;
use ruvent_client::servers::Servers;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser)]
#[command(version, about = "apibond worker: routes and relays call events to inference servers")]
struct Args {
    #[arg(short, long, default_value = "apibond.json")]
    config: PathBuf,
    #[arg(long, help = "Validate configuration and required environment variables, then exit")]
    check: bool,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("apibond-worker: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let path = std::path::absolute(args.config)?;
    let routing = Arc::new(RoutingTable::from_bytes(&std::fs::read(&path)?, &ProcessEnv).map_err(std::io::Error::other)?);
    let startup = routing.snapshot();
    let config = &startup.config;
    let admin = AdminConfig::from_env(path, &ProcessEnv).map_err(std::io::Error::other)?;
    if args.check {
        println!("Configuration valid: {} models, {} backends, {} event servers", config.models.len(), config.backends.len(), config.events.servers.len());
        return Ok(());
    }
    tokio::runtime::Builder::new_multi_thread().worker_threads(config.runtime.threads()).enable_all().build()?.block_on(serve(routing, admin))
}

async fn serve(routing: Arc<RoutingTable>, admin: Option<AdminConfig>) -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "apibond_worker=info".into())).init();
    let startup = routing.snapshot();
    let config = &startup.config;
    let token = match &config.events.token_env {
        Some(name) => secret(&ProcessEnv, name)?,
        None => String::new(),
    };
    let servers = Servers::new(&config.events.servers);
    let grace = Duration::from_secs(config.transport.shutdown_timeout_secs);
    let worker = ApibondWorker::start_with_routing(routing, Arc::new(Tcp::new(token)), &servers, "apibond", admin).map_err(std::io::Error::other)?;
    tracing::info!(servers = ?config.events.servers, capacity = startup.capacity(), "apibond worker started");
    drop(startup);
    tokio::signal::ctrl_c().await?;
    tracing::info!("shutting down: windows to 0, running calls finish");
    if tokio::time::timeout(grace + Duration::from_secs(5), worker.shutdown()).await.is_err() {
        tracing::warn!("shutdown deadline elapsed");
    }
    Ok(())
}
