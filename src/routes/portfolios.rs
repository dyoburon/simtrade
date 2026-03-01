use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::error::AppError;
use crate::firestore::client::{FilterOp, QueryFilter};
use crate::middleware::auth::AuthUser;
use crate::state::AppState;
use crate::store::entry_store::new_entry_state;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/portfolios", post(create).get(list_mine))
}

#[derive(Deserialize)]
struct CreateBody {
    starting_balance: Option<f64>,
}

async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<CreateBody>,
) -> Result<impl IntoResponse, AppError> {
    let starting_balance = body
        .starting_balance
        .unwrap_or(state.config.default_starting_balance)
        .clamp(1.0, 10_000_000.0);

    let now = chrono::Utc::now().to_rfc3339();

    let portfolio = json!({
        "owner_uid": user.uid,
        "member_uids": [user.uid],
        "cash_balance": starting_balance,
        "created_at": now,
        "updated_at": now,
    });

    let portfolio_id = state
        .firestore
        .create_document("portfolios", portfolio.clone())
        .await?;

    // Seed to in-memory store
    state.entry_store.seed_entry(
        &portfolio_id,
        new_entry_state(starting_balance, &user.uid, vec![user.uid.clone()]),
    );

    // Init balance in Postgres
    let _ = crate::db::postgres::upsert_entry_balance(
        &state.pg,
        &portfolio_id,
        starting_balance,
        0,
    )
    .await;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "portfolio_id": portfolio_id,
            "balance": starting_balance,
        })),
    ))
}

async fn list_mine(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<serde_json::Value>, AppError> {
    let portfolios = state
        .firestore
        .query(
            "portfolios",
            vec![QueryFilter {
                field: "member_uids".into(),
                op: FilterOp::ArrayContains,
                value: json!(user.uid),
            }],
            None,
            None,
        )
        .await?;

    let portfolios: Vec<serde_json::Value> = portfolios
        .into_iter()
        .map(|mut p| {
            let id = p["_id"].as_str().unwrap_or_default().to_string();
            p["id"] = json!(id);

            // Enrich with live balance from mem store
            if let Some(lock) = state.entry_store.get_entry_lock(&id) {
                if let Ok(entry) = lock.try_lock() {
                    p["cash_balance"] = json!(entry.balance);
                    p["trade_count"] = json!(entry.trade_count);
                }
            }

            p
        })
        .collect();

    Ok(Json(json!({"portfolios": portfolios})))
}
