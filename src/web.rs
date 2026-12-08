use crate::{config::Config, state::AppState};
use anyhow::{Context, Result};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{Request, StatusCode, header},
    middleware::{self, Next},
    response::Html,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use bluer::{AdapterEvent, DiscoveryFilter, DiscoveryTransport, agent::Agent};
use futures::{StreamExt, pin_mut};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{Mutex, RwLock},
};

#[derive(Clone)]
pub struct WebState {
    pub status: AppState,
    pub config: Arc<RwLock<Config>>,
    pub config_path: PathBuf,
    pub bluetooth_operation: Arc<Mutex<()>>,
    pub sessions: Arc<RwLock<HashSet<String>>>,
}

#[derive(Serialize)]
struct BluetoothDevice {
    name: String,
    mac: String,
    paired: bool,
    connected: bool,
    rssi: Option<i16>,
}

#[derive(Deserialize)]
struct SelectPrinter {
    mac: String,
    pin: Option<String>,
}

#[derive(Deserialize)]
struct SelectCupsPrinter {
    queue: String,
}

#[derive(Deserialize)]
struct SelectNetworkPrinter {
    name: String,
    target: String,
}

#[derive(Serialize)]
struct CupsPrinter {
    queue: String,
    status: String,
}

#[derive(Deserialize)]
struct LoginRequest {
    password: String,
}

#[derive(Deserialize)]
struct PasswordRequest {
    current_password: String,
    new_password: String,
}

#[derive(Serialize)]
struct PrinterView {
    name: String,
    mac: String,
    tcp_listen: String,
    rfcomm_channel: u8,
    role: String,
    paired: bool,
    transport: String,
    cups_queue: String,
    tcp_target: String,
}

pub async fn serve(state: WebState) -> Result<()> {
    let address = state.config.read().await.web_listen.clone();
    let protected = Router::new()
        .route("/", get(index))
        .route("/api/status", get(status))
        .route("/api/config", get(get_config).post(save_config))
        .route("/api/printers", get(printers))
        .route("/api/bluetooth/scan", post(scan_bluetooth))
        .route("/api/bluetooth/select", post(select_printer))
        .route("/api/cups/printers", get(cups_printers))
        .route("/api/cups/select", post(select_cups_printer))
        .route("/api/network/select", post(select_network_printer))
        .route("/api/auth/password", post(set_password))
        .route("/api/auth/logout", post(logout))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_auth));
    let app = Router::new()
        .route("/login", get(login_page))
        .route("/api/auth/login", post(login))
        .route("/api/auth/status", get(auth_status))
        .merge(protected)
        .with_state(state);
    let listener = TcpListener::bind(&address)
        .await
        .with_context(|| format!("bind web {address}"))?;
    tracing::info!(%address, "dashboard aktif");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn require_auth(
    State(state): State<WebState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    if state.config.read().await.password_hash.is_empty() {
        return next.run(request).await;
    }
    let token = cookie_token(request.headers().get(header::COOKIE)).map(str::to_owned);
    let valid = if let Some(token) = token {
        state.sessions.read().await.contains(&token)
    } else {
        false
    };
    if valid {
        return next.run(request).await;
    }
    if request.uri().path().starts_with("/api/") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Redirect::to("/login").into_response()
}

fn cookie_token(value: Option<&header::HeaderValue>) -> Option<&str> {
    value?
        .to_str()
        .ok()?
        .split(';')
        .map(str::trim)
        .find_map(|part| part.strip_prefix("maxsi_session="))
}

async fn login(
    State(state): State<WebState>,
    Json(request): Json<LoginRequest>,
) -> Result<Response, (StatusCode, String)> {
    let hash = state.config.read().await.password_hash.clone();
    if !hash.is_empty() {
        let parsed = PasswordHash::new(&hash).map_err(server_error)?;
        Argon2::default()
            .verify_password(request.password.as_bytes(), &parsed)
            .map_err(|_| (StatusCode::UNAUTHORIZED, "Password salah".into()))?;
    }
    Ok(session_response(&state).await)
}

