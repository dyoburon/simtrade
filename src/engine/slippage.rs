/// Market impact and slippage model for paper trading.
///
/// Pure functions, no I/O. Uses square-root market impact model
/// (standard in quantitative finance) plus bid-ask spread simulation.

use serde::Serialize;

// Liquidity thresholds
pub const MIN_DAILY_VOLUME: f64 = 50_000.0;
pub const MAX_ORDER_PCT: f64 = 0.10;
pub const MAX_DAILY_PCT: f64 = 0.25;
pub const MARKET_IMPACT_FACTOR: f64 = 0.1;

#[derive(Debug, Clone, Serialize)]
pub struct SlippageBreakdown {
    pub mid_price: f64,
    pub spread_cost_bps: f64,
    pub impact_cost_bps: f64,
    pub fill_price: f64,
    pub spread_source: String,
}

/// Compute a realistic fill price with spread and market impact.
///
/// When bid/ask are provided (US equities via quote stream), uses the real
/// spread. Otherwise falls back to simulated 1 bps spread.
///
/// Returns (fill_price, breakdown).
pub fn compute_fill_price(
    mid_price: f64,
    side: &str,
    order_shares: f64,
    daily_volume: f64,
    daily_high: f64,
    daily_low: f64,
    bid: f64,
    ask: f64,
) -> (f64, SlippageBreakdown) {
    let sign: f64 = if side == "buy" { 1.0 } else { -1.0 };

    // Bid-ask spread: prefer real quote data, fall back to simulated
    let (half_spread, spread_source) = if bid > 0.0 && ask > 0.0 && ask >= bid {
        ((ask - bid) / 2.0, "quote".to_string())
    } else {
        let base_spread = f64::max(0.01, mid_price * 0.0001);
        (base_spread / 2.0, "simulated".to_string())
    };
    let spread_adjusted = mid_price + sign * half_spread;

    // Volatility estimate from high/low range
    let sigma = if daily_high > daily_low && mid_price > 0.0 {
        (daily_high - daily_low) / mid_price
    } else {
        0.02 // Default 2% daily volatility
    };

    // Square-root market impact
    let adv = f64::max(daily_volume, 1.0);
    let participation = order_shares / adv;
    let impact = sign * sigma * participation.sqrt() * MARKET_IMPACT_FACTOR;
    let mut fill_price = round_to(spread_adjusted * (1.0 + impact), 4);

    // Ensure fill price doesn't go negative
    fill_price = f64::max(fill_price, 0.0001);

    let spread_cost_bps = if mid_price > 0.0 {
        round_to(half_spread / mid_price * 10000.0, 2)
    } else {
        0.0
    };
    let impact_cost_bps = round_to(impact.abs() * 10000.0, 2);

    (
        fill_price,
        SlippageBreakdown {
            mid_price,
            spread_cost_bps,
            impact_cost_bps,
            fill_price,
            spread_source,
        },
    )
}

/// Check if an order passes liquidity constraints.
///
/// Returns Ok(()) if allowed, Err(reason) if rejected.
pub fn check_liquidity(
    ticker: &str,
    order_shares: f64,
    daily_volume: f64,
    entry_daily_vol_used: f64,
) -> Result<(), String> {
    if daily_volume < MIN_DAILY_VOLUME {
        return Err(format!(
            "{ticker}: daily volume {} below minimum {MIN_DAILY_VOLUME}",
            daily_volume as i64
        ));
    }

    let max_order = MAX_ORDER_PCT * daily_volume;
    if order_shares > max_order {
        return Err(format!(
            "{ticker}: order of {} exceeds 10% of daily volume (max {})",
            order_shares as i64, max_order as i64
        ));
    }

    let max_daily = MAX_DAILY_PCT * daily_volume;
    if entry_daily_vol_used + order_shares > max_daily {
        let remaining = f64::max(0.0, max_daily - entry_daily_vol_used) as i64;
        return Err(format!(
            "{ticker}: daily volume cap reached (remaining: {remaining} shares)"
        ));
    }

    Ok(())
}

fn round_to(value: f64, decimals: u32) -> f64 {
    let factor = 10_f64.powi(decimals as i32);
    (value * factor).round() / factor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_buy_increases_price() {
        let (fill, _) = compute_fill_price(100.0, "buy", 1000.0, 1_000_000.0, 102.0, 98.0, 0.0, 0.0);
        assert!(fill > 100.0, "Buy fill {fill} should be above mid 100.0");
    }

    #[test]
    fn test_sell_decreases_price() {
        let (fill, _) = compute_fill_price(100.0, "sell", 1000.0, 1_000_000.0, 102.0, 98.0, 0.0, 0.0);
        assert!(fill < 100.0, "Sell fill {fill} should be below mid 100.0");
    }

    #[test]
    fn test_real_bid_ask_used_when_available() {
        let (_, breakdown) = compute_fill_price(100.0, "buy", 100.0, 1_000_000.0, 102.0, 98.0, 99.95, 100.05);
        assert_eq!(breakdown.spread_source, "quote");
    }

    #[test]
    fn test_simulated_spread_when_no_bid_ask() {
        let (_, breakdown) = compute_fill_price(100.0, "buy", 100.0, 1_000_000.0, 102.0, 98.0, 0.0, 0.0);
        assert_eq!(breakdown.spread_source, "simulated");
    }

    #[test]
    fn test_fill_price_never_negative() {
        let (fill, _) = compute_fill_price(0.001, "sell", 1000.0, 1_000_000.0, 0.002, 0.001, 0.0, 0.0);
        assert!(fill >= 0.0001, "Fill price {fill} should be >= 0.0001");
    }

    #[test]
    fn test_larger_order_more_impact() {
        let (fill_small, _) = compute_fill_price(100.0, "buy", 100.0, 1_000_000.0, 102.0, 98.0, 0.0, 0.0);
        let (fill_large, _) = compute_fill_price(100.0, "buy", 50_000.0, 1_000_000.0, 102.0, 98.0, 0.0, 0.0);
        assert!(fill_large > fill_small, "Larger order should have more impact: {fill_large} vs {fill_small}");
    }

    #[test]
    fn test_liquidity_low_volume_rejected() {
        let result = check_liquidity("PENNY", 100.0, 10_000.0, 0.0);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("below minimum"));
    }

    #[test]
    fn test_liquidity_order_too_large() {
        let result = check_liquidity("AAPL", 200_000.0, 1_000_000.0, 0.0);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("exceeds 10%"));
    }

    #[test]
    fn test_liquidity_daily_cap() {
        let result = check_liquidity("AAPL", 10_000.0, 1_000_000.0, 245_000.0);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("daily volume cap"));
    }

    #[test]
    fn test_liquidity_passes() {
        let result = check_liquidity("AAPL", 10_000.0, 1_000_000.0, 0.0);
        assert!(result.is_ok());
    }
}
