use crate::{
    config::{Config, PrinterConfig},
    spool,
    state::AppState,
};
use anyhow::{Context, Result};
use bluer::rfcomm::{SocketAddr, Stream};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    time::{sleep, timeout},
};
use tracing::{info, warn};

struct PrintFailure {
    error: anyhow::Error,
    bytes: u64,
}

pub async fn worker(
    printers: Vec<PrinterConfig>,
    config: Config,
    spool_dir: PathBuf,
    state: AppState,
) -> Result<()> {
    loop {
        let jobs = spool::list_jobs(&spool_dir).await?;
        state.inner.write().await.pending_jobs = jobs.len();
        if jobs.is_empty() {
            state.notify.notified().await;
            continue;
        }
        let mut last_error = "Tidak ada printer dikonfigurasi".to_string();
        let mut handled = false;
        for printer in &printers {
            if printer.transport == "cups" {
                let mut submitted_all = true;
                for job in spool::list_jobs(&spool_dir).await? {
                    let claimed = spool::claim_job(&job).await?;
                    let output = tokio::process::Command::new("lp")
                        .args(["-d", &printer.cups_queue, "-o", "raw"])
                        .arg(&claimed)
                        .output()
                        .await;
                    match output {
                        Ok(output) if output.status.success() => {
                            fs::remove_file(&claimed).await?;
                            let remaining = spool::list_jobs(&spool_dir).await?.len();
                            let mut runtime = state.inner.write().await;
                            runtime.printer_name = printer.name.clone();
                            runtime.printer_mac = format!("CUPS: {}", printer.cups_queue);
                            runtime.completed_jobs += 1;
                            runtime.pending_jobs = remaining;
                            runtime.last_result =
                                format!("Job dikirim ke CUPS {}", printer.cups_queue);
                        }
                        Ok(output) => {
                            fs::rename(&claimed, claimed.with_extension("job")).await?;
                            last_error = format!(
                                "CUPS {}: {}",
                                printer.cups_queue,
                                String::from_utf8_lossy(&output.stderr).trim()
                            );
                            submitted_all = false;
                            break;
                        }
                        Err(error) => {
                            fs::rename(&claimed, claimed.with_extension("job")).await?;
                            last_error = format!("CUPS {}: {error}", printer.cups_queue);
                            submitted_all = false;
                            break;
                        }
                    }
                }
                if submitted_all {
                    handled = true;
                    break;
                }
                continue;
            }
            let mut stream: Box<dyn AsyncWrite + Unpin + Send> = if printer.transport == "network" {
                info!(printer=%printer.name, target=%printer.tcp_target, "menghubungkan printer TCP/IP");
                match timeout(
                    Duration::from_secs(15),
                    TcpStream::connect(&printer.tcp_target),
                )
                .await
                {
                    Ok(Ok(stream)) => Box::new(stream),
                    Ok(Err(error)) => {
                        last_error = format!("{}: {error}", printer.name);
                        continue;
                    }
                    Err(_) => {
                        last_error = format!("{}: connect timeout", printer.name);
                        continue;
                    }
                }
            } else {
                let address = printer
                    .mac
                    .parse::<bluer::Address>()
                    .context("MAC printer")?;
                reset_stale_bluetooth(address).await;
                let socket = SocketAddr::new(address, printer.rfcomm_channel);
                info!(printer=%printer.mac, channel=printer.rfcomm_channel, "menghubungkan RFCOMM");
                match timeout(Duration::from_secs(15), Stream::connect(socket)).await {
                    Ok(Ok(stream)) => {
                        match timeout(Duration::from_secs(15), wait_rfcomm_ready(&stream)).await {
                            Ok(Ok(())) => Box::new(stream),
                            Ok(Err(error)) => {
                                last_error = format!("{}: {error}", printer.name);
                                continue;
                            }
                            Err(_) => {
                                last_error = format!("{}: RFCOMM readiness timeout", printer.name);
                                continue;
                            }
                        }
                    }
                    Ok(Err(error)) => {
                        last_error = format!("{}: {error}", printer.name);
                        continue;
                    }
                    Err(_) => {
                        last_error = format!("{}: connect timeout", printer.name);
                        continue;
                    }
                }
            };
            {
                let mut runtime = state.inner.write().await;
                runtime.bluetooth_connected = true;
                runtime.printer_name = printer.name.clone();
                runtime.printer_mac = if printer.transport == "network" {
                    format!("TCP/IP: {}", printer.tcp_target)
                } else {
                    printer.mac.clone()
                };
                runtime.last_result = format!("Terhubung ke {}", printer.name);
            }
            let mut switch_to_backup = false;
            for job in spool::list_jobs(&spool_dir).await? {
                let claimed = spool::claim_job(&job).await?;
                match print_job(&mut *stream, &claimed, &config, &state).await {
                    Ok(()) => {}
                    Err(failure) if failure.bytes == 0 => {
                        warn!(error=%failure.error, printer=%printer.name, "gagal sebelum data terkirim; mencoba printer berikutnya");
                        fs::rename(&claimed, claimed.with_extension("job")).await?;
                        last_error = format!("{} gagal: {}", printer.name, failure.error);
                        switch_to_backup = true;
                        break;
                    }
                    Err(failure) => {
                        warn!(error=%failure.error, bytes=failure.bytes, "print gagal setelah data terkirim; failover dibatalkan");
                        let reset = spool::fail_all(&spool_dir).await.unwrap_or(0);
                        let mut runtime = state.inner.write().await;
                        runtime.bluetooth_connected = false;
                        runtime.failed_jobs += 1;
                        runtime.pending_jobs = 0;
                        runtime.last_result = format!(
                            "Gagal setelah {} byte: {}; {} job dipindahkan ke failed",
                            failure.bytes, failure.error, reset
                        );
                        runtime.active_job = None;
                        handled = true;
                        break;
                    }
                }
            }
            state.inner.write().await.bluetooth_connected = false;
            if handled || !switch_to_backup {
                handled = true;
                break;
            }
        }
        if !handled {
            set_error(&state, &format!("Semua printer gagal: {last_error}")).await;
        }
        sleep(Duration::from_secs(config.reconnect_seconds)).await;
    }
}

