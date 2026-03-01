use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::error::AppError;
use crate::middleware::auth::AuthUser;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route(
        "/api/portfolios/{id}/portfolio",
        get(get_portfolio),
    )
}

async fn get_portfolio(
    State(state): State<AppState>,
    user: AuthUser,
    Path(portfolio_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    // Check membership via in-memory store
    let members = state
        .entry_store
        .get_members(&portfolio_id)
        .await
        .ok_or(AppError::NotFound("Portfolio not found".into()))?;

    if !members.contains(&user.uid) {
        return Err(AppError::Forbidden(
            "You are not a member of this portfolio".into(),
        ));
    }

    let starting_balance = state.config.default_starting_balance;

    // Get balance from mem store
    let balance = state
        .entry_store
        .get_balance(&portfolio_id)
        .await
        .unwrap_or(starting_balance);

    // Get positions from mem store
    let positions_map = state
        .entry_store
        .get_positions(&portfolio_id)
        .await
        .unwrap_or_default();

    let mut positions: Vec<Value> = Vec::new();
    let mut total_market_value = 0.0_f64;

    for (ticker, pos) in &positions_map {
        if pos.shares <= 0.0 {
            continue;
        }

        // Try mem_store price, fallback to avg_cost
        let current_price = state
            .price_store
            .get(ticker)
            .map(|pd| pd.price)
            .filter(|p| *p > 0.0)
            .unwrap_or(pos.avg_cost);

        let market_value = (pos.shares * current_price * 100.0).round() / 100.0;
        let unrealized_pnl = (market_value - pos.invested * 100.0).round() / 100.0;
        let pnl_pct = if pos.invested > 0.0 {
            ((unrealized_pnl / pos.invested) * 100.0 * 100.0).round() / 100.0
        } else {
            0.0
        };

        total_market_value += market_value;

        positions.push(json!({
            "ticker": ticker,
            "shares": pos.shares,
            "avg_cost_basis": pos.avg_cost,
            "current_price": current_price,
            "market_value": market_value,
            "unrealized_pnl": unrealized_pnl,
            "unrealized_pnl_pct": pnl_pct,
        }));
    }

    let total_value = ((balance + total_market_value) * 100.0).round() / 100.0;
    let total_return_pct =
        ((total_value - starting_balance) / starting_balance * 100.0 * 100.0).round() / 100.0;

    Ok(Json(json!({
        "portfolio_id": portfolio_id,
        "cash_balance": balance,
        "positions": positions,
        "total_value": total_value,
        "total_return_pct": total_return_pct,
        "as_of": chrono::Utc::now().to_rfc3339(),
    })))
}
