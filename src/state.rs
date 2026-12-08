use serde::Serialize;
use std::{path::PathBuf, sync::Arc, time::Instant};
use tokio::sync::{Notify, RwLock};

#[derive(Clone)]
pub struct AppState {
    pub inner: Arc<RwLock<Status>>,
    pub notify: Arc<Notify>,
}

#[derive(Debug, Serialize)]
pub struct Status {
    #[serde(skip)]
    pub started: Instant,
    pub bluetooth_connected: bool,
    pub printer_name: String,
    pub printer_mac: String,
    pub active_job: Option<String>,
    pub pending_jobs: usize,
    pub completed_jobs: u64,
    pub failed_jobs: u64,
    pub last_result: String,
    pub spool_dir: PathBuf,
}

#[derive(Serialize)]
pub struct StatusView {
    pub uptime_seconds: u64,
    pub bluetooth_connected: bool,
    pub printer_paired: bool,
    pub printer_known: bool,
    pub bluetooth_adapter: String,
    pub bluetooth_adapter_mac: String,
    pub bluetooth_powered: bool,
    pub local_ip: String,
    pub tcp_listen: String,
    pub web_listen: String,
    pub printer_name: String,
    pub printer_mac: String,
    pub active_job: Option<String>,
    pub pending_jobs: usize,
    pub completed_jobs: u64,
    pub failed_jobs: u64,
    pub last_result: String,
    pub spool_dir: PathBuf,
}

impl AppState {
    pub fn new(printer_name: String, printer_mac: String, spool_dir: PathBuf) -> Self {
        Self {
            inner: Arc::new(RwLock::new(Status {
                started: Instant::now(),
                bluetooth_connected: false,
                printer_name,
                printer_mac,
                active_job: None,
                pending_jobs: 0,
                completed_jobs: 0,
                failed_jobs: 0,
                last_result: "Belum ada print job".into(),
                spool_dir,
            })),
            notify: Arc::new(Notify::new()),
        }
    }

    pub async fn view(&self) -> StatusView {
        let s = self.inner.read().await;
        StatusView {
            uptime_seconds: s.started.elapsed().as_secs(),
            bluetooth_connected: s.bluetooth_connected,
            printer_paired: false,
            printer_known: false,
            bluetooth_adapter: String::new(),
            bluetooth_adapter_mac: String::new(),
            bluetooth_powered: false,
            local_ip: String::new(),
            tcp_listen: String::new(),
            web_listen: String::new(),
            printer_name: s.printer_name.clone(),
            printer_mac: s.printer_mac.clone(),
            active_job: s.active_job.clone(),
            pending_jobs: s.pending_jobs,
            completed_jobs: s.completed_jobs,
            failed_jobs: s.failed_jobs,
            last_result: s.last_result.clone(),
            spool_dir: s.spool_dir.clone(),
        }
    }
}
