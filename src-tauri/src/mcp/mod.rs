mod service;
mod types;

use std::{io::ErrorKind, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use axum::{
    body::{to_bytes, Body},
    extract::{Request, State},
    http::{header::ORIGIN, HeaderMap, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use tauri::{AppHandle, Manager};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

use service::DevdrivrMcpService;
pub use types::{McpSettings, McpStatus};

type SharedSettings = Arc<RwLock<McpSettings>>;

/// Largest MCP request body accepted. Every tool argument fits well inside it.
const MAX_REQUEST_BODY_BYTES: usize = 64 * 1024 * 1024;
/// Lowest port the server binds. Ports below this need privileges on Unix.
const MIN_MCP_PORT: u16 = 1024;
/// Shortest API key accepted. `mcp_rotate_key` produces 64 hex characters.
const MIN_API_KEY_LENGTH: usize = 32;

pub struct McpManager {
    running: Mutex<Option<RunningMcp>>,
}

impl Default for McpManager {
    fn default() -> Self {
        Self {
            running: Mutex::new(None),
        }
    }
}

struct RunningMcp {
    settings: SharedSettings,
    status: McpStatus,
    cancellation: CancellationToken,
    handle: tokio::task::JoinHandle<()>,
    last_error: Arc<RwLock<Option<String>>>,
}

fn status_for(settings: &McpSettings, running: bool, last_error: Option<String>) -> McpStatus {
    McpStatus {
        running,
        host: settings.host.clone(),
        port: settings.port,
        url: format!("http://{}:{}/mcp", settings.host, settings.port),
        last_error,
    }
}

fn devdrivr_db_path(app: &AppHandle) -> Result<PathBuf, String> {
    let app_config_dir = app
        .path()
        .app_config_dir()
        .map_err(|err| format!("Failed to resolve app config directory: {err}"))?;
    std::fs::create_dir_all(&app_config_dir)
        .map_err(|err| format!("Failed to create app config directory: {err}"))?;
    // Legacy filename kept deliberately so existing installations retain their local data.
    Ok(app_config_dir.join("cockpit.db"))
}

async fn shutdown_running(running: RunningMcp) {
    running.cancellation.cancel();
    let abort_handle = running.handle.abort_handle();
    if tokio::time::timeout(Duration::from_millis(750), running.handle)
        .await
        .is_err()
    {
        abort_handle.abort();
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            let (scheme, token) = value.split_once(' ')?;
            scheme.eq_ignore_ascii_case("bearer").then_some(token)
        })
        .map(str::trim)
        .filter(|token| !token.is_empty())
}

fn secure_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut diff = left.len() ^ right.len();
    let max_len = left.len().max(right.len());

    for i in 0..max_len {
        let left_byte = left.get(i).copied().unwrap_or(0);
        let right_byte = right.get(i).copied().unwrap_or(0);
        diff |= (left_byte ^ right_byte) as usize;
    }

    diff == 0
}

fn bearer_is_authorized(headers: &HeaderMap, expected: &str) -> bool {
    extract_bearer_token(headers).is_some_and(|token| secure_eq(token, expected))
}

async fn shared_bearer_is_authorized(settings: &SharedSettings, headers: &HeaderMap) -> bool {
    let expected = settings.read().await.api_key.clone();
    bearer_is_authorized(headers, &expected)
}

async fn auth_middleware(
    State(settings): State<SharedSettings>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let mut origins = headers.get_all(ORIGIN).iter();
    if let Some(origin) = origins.next() {
        let port = settings.read().await.port;
        let allowed = [
            format!("http://127.0.0.1:{port}"),
            format!("http://localhost:{port}"),
        ];
        if origins.next().is_some() || !allowed.iter().any(|expected| origin == expected.as_str()) {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    if shared_bearer_is_authorized(&settings, &headers).await {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn health() -> &'static str {
    "OK"
}

async fn bind_listener_with_retries(
    addr: SocketAddr,
) -> Result<tokio::net::TcpListener, std::io::Error> {
    let mut last_error = None;
    for _ in 0..10 {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => return Ok(listener),
            Err(err) if err.kind() == ErrorKind::AddrInUse => {
                last_error = Some(err);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_error.expect("address-in-use retry loop must store an error"))
}

async fn start_server(
    app: AppHandle,
    manager: &McpManager,
    settings: McpSettings,
) -> Result<McpStatus, String> {
    validate_server_settings(&settings)?;

    let running_to_shutdown = {
        let mut guard = manager.running.lock().await;
        if guard
            .as_ref()
            .is_some_and(|running| running.handle.is_finished())
        {
            *guard = None;
        }
        if let Some(running) = guard.as_mut() {
            if running.status.host == settings.host && running.status.port == settings.port {
                *running.settings.write().await = settings.clone();
                running.status =
                    status_for(&settings, true, running.last_error.read().await.clone());
                return Ok(running.status.clone());
            }
        }
        guard.take()
    };
    if let Some(running) = running_to_shutdown {
        shutdown_running(running).await;
    }

    let db_path = devdrivr_db_path(&app)?;
    let connect_options = SqliteConnectOptions::new()
        .filename(db_path)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5))
        .create_if_missing(false);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(connect_options)
        .await
        .map_err(|err| format!("Failed to connect MCP to devdrivr database: {err}"))?;

    let addr: SocketAddr = format!("{}:{}", settings.host, settings.port)
        .parse()
        .map_err(|err| format!("Invalid MCP bind address: {err}"))?;
    let listener = bind_listener_with_retries(addr)
        .await
        .map_err(|err| format!("Failed to bind MCP server on {addr}: {err}"))?;

    let shared_settings = Arc::new(RwLock::new(settings.clone()));
    let cancellation = CancellationToken::new();
    let last_error = Arc::new(RwLock::new(None));
    let service_settings = shared_settings.clone();
    let service_app = app.clone();
    let router = build_mcp_router(
        shared_settings.clone(),
        cancellation.child_token(),
        move || {
            Ok(DevdrivrMcpService::new(
                pool.clone(),
                service_settings.clone(),
                service_app.clone(),
            ))
        },
    );

    let shutdown = cancellation.clone();
    let error_slot = last_error.clone();
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                shutdown.cancelled().await;
            })
            .await
        {
            *error_slot.write().await = Some(err.to_string());
        }
    });

    let status = status_for(&settings, true, None);
    let running_to_shutdown = {
        let mut guard = manager.running.lock().await;
        guard.replace(RunningMcp {
            settings: shared_settings,
            status: status.clone(),
            cancellation,
            handle,
            last_error,
        })
    };
    if let Some(running) = running_to_shutdown {
        shutdown_running(running).await;
    }
    Ok(status)
}

