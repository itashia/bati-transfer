use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        Html, IntoResponse, Response,
    },
    routing::{get, put},
    Json, Router,
};
use bytes::Bytes;
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    convert::Infallible,
    io,
    path::{Component, Path as FsPath, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{broadcast, watch, Mutex, Semaphore},
    task, time,
};
use uuid::Uuid;

const PHONE_PAGE: &str = include_str!("phone.html");
const MAX_TRANSFER_HISTORY: usize = 100;
const PROGRESS_UPDATE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(120);
const TRANSFER_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
const CLIENT_TIMEOUT_MS: u64 = 15_000;

#[derive(Clone, Serialize)]
pub struct TransferRecord {
    pub id: String,
    pub name: String,
    pub direction: String,
    pub status: String,
    pub completed_bytes: u64,
    pub total_bytes: Option<u64>,
    pub started_at_ms: u64,
    pub error: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct ConnectedClient {
    pub id: String,
    pub kind: String,
    pub browser: String,
    pub last_seen_ms: u64,
}

#[derive(Clone)]
struct ClientState {
    info: ConnectedClient,
    disconnected: bool,
    cancel: watch::Sender<bool>,
}

#[derive(Clone)]
pub struct Service {
    root: Arc<Dir>,
    token: Arc<String>,
    pub transfers: Arc<Mutex<Vec<TransferRecord>>>,
    emit_progress: Arc<dyn Fn() + Send + Sync>,
    last_event_at_ms: Arc<AtomicU64>,
    cancellation: watch::Receiver<bool>,
    progress_events: broadcast::Sender<()>,
    permits: Arc<Semaphore>,
    valid: Arc<AtomicBool>,
    clients: Arc<Mutex<HashMap<String, ClientState>>>,
}

#[derive(Deserialize)]
struct PathQuery {
    path: Option<String>,
}

#[derive(Deserialize)]
struct ClientHeartbeat {
    id: String,
}

#[derive(Serialize)]
struct FileEntry {
    name: String,
    path: String,
    is_dir: bool,
    size: u64,
}

struct DownloadGuard {
    service: Service,
    record: TransferRecord,
}

impl Drop for DownloadGuard {
    fn drop(&mut self) {
        if self.record.status == "transferring" {
            self.record.status = "failed".to_string();
            self.record.error = Some("The phone connection dropped during download.".to_string());
            let service = self.service.clone();
            let record = self.record.clone();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    upsert(&service, &record).await;
                });
            }
        }
    }
}