async fn wait_rfcomm_ready(stream: &Stream) -> Result<()> {
    loop {
        let local = stream.as_ref().local_addr()?;
        stream.peer_addr()?;
        if local.addr != bluer::Address::any() {
            sleep(Duration::from_millis(200)).await;
            return Ok(());
        }
        sleep(Duration::from_millis(100)).await;
    }
}

async fn reset_stale_bluetooth(address: bluer::Address) {
    let Ok(session) = bluer::Session::new().await else {
        return;
    };
    let Ok(adapter) = session.default_adapter().await else {
        return;
    };
    let Ok(device) = adapter.device(address) else {
        return;
    };
    if device.is_connected().await.unwrap_or(false) {
        info!(printer=%address, "mereset koneksi Bluetooth lama sebelum RFCOMM");
        if let Err(error) = device.disconnect().await {
            warn!(printer=%address, %error, "gagal mereset koneksi Bluetooth lama");
        } else {
            sleep(Duration::from_secs(2)).await;
        }
    }
}

async fn print_job<W: AsyncWrite + Unpin + ?Sized>(
    stream: &mut W,
    path: &Path,
    config: &Config,
    state: &AppState,
) -> std::result::Result<(), PrintFailure> {
    let name = path
        .file_stem()
        .and_then(|x| x.to_str())
        .unwrap_or("job")
        .to_string();
    state.inner.write().await.active_job = Some(name.clone());
    let result = print_data(stream, path, config).await;
    match result {
        Ok(total) => {
            fs::remove_file(path).await.map_err(|error| PrintFailure {
                error: error.into(),
                bytes: total,
            })?;
            let remaining = spool::list_jobs(path.parent().unwrap_or(Path::new(".")))
                .await
                .map_err(|error| PrintFailure {
                    error,
                    bytes: total,
                })?
                .len();
            let mut runtime = state.inner.write().await;
            runtime.completed_jobs += 1;
            runtime.pending_jobs = remaining;
            runtime.active_job = None;
            runtime.last_result = format!("{name}: selesai ({total} byte)");
            info!(job=%name, bytes=total, "job selesai");
            Ok(())
        }
        Err(failure) => {
            state.inner.write().await.active_job = None;
            Err(failure)
        }
    }
}

async fn print_data<W: AsyncWrite + Unpin + ?Sized>(
    stream: &mut W,
    path: &Path,
    config: &Config,
) -> std::result::Result<u64, PrintFailure> {
    let mut file = fs::File::open(path).await.map_err(|error| PrintFailure {
        error: error.into(),
        bytes: 0,
    })?;
    let mut buffer = [0u8; 8192];
    let mut total = 0u64;
    loop {
        let read = file.read(&mut buffer).await.map_err(|error| PrintFailure {
            error: error.into(),
            bytes: total,
        })?;
        if read == 0 {
            break;
        }
        timeout(
            Duration::from_secs(config.write_timeout_seconds),
            stream.write_all(&buffer[..read]),
        )
        .await
        .map_err(|_| PrintFailure {
            error: anyhow::anyhow!("Bluetooth write timeout"),
            bytes: total,
        })?
        .map_err(|error| PrintFailure {
            error: error.into(),
            bytes: total,
        })?;
        total += read as u64;
    }
    timeout(
        Duration::from_secs(config.write_timeout_seconds),
        stream.flush(),
    )
    .await
    .map_err(|_| PrintFailure {
        error: anyhow::anyhow!("Bluetooth flush timeout"),
        bytes: total,
    })?
    .map_err(|error| PrintFailure {
        error: error.into(),
        bytes: total,
    })?;
    Ok(total)
}

async fn set_error(state: &AppState, text: &str) {
    let mut runtime = state.inner.write().await;
    runtime.bluetooth_connected = false;
    runtime.last_result = text.into();
}
