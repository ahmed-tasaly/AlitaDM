//! Lightweight local HTTP/1.1 bridge server for browser extensions.

use crate::manager::{DownloadManager, EnqueueHttpRequest, EnqueueVideoRequest};
use anyhow::Result;
use serde::Serialize;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

#[derive(Serialize)]
struct HealthResp<'a> {
    app: &'a str,
    version: &'a str,
    status: &'a str,
}

#[derive(Serialize)]
struct QueuedResp<'a> {
    id: u64,
    status: &'a str,
}

#[derive(Serialize)]
struct ErrorResp<'a> {
    error: &'a str,
}

/// Bind and run the bridge server on `127.0.0.1:<port>`.
pub async fn serve(mgr: Arc<DownloadManager>, port: u16) -> Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = TcpListener::bind(addr).await?;
    tracing::info!("AlitaDM bridge listening on http://{addr}");
    serve_listener(mgr, listener).await
}

pub async fn serve_listener(mgr: Arc<DownloadManager>, listener: TcpListener) -> Result<()> {
    loop {
        let (stream, _) = listener.accept().await?;
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            if let Err(e) = handle_conn(mgr, stream).await {
                tracing::debug!("bridge connection error: {e:#}");
            }
        });
    }
}

async fn handle_conn(mgr: Arc<DownloadManager>, stream: TcpStream) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).await? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");

    let mut content_length: usize = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("Content-Length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }

    // Cap body at 1 MiB to avoid unbounded memory allocation.
    let mut body = vec![0u8; content_length.min(1024 * 1024)];
    if !body.is_empty() {
        reader.read_exact(&mut body).await?;
    }

    let (status, payload) = route(&mgr, method, path, &body);
    let response = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\n\
         Access-Control-Allow-Headers: Content-Type\r\n\
         Connection: close\r\n\r\n",
        payload.len()
    );
    write_half.write_all(response.as_bytes()).await?;
    write_half.write_all(payload.as_bytes()).await?;
    write_half.shutdown().await?;
    Ok(())
}

fn route(
    mgr: &Arc<DownloadManager>,
    method: &str,
    path: &str,
    body: &[u8],
) -> (&'static str, String) {
    let path = path.split('?').next().unwrap_or(path);
    match (method, path) {
        ("OPTIONS", _) => ("204 No Content", String::new()),
        ("GET", "/health") => (
            "200 OK",
            serde_json::to_string(&HealthResp {
                app: "AlitaDM",
                version: env!("CARGO_PKG_VERSION"),
                status: "ok",
            })
            .unwrap(),
        ),
        ("GET", "/api/downloads") => {
            let list = mgr.snapshot();
            ("200 OK", serde_json::to_string(&list).unwrap())
        }
        ("POST", "/api/download") => match serde_json::from_slice::<EnqueueHttpRequest>(body) {
            Ok(req) if !req.url.trim().is_empty() => {
                let id = mgr.enqueue_http(req);
                (
                    "202 Accepted",
                    serde_json::to_string(&QueuedResp {
                        id,
                        status: "queued",
                    })
                    .unwrap(),
                )
            }
            Ok(_) => (
                "400 Bad Request",
                serde_json::to_string(&ErrorResp {
                    error: "url is required",
                })
                .unwrap(),
            ),
            Err(e) => (
                "400 Bad Request",
                serde_json::to_string(&ErrorResp {
                    error: &e.to_string(),
                })
                .unwrap(),
            ),
        },
        ("POST", "/api/video") => match serde_json::from_slice::<EnqueueVideoRequest>(body) {
            Ok(req) if !req.url.trim().is_empty() => {
                let id = mgr.enqueue_video(req);
                (
                    "202 Accepted",
                    serde_json::to_string(&QueuedResp {
                        id,
                        status: "queued",
                    })
                    .unwrap(),
                )
            }
            Ok(_) => (
                "400 Bad Request",
                serde_json::to_string(&ErrorResp {
                    error: "url is required",
                })
                .unwrap(),
            ),
            Err(e) => (
                "400 Bad Request",
                serde_json::to_string(&ErrorResp {
                    error: &e.to_string(),
                })
                .unwrap(),
            ),
        },
        ("POST", p) if p.starts_with("/api/downloads/") && p.ends_with("/pause") => {
            let id = p
                .trim_start_matches("/api/downloads/")
                .trim_end_matches("/pause")
                .parse::<u64>();
            match id {
                Ok(id) if mgr.pause(id) => ("200 OK", r#"{"status":"paused"}"#.into()),
                _ => (
                    "404 Not Found",
                    serde_json::to_string(&ErrorResp {
                        error: "download not found",
                    })
                    .unwrap(),
                ),
            }
        }
        ("POST", p) if p.starts_with("/api/downloads/") && p.ends_with("/resume") => {
            let id = p
                .trim_start_matches("/api/downloads/")
                .trim_end_matches("/resume")
                .parse::<u64>();
            match id {
                Ok(id) if mgr.resume(id) => ("200 OK", r#"{"status":"queued"}"#.into()),
                _ => (
                    "404 Not Found",
                    serde_json::to_string(&ErrorResp {
                        error: "download not found",
                    })
                    .unwrap(),
                ),
            }
        }
        ("DELETE", p) if p.starts_with("/api/downloads/") => {
            let id = p.trim_start_matches("/api/downloads/").parse::<u64>();
            match id {
                Ok(id) if mgr.remove(id) => ("200 OK", r#"{"status":"removed"}"#.into()),
                _ => (
                    "404 Not Found",
                    serde_json::to_string(&ErrorResp {
                        error: "download not found",
                    })
                    .unwrap(),
                ),
            }
        }
        _ => (
            "404 Not Found",
            serde_json::to_string(&ErrorResp { error: "not found" }).unwrap(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;

    #[tokio::test]
    async fn health_and_queue_routes() {
        let mgr = DownloadManager::new(tokio::runtime::Handle::current(), Settings::default());
        let (st, body) = route(&mgr, "GET", "/health", &[]);
        assert_eq!(st, "200 OK");
        assert!(body.contains("AlitaDM"));

        let (st, _) = route(&mgr, "POST", "/api/download", br#"{"url":""}"#);
        assert_eq!(st, "400 Bad Request");
    }
}