impl Service {
    pub fn new(
        root_path: PathBuf,
        token: String,
        transfers: Arc<Mutex<Vec<TransferRecord>>>,
        concurrency: usize,
        valid: Arc<AtomicBool>,
        cancellation: watch::Receiver<bool>,
        emit_progress: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        let root = Dir::open_ambient_dir(root_path, ambient_authority())?;
        let concurrency = concurrency.clamp(1, 8);
        let (progress_events, _) = broadcast::channel(16);
        Ok(Self {
            root: Arc::new(root),
            token: Arc::new(token),
            transfers,
            permits: Arc::new(Semaphore::new(concurrency)),
            valid,
            emit_progress,
            last_event_at_ms: Arc::new(AtomicU64::new(0)),
            cancellation,
            progress_events,
            clients: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub async fn connected_clients(&self) -> Vec<ConnectedClient> {
        let cutoff = now_ms().saturating_sub(CLIENT_TIMEOUT_MS);
        let clients = self.clients.lock().await;
        clients
            .values()
            .filter(|client| !client.disconnected && client.info.last_seen_ms >= cutoff)
            .map(|client| client.info.clone())
            .collect()
    }

    pub async fn disconnect_client(&self, id: &str) -> bool {
        let mut clients = self.clients.lock().await;
        let Some(client) = clients.get_mut(id) else {
            return false;
        };
        if client.disconnected {
            return false;
        }
        client.disconnected = true;
        let _ = client.cancel.send(true);
        true
    }
}

pub fn serve(service: Service) -> Router {
    Router::new()
        .route("/assets/fonts/yekan-bakh/{font_name}", get(phone_font))
        .route("/{token}", get(phone_page))
        .route("/{token}/api/list", get(list_directory))
        .route("/{token}/api/client/heartbeat", put(client_heartbeat))
        .route("/{token}/api/upload", put(upload_file))
        .route("/{token}/api/download", get(download_file))
        .route("/{token}/api/preview", get(preview_file))
        .route("/{token}/api/transfers", get(phone_transfers))
        .route("/{token}/api/events", get(phone_events))
        .with_state(service)
}

async fn phone_font(Path((font_name,)): Path<(String,)>) -> Response {
    let bytes: &'static [u8] = match font_name.as_str() {
        "YekanBakh-Thin.ttf" => {
            &include_bytes!("../../assets/fonts/yekan-bakh/YekanBakh-Thin.ttf")[..]
        }
        "YekanBakh-Light.ttf" => {
            &include_bytes!("../../assets/fonts/yekan-bakh/YekanBakh-Light.ttf")[..]
        }
        "YekanBakh-Regular.ttf" => {
            &include_bytes!("../../assets/fonts/yekan-bakh/YekanBakh-Regular.ttf")[..]
        }
        "YekanBakh-Medium.ttf" => {
            &include_bytes!("../../assets/fonts/yekan-bakh/YekanBakh-Medium.ttf")[..]
        }
        "YekanBakh-Bold.ttf" => {
            &include_bytes!("../../assets/fonts/yekan-bakh/YekanBakh-Bold.ttf")[..]
        }
        "YekanBakh-Heavy.ttf" => {
            &include_bytes!("../../assets/fonts/yekan-bakh/YekanBakh-Heavy.ttf")[..]
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let mut response = Response::new(Body::from(bytes));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("font/ttf"));
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    response
}

async fn phone_page(
    Path((token,)): Path<(String,)>,
    State(service): State<Service>,
    headers: HeaderMap,
) -> Response {
    if authorized(&token, &service) {
        if authorize_client(&headers, &service).await.is_err() {
            return (
                StatusCode::GONE,
                "This device has been disconnected by the computer.",
            )
                .into_response();
        }
        let mut response = Html(PHONE_PAGE).into_response();
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn list_directory(
    Path((token,)): Path<(String,)>,
    Query(query): Query<PathQuery>,
    State(service): State<Service>,
    headers: HeaderMap,
) -> Result<Json<Vec<FileEntry>>, (StatusCode, String)> {
    authorize(&token, &service)?;
    authorize_client(&headers, &service).await?;
    let path = query.path.unwrap_or_default();
    let root = service.root.clone();
    let entries = task::spawn_blocking(move || list_directory_blocking(&root, &path))
        .await
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;
    Ok(Json(entries))
}

async fn client_heartbeat(
    Path((token,)): Path<(String,)>,
    State(service): State<Service>,
    headers: HeaderMap,
    Json(payload): Json<ClientHeartbeat>,
) -> Result<StatusCode, (StatusCode, String)> {
    authorize(&token, &service)?;
    if payload.id.len() < 16
        || payload.id.len() > 80
        || !payload
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err((StatusCode::BAD_REQUEST, "Invalid device id.".to_string()));
    }
    if let Some(cookie_id) = client_id_from_headers(&headers) {
        if cookie_id != payload.id {
            return Err((
                StatusCode::BAD_REQUEST,
                "Device identity mismatch.".to_string(),
            ));
        }
    }
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let (kind, browser) = describe_client(user_agent);
    let now = now_ms();
    let mut clients = service.clients.lock().await;
    if let Some(client) = clients.get_mut(&payload.id) {
        if client.disconnected {
            return Err((
                StatusCode::GONE,
                "This device has been disconnected by the computer.".to_string(),
            ));
        }
        client.info.kind = kind;
        client.info.browser = browser;
        client.info.last_seen_ms = now;
    } else {
        let (cancel, _) = watch::channel(false);
        clients.insert(
            payload.id.clone(),
            ClientState {
                info: ConnectedClient {
                    id: payload.id.clone(),
                    kind,
                    browser,
                    last_seen_ms: now,
                },
                disconnected: false,
                cancel,
            },
        );
        return Ok(StatusCode::NO_CONTENT);
    }
    Ok(StatusCode::NO_CONTENT)
}

fn list_directory_blocking(root: &Dir, path: &str) -> Result<Vec<FileEntry>, (StatusCode, String)> {
    let directory =
        open_directory(root, path).map_err(|error| map_io(error, StatusCode::BAD_REQUEST))?;
    let mut entries = Vec::new();
    for result in directory
        .read_dir(".")
        .map_err(|error| map_io(error, StatusCode::INTERNAL_SERVER_ERROR))?
    {
        let entry = result.map_err(|error| map_io(error, StatusCode::INTERNAL_SERVER_ERROR))?;
        let file_type = entry
            .file_type()
            .map_err(|error| map_io(error, StatusCode::INTERNAL_SERVER_ERROR))?;
        if file_type.is_symlink() || (!file_type.is_file() && !file_type.is_dir()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = join_relative(path, &name);
        let size = if file_type.is_file() {
            entry
                .metadata()
                .map(|metadata| metadata.len())
                .unwrap_or_default()
        } else {
            0
        };
        entries.push(FileEntry {
            name,
            path: relative,
            is_dir: file_type.is_dir(),
            size,
        });
    }
    entries.sort_by(|left, right| {
        right
            .is_dir
            .cmp(&left.is_dir)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    Ok(entries)
}

async fn upload_file(
    Path((token,)): Path<(String,)>,
    Query(query): Query<PathQuery>,
    State(service): State<Service>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<TransferRecord>, (StatusCode, String)> {
    authorize(&token, &service)?;
    let mut device_cancellation = authorize_client(&headers, &service).await?;
    let relative = query
        .path
        .ok_or((StatusCode::BAD_REQUEST, "Missing target path.".to_string()))?;
    let components =
        safe_components(&relative).map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    if components.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "Choose a file name.".to_string()));
    }
    let _permit = acquire_permit(&service).await?;
    let root = service.root.clone();
    let (parent, file_name, file) =
        task::spawn_blocking(move || open_upload_target(&root, components))
            .await
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    (
                        StatusCode::CONFLICT,
                        "A file with this name already exists. Choose a different name."
                            .to_string(),
                    )
                } else {
                    map_io(error, StatusCode::CONFLICT)
                }
            })?;
    let mut file = tokio::fs::File::from_std(file);
    let total = headers
        .get(header::CONTENT_LENGTH)
        .or_else(|| headers.get("x-file-size"))
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    let mut record = TransferRecord {
        id: Uuid::new_v4().to_string(),
        name: file_name,
        direction: "upload".to_string(),
        status: "transferring".to_string(),
        completed_bytes: 0,
        total_bytes: total,
        started_at_ms: now_ms(),
        error: None,
    };
    upsert(&service, &record).await;
    let mut last_progress_update = Instant::now();
    let mut stream = body.into_data_stream();
    let mut cancellation = service.cancellation.clone();
    loop {
        let next_chunk = tokio::select! {
            biased;
            _ = wait_for_device_disconnect(&mut device_cancellation) => {
                record.status = "failed".to_string();
                record.error = Some("The computer disconnected this device.".to_string());
                upsert(&service, &record).await;
                drop(file);
                remove_partial_file(&parent, record.name.clone()).await;
                return Err((StatusCode::GONE, "This device has been disconnected by the computer.".to_string()));
            }
            _ = cancellation.changed() => {
                record.status = "failed".to_string();
                record.error = Some("Sharing was stopped.".to_string());
                upsert(&service, &record).await;
                drop(file);
                remove_partial_file(&parent, record.name.clone()).await;
                return Err((StatusCode::SERVICE_UNAVAILABLE, "The sharing session has ended.".to_string()));
            }
            result = time::timeout(TRANSFER_IDLE_TIMEOUT, stream.next()) => match result {
                Ok(chunk) => chunk,
                Err(_) => {
                    record.status = "failed".to_string();
                    record.error = Some("The upload stopped responding.".to_string());
                    upsert(&service, &record).await;
                    drop(file);
                    remove_partial_file(&parent, record.name.clone()).await;
                    return Err((StatusCode::REQUEST_TIMEOUT, "The upload stopped responding. Try again.".to_string()));
                }
            }
        };
        let Some(chunk) = next_chunk else { break };
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(error) => {
                record.status = "failed".to_string();
                record.error = Some(error.to_string());
                upsert(&service, &record).await;
                drop(file);
                remove_partial_file(&parent, record.name.clone()).await;
                return Err((
                    StatusCode::BAD_REQUEST,
                    "The phone connection dropped during upload.".to_string(),
                ));
            }
        };
        if let Err(error) = file.write_all(&chunk).await {
            record.status = "failed".to_string();
            record.error = Some(error.to_string());
            upsert(&service, &record).await;
            drop(file);
            remove_partial_file(&parent, record.name.clone()).await;
            return Err((
                StatusCode::INSUFFICIENT_STORAGE,
                "Could not write this file to the selected folder.".to_string(),
            ));
        }
        record.completed_bytes = record.completed_bytes.saturating_add(chunk.len() as u64);
        if last_progress_update.elapsed() >= PROGRESS_UPDATE_INTERVAL {
            upsert(&service, &record).await;
            last_progress_update = Instant::now();
        }
    }
    if let Err(error) = file.flush().await {
        record.status = "failed".to_string();
        record.error = Some(error.to_string());
        upsert(&service, &record).await;
        drop(file);
        remove_partial_file(&parent, record.name.clone()).await;
        return Err(map_io(error, StatusCode::INSUFFICIENT_STORAGE));
    }
    if total.is_some_and(|size| record.completed_bytes != size) {
        record.status = "failed".to_string();
        record.error = Some("The upload ended before all bytes arrived.".to_string());
        upsert(&service, &record).await;
        drop(file);
        let _ = parent.remove_file(&record.name);
        return Err((
            StatusCode::BAD_REQUEST,
            "The upload stopped before the complete file arrived.".to_string(),
        ));
    }
    record.status = "complete".to_string();
    upsert(&service, &record).await;
    Ok(Json(record))
}

async fn download_file(
    Path((token,)): Path<(String,)>,
    Query(query): Query<PathQuery>,
    State(service): State<Service>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    authorize(&token, &service)?;
    let device_cancellation = authorize_client(&headers, &service).await?;
    let relative = query
        .path
        .ok_or((StatusCode::BAD_REQUEST, "Missing file path.".to_string()))?;
    let components =
        safe_components(&relative).map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    if components.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "Choose a file.".to_string()));
    }
    let permit = acquire_permit(&service).await?;
    let root = service.root.clone();
    let (file_name, file, total) =
        task::spawn_blocking(move || open_download_target(&root, components))
            .await
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .map_err(|error| map_io(error, StatusCode::NOT_FOUND))?;
    let file = tokio::fs::File::from_std(file.into_std());
    let mut record = TransferRecord {
        id: Uuid::new_v4().to_string(),
        name: file_name.clone(),
        direction: "download".to_string(),
        status: "transferring".to_string(),
        completed_bytes: 0,
        total_bytes: Some(total),
        started_at_ms: now_ms(),
        error: None,
    };
    upsert(&service, &record).await;
    let body_service = service.clone();
    let stream = async_stream::stream! {
        let _permit = permit;
        let mut file = file;
        let mut guard = DownloadGuard { service: body_service.clone(), record: record.clone() };
        let mut buffer = vec![0_u8; 128 * 1024];
        let mut last_progress_update = Instant::now();
        let mut cancellation = body_service.cancellation.clone();
        let mut device_cancellation = device_cancellation;
        loop {
            let read_result = tokio::select! {
                biased;
                _ = wait_for_device_disconnect(&mut device_cancellation) => {
                    record.status = "failed".to_string();
                    record.error = Some("The computer disconnected this device.".to_string());
                    guard.record = record.clone();
                    upsert(&body_service, &record).await;
                    yield Err::<Bytes, io::Error>(io::Error::new(io::ErrorKind::Interrupted, "Device disconnected by host."));
                    return;
                }
                _ = cancellation.changed() => {
                    record.status = "failed".to_string();
                    record.error = Some("Sharing was stopped.".to_string());
                    guard.record = record.clone();
                    upsert(&body_service, &record).await;
                    yield Err::<Bytes, io::Error>(io::Error::new(io::ErrorKind::Interrupted, "Sharing session ended."));
                    return;
                }
                result = time::timeout(TRANSFER_IDLE_TIMEOUT, file.read(&mut buffer)) => match result {
                    Ok(result) => result,
                    Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "The download stopped responding.")),
                }
            };
            let read = match read_result {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) => {
                    record.status = "failed".to_string();
                    record.error = Some(error.to_string());
                    guard.record = record.clone();
                    upsert(&body_service, &record).await;
                    yield Err(error);
                    return;
                }
            };
            record.completed_bytes = record.completed_bytes.saturating_add(read as u64);
            guard.record = record.clone();
            if last_progress_update.elapsed() >= PROGRESS_UPDATE_INTERVAL {
                upsert(&body_service, &record).await;
                last_progress_update = Instant::now();
            }
            yield Ok::<Bytes, io::Error>(Bytes::copy_from_slice(&buffer[..read]));
        }
        record.status = "complete".to_string();
        guard.record = record.clone();
        upsert(&body_service, &record).await;
    };
    let encoded_name = encode_header_value(&file_name);
    let content_type = mime_guess::from_path(&file_name)
        .first_or_octet_stream()
        .to_string();
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&content_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&total.to_string()).unwrap_or(HeaderValue::from_static("0")),
    );
    let disposition = format!("attachment; filename=\"download\"; filename*=UTF-8''{encoded_name}");
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn preview_file(
    Path((token,)): Path<(String,)>,
    Query(query): Query<PathQuery>,
    State(service): State<Service>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    authorize(&token, &service)?;
    authorize_client(&headers, &service).await?;
    let relative = query
        .path
        .ok_or((StatusCode::BAD_REQUEST, "Missing file path.".to_string()))?;
    let components =
        safe_components(&relative).map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    if components.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "Choose an image.".to_string()));
    }
    let root = service.root.clone();
    let (file_name, file, total) =
        task::spawn_blocking(move || open_download_target(&root, components))
            .await
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .map_err(|error| map_io(error, StatusCode::NOT_FOUND))?;
    let content_type = mime_guess::from_path(&file_name)
        .first_or_octet_stream()
        .to_string();
    if !matches!(
        content_type.as_str(),
        "image/jpeg"
            | "image/png"
            | "image/gif"
            | "image/webp"
            | "image/avif"
            | "image/bmp"
            | "image/tiff"
    ) {
        return Err((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "This file cannot be previewed.".to_string(),
        ));
    }
    const MAX_PREVIEW_BYTES: u64 = 8 * 1024 * 1024;
    if total > MAX_PREVIEW_BYTES {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            "Image preview is limited to 8 MB.".to_string(),
        ));
    }
    let mut file = tokio::fs::File::from_std(file.into_std());
    let stream = async_stream::stream! {
        let mut buffer = vec![0_u8; 64 * 1024];
        loop {
            match time::timeout(TRANSFER_IDLE_TIMEOUT, file.read(&mut buffer)).await {
                Ok(Ok(0)) => break,
                Ok(Ok(read)) => yield Ok::<Bytes, io::Error>(Bytes::copy_from_slice(&buffer[..read])),
                Ok(Err(error)) => { yield Err(error); break; },
                Err(_) => {
                    yield Err(io::Error::new(io::ErrorKind::TimedOut, "The preview stopped responding."));
                    break;
                }
            }
        }
    };
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&content_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&total.to_string()).unwrap_or(HeaderValue::from_static("0")),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