async fn session_response(state: &WebState) -> Response {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let token = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    state.sessions.write().await.insert(token.clone());
    let mut response = Json(serde_json::json!({"ok": true})).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        format!("maxsi_session={token}; Path=/; HttpOnly; SameSite=Strict")
            .parse()
            .expect("valid cookie"),
    );
    response
}

async fn logout(State(state): State<WebState>, request: Request<Body>) -> Response {
    if let Some(token) = cookie_token(request.headers().get(header::COOKIE)) {
        state.sessions.write().await.remove(token);
    }
    let mut response = Json(serde_json::json!({"ok": true})).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        "maxsi_session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"
            .parse()
            .expect("valid cookie"),
    );
    response
}

async fn set_password(
    State(state): State<WebState>,
    Json(request): Json<PasswordRequest>,
) -> Result<Response, (StatusCode, String)> {
    if request.new_password.len() < 8 {
        return Err((
            StatusCode::BAD_REQUEST,
            "Password baru minimal 8 karakter".into(),
        ));
    }
    let current_hash = state.config.read().await.password_hash.clone();
    if !current_hash.is_empty() {
        let parsed = PasswordHash::new(&current_hash).map_err(server_error)?;
        Argon2::default()
            .verify_password(request.current_password.as_bytes(), &parsed)
            .map_err(|_| (StatusCode::UNAUTHORIZED, "Password lama salah".into()))?;
    }
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(request.new_password.as_bytes(), &salt)
        .map_err(server_error)?
        .to_string();
    let mut config = state.config.write().await;
    config.password_hash = hash;
    config.save(&state.config_path).map_err(server_error)?;
    drop(config);
    state.sessions.write().await.clear();
    Ok(session_response(&state).await)
}

async fn login_page() -> Html<&'static str> {
    Html(LOGIN)
}

async fn auth_status(State(state): State<WebState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({"protected": !state.config.read().await.password_hash.is_empty()}))
}

async fn printers(State(s): State<WebState>) -> Json<Vec<PrinterView>> {
    let config = s.config.read().await.clone();
    let session = bluer::Session::new().await.ok();
    let adapter = if let Some(session) = &session {
        session.default_adapter().await.ok()
    } else {
        None
    };
    let mut result = Vec::new();
    for (index, printer) in config.printers.iter().enumerate() {
        let paired = if matches!(printer.transport.as_str(), "cups" | "network") {
            true
        } else if let (Some(adapter), Ok(address)) =
            (&adapter, printer.mac.parse::<bluer::Address>())
        {
            match adapter.device(address) {
                Ok(device) => device.is_paired().await.unwrap_or(false),
                Err(_) => false,
            }
        } else {
            false
        };
        let role = if config.printer_mode == "backup" {
            if index == 0 { "Utama" } else { "Backup" }
        } else {
            "Port mandiri"
        };
        result.push(PrinterView {
            name: printer.name.clone(),
            mac: printer.mac.clone(),
            tcp_listen: printer.tcp_listen.clone(),
            rfcomm_channel: printer.rfcomm_channel,
            role: role.into(),
            paired,
            transport: printer.transport.clone(),
            cups_queue: printer.cups_queue.clone(),
            tcp_target: printer.tcp_target.clone(),
        });
    }
    Json(result)
}

async fn cups_printers() -> Result<Json<Vec<CupsPrinter>>, (axum::http::StatusCode, String)> {
    let output = tokio::process::Command::new("lpstat")
        .arg("-p")
        .output()
        .await
        .map_err(server_error)?;
    let text = String::from_utf8_lossy(&output.stdout);
    let printers = text
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("printer ")?;
            let (queue, status) = rest.split_once(' ').unwrap_or((rest, ""));
            Some(CupsPrinter {
                queue: queue.into(),
                status: status.trim().into(),
            })
        })
        .collect();
    Ok(Json(printers))
}

