mod config;
mod printer;
mod spool;
mod state;
mod web;
use anyhow::Result;
use clap::Parser;
use config::Config;
use state::AppState;
use std::collections::HashSet;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{Mutex, RwLock};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
struct Args {
    #[arg(long, default_value = "/etc/maxsi-bluetooth-print-server/config.toml")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let args = Args::parse();
    let cfg = Config::load(&args.config)?;
    cfg.validate()?;
    if !args.config.exists() {
        cfg.save(&args.config)?;
    }
    let config = Arc::new(RwLock::new(cfg.clone()));
    let mut routes = Vec::new();
    if cfg.printer_mode == "backup" && !cfg.printers.is_empty() {
        routes.push((cfg.printers.clone(), cfg.spool_dir.join("backup")));
    } else {
        for printer in &cfg.printers {
            routes.push((vec![printer.clone()], cfg.spool_for_printer(printer)));
        }
    }
    let mut states = Vec::new();
    for (printers, spool_dir) in routes {
        spool::recover_parts(&spool_dir).await?;
        let first = &printers[0];
        let printer_id = match first.transport.as_str() {
            "cups" => format!("CUPS: {}", first.cups_queue),
            "network" => format!("TCP/IP: {}", first.tcp_target),
            _ => first.mac.clone(),
        };
        let state = AppState::new(first.name.clone(), printer_id, spool_dir.clone());
        states.push(state.clone());
        let listener_printer = first.clone();
        let listener_cfg = cfg.clone();
        let listener_state = state.clone();
        let listener_spool = spool_dir.clone();
        tokio::spawn(async move {
            if let Err(error) = spool::serve(
                listener_printer,
                listener_cfg,
                listener_spool,
                listener_state,
            )
            .await
            {
                tracing::error!(%error, "listener printer berhenti");
            }
        });
        let worker_cfg = cfg.clone();
        tokio::spawn(async move {
            if let Err(error) = printer::worker(printers, worker_cfg, spool_dir, state).await {
                tracing::error!(%error, "worker printer berhenti");
            }
        });
    }
    let state = states.first().cloned().unwrap_or_else(|| {
        AppState::new("Belum dipilih".into(), String::new(), cfg.spool_dir.clone())
    });
    let web_state = web::WebState {
        status: state.clone(),
        config: config.clone(),
        config_path: args.config,
        bluetooth_operation: Arc::new(Mutex::new(())),
        sessions: Arc::new(RwLock::new(HashSet::new())),
    };
    web::serve(web_state).await
}