fn build_mcp_router(
    settings: SharedSettings,
    cancellation: CancellationToken,
    service_factory: impl Fn() -> std::io::Result<DevdrivrMcpService> + Send + Sync + 'static,
) -> Router {
    let mcp_service = StreamableHttpService::new(
        service_factory,
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default().with_cancellation_token(cancellation),
    );
    Router::new()
        .route("/health", get(health))
        .nest_service("/mcp", mcp_service)
        .layer(middleware::from_fn(limit_mcp_body))
        .layer(middleware::from_fn_with_state(settings, auth_middleware))
}

/// Bounds the MCP request body before it is buffered. rmcp collects the raw body itself instead
/// of using an Axum extractor, so `DefaultBodyLimit` does not apply to it.
async fn limit_mcp_body(request: Request, next: Next) -> Response {
    if request.method() != Method::POST {
        return next.run(request).await;
    }
    let (parts, body) = request.into_parts();
    match to_bytes(body, MAX_REQUEST_BODY_BYTES).await {
        Ok(bytes) => {
            next.run(Request::from_parts(parts, Body::from(bytes)))
                .await
        }
        Err(_) => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "MCP request body exceeds 64 MiB",
        )
            .into_response(),
    }
}

/// WARNING: the only gate on the bind address and the key. The settings UI checks the same
/// rules, but a settings file edited by hand reaches this function without passing through it.
fn validate_server_settings(settings: &McpSettings) -> Result<(), String> {
    if settings.host != "127.0.0.1" {
        return Err("MCP server only supports 127.0.0.1 for the MVP".to_string());
    }
    if settings.port < MIN_MCP_PORT {
        return Err(format!("MCP port must be between {MIN_MCP_PORT} and 65535"));
    }
    let api_key = settings.api_key.trim();
    if api_key.is_empty() {
        return Err("MCP API key is required".to_string());
    }
    if api_key.len() < MIN_API_KEY_LENGTH {
        return Err(format!(
            "MCP API key must be at least {MIN_API_KEY_LENGTH} characters. Rotate the key in Settings > MCP."
        ));
    }
    Ok(())
}

