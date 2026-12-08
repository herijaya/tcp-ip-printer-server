use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct PrinterConfig {
    pub name: String,
    pub mac: String,
    pub tcp_listen: String,
    pub rfcomm_channel: u8,
    pub transport: String,
    pub cups_queue: String,
    pub tcp_target: String,
}

impl Default for PrinterConfig {
    fn default() -> Self {
        Self {
            name: "Printer Bluetooth".into(),
            mac: String::new(),
            tcp_listen: "0.0.0.0:9100".into(),
            rfcomm_channel: 1,
            transport: "bluetooth".into(),
            cups_queue: String::new(),
            tcp_target: String::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub tcp_listen: String,
    pub web_listen: String,
    pub spool_dir: PathBuf,
    pub printer_mac: String,
    pub printer_name: String,
    pub rfcomm_channel: u8,
    pub reconnect_seconds: u64,
    pub write_timeout_seconds: u64,
    pub max_job_bytes: u64,
    pub max_pending_jobs: usize,
    pub printers: Vec<PrinterConfig>,
    pub printer_mode: String,
    pub password_hash: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tcp_listen: "0.0.0.0:9100".into(),
            web_listen: "0.0.0.0:8080".into(),
            spool_dir: "/var/lib/maxsi-bluetooth-print-server/spool".into(),
            printer_mac: String::new(),
            printer_name: "RPP02N".into(),
            rfcomm_channel: 1,
            reconnect_seconds: 40,
            write_timeout_seconds: 15,
            max_job_bytes: 16 * 1024 * 1024,
            max_pending_jobs: 100,
            printers: Vec::new(),
            printer_mode: "dedicated".into(),
            password_hash: String::new(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("membaca konfigurasi {}", path.display()))?;
        let mut config: Self = toml::from_str(&text).context("format config.toml tidak valid")?;
        config.migrate_legacy();
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        std::fs::write(path, text)
            .with_context(|| format!("menulis konfigurasi {}", path.display()))
    }

    pub fn validate(&self) -> Result<()> {
        self.tcp_listen
            .parse::<std::net::SocketAddr>()
            .context("tcp_listen tidak valid")?;
        self.web_listen
            .parse::<std::net::SocketAddr>()
            .context("web_listen tidak valid")?;
        if self.rfcomm_channel == 0 || self.rfcomm_channel > 30 {
            anyhow::bail!("rfcomm_channel harus 1..=30");
        }
        if self.max_pending_jobs == 0 || self.max_job_bytes == 0 {
            anyhow::bail!("batas antrean/job harus lebih dari nol");
        }
        if !self.printer_mac.is_empty() {
            self.printer_mac
                .parse::<bluer::Address>()
                .context("printer_mac tidak valid")?;
        }
        let mut ports = std::collections::HashSet::new();
        let mut macs = std::collections::HashSet::new();
        for printer in &self.printers {
            printer
                .tcp_listen
                .parse::<std::net::SocketAddr>()
                .context("tcp_listen printer tidak valid")?;
            if printer.rfcomm_channel == 0 || printer.rfcomm_channel > 30 {
                anyhow::bail!("RFCOMM channel printer harus 1..=30");
            }
            if printer.transport == "bluetooth" {
                printer
                    .mac
                    .parse::<bluer::Address>()
                    .context("MAC printer tidak valid")?;
            } else if printer.transport == "cups" {
                if printer.cups_queue.trim().is_empty() {
                    anyhow::bail!("queue CUPS printer tidak boleh kosong");
                }
            } else if printer.transport == "network" {
                printer
                    .tcp_target
                    .parse::<std::net::SocketAddr>()
                    .context("alamat printer TCP/IP tidak valid")?;
            } else {
                anyhow::bail!("transport printer harus bluetooth, cups, atau network");
            }
            if self.printer_mode == "dedicated" && !ports.insert(&printer.tcp_listen) {
                anyhow::bail!("port printer tidak boleh sama pada mode port terpisah");
            }
            let identity = match printer.transport.as_str() {
                "cups" => format!("cups:{}", printer.cups_queue),
                "network" => format!("network:{}", printer.tcp_target),
                _ => format!("bt:{}", printer.mac.to_ascii_uppercase()),
            };
            if !macs.insert(identity) {
                anyhow::bail!("printer yang sama tersimpan lebih dari sekali");
            }
        }
        if !matches!(self.printer_mode.as_str(), "dedicated" | "backup") {
            anyhow::bail!("printer_mode harus dedicated atau backup");
        }
        Ok(())
    }

    pub fn migrate_legacy(&mut self) {
        if self.printers.is_empty() && !self.printer_mac.is_empty() {
            self.printers.push(PrinterConfig {
                name: self.printer_name.clone(),
                mac: self.printer_mac.clone(),
                tcp_listen: self.tcp_listen.clone(),
                rfcomm_channel: self.rfcomm_channel,
                transport: "bluetooth".into(),
                cups_queue: String::new(),
                tcp_target: String::new(),
            });
        }
    }

    pub fn spool_for_printer(&self, printer: &PrinterConfig) -> PathBuf {
        let identity = match printer.transport.as_str() {
            "cups" => &printer.cups_queue,
            "network" => &printer.tcp_target,
            _ => &printer.mac,
        };
        self.spool_dir
            .join(identity.replace([':', '/', ' '], "").to_ascii_lowercase())
    }

    pub fn next_tcp_listen(&self) -> String {
        let base: std::net::SocketAddr = self
            .tcp_listen
            .parse()
            .unwrap_or_else(|_| "0.0.0.0:9100".parse().expect("valid fallback"));
        let used: std::collections::HashSet<u16> = self
            .printers
            .iter()
            .filter_map(|p| {
                p.tcp_listen
                    .parse::<std::net::SocketAddr>()
                    .ok()
                    .map(|a| a.port())
            })
            .collect();
        let mut port = base.port();
        while used.contains(&port) && port < u16::MAX {
            port += 1;
        }
        format!("{}:{}", base.ip(), port)
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, PrinterConfig};

    fn printers() -> Vec<PrinterConfig> {
        vec![
            PrinterConfig {
                name: "Utama".into(),
                mac: "5A:4A:42:F7:42:C0".into(),
                tcp_listen: "0.0.0.0:9100".into(),
                rfcomm_channel: 1,
                transport: "bluetooth".into(),
                cups_queue: String::new(),
                tcp_target: String::new(),
            },
            PrinterConfig {
                name: "Backup".into(),
                mac: "5A:4A:42:F7:42:C1".into(),
                tcp_listen: "0.0.0.0:9100".into(),
                rfcomm_channel: 1,
                transport: "bluetooth".into(),
                cups_queue: String::new(),
                tcp_target: String::new(),
            },
        ]
    }

    #[test]
    fn backup_mode_allows_one_shared_port() {
        let config = Config {
            printer_mode: "backup".into(),
            printers: printers(),
            ..Config::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn dedicated_mode_requires_unique_ports() {
        let config = Config {
            printer_mode: "dedicated".into(),
            printers: printers(),
            ..Config::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn cups_printer_does_not_require_bluetooth_mac() {
        let printer = PrinterConfig {
            name: "USB".into(),
            mac: String::new(),
            tcp_listen: "0.0.0.0:9100".into(),
            rfcomm_channel: 1,
            transport: "cups".into(),
            cups_queue: "Thermal_USB".into(),
            tcp_target: String::new(),
        };
        let config = Config {
            printers: vec![printer],
            ..Config::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn network_printer_requires_valid_target() {
        let printer = PrinterConfig {
            name: "LAN".into(),
            mac: String::new(),
            tcp_listen: "0.0.0.0:9100".into(),
            rfcomm_channel: 1,
            transport: "network".into(),
            cups_queue: String::new(),
            tcp_target: "192.168.1.50:9100".into(),
        };
        let config = Config {
            printers: vec![printer],
            ..Config::default()
        };
        assert!(config.validate().is_ok());
    }
}
