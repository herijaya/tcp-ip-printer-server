use crate::{
    config::{Config, PrinterConfig},
    state::AppState,
};
use anyhow::{Context, Result};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{Duration, timeout},
};
use tracing::{info, warn};

static SEQUENCE: AtomicU64 = AtomicU64::new(1);

pub async fn recover_parts(spool: &Path) -> Result<()> {
    fs::create_dir_all(spool).await?;
    fs::create_dir_all(spool.join("failed")).await?;
    let mut entries = fs::read_dir(spool).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        match path.extension().and_then(|x| x.to_str()) {
            Some("part") => {
                let _ = fs::remove_file(path).await;
            }
            Some("printing") => {
                move_to_failed(spool, &path).await?;
            }
            _ => {}
        }
    }
    Ok(())
}

pub async fn claim_job(path: &Path) -> Result<PathBuf> {
    let claimed = path.with_extension("printing");
    fs::rename(path, &claimed).await?;
    Ok(claimed)
}

pub async fn fail_all(spool: &Path) -> Result<usize> {
    fs::create_dir_all(spool.join("failed")).await?;
    let mut count = 0;
    let mut entries = fs::read_dir(spool).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if matches!(
            path.extension().and_then(|x| x.to_str()),
            Some("job" | "printing")
        ) {
            move_to_failed(spool, &path).await?;
            count += 1;
        }
    }
    Ok(count)
}

async fn move_to_failed(spool: &Path, path: &Path) -> Result<()> {
    let name = path.file_name().context("nama job tidak valid")?;
    let target = spool.join("failed").join(name).with_extension("failed");
    fs::rename(path, target).await?;
    Ok(())
}

pub async fn list_jobs(spool: &Path) -> Result<Vec<PathBuf>> {
    let mut jobs = Vec::new();
    let mut entries = fs::read_dir(spool).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if path.extension().and_then(|x| x.to_str()) == Some("job") {
            jobs.push(path);
        }
    }
    jobs.sort();
    Ok(jobs)
}

pub async fn serve(
    printer: PrinterConfig,
    config: Config,
    spool_dir: PathBuf,
    state: AppState,
) -> Result<()> {
    let address = printer.tcp_listen.clone();
    let listener = TcpListener::bind(&address)
        .await
        .with_context(|| format!("bind TCP {address}"))?;
    info!(%address, "RAW print server aktif");
    loop {
        let (stream, peer) = listener.accept().await?;
        let config = config.clone();
        let spool_dir = spool_dir.clone();
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(error) = receive_job(stream, config, spool_dir, state).await {
                warn!(%peer, %error, "job ditolak/gagal diterima");
            }
        });
    }
}

async fn receive_job(
    mut stream: TcpStream,
    config: Config,
    spool_dir: PathBuf,
    state: AppState,
) -> Result<()> {
    let pending = list_jobs(&spool_dir).await?.len();
    if pending >= config.max_pending_jobs {
        anyhow::bail!("antrean penuh");
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let seq = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let base = format!("{now:020}-{seq:010}");
    let part = spool_dir.join(format!("{base}.part"));
    let ready = spool_dir.join(format!("{base}.job"));
    let mut file = fs::File::create(&part).await?;
    let mut buffer = [0u8; 8192];
    let mut total = 0u64;
    loop {
        let read = timeout(Duration::from_secs(15), stream.read(&mut buffer))
            .await
            .context("TCP idle timeout")??;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > config.max_job_bytes {
            let _ = fs::remove_file(&part).await;
            anyhow::bail!("job terlalu besar");
        }
        file.write_all(&buffer[..read]).await?;
    }
    file.flush().await?;
    drop(file);
    if total == 0 {
        let _ = fs::remove_file(&part).await;
        anyhow::bail!("client menutup tanpa data");
    }
    fs::rename(&part, &ready).await?;
    let count = list_jobs(&spool_dir).await?.len();
    state.inner.write().await.pending_jobs = count;
    info!(job=%base, bytes=total, "job tersimpan");
    state.notify.notify_one();
    Ok(())
}