async fn select_cups_printer(
    State(s): State<WebState>,
    Json(request): Json<SelectCupsPrinter>,
) -> Result<Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    if request.queue.trim().is_empty() {
        return Err(bad(anyhow::anyhow!("queue CUPS tidak valid")));
    }
    let queues = cups_printers().await?.0;
    if !queues.iter().any(|printer| printer.queue == request.queue) {
        return Err(bad(anyhow::anyhow!("queue CUPS tidak ditemukan")));
    }
    let mut next = s.config.read().await.clone();
    if !next
        .printers
        .iter()
        .any(|printer| printer.transport == "cups" && printer.cups_queue == request.queue)
    {
        let tcp_listen = if next.printer_mode == "backup" {
            next.printers
                .first()
                .map(|printer| printer.tcp_listen.clone())
                .unwrap_or_else(|| next.next_tcp_listen())
        } else {
            next.next_tcp_listen()
        };
        next.printers.push(crate::config::PrinterConfig {
            name: request.queue.clone(),
            mac: String::new(),
            tcp_listen,
            rfcomm_channel: 1,
            transport: "cups".into(),
            cups_queue: request.queue,
            tcp_target: String::new(),
        });
    }
    save_and_activate(&s, next.clone())
        .await
        .map_err(server_error)?;
    Ok(Json(public_config(&next)))
}

async fn select_network_printer(
    State(s): State<WebState>,
    Json(request): Json<SelectNetworkPrinter>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    request
        .target
        .parse::<std::net::SocketAddr>()
        .map_err(|_| {
            bad(anyhow::anyhow!(
                "Alamat tujuan harus berupa IP:port, contoh 192.168.1.50:9100"
            ))
        })?;
    if request.name.trim().is_empty() {
        return Err(bad(anyhow::anyhow!("Nama printer tidak boleh kosong")));
    }
    let mut next = s.config.read().await.clone();
    if !next
        .printers
        .iter()
        .any(|printer| printer.transport == "network" && printer.tcp_target == request.target)
    {
        let tcp_listen = if next.printer_mode == "backup" {
            next.printers
                .first()
                .map(|printer| printer.tcp_listen.clone())
                .unwrap_or_else(|| next.next_tcp_listen())
        } else {
            next.next_tcp_listen()
        };
        next.printers.push(crate::config::PrinterConfig {
            name: request.name,
            mac: String::new(),
            tcp_listen,
            rfcomm_channel: 1,
            transport: "network".into(),
            cups_queue: String::new(),
            tcp_target: request.target,
        });
    }
    save_and_activate(&s, next.clone())
        .await
        .map_err(server_error)?;
    Ok(Json(public_config(&next)))
}

async fn status(State(s): State<WebState>) -> Json<crate::state::StatusView> {
    let mut view = s.status.view().await;
    let config = s.config.read().await.clone();
    view.local_ip = local_ip();
    view.tcp_listen = config.tcp_listen;
    view.web_listen = config.web_listen;
    if config
        .printers
        .first()
        .is_some_and(|printer| matches!(printer.transport.as_str(), "cups" | "network"))
    {
        view.printer_known = true;
        view.printer_paired = true;
    }
    if let Ok(session) = bluer::Session::new().await
        && let Ok(adapter) = session.default_adapter().await
    {
        view.bluetooth_adapter = adapter
            .alias()
            .await
            .unwrap_or_else(|_| adapter.name().to_string());
        view.bluetooth_adapter_mac = adapter
            .address()
            .await
            .map(|address| address.to_string())
            .unwrap_or_default();
        view.bluetooth_powered = adapter.is_powered().await.unwrap_or(false);
        if let Ok(address) = view.printer_mac.parse::<bluer::Address>()
            && let Ok(device) = adapter.device(address)
        {
            view.printer_known = true;
            view.printer_paired = device.is_paired().await.unwrap_or(false);
        }
    }
    Json(view)
}

fn local_ip() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("1.1.1.1:80")?;
            socket.local_addr()
        })
        .map(|address| address.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into())
}
async fn get_config(State(s): State<WebState>) -> Json<serde_json::Value> {
    let config = s.config.read().await;
    Json(public_config(&config))
}

async fn save_config(
    State(s): State<WebState>,
    Json(mut next): Json<Config>,
) -> Result<Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    next.password_hash = s.config.read().await.password_hash.clone();
    next.validate().map_err(bad)?;
    save_and_activate(&s, next.clone()).await.map_err(bad)?;
    Ok(Json(public_config(&next)))
}

