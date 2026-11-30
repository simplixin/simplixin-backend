use crate::handler::auth::*;
use crate::state::AppState;
use axum::{
    Router,
    http::StatusCode,
    routing::{get, post},
};

pub fn auth_routes() -> Router<AppState> {
    
    Router::new()
        .route("/register", post(register))
        .route("/login", post(login))
        .route("/refresh", post(refresh))
        .route("/logout", post(logout))
        .route("/me", get(me))
        .route("/verify-email", post(verify_email))
        .route("/resend-verification", post(resend_verification))
        .route("/forgot-password", post(forgot_password))
        .route("/reset-password", post(reset_password))
        .route("/oauth/{provider}", get(oauth_redirect))
        .route("/oauth/{provider}/callback", get(oauth_callback))
}

pub async fn oauth_callback() -> StatusCode {
    StatusCode::NOT_IMPLEMENTED
}