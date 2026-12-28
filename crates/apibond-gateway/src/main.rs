//! `apibond-gateway --config apibond.json`: the gateway program.

use apibond_config::{AdminConfig, Config, InboundAuth, ProcessEnv, secret};
use apibond_gateway::{Gateway, router_with_admin};
use axum::serve::ListenerExt;
use clap::Parser;
use ruvent_client::link::Tcp;
use ruvent_client::servers::Servers;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser)]
#[command(version, about = "apibond gateway: native OpenAI / Anthropic / Responses / Embeddings HTTP over the event servers")]
struct Args {
    #[arg(short, long, default_value = "apibond.json")]
    config: PathBuf,
    #[arg(long, help = "Validate configuration and required environment variables, then exit")]
    check: bool,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("apibond-gateway: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let path = std::path::absolute(args.config)?;
    let config = Config::load(&path).map_err(std::io::Error::other)?;
    let admin = AdminConfig::from_env(path.clone(), &ProcessEnv).map_err(std::io::Error::other)?;
    if args.check {
        println!("Configuration valid: {} models, {} event servers", config.models.len(), config.events.servers.len());
        return Ok(());
    }
    tokio::runtime::Builder::new_multi_thread().worker_threads(config.runtime.threads()).event_interval(8).global_queue_interval(8).enable_all().build()?.block_on(serve(config, admin, path))
}

async fn serve(config: Config, admin: Option<AdminConfig>, path: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "apibond_gateway=info".into())).init();
    if matches!(config.inbound_auth, InboundAuth::None) {
        tracing::info!("no environment-based inbound keys are configured");
    }
    let token = match &config.events.token_env {
        Some(name) => secret(&ProcessEnv, name)?,
        None => String::new(),
    };
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    let ingress = match config.runtime.signed_ingress {
        Some(proxy) => Some((tokio::net::TcpListener::bind(proxy.listen).await?, proxy.proxy_ip)),
        None => None,
    };
    let shutdown_secs = config.transport.shutdown_timeout_secs;
    let servers = Servers::new(&config.events.servers);
    let gateway = Gateway::start_with_config_path(config, &ProcessEnv, Arc::new(Tcp::new(token)), &servers, "apibond", &path).map_err(std::io::Error::other)?;
    tracing::info!(address = %listener.local_addr()?, "apibond gateway listening");
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(());
    let local = listen(listener, router_with_admin(gateway.clone(), admin), shutdown_rx.clone());
    let proxy = async move {
        if let Some((listener, peer)) = ingress {
            tracing::info!(address = %listener.local_addr()?, %peer, "HTTP reverse proxy ingress listening");
            listen(listener, apibond_gateway::ingress::router(gateway, peer), shutdown_rx).await?;
        }
        Ok::<_, std::io::Error>(())
    };
    let mut server = Box::pin(async { tokio::try_join!(local, proxy).map(|_| ()) });
    tokio::select! {
        result = &mut server => result?,
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("draining requests");
            let _ = shutdown_tx.send(());
            match tokio::time::timeout(Duration::from_secs(shutdown_secs), &mut server).await {
                Ok(result) => result?,
                Err(_) => tracing::warn!("shutdown drain deadline elapsed"),
            }
        }
    }
    Ok(())
}

async fn listen(listener: tokio::net::TcpListener, router: axum::Router, mut shutdown: tokio::sync::watch::Receiver<()>) -> std::io::Result<()> {
    let listener = listener.tap_io(|socket| {
        if let Err(error) = socket.set_nodelay(true) {
            tracing::warn!(%error, "cannot enable TCP_NODELAY");
        }
    });
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move {
            let _ = shutdown.changed().await;
        })
        .await
}