async fn phone_transfers(
    Path((token,)): Path<(String,)>,
    State(service): State<Service>,
    headers: HeaderMap,
) -> Result<Json<Vec<TransferRecord>>, (StatusCode, String)> {
    authorize(&token, &service)?;
    authorize_client(&headers, &service).await?;
    Ok(Json(service.transfers.lock().await.clone()))
}

async fn phone_events(
    Path((token,)): Path<(String,)>,
    State(service): State<Service>,
    headers: HeaderMap,
) -> Result<Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>>, (StatusCode, String)>
{
    authorize(&token, &service)?;
    let mut device_cancellation = authorize_client(&headers, &service).await?;
    let mut events = service.progress_events.subscribe();
    let mut cancellation = service.cancellation.clone();
    let stream = async_stream::stream! {
        loop {
            tokio::select! {
                result = events.recv() => match result {
                    Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => yield Ok(Event::default().event("transfers-updated")),
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = wait_for_device_disconnect(&mut device_cancellation) => {
                    if device_cancellation.as_ref().is_some_and(|receiver| *receiver.borrow()) {
                        yield Ok(Event::default().event("client-disconnected"));
                    }
                    break;
                },
                _ = cancellation.changed() => break,
            }
        }
    };
    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(std::time::Duration::from_secs(20))
            .text("Bati"),
    ))
}