fn public_config(config: &Config) -> serde_json::Value {
    let mut value = serde_json::to_value(config).expect("config serializable");
    value
        .as_object_mut()
        .expect("config object")
        .remove("password_hash");
    value
}

async fn scan_bluetooth(
    State(s): State<WebState>,
) -> Result<Json<Vec<BluetoothDevice>>, (axum::http::StatusCode, String)> {
    let _operation = s
        .bluetooth_operation
        .try_lock()
        .map_err(|_| conflict("Bluetooth sedang digunakan"))?;
    let session = bluer::Session::new().await.map_err(server_error)?;
    let adapter = session.default_adapter().await.map_err(server_error)?;
    adapter.set_powered(true).await.map_err(server_error)?;
    adapter
        .set_discovery_filter(DiscoveryFilter {
            transport: DiscoveryTransport::BrEdr,
            ..Default::default()
        })
        .await
        .map_err(server_error)?;
    let events = adapter.discover_devices().await.map_err(server_error)?;
    pin_mut!(events);
    let deadline = tokio::time::sleep(Duration::from_secs(8));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            event = events.next() => {
                match event {
                    Some(AdapterEvent::DeviceAdded(address)) => tracing::debug!(%address, "perangkat Bluetooth ditemukan"),
                    Some(_) => {},
                    None => break,
                }
            }
        }
    }
    let mut found = Vec::new();
    for address in adapter.device_addresses().await.map_err(server_error)? {
        let device = adapter.device(address).map_err(server_error)?;
        let name = match device.name().await.unwrap_or(None) {
            Some(name) if !name.trim().is_empty() => name,
            _ => {
                let alias = device.alias().await.unwrap_or_default();
                if alias_looks_like_address(&alias, address) {
                    "Nama belum tersedia".into()
                } else {
                    alias
                }
            }
        };
        found.push(BluetoothDevice {
            name,
            mac: address.to_string(),
            paired: device.is_paired().await.unwrap_or(false),
            connected: device.is_connected().await.unwrap_or(false),
            rssi: device.rssi().await.unwrap_or(None),
        });
    }
    found.sort_by(|a, b| b.paired.cmp(&a.paired).then_with(|| b.rssi.cmp(&a.rssi)));
    Ok(Json(found))
}

fn alias_looks_like_address(alias: &str, address: bluer::Address) -> bool {
    let normalize = |value: &str| {
        value
            .chars()
            .filter(|c| c.is_ascii_hexdigit())
            .collect::<String>()
            .to_ascii_uppercase()
    };
    normalize(alias) == normalize(&address.to_string())
}