#[tauri::command]
pub async fn mcp_start(
    app: AppHandle,
    manager: tauri::State<'_, McpManager>,
    settings: McpSettings,
) -> Result<McpStatus, String> {
    start_server(app, &manager, settings).await
}

#[tauri::command]
pub async fn mcp_stop(
    manager: tauri::State<'_, McpManager>,
    settings: McpSettings,
) -> Result<McpStatus, String> {
    let running_to_shutdown = {
        let mut guard = manager.running.lock().await;
        guard.take()
    };
    if let Some(running) = running_to_shutdown {
        shutdown_running(running).await;
    }
    Ok(status_for(&settings, false, None))
}

#[tauri::command]
pub async fn mcp_restart(
    app: AppHandle,
    manager: tauri::State<'_, McpManager>,
    settings: McpSettings,
) -> Result<McpStatus, String> {
    let running_to_shutdown = {
        let mut guard = manager.running.lock().await;
        guard.take()
    };
    if let Some(running) = running_to_shutdown {
        shutdown_running(running).await;
    }
    start_server(app, &manager, settings).await
}

#[tauri::command]
pub async fn mcp_apply_settings(
    app: AppHandle,
    manager: tauri::State<'_, McpManager>,
    settings: McpSettings,
) -> Result<McpStatus, String> {
    if settings.enabled {
        start_server(app, &manager, settings).await
    } else {
        mcp_stop(manager, settings).await
    }
}

#[tauri::command]
pub async fn mcp_status(
    manager: tauri::State<'_, McpManager>,
    settings: McpSettings,
) -> Result<McpStatus, String> {
    let mut guard = manager.running.lock().await;
    if guard
        .as_ref()
        .is_some_and(|running| running.handle.is_finished())
    {
        if let Some(running) = guard.take() {
            let current = running.settings.read().await.clone();
            let last_error = running
                .last_error
                .read()
                .await
                .clone()
                .or_else(|| Some("MCP server stopped unexpectedly".to_string()));
            return Ok(status_for(&current, false, last_error));
        }
    }
    if let Some(running) = guard.as_ref() {
        let last_error = running.last_error.read().await.clone();
        let current = running.settings.read().await.clone();
        return Ok(status_for(&current, true, last_error));
    }
    Ok(status_for(&settings, false, None))
}

