use std::collections::HashSet;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::engine::slippage::{check_liquidity, compute_fill_price};
use crate::store::entry_store::{EntryStore, TradeResult};
use crate::store::price_store::PriceStore;
use crate::store::trade_queue::TradeRecord;
use crate::ws::eodhd::EohdHandle;

const MIN_SHARES: f64 = 0.0001;
const MIN_TRADE_VALUE: f64 = 0.01;
const MAX_SHARES: f64 = 1_000_000.0;
const PRICE_WAIT_TIMEOUT: Duration = Duration::from_secs(3);
const PRICE_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Process a batch of up to 100 orders for a single portfolio.
///
/// Returns a JSON result with fills, rejections, and metadata.
pub async fn process_batch_orders(
    entry_id: &str,
    user_uid: &str,
    orders: &[Value],
    entry_store: &EntryStore,
    price_store: &PriceStore,
    eodhd: &EohdHandle,
    trade_tx: &mpsc::Sender<TradeRecord>,
) -> Value {
    let now = Utc::now();
    let date_str = now.format("%Y-%m-%d").to_string();
    let mut fills: Vec<Value> = Vec::new();
    let mut rejections: Vec<Value> = Vec::new();

    // Validate portfolio membership
    let members = entry_store.get_members(entry_id).await;
    match members {
        Some(m) if m.contains(user_uid) => {}
        _ => {
            return json!({"error": "Not a member of this portfolio or portfolio not found"});
        }
    }

    // Collect unique tickers and resolve prices
    let mut unique_tickers: HashSet<String> = HashSet::new();
    for order in orders {
        if let Some(ticker) = order.get("ticker").and_then(|v| v.as_str()) {
            let t = ticker.trim().to_uppercase();
            if !t.is_empty() {
                unique_tickers.insert(t);
            }
        }
    }

    let prices = resolve_prices(&unique_tickers, price_store, eodhd).await;

    // Process each order
    for (i, order) in orders.iter().enumerate() {
        let ticker = order
            .get("ticker")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_uppercase();
        let side = order
            .get("side")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let shares = order
            .get("shares")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);

        // Validate ticker
        let is_crypto =
            ticker.ends_with("-USD") && ticker[..ticker.len() - 4].chars().all(|c| c.is_ascii_alphabetic()) && ticker.len() <= 9;
        let is_stock = ticker.chars().all(|c| c.is_ascii_alphabetic()) && ticker.len() <= 5;
        if ticker.is_empty() || (!is_stock && !is_crypto) {
            rejections.push(json!({"index": i, "ticker": ticker, "reason": "Invalid ticker"}));
            continue;
        }
        if side != "buy" && side != "sell" {
            rejections.push(json!({"index": i, "ticker": ticker, "reason": "Invalid side (must be 'buy' or 'sell')"}));
            continue;
        }
        if shares <= 0.0 {
            rejections.push(json!({"index": i, "ticker": ticker, "reason": "Shares must be a positive number"}));
            continue;
        }
        if shares < MIN_SHARES {
            rejections.push(json!({"index": i, "ticker": ticker, "reason": format!("Minimum order size is {MIN_SHARES} shares")}));
            continue;
        }
        if shares > MAX_SHARES {
            rejections.push(json!({"index": i, "ticker": ticker, "reason": "Max 1,000,000 shares per order"}));
            continue;
        }

        // Get price
        let quote = match prices.get(&ticker) {
            Some(q) => q,
            None => {
                rejections.push(json!({"index": i, "ticker": ticker, "reason": format!("No price available for {ticker}")}));
                continue;
            }
        };

        // Liquidity check
        let daily_vol = if quote.volume > 0.0 {
            quote.volume
        } else {
            1_000_000.0
        };
        let daily_vol_used = entry_store
            .get_daily_volume(entry_id, &ticker, &date_str)
            .await;

        if let Err(reason) = check_liquidity(&ticker, shares, daily_vol, daily_vol_used) {
            rejections.push(json!({"index": i, "ticker": ticker, "reason": reason}));
            continue;
        }

        // Compute fill price with slippage
        let daily_high = if quote.high > 0.0 {
            quote.high
        } else {
            quote.price * 1.02
        };
        let daily_low = if quote.low > 0.0 {
            quote.low
        } else {
            quote.price * 0.98
        };

        let (fill_price, breakdown) = compute_fill_price(
            quote.price,
            &side,
            shares,
            daily_vol,
            daily_high,
            daily_low,
            quote.bid,
            quote.ask,
        );

        // Minimum trade value check
        let total_cost = (shares * fill_price * 100.0).round() / 100.0;
        if total_cost < MIN_TRADE_VALUE {
            rejections.push(json!({
                "index": i,
                "ticker": ticker,
                "reason": format!("Order total ${total_cost:.2} below minimum ${MIN_TRADE_VALUE}")
            }));
            continue;
        }

        // Execute atomically via mem_store
        let result = entry_store
            .execute_trade(entry_id, &side, &ticker, shares, fill_price, &date_str)
            .await;

        match result {
            TradeResult::Ok {
                new_balance,
                new_shares: _,
                avg_cost: _,
                ..
            } => {
                let executed_at = now.to_rfc3339();
                fills.push(json!({
                    "index": i,
                    "ticker": ticker,
                    "side": side,
                    "shares": shares,
                    "fill_price": fill_price,
                    "total_amount": total_cost,
                    "slippage": {
                        "spread_cost_bps": breakdown.spread_cost_bps,
                        "impact_cost_bps": breakdown.impact_cost_bps,
                        "total_slippage_bps": breakdown.spread_cost_bps + breakdown.impact_cost_bps,
                        "fill_price": breakdown.fill_price,
                        "mid_price": breakdown.mid_price,
                    },
                    "new_balance": new_balance,
                    "executed_at": &executed_at,
                }));

                // Queue for Postgres flush
                let _ = trade_tx
                    .try_send(TradeRecord {
                        entry_id: entry_id.to_string(),
                        ticker: ticker.clone(),
                        side: side.clone(),
                        shares,
                        fill_price,
                        executed_at: now,
                    });
            }
            TradeResult::Err {
                err,
                available,
                required,
                requested,
            } => {
                let mut rej = json!({"index": i, "ticker": ticker, "reason": err});
                if let Some(a) = available {
                    rej["available"] = json!(a);
                }
                if let Some(r) = required {
                    rej["required"] = json!(r);
                }
                if let Some(r) = requested {
                    rej["requested"] = json!(r);
                }
                rejections.push(rej);
            }
        }
    }

    json!({
        "fills": fills,
        "rejections": rejections,
        "portfolio_id": entry_id,
        "processed_at": now.to_rfc3339(),
        "fill_count": fills.len(),
        "rejection_count": rejections.len(),
    })
}