async fn select_printer(
    State(s): State<WebState>,
    Json(request): Json<SelectPrinter>,
) -> Result<Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let _operation = s
        .bluetooth_operation
        .try_lock()
        .map_err(|_| conflict("Bluetooth sedang digunakan"))?;
    let address = request
        .mac
        .parse::<bluer::Address>()
        .map_err(|_| bad(anyhow::anyhow!("MAC printer tidak valid")))?;
    let pin = request.pin.unwrap_or_else(|| "0000".into());
    if pin.is_empty() || pin.len() > 16 {
        return Err(bad(anyhow::anyhow!(
            "PIN harus berisi 1 sampai 16 karakter"
        )));
    }
    let session = bluer::Session::new().await.map_err(server_error)?;
    let pin_for_agent = pin.clone();
    let agent = Agent {
        request_pin_code: Some(Box::new(move |_| {
            let pin = pin_for_agent.clone();
            Box::pin(async move { Ok(pin) })
        })),
        request_confirmation: Some(Box::new(|_| Box::pin(async { Ok(()) }))),
        request_authorization: Some(Box::new(|_| Box::pin(async { Ok(()) }))),
        ..Default::default()
    };
    let _agent = session.register_agent(agent).await.map_err(server_error)?;
    let adapter = session.default_adapter().await.map_err(server_error)?;
    adapter.set_powered(true).await.map_err(server_error)?;
    let device = adapter.device(address).map_err(server_error)?;
    if !device.is_paired().await.map_err(server_error)? {
        tokio::time::timeout(Duration::from_secs(30), device.pair())
            .await
            .map_err(|_| {
                server_error(anyhow::anyhow!(
                    "Pairing timeout; pastikan printer menyala dan dekat"
                ))
            })?
            .map_err(server_error)?;
    }
    device.set_trusted(true).await.map_err(server_error)?;
    let mut next = s.config.read().await.clone();
    let printer_name = match device.name().await.unwrap_or(None) {
        Some(name) if !name.trim().is_empty() => name,
        _ => {
            let alias = device.alias().await.unwrap_or_default();
            if alias_looks_like_address(&alias, address) {
                "Printer Bluetooth".into()
            } else {
                alias
            }
        }
    };
    let mac = address.to_string();
    if let Some(printer) = next
        .printers
        .iter_mut()
        .find(|printer| printer.mac.eq_ignore_ascii_case(&mac))
    {
        printer.name = printer_name.clone();
    } else {
        let tcp_listen = if next.printer_mode == "backup" {
            next.printers
                .first()
                .map(|printer| printer.tcp_listen.clone())
                .unwrap_or_else(|| next.next_tcp_listen())
        } else {
            next.next_tcp_listen()
        };
        next.printers.push(crate::config::PrinterConfig {
            name: printer_name.clone(),
            mac: mac.clone(),
            tcp_listen,
            rfcomm_channel: 1,
            transport: "bluetooth".into(),
            cups_queue: String::new(),
            tcp_target: String::new(),
        });
    }
    if let Some(first) = next.printers.first() {
        next.printer_mac = first.mac.clone();
        next.printer_name = first.name.clone();
        next.tcp_listen = first.tcp_listen.clone();
        next.rfcomm_channel = first.rfcomm_channel;
    }
    save_and_activate(&s, next.clone())
        .await
        .map_err(server_error)?;
    Ok(Json(public_config(&next)))
}

async fn save_and_activate(state: &WebState, next: Config) -> Result<()> {
    next.save(&state.config_path)?;
    *state.config.write().await = next.clone();
    let mut status = state.status.inner.write().await;
    status.printer_mac = next.printer_mac.clone();
    status.printer_name = next.printer_name.clone();
    status.last_result = format!("Printer {} dipilih", next.printer_name);
    drop(status);
    state.status.notify.notify_one();
    Ok(())
}