fn authorize(token: &str, service: &Service) -> Result<(), (StatusCode, String)> {
    if authorized(token, service) {
        Ok(())
    } else {
        Err((StatusCode::NOT_FOUND, "This session has ended.".to_string()))
    }
}

async fn authorize_client(
    headers: &HeaderMap,
    service: &Service,
) -> Result<Option<watch::Receiver<bool>>, (StatusCode, String)> {
    let Some(id) = client_id_from_headers(headers) else {
        return Ok(None);
    };
    let clients = service.clients.lock().await;
    match clients.get(&id) {
        Some(client) if client.disconnected => Err((
            StatusCode::GONE,
            "This device has been disconnected by the computer.".to_string(),
        )),
        Some(client) => Ok(Some(client.cancel.subscribe())),
        None => Ok(None),
    }
}

async fn wait_for_device_disconnect(receiver: &mut Option<watch::Receiver<bool>>) {
    if let Some(receiver) = receiver.as_mut() {
        let _ = receiver.changed().await;
    } else {
        std::future::pending::<()>().await;
    }
}

fn client_id_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find_map(|(name, value)| (name == "bati-client-id").then(|| value.to_string()))
}

fn describe_client(user_agent: &str) -> (String, String) {
    let ua = user_agent.to_ascii_lowercase();
    let kind = if ua.contains("ipad") {
        "ipad"
    } else if ua.contains("iphone") || ua.contains("ipod") {
        "iphone"
    } else if ua.contains("android") && ua.contains("mobile") {
        "android_phone"
    } else if ua.contains("android") {
        "android_tablet"
    } else if ua.contains("windows") {
        "windows_pc"
    } else if ua.contains("macintosh") || ua.contains("mac os") {
        "mac"
    } else if ua.contains("linux") {
        "linux_pc"
    } else {
        "other_device"
    }
    .to_string();
    let browser = if ua.contains("edg/") {
        "Edge"
    } else if ua.contains("firefox/") {
        "Firefox"
    } else if ua.contains("chrome/") || ua.contains("crios/") {
        "Chrome"
    } else if ua.contains("safari/") {
        "Safari"
    } else {
        "Browser"
    }
    .to_string();
    (kind, browser)
}