/// Resolve prices for a set of tickers.
/// 1. Check price_store for existing prices
/// 2. Subscribe any missing tickers to EODHD
/// 3. Poll until prices arrive or timeout
async fn resolve_prices(
    tickers: &HashSet<String>,
    price_store: &PriceStore,
    eodhd: &EohdHandle,
) -> std::collections::HashMap<String, PriceSnapshot> {
    let mut prices = std::collections::HashMap::new();
    let mut missing: HashSet<String> = HashSet::new();

    // Check what we already have
    for ticker in tickers {
        if let Some(data) = price_store.get(ticker) {
            if data.price > 0.0 {
                prices.insert(
                    ticker.clone(),
                    PriceSnapshot {
                        price: data.price,
                        volume: data.volume,
                        high: data.high,
                        low: data.low,
                        bid: data.bid,
                        ask: data.ask,
                    },
                );
                continue;
            }
        }
        missing.insert(ticker.clone());
    }

    if missing.is_empty() {
        return prices;
    }

    // Subscribe missing tickers
    for ticker in &missing {
        eodhd.subscribe(ticker).await;
    }

    // Poll for prices to arrive
    let deadline = Instant::now() + PRICE_WAIT_TIMEOUT;
    while !missing.is_empty() && Instant::now() < deadline {
        tokio::time::sleep(PRICE_POLL_INTERVAL).await;

        let mut still_missing = HashSet::new();
        for ticker in &missing {
            if let Some(data) = price_store.get(ticker) {
                if data.price > 0.0 {
                    prices.insert(
                        ticker.clone(),
                        PriceSnapshot {
                            price: data.price,
                            volume: data.volume,
                            high: data.high,
                            low: data.low,
                            bid: data.bid,
                            ask: data.ask,
                        },
                    );
                    continue;
                }
            }
            still_missing.insert(ticker.clone());
        }
        missing = still_missing;
    }

    if !missing.is_empty() {
        tracing::warn!(
            "[resolve_prices] Timed out after {PRICE_WAIT_TIMEOUT:?}, still missing: {:?}",
            missing
        );
    }

    prices
}

struct PriceSnapshot {
    price: f64,
    volume: f64,
    high: f64,
    low: f64,
    bid: f64,
    ask: f64,
}