fn bad(e: anyhow::Error) -> (axum::http::StatusCode, String) {
    (axum::http::StatusCode::BAD_REQUEST, e.to_string())
}
fn conflict(message: &str) -> (axum::http::StatusCode, String) {
    (axum::http::StatusCode::CONFLICT, message.into())
}
fn server_error<E: std::fmt::Display>(e: E) -> (axum::http::StatusCode, String) {
    tracing::warn!(error = %e, "operasi Bluetooth gagal");
    (axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

const DASHBOARD: &str = include_str!("dashboard.html");
const LOGIN: &str = include_str!("login.html");

async fn index() -> Html<String> {
    let _legacy_dashboard = INDEX;
    Html(DASHBOARD.to_string())
}

const INDEX: &str = r#"<!doctype html><html lang=id><head><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1"><title>MAXsi Bluetooth Print Server</title><style>body{font:16px system-ui;background:#07111f;color:#eef5fb;margin:0}.w{max-width:860px;margin:auto;padding:32px}.card{background:#102036;border:1px solid #29405e;border-radius:18px;padding:22px;margin:16px 0}.grid{display:grid;grid-template-columns:1fr 1fr;gap:12px}label{display:block;color:#adc0d4;margin-top:10px}input{width:100%;box-sizing:border-box;padding:11px;border-radius:9px;border:1px solid #38506d;background:#081523;color:white}button{margin:10px 6px 0 0;padding:12px 18px;border:0;border-radius:9px;background:#51d69a;font-weight:800;cursor:pointer}button:disabled{opacity:.5;cursor:wait}.device{display:flex;align-items:center;justify-content:space-between;gap:14px;border-top:1px solid #29405e;padding:12px 0}.device button{margin:0}.muted{color:#adc0d4;font-size:.9em}.ok{color:#51d69a}.bad{color:#ff8f8f}@media(max-width:650px){.grid{grid-template-columns:1fr}.device{align-items:flex-start;flex-direction:column}}</style></head><body><main class=w><h1>MAXsi Bluetooth Print Server</h1><div class=card id=status>Memuat…</div><section class=card><h2>Pilih printer Bluetooth</h2><p>Nyalakan printer, lalu tekan Cari printer. Pencarian berlangsung sekitar 8 detik.</p><label>PIN printer (umumnya 0000 atau 1234)</label><input id=pin value=0000 maxlength=16><button id=scan type=button>Cari printer</button><p id=btmsg></p><div id=devices></div></section><form class=card id=form><h2>Pengaturan lanjutan</h2><div class=grid><div><label>Nama printer</label><input name=printer_name></div><div><label>MAC printer</label><input name=printer_mac placeholder="Dipilih otomatis dari pencarian"></div><div><label>RFCOMM channel</label><input name=rfcomm_channel type=number min=1 max=30></div><div><label>Reconnect (detik)</label><input name=reconnect_seconds type=number min=5></div></div><button>Simpan pengaturan</button><p id=msg></p></form></main><script>const $=s=>document.querySelector(s);const esc=s=>String(s).replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));async function status(){try{let s=await fetch('/api/status').then(r=>r.json());$('#status').innerHTML=`<b class=${s.bluetooth_connected?'ok':'bad'}>Bluetooth ${s.bluetooth_connected?'terhubung':'terputus'}</b><p>Printer: ${esc(s.printer_name||'-')} · ${esc(s.printer_mac||'-')}</p><p>Job aktif: ${esc(s.active_job||'-')} · Menunggu: ${s.pending_jobs}</p><p>Selesai: ${s.completed_jobs} · Gagal: ${s.failed_jobs}</p><p>${esc(s.last_result)}</p>`}catch(e){$('#status').textContent=e}}async function load(){let c=await fetch('/api/config').then(r=>r.json());for(let k of ['printer_name','printer_mac','rfcomm_channel','reconnect_seconds'])$('#form [name='+k+']').value=c[k]}$('#scan').onclick=async()=>{let b=$('#scan');b.disabled=true;$('#btmsg').textContent='Mencari printer…';$('#devices').innerHTML='';try{let r=await fetch('/api/bluetooth/scan',{method:'POST'});if(!r.ok)throw Error(await r.text());let ds=await r.json();$('#btmsg').textContent=ds.length?ds.length+' perangkat ditemukan':'Tidak ada perangkat ditemukan';$('#devices').innerHTML=ds.map(d=>`<div class=device><div><b>${esc(d.name)}</b><div class=muted>${esc(d.mac)} · ${d.paired?'sudah pairing':'belum pairing'}${d.rssi==null?'':' · '+d.rssi+' dBm'}</div></div><button type=button data-mac="${esc(d.mac)}">Pilih & hubungkan</button></div>`).join('');document.querySelectorAll('[data-mac]').forEach(x=>x.onclick=()=>selectPrinter(x.dataset.mac,x))}catch(e){$('#btmsg').textContent=e.message}finally{b.disabled=false}};async function selectPrinter(mac,b){b.disabled=true;$('#btmsg').textContent='Melakukan pairing dan menyimpan printer…';try{let r=await fetch('/api/bluetooth/select',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({mac,pin:$('#pin').value})});if(!r.ok)throw Error(await r.text());await load();await status();$('#btmsg').textContent='Printer berhasil dipilih dan disimpan'}catch(e){$('#btmsg').textContent=e.message}finally{b.disabled=false}}$('#form').onsubmit=async e=>{e.preventDefault();let c=await fetch('/api/config').then(r=>r.json());for(let k of ['printer_name','printer_mac'])c[k]=$('#form [name='+k+']').value;for(let k of ['rfcomm_channel','reconnect_seconds'])c[k]=+$('#form [name='+k+']').value;let r=await fetch('/api/config',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(c)});$('#msg').textContent=r.ok?'Tersimpan':await r.text();if(r.ok)status()};load();status();setInterval(status,3000)</script></body></html>"#;
