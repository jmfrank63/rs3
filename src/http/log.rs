//! One structured JSON log line per HTTP request on stderr.
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use actix_web::Error;
use actix_web::body::MessageBody;
use actix_web::dev::{ServiceRequest, ServiceResponse};
use actix_web::middleware::Next;

/// Log the method, path (without query), status and duration of each request.
pub async fn request_log<B: MessageBody>(
    req: ServiceRequest,
    next: Next<B>,
) -> Result<ServiceResponse<B>, Error> {
    let method = req.method().as_str().to_owned();
    let path = req.path().to_owned();
    let started = Instant::now();
    let response = next.call(req).await?;
    let status = response.status().as_u16();
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64);
    let duration_ms = started.elapsed().as_millis() as u64;
    eprintln!(
        "{}",
        serde_json::json!({
            "ts_ms": ts_ms,
            "level": "info",
            "event": "http_request",
            "method": method,
            "path": path,
            "status": status,
            "duration_ms": duration_ms,
        })
    );
    Ok(response)
}
