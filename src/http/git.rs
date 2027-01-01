//! Read-only dumb HTTP serving of goal repositories so `git clone` works.
//!
//! `git clone` asks `/info/refs?service=git-upload-pack`; a plain ref listing without the smart
//! service header makes git fall back to dumb HTTP and fetch `HEAD` and loose objects with GET.
//! Every read happens behind the cluster read barrier, so a clone right after `GET /goals/{id}`
//! sees the commit on any node.

use actix_web::http::Method;
use actix_web::{HttpRequest, HttpResponse, web};

use super::error::ApiError;
use super::goals::goals;
use super::kv::{blocking_failed, read_barrier};
use crate::state::AppState;

/// Register the git routes. The shared `AppState` is registered by `http::configure`.
pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(web::resource("/git/{repo}/{tail:.*}").route(web::route().to(handle)));
}

async fn handle(
    state: web::Data<AppState>,
    path: web::Path<(String, String)>,
    req: HttpRequest,
) -> Result<HttpResponse, ApiError> {
    let (repo, tail) = path.into_inner();
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return Ok(HttpResponse::MethodNotAllowed()
            .insert_header(("Allow", "GET, HEAD"))
            .finish());
    }
    let goals = goals(&state)?;
    read_barrier(&state).await?;
    match tail.as_str() {
        "info/refs" => {
            let head = web::block(move || goals.git_head(&repo))
                .await
                .map_err(blocking_failed)??;
            Ok(match head {
                Some(commit) => HttpResponse::Ok()
                    .content_type("text/plain")
                    .body(format!("{commit}\trefs/heads/main\n")),
                None => HttpResponse::NotFound().finish(),
            })
        }
        "HEAD" => {
            let head = web::block(move || goals.git_head(&repo))
                .await
                .map_err(blocking_failed)??;
            Ok(match head {
                Some(_) => HttpResponse::Ok()
                    .content_type("text/plain")
                    .body("ref: refs/heads/main\n"),
                None => HttpResponse::NotFound().finish(),
            })
        }
        _ => {
            let Some(id) = tail.strip_prefix("objects/").and_then(object_path) else {
                return Ok(HttpResponse::NotFound().finish());
            };
            let bytes = web::block(move || goals.git_object(&repo, &id))
                .await
                .map_err(blocking_failed)??;
            Ok(match bytes {
                Some(bytes) => HttpResponse::Ok()
                    .content_type("application/octet-stream")
                    .body(bytes),
                None => HttpResponse::NotFound().finish(),
            })
        }
    }
}

/// A loose object path `ab/cdef...`: two and 38 lowercase hex digits.
fn object_path(path: &str) -> Option<String> {
    let (dir, rest) = path.split_once('/')?;
    let is_hex = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    };
    (dir.len() == 2 && rest.len() == 38 && is_hex(dir) && is_hex(rest))
        .then(|| format!("{dir}{rest}"))
}