fn authorized(token: &str, service: &Service) -> bool {
    let matches = token.len() == service.token.len()
        && bool::from(token.as_bytes().ct_eq(service.token.as_bytes()));
    matches && service.valid.load(Ordering::Acquire)
}

async fn acquire_permit(
    service: &Service,
) -> Result<tokio::sync::OwnedSemaphorePermit, (StatusCode, String)> {
    if *service.cancellation.borrow() {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "The sharing session has ended.".to_string(),
        ));
    }
    let mut cancellation = service.cancellation.clone();
    tokio::select! {
        biased;
        _ = cancellation.changed() => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "The sharing session has ended.".to_string(),
        )),
        permit = service.permits.clone().acquire_owned() => permit.map_err(|_| (
            StatusCode::SERVICE_UNAVAILABLE,
            "Transfers are paused.".to_string(),
        )),
    }
}

fn safe_components(path: &str) -> Result<Vec<String>, String> {
    if path.contains('\0') || path.contains(':') || path.starts_with('/') || path.starts_with('\\')
    {
        return Err("The requested path is not allowed.".to_string());
    }
    let mut components = Vec::new();
    for part in path.split(['/', '\\']) {
        if part.is_empty() {
            continue;
        }
        if part == "." || part == ".." || part.chars().any(char::is_control) {
            return Err("The requested path is not allowed.".to_string());
        }
        #[cfg(target_os = "windows")]
        if is_reserved_windows_name(part) {
            return Err("The requested path is not allowed.".to_string());
        }
        components.push(part.to_string());
    }
    if FsPath::new(path)
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err("The requested path is not allowed.".to_string());
    }
    Ok(components)
}

