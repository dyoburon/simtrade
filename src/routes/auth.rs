use axum::http::StatusCode;
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::auth::api_key::sha256_hex;
use crate::error::AppError;
use crate::firestore::client::{BatchWrite, FilterOp, QueryFilter};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/auth/register", post(register_bot))
}

#[derive(Deserialize)]
struct RegisterBody {
    email: Option<String>,
    name: Option<String>,
    display_name: Option<String>,
}

/// Programmatic signup: create a bot account and return an API key.
/// No Firebase Auth required — for programmatic access to the trading engine.
async fn register_bot(
    State(state): State<AppState>,
    Json(body): Json<RegisterBody>,
) -> Result<impl IntoResponse, AppError> {
    let email = body
        .email
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let name = body.name.as_deref().unwrap_or("").trim().to_string();
    let display_name = body
        .display_name
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_string();

    if email.is_empty() || !email.contains('@') {
        return Err(AppError::BadRequest("Valid email is required".into()));
    }
    if display_name.is_empty() {
        return Err(AppError::BadRequest("display_name is required".into()));
    }
    if display_name.len() > 30 {
        return Err(AppError::BadRequest(
            "display_name must be 30 characters or less".into(),
        ));
    }

    // Check for duplicate email
    let existing = state
        .firestore
        .query(
            "users",
            vec![QueryFilter {
                field: "email".into(),
                op: FilterOp::Equal,
                value: json!(email),
            }],
            None,
            Some(1),
        )
        .await?;

    if !existing.is_empty() {
        return Err(AppError::Conflict(
            "An account with this email already exists".into(),
        ));
    }

    // Generate bot user ID
    let uid = format!("bot_{}", uuid::Uuid::new_v4());

    // Generate API key
    let raw = hex::encode(rand::random::<[u8; 32]>());
    let key_prefix = &state.config.api_key_prefix;
    let api_key = format!("{key_prefix}{raw}");
    let key_hash = sha256_hex(&api_key);
    let prefix = &api_key[..key_prefix.len() + 3];
    let now = chrono::Utc::now().to_rfc3339();

    // Create user doc + API key lookup in one batch
    state
        .firestore
        .batch_write(vec![
            BatchWrite::Set {
                collection: "users".into(),
                doc_id: uid.clone(),
                data: json!({
                    "email": email,
                    "name": name,
                    "display_name": display_name,
                    "active": true,
                    "account_type": "bot",
                    "api_key_hash": key_hash,
                    "api_key_prefix": prefix,
                    "api_key_created_at": now,
                    "created_at": now,
                    "updated_at": now,
                }),
            },
            BatchWrite::Set {
                collection: "api_keys".into(),
                doc_id: key_hash,
                data: json!({
                    "uid": uid,
                    "created_at": now,
                }),
            },
        ])
        .await?;

    tracing::info!("[Auth] Bot account created: {uid} (prefix: {prefix})");

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "uid": uid,
            "api_key": api_key,
            "message": "Save this API key - it will not be shown again. Use it in the X-API-Key header for all subsequent requests."
        })),
    ))
}
