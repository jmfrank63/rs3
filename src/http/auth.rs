//! The optional bearer-token boundary around every HTTP route.
use actix_web::body::{EitherBody, MessageBody};
use actix_web::dev::{ServiceRequest, ServiceResponse};
use actix_web::http::{StatusCode, header};
use actix_web::middleware::Next;
use actix_web::{Error, HttpResponse, web};

use crate::config::AuthToken;

/// App data holding the configured token; `None` leaves every route open.
#[derive(Clone)]
pub struct AuthState(pub Option<AuthToken>);

/// Reject a request without a matching `Authorization: Bearer <token>` when a token is set.
pub async fn require_token<B: MessageBody + 'static>(
    state: web::Data<AuthState>,
    req: ServiceRequest,
    next: Next<B>,
) -> Result<ServiceResponse<EitherBody<B>>, Error> {
    let Some(token) = &state.0 else {
        return next
            .call(req)
            .await
            .map(ServiceResponse::map_into_left_body);
    };
    if authorized(&req, token) {
        return next
            .call(req)
            .await
            .map(ServiceResponse::map_into_left_body);
    }
    let mut response = HttpResponse::build(StatusCode::UNAUTHORIZED).json(serde_json::json!({
        "error": "unauthorized",
        "message": "missing or invalid bearer token",
    }));
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        header::HeaderValue::from_static("Bearer"),
    );
    Ok(req.into_response(response).map_into_right_body())
}

/// Whether the request's `Authorization` header is `Bearer` with the exact token.
fn authorized(req: &ServiceRequest, token: &AuthToken) -> bool {
    let Some(value) = req.headers().get(header::AUTHORIZATION) else {
        return false;
    };
    let Ok(value) = value.to_str() else {
        return false;
    };
    let Some((scheme, presented)) = value.split_once(' ') else {
        return false;
    };
    scheme.eq_ignore_ascii_case("bearer") && token.matches(presented)
}