#[cfg(target_os = "windows")]
fn is_reserved_windows_name(value: &str) -> bool {
    let trimmed = value.trim_end_matches(['.', ' ']);
    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    trimmed != value
        || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|number| {
                matches!(number, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
            })
        })
}

fn open_directory(root: &Dir, relative: &str) -> io::Result<Dir> {
    let parts = safe_components(relative)
        .map_err(|_| io::Error::new(io::ErrorKind::PermissionDenied, "invalid path"))?;
    let mut current = root.try_clone()?;
    for part in parts {
        current = current.open_dir(part)?;
    }
    Ok(current)
}

fn open_upload_target(
    root: &Dir,
    components: Vec<String>,
) -> io::Result<(Dir, String, std::fs::File)> {
    let file_name = components.last().cloned().unwrap_or_default();
    let parent_path = components[..components.len() - 1].join("/");
    let parent = open_directory(root, &parent_path)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let file = parent.open_with(&file_name, &options)?.into_std();
    Ok((parent, file_name, file))
}

fn open_download_target(
    root: &Dir,
    components: Vec<String>,
) -> io::Result<(String, cap_std::fs::File, u64)> {
    let file_name = components.last().cloned().unwrap_or_default();
    let parent_path = components[..components.len() - 1].join("/");
    let parent = open_directory(root, &parent_path)?;
    let file = parent.open(&file_name)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Only files can be downloaded.",
        ));
    }
    Ok((file_name, file, metadata.len()))
}

async fn remove_partial_file(parent: &Dir, name: String) {
    let Ok(parent) = parent.try_clone() else {
        return;
    };
    let _ = task::spawn_blocking(move || parent.remove_file(name)).await;
}

