use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::engine::trade::process_batch_orders;
use crate::error::AppError;
use crate::middleware::auth::AuthUser;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/portfolios/{id}/trades",
            post(execute_single).get(get_history),
        )
        .route(
            "/api/portfolios/{id}/batch-trades",
            post(execute_batch),
        )
}

#[derive(Deserialize)]
struct SingleTradeBody {
    ticker: Option<String>,
    side: Option<String>,
    shares: Option<f64>,
}

async fn execute_single(
    State(state): State<AppState>,
    user: AuthUser,
    Path(portfolio_id): Path<String>,
    Json(body): Json<SingleTradeBody>,
) -> Result<impl IntoResponse, AppError> {
    if !state.rate_limiter.check(&user.uid) {
        return Err(AppError::RateLimited);
    }

    let order = json!({
        "ticker": body.ticker,
        "side": body.side,
        "shares": body.shares,
    });

    let result = process_batch_orders(
        &portfolio_id,
        &user.uid,
        &[order],
        &state.entry_store,
        &state.price_store,
        &state.eodhd,
        &state.trade_tx,
    )
    .await;

    if let Some(err) = result.get("error").and_then(|v| v.as_str()) {
        return Err(classify_trade_error(err));
    }

    let fill_count = result["fill_count"].as_u64().unwrap_or(0);
    if fill_count > 0 {
        let fill = &result["fills"][0];
        Ok((
            StatusCode::CREATED,
            Json(json!({
                "trade": {
                    "ticker": fill["ticker"],
                    "side": fill["side"],
                    "shares": fill["shares"],
                    "price": fill["fill_price"],
                    "total_amount": fill["total_amount"],
                    "executed_at": fill["executed_at"],
                    "slippage": fill["slippage"],
                },
                "updated_balance": fill["new_balance"],
            })),
        ))
    } else {
        let rejection = &result["rejections"][0];
        let reason = rejection["reason"].as_str().unwrap_or("Trade rejected");
        Err(AppError::BadRequest(reason.to_string()))
    }
}

#[derive(Deserialize)]
struct BatchTradeBody {
    orders: Vec<Value>,
}

async fn execute_batch(
    State(state): State<AppState>,
    user: AuthUser,
    Path(portfolio_id): Path<String>,
    Json(body): Json<BatchTradeBody>,
) -> Result<impl IntoResponse, AppError> {
    if !state.rate_limiter.check(&user.uid) {
        return Err(AppError::RateLimited);
    }

    if body.orders.is_empty() {
        return Err(AppError::BadRequest("orders must be a non-empty array".into()));
    }
    if body.orders.len() > 100 {
        return Err(AppError::BadRequest("Maximum 100 orders per batch".into()));
    }

    let result = process_batch_orders(
        &portfolio_id,
        &user.uid,
        &body.orders,
        &state.entry_store,
        &state.price_store,
        &state.eodhd,
        &state.trade_tx,
    )
    .await;

    if let Some(err) = result.get("error").and_then(|v| v.as_str()) {
        return Err(classify_trade_error(err));
    }

    Ok((StatusCode::CREATED, Json(result)))
}

#[derive(Deserialize)]
struct HistoryParams {
    limit: Option<i64>,
}

async fn get_history(
    State(state): State<AppState>,
    user: AuthUser,
    Path(portfolio_id): Path<String>,
    Query(params): Query<HistoryParams>,
) -> Result<Json<Value>, AppError> {
    // Check membership via in-memory store
    let members = state
        .entry_store
        .get_members(&portfolio_id)
        .await
        .ok_or(AppError::NotFound("Portfolio not found".into()))?;

    if !members.contains(&user.uid) {
        return Err(AppError::Forbidden("You are not a member of this portfolio".into()));
    }

    let limit = params.limit.unwrap_or(50).min(200);
    let trades = crate::db::postgres::get_trade_history(&state.pg, &portfolio_id, limit).await?;

    let trades_json: Vec<Value> = trades
        .iter()
        .map(|t| {
            json!({
                "id": t.id,
                "ticker": t.ticker,
                "side": t.side,
                "shares": t.shares,
                "price": t.fill_price,
                "executed_at": t.executed_at.to_rfc3339(),
            })
        })
        .collect();

    Ok(Json(json!({"trades": trades_json})))
}

fn classify_trade_error(err: &str) -> AppError {
    let lower = err.to_lowercase();
    if lower.contains("not found") {
        AppError::NotFound(err.to_string())
    } else if lower.contains("not a member") {
        AppError::Forbidden(err.to_string())
    } else {
        AppError::BadRequest(err.to_string())
    }
}