#[tauri::command]
pub fn mcp_rotate_key() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header::AUTHORIZATION;
    use types::{McpPermissions, ResourcePermissions};

    fn read_only_permissions() -> ResourcePermissions {
        ResourcePermissions {
            read: true,
            create: false,
            update: false,
            delete: false,
        }
    }

    fn test_settings() -> McpSettings {
        McpSettings {
            enabled: false,
            host: "127.0.0.1".to_string(),
            port: 17347,
            api_key: "current-key".to_string(),
            permissions: McpPermissions {
                notes: read_only_permissions(),
                snippets: read_only_permissions(),
                prompt_templates: read_only_permissions(),
                api_requests: read_only_permissions(),
            },
            api_requests_expose_secrets: false,
        }
    }

    #[test]
    fn extracts_bearer_token_case_insensitively() {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, "bearer test-token".parse().unwrap());

        assert_eq!(extract_bearer_token(&headers), Some("test-token"));
    }

    #[test]
    fn rejects_empty_bearer_token() {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, "Bearer   ".parse().unwrap());

        assert_eq!(extract_bearer_token(&headers), None);
    }

    #[test]
    fn bearer_authorization_rejects_missing_malformed_and_wrong_keys() {
        let headers = HeaderMap::new();
        assert!(!bearer_is_authorized(&headers, "current-key"));

        for value in ["Basic current-key", "Bearer wrong-key", "Bearer"] {
            let mut headers = HeaderMap::new();
            headers.insert(AUTHORIZATION, value.parse().unwrap());
            assert!(!bearer_is_authorized(&headers, "current-key"));
        }
    }

    #[tokio::test]
    async fn bearer_authorization_uses_live_shared_settings_after_key_rotation() {
        let settings = Arc::new(RwLock::new(test_settings()));
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, "Bearer current-key".parse().unwrap());
        assert!(shared_bearer_is_authorized(&settings, &headers).await);

        settings.write().await.api_key = "rotated-key".to_string();
        assert!(!shared_bearer_is_authorized(&settings, &headers).await);

        headers.insert(AUTHORIZATION, "Bearer rotated-key".parse().unwrap());
        assert!(shared_bearer_is_authorized(&settings, &headers).await);
    }

    /// The key a rotation produces. Short keys are rejected, so the auth fixture key will not do.
    fn startable_settings() -> McpSettings {
        let mut settings = test_settings();
        settings.api_key = mcp_rotate_key();
        settings
    }

    #[test]
    fn server_settings_require_loopback_and_a_non_empty_key() {
        let settings = startable_settings();
        assert!(validate_server_settings(&settings).is_ok());

        let mut public = settings.clone();
        public.host = "0.0.0.0".to_string();
        assert!(validate_server_settings(&public)
            .expect_err("public bind should be rejected")
            .contains("127.0.0.1"));

        let mut missing_key = settings.clone();
        missing_key.api_key = "   ".to_string();
        assert!(validate_server_settings(&missing_key)
            .expect_err("empty key should be rejected")
            .contains("API key"));
    }

    /// A settings file edited by hand reaches `start_server` without passing the UI checks.
    #[test]
    fn server_settings_reject_a_privileged_port_and_a_short_key() {
        let settings = startable_settings();

        let mut privileged = settings.clone();
        privileged.port = 80;
        assert!(validate_server_settings(&privileged)
            .expect_err("a privileged port should be rejected")
            .contains("port"));

        let mut short_key = settings;
        short_key.api_key = "short".to_string();
        assert!(validate_server_settings(&short_key)
            .expect_err("a short key should be rejected")
            .contains("at least"));
    }

    #[tokio::test]
    async fn listener_smoke_binds_to_ipv4_loopback() {
        let listener = bind_listener_with_retries("127.0.0.1:0".parse().unwrap())
            .await
            .expect("loopback listener should bind");

        let address = listener
            .local_addr()
            .expect("listener should have an address");
        assert!(address.ip().is_loopback());
    }

    #[tokio::test]
    async fn streamable_http_requires_bearer_auth_and_validates_browser_origins() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut settings = startable_settings();
        settings.port = address.port();
        let key = settings.api_key.clone();
        let settings = Arc::new(RwLock::new(settings));
        let service_settings = settings.clone();
        let pool = SqlitePoolOptions::new()
            .connect_lazy("sqlite::memory:")
            .unwrap();
        let cancellation = CancellationToken::new();
        let router = build_mcp_router(settings, cancellation.child_token(), move || {
            Ok(DevdrivrMcpService::new_detached(
                pool.clone(),
                service_settings.clone(),
            ))
        });
        let shutdown = cancellation.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await
                .unwrap();
        });

        let allowed = format!("Origin: http://{address}\r\n");
        let valid_bearer = format!("Authorization: Bearer {key}\r\n");
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"integration-test","version":"1"}}}"#;
        for (headers, expected) in [
            (String::new(), 401),
            ("Authorization: Bearer incorrect\r\n".to_owned(), 401),
            (valid_bearer.clone(), 200),
            (format!("{valid_bearer}{allowed}"), 200),
            (
                format!("{valid_bearer}Origin: https://example.test\r\n"),
                403,
            ),
            (format!("{valid_bearer}{allowed}{allowed}"), 403),
        ] {
            let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
            stream.write_all(format!(
                "POST /mcp HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\n{headers}Content-Length: {}\r\n\r\n{body}",
                body.len()
            ).as_bytes()).await.unwrap();
            let mut status = String::new();
            tokio::time::timeout(
                Duration::from_secs(3),
                BufReader::new(stream).read_line(&mut status),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(
                status
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .parse::<u16>()
                    .unwrap(),
                expected,
                "{status}"
            );
        }

        cancellation.cancel();
        server.await.unwrap();
    }

    #[test]
    fn rotated_keys_are_unique_64_character_hex_values() {
        let first = mcp_rotate_key();
        let second = mcp_rotate_key();

        assert_eq!(first.len(), 64);
        assert!(first.chars().all(|character| character.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }
}