fn join_relative(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

fn map_io(error: io::Error, status: StatusCode) -> (StatusCode, String) {
    (status, error.to_string())
}

async fn upsert(service: &Service, record: &TransferRecord) {
    let mut transfers = service.transfers.lock().await;
    let is_new = if let Some(existing) = transfers
        .iter_mut()
        .find(|existing| existing.id == record.id)
    {
        *existing = record.clone();
        false
    } else {
        transfers.push(record.clone());
        true
    };
    if is_new {
        while transfers.len() > MAX_TRANSFER_HISTORY {
            if let Some(index) = transfers
                .iter()
                .position(|item| item.status != "transferring")
            {
                transfers.remove(index);
            } else {
                break;
            }
        }
    }
    drop(transfers);

    let terminal = record.status != "transferring";
    let now = now_ms();
    let previous = service.last_event_at_ms.load(Ordering::Relaxed);
    if terminal {
        service.last_event_at_ms.store(now, Ordering::Relaxed);
        (service.emit_progress)();
    } else {
        let mut observed = previous;
        loop {
            if now.saturating_sub(observed) < 120 {
                break;
            }
            match service.last_event_at_ms.compare_exchange_weak(
                observed,
                now,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    (service.emit_progress)();
                    break;
                }
                Err(actual) => observed = actual,
            }
        }
    }
    let _ = service.progress_events.send(());
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

fn encode_header_value(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tower::ServiceExt;

    struct TestApp {
        router: Router,
        _cancel_transfers: watch::Sender<bool>,
    }

    fn test_directory() -> PathBuf {
        let path = std::env::temp_dir().join(format!("bati-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn test_app(
        directory: &FsPath,
        concurrency: usize,
        transfers: Arc<Mutex<Vec<TransferRecord>>>,
        emitted: Arc<AtomicUsize>,
    ) -> TestApp {
        let (cancel_transfers, cancellation) = watch::channel(false);
        let service = Service::new(
            directory.to_path_buf(),
            "test-token".to_string(),
            transfers,
            concurrency,
            Arc::new(AtomicBool::new(true)),
            cancellation,
            Arc::new(move || {
                emitted.fetch_add(1, Ordering::Relaxed);
            }),
        )
        .unwrap();
        TestApp {
            router: serve(service),
            _cancel_transfers: cancel_transfers,
        }
    }

    async fn dispatch(app: &TestApp, request: axum::http::Request<Body>) -> Response {
        app.router.clone().oneshot(request).await.unwrap()
    }

    fn upload_request(name: &str, body: Body, size: usize) -> axum::http::Request<Body> {
        axum::http::Request::builder()
            .method("PUT")
            .uri(format!("/test-token/api/upload?path={name}"))
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_LENGTH, size)
            .body(body)
            .unwrap()
    }

    #[tokio::test]
    async fn streams_large_upload_and_download_without_changing_bytes() {
        let directory = test_directory();
        let transfers = Arc::new(Mutex::new(Vec::new()));
        let emitted = Arc::new(AtomicUsize::new(0));
        let app = test_app(&directory, 2, transfers.clone(), emitted);
        let payload = vec![0x5a; 16 * 1024 * 1024];
        let uploaded = dispatch(
            &app,
            upload_request("large.bin", Body::from(payload.clone()), payload.len()),
        )
        .await;
        assert_eq!(uploaded.status(), StatusCode::OK);
        assert_eq!(
            std::fs::metadata(directory.join("large.bin"))
                .unwrap()
                .len(),
            payload.len() as u64
        );

        let download_request = axum::http::Request::builder()
            .uri("/test-token/api/download?path=large.bin")
            .body(Body::empty())
            .unwrap();
        let downloaded = dispatch(&app, download_request).await;
        assert_eq!(downloaded.status(), StatusCode::OK);
        let downloaded = axum::body::to_bytes(downloaded.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(downloaded.as_ref(), payload.as_slice());
        assert_eq!(
            transfers
                .lock()
                .await
                .iter()
                .filter(|item| item.status == "complete")
                .count(),
            2
        );

        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn image_previews_are_streamed_and_size_limited() {
        let directory = test_directory();
        let image = b"\x89PNG\r\n\x1a\nsmall-image";
        std::fs::write(directory.join("preview.png"), image).unwrap();
        let oversized = std::fs::File::create(directory.join("oversized.jpg")).unwrap();
        oversized.set_len(8 * 1024 * 1024 + 1).unwrap();
        let app = test_app(
            &directory,
            1,
            Arc::new(Mutex::new(Vec::new())),
            Arc::new(AtomicUsize::new(0)),
        );

        let preview = dispatch(
            &app,
            axum::http::Request::builder()
                .uri("/test-token/api/preview?path=preview.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(preview.status(), StatusCode::OK);
        assert_eq!(preview.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(
            axum::body::to_bytes(preview.into_body(), 1024)
                .await
                .unwrap()
                .as_ref(),
            image
        );

        let rejected = dispatch(
            &app,
            axum::http::Request::builder()
                .uri("/test-token/api/preview?path=oversized.jpg")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(rejected.status(), StatusCode::PAYLOAD_TOO_LARGE);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn concurrent_uploads_complete_and_history_stays_bounded() {
        let directory = test_directory();
        let transfers = Arc::new(Mutex::new(Vec::new()));
        let emitted = Arc::new(AtomicUsize::new(0));
        let app = test_app(&directory, 2, transfers.clone(), emitted);
        let left = vec![1; 2 * 1024 * 1024];
        let right = vec![2; 2 * 1024 * 1024];
        let (left_result, right_result) = tokio::join!(
            dispatch(
                &app,
                upload_request("left.bin", Body::from(left.clone()), left.len()),
            ),
            dispatch(
                &app,
                upload_request("right.bin", Body::from(right.clone()), right.len()),
            ),
        );
        assert_eq!(left_result.status(), StatusCode::OK);
        assert_eq!(right_result.status(), StatusCode::OK);
        assert_eq!(
            std::fs::metadata(directory.join("left.bin")).unwrap().len(),
            left.len() as u64
        );
        assert_eq!(
            std::fs::metadata(directory.join("right.bin"))
                .unwrap()
                .len(),
            right.len() as u64
        );

        let (_cancel_transfers, cancellation) = watch::channel(false);
        let service = Service::new(
            directory.clone(),
            "test-token".to_string(),
            transfers.clone(),
            2,
            Arc::new(AtomicBool::new(true)),
            cancellation,
            Arc::new(|| {}),
        )
        .unwrap();
        for index in 0..110 {
            upsert(
                &service,
                &TransferRecord {
                    id: format!("finished-{index}"),
                    name: format!("finished-{index}.bin"),
                    direction: "upload".to_string(),
                    status: "complete".to_string(),
                    completed_bytes: 1,
                    total_bytes: Some(1),
                    started_at_ms: 0,
                    error: None,
                },
            )
            .await;
        }
        let records = transfers.lock().await;
        assert_eq!(records.len(), MAX_TRANSFER_HISTORY);
        assert!(!records.iter().any(|item| item.status == "transferring"));

        drop(records);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn disconnected_upload_is_removed_and_progress_notifications_are_throttled() {
        let directory = test_directory();
        let transfers = Arc::new(Mutex::new(Vec::new()));
        let emitted = Arc::new(AtomicUsize::new(0));
        let app = test_app(&directory, 1, transfers.clone(), emitted.clone());
        let broken_body = Body::from_stream(futures_util::stream::iter([
            Ok::<_, io::Error>(Bytes::from_static(b"partial")),
            Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "client disconnected",
            )),
        ]));
        let interrupted =
            dispatch(&app, upload_request("partial.bin", broken_body, 1_000_000)).await;
        assert_eq!(interrupted.status(), StatusCode::BAD_REQUEST);
        assert!(transfers
            .lock()
            .await
            .iter()
            .any(|item| item.status == "failed"));
        assert!(!directory.join("partial.bin").exists());

        let (_cancel_transfers, cancellation) = watch::channel(false);
        let service = Service::new(
            directory.clone(),
            "test-token".to_string(),
            transfers,
            1,
            Arc::new(AtomicBool::new(true)),
            cancellation,
            Arc::new({
                let emitted = emitted.clone();
                move || {
                    emitted.fetch_add(1, Ordering::Relaxed);
                }
            }),
        )
        .unwrap();
        let progress = TransferRecord {
            id: "progress".to_string(),
            name: "large.bin".to_string(),
            direction: "upload".to_string(),
            status: "transferring".to_string(),
            completed_bytes: 0,
            total_bytes: Some(1000),
            started_at_ms: 0,
            error: None,
        };
        for bytes in 1..=1000 {
            let mut record = progress.clone();
            record.completed_bytes = bytes;
            upsert(&service, &record).await;
        }
        assert!(emitted.load(Ordering::Relaxed) < 10);

        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn stopping_session_cancels_an_active_upload_and_removes_partial_file() {
        let directory = test_directory();
        let transfers = Arc::new(Mutex::new(Vec::new()));
        let (cancel, cancellation) = watch::channel(false);
        let service = Service::new(
            directory.clone(),
            "test-token".to_string(),
            transfers.clone(),
            1,
            Arc::new(AtomicBool::new(true)),
            cancellation,
            Arc::new(|| {}),
        )
        .unwrap();
        let app = TestApp {
            router: serve(service),
            _cancel_transfers: cancel.clone(),
        };
        let body = Body::from_stream(
            futures_util::stream::iter([Ok::<_, io::Error>(Bytes::from_static(b"partial"))])
                .chain(futures_util::stream::pending()),
        );
        let request = upload_request("cancelled.bin", body, 1_000_000);
        let request_task = tokio::spawn(async move { dispatch(&app, request).await });

        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if !transfers.lock().await.is_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the upload should begin");
        cancel.send(true).unwrap();
        let response = tokio::time::timeout(std::time::Duration::from_secs(3), request_task)
            .await
            .expect("the upload should cancel promptly")
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(!directory.join("cancelled.bin").exists());
        assert_eq!(transfers.lock().await[0].status, "failed");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn phone_activity_uses_server_sent_events() {
        let directory = test_directory();
        let transfers = Arc::new(Mutex::new(Vec::new()));
        let (cancel, cancellation) = watch::channel(false);
        let service = Service::new(
            directory.clone(),
            "test-token".to_string(),
            transfers,
            1,
            Arc::new(AtomicBool::new(true)),
            cancellation,
            Arc::new(|| {}),
        )
        .unwrap();
        let app = TestApp {
            router: serve(service.clone()),
            _cancel_transfers: cancel.clone(),
        };
        let request = axum::http::Request::builder()
            .uri("/test-token/api/events")
            .body(Body::empty())
            .unwrap();
        let response = dispatch(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream"));
        let mut events = response.into_body().into_data_stream();
        service.progress_events.send(()).unwrap();
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), events.next())
            .await
            .expect("the activity event should arrive")
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&event).contains("event: transfers-updated"));
        cancel.send(true).unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }
}
