mod server;

use rand::{rng, RngCore};
use serde::Serialize;
use server::{serve, TransferRecord};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};
use tokio::{
    net::TcpListener,
    sync::{oneshot, watch, Mutex},
    task,
};

const DEFAULT_TRANSFER_WORKERS: usize = 2;

struct RunningServer {
    info: ServerInfo,
    shutdown: oneshot::Sender<()>,
    cancel_transfers: watch::Sender<bool>,
    valid: Arc<AtomicBool>,
    service: server::Service,
}

#[derive(Default)]
struct AppState {
    server: Mutex<Option<RunningServer>>,
    transfers: Arc<Mutex<Vec<TransferRecord>>>,
}

#[derive(Clone, Serialize)]
struct ServerInfo {
    url: String,
    local_ip: String,
    port: u16,
    folder: String,
}

#[derive(Serialize)]
struct FolderChoice {
    path: String,
}

#[tauri::command]
async fn choose_folder(app: AppHandle) -> Result<Option<FolderChoice>, String> {
    #[cfg(target_os = "android")]
    {
        let folder = app
            .path()
            .app_data_dir()
            .map_err(|error| format!("Could not locate Bati's private storage: {error}"))?;
        let path = task::spawn_blocking(move || {
            std::fs::create_dir_all(&folder).map(|()| folder.to_string_lossy().into_owned())
        })
        .await
        .map_err(|error| format!("Could not prepare Bati's private storage: {error}"))?
        .map_err(|error| format!("Could not prepare Bati's private storage: {error}"))?;
        return Ok(Some(FolderChoice { path }));
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        let path = task::spawn_blocking(select_folder)
            .await
            .map_err(|error| format!("The folder picker could not finish: {error}"))??;
        Ok(path.map(|path| FolderChoice { path }))
    }
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::process::Command;

#[cfg(target_os = "linux")]
fn select_folder() -> Result<Option<String>, String> {
    let output = match Command::new("zenity")
        .args([
            "--file-selection",
            "--directory",
            "--title=Choose a folder to share",
        ])
        .output()
    {
        Ok(output) => output,
        Err(_) => Command::new("kdialog")
            .args(["--getexistingdirectory", ".", "Choose a folder to share"])
            .output()
            .map_err(|error| {
                format!("A folder picker is unavailable. Install zenity or kdialog: {error}")
            })?,
    };
    if !output.status.success() {
        return Ok(None);
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok((!value.is_empty()).then_some(value))
}

#[cfg(target_os = "macos")]
fn select_folder() -> Result<Option<String>, String> {
    let output = Command::new("osascript")
        .args(["-e", "POSIX path of (choose folder)"])
        .output()
        .map_err(|error| format!("Could not open the folder picker: {error}"))?;
    if !output.status.success() {
        return Ok(None);
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok((!value.is_empty()).then_some(value))
}

#[cfg(target_os = "windows")]
fn select_folder() -> Result<Option<String>, String> {
    let script = "Add-Type -AssemblyName System.Windows.Forms; $dialog = New-Object System.Windows.Forms.FolderBrowserDialog; $dialog.Description = 'Choose a folder to share'; if ($dialog.ShowDialog() -eq 'OK') { $dialog.SelectedPath }";
    let output = Command::new("powershell")
        .args(["-NoProfile", "-STA", "-Command", script])
        .output()
        .map_err(|error| format!("Could not open the folder picker: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok((!value.is_empty()).then_some(value))
}

#[tauri::command]
async fn start_server(
    folder: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<ServerInfo, String> {
    if state.server.lock().await.is_some() {
        return Err("The local server is already running.".to_string());
    }
    let selected = PathBuf::from(folder);
    let root_path = tokio::fs::canonicalize(&selected)
        .await
        .map_err(|error| format!("Cannot open the selected folder: {error}"))?;
    let metadata = tokio::fs::metadata(&root_path)
        .await
        .map_err(|error| error.to_string())?;
    if !metadata.is_dir() {
        return Err("Choose a folder to share.".to_string());
    }
    let local_ip = task::spawn_blocking(find_private_interface).await.map_err(|error| error.to_string())?.ok_or_else(|| "No private IPv4 network interface was found. Connect this computer and phone to the same Wi-Fi or hotspot and try again.".to_string())?;
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(local_ip), 0))
        .await
        .map_err(|error| format!("Could not start the local server: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .port();
    let mut raw = [0_u8; 32];
    rng().fill_bytes(&mut raw);
    let token = raw
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let count = DEFAULT_TRANSFER_WORKERS;
    let info = ServerInfo {
        url: format!("http://{local_ip}:{port}/{token}"),
        local_ip: local_ip.to_string(),
        port,
        folder: root_path.to_string_lossy().into_owned(),
    };
    let valid = Arc::new(AtomicBool::new(true));
    let (cancel_transfers, transfer_cancellation) = watch::channel(false);
    let transfers = state.transfers.clone();
    let service_valid = valid.clone();
    let emit_app = app.clone();
    let service = task::spawn_blocking(move || {
        server::Service::new(
            root_path,
            token,
            transfers,
            count,
            service_valid,
            transfer_cancellation,
            Arc::new(move || {
                let _ = emit_app.emit("transfers-updated", ());
            }),
        )
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| format!("Cannot share the selected folder: {error}"))?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let mut server = state.server.lock().await;
    if server.is_some() {
        return Err("The local server is already running.".to_string());
    }
    state.transfers.lock().await.clear();
    *server = Some(RunningServer {
        info: info.clone(),
        shutdown: shutdown_tx,
        cancel_transfers,
        valid,
        service: service.clone(),
    });
    drop(server);
    tauri::async_runtime::spawn(async move {
        let application = serve(service);
        let _ = axum::serve(listener, application)
            .with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            })
            .await;
    });
    Ok(info)
}

#[tauri::command]
async fn stop_server(state: State<'_, AppState>) -> Result<(), String> {
    stop_server_inner(state.inner()).await;
    Ok(())
}

#[tauri::command]
async fn get_server(state: State<'_, AppState>) -> Result<Option<ServerInfo>, String> {
    Ok(state
        .server
        .lock()
        .await
        .as_ref()
        .map(|running| running.info.clone()))
}

#[tauri::command]
async fn get_transfers(state: State<'_, AppState>) -> Result<Vec<TransferRecord>, String> {
    Ok(state.transfers.lock().await.clone())
}

#[tauri::command]
async fn get_connected_clients(
    state: State<'_, AppState>,
) -> Result<Vec<server::ConnectedClient>, String> {
    let service = state
        .server
        .lock()
        .await
        .as_ref()
        .map(|running| running.service.clone());
    match service {
        Some(service) => Ok(service.connected_clients().await),
        None => Ok(Vec::new()),
    }
}

#[tauri::command]
async fn disconnect_client(client_id: String, state: State<'_, AppState>) -> Result<(), String> {
    let service = state
        .server
        .lock()
        .await
        .as_ref()
        .map(|running| running.service.clone())
        .ok_or_else(|| "No sharing session is active.".to_string())?;
    if service.disconnect_client(&client_id).await {
        Ok(())
    } else {
        Err("This device is no longer connected.".to_string())
    }
}

async fn stop_server_inner(state: &AppState) {
    if let Some(running) = state.server.lock().await.take() {
        running.valid.store(false, Ordering::Release);
        let _ = running.cancel_transfers.send(true);
        let _ = running.shutdown.send(());
    }
}

fn find_private_interface() -> Option<Ipv4Addr> {
    // UDP connect performs a local route lookup without sending a packet or spawning
    // platform shell commands (which could block startup on Windows and Linux).
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 80)).ok()?;
    let address = match socket.local_addr().ok()?.ip() {
        IpAddr::V4(address) => address,
        IpAddr::V6(_) => return None,
    };
    (address.is_private() || address.is_link_local() || is_shared_space(address)).then_some(address)
}

fn is_shared_space(address: Ipv4Addr) -> bool {
    let octets = address.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            choose_folder,
            start_server,
            stop_server,
            get_server,
            get_transfers,
            get_connected_clients,
            disconnect_client
        ])
        .build(tauri::generate_context!())
        .expect("error while building Bati")
        .run(|app, event| {
            if matches!(event, RunEvent::Exit) {
                let state = app.state::<AppState>();
                tauri::async_runtime::block_on(stop_server_inner(state.inner()));
            }
        });
}
