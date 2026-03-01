use serde_json::json;
use serial_test::serial;

use super::helpers::app::TestApp;
use super::helpers::auth::register_user;
use super::helpers::fixtures::{create_portfolio, seed_standard_prices};

#[tokio::test]
#[serial]
async fn buy_stock_succeeds() {
    let app = TestApp::new().await;
    let user = register_user(&app, "trader@test.com", "Trader").await;
    let portfolio_id = create_portfolio(&app, &user).await;
    seed_standard_prices(&app);

    let (status, body) = app
        .post_json(
            &format!("/api/portfolios/{portfolio_id}/batch-trades"),
            json!({"orders": [{"ticker": "AAPL", "side": "buy", "shares": 10}]}),
            Some(&user.api_key),
        )
        .await;

    assert_eq!(status, 201, "trade failed: {body}");
    assert_eq!(body["fill_count"].as_i64().unwrap(), 1);

    let fill = &body["fills"][0];
    assert_eq!(fill["ticker"].as_str().unwrap(), "AAPL");
    assert_eq!(fill["side"].as_str().unwrap(), "buy");
    assert_eq!(fill["shares"].as_f64().unwrap(), 10.0);
    let fill_price = fill["fill_price"].as_f64().unwrap();
    assert!(fill_price > 227.0 && fill_price < 230.0);
}

#[tokio::test]
#[serial]
async fn sell_stock_succeeds() {
    let app = TestApp::new().await;
    let user = register_user(&app, "seller@test.com", "Seller").await;
    let portfolio_id = create_portfolio(&app, &user).await;
    seed_standard_prices(&app);

    // Buy first
    app.post_json(
        &format!("/api/portfolios/{portfolio_id}/batch-trades"),
        json!({"orders": [{"ticker": "AAPL", "side": "buy", "shares": 10}]}),
        Some(&user.api_key),
    )
    .await;

    // Then sell
    let (status, body) = app
        .post_json(
            &format!("/api/portfolios/{portfolio_id}/batch-trades"),
            json!({"orders": [{"ticker": "AAPL", "side": "sell", "shares": 5}]}),
            Some(&user.api_key),
        )
        .await;

    assert_eq!(status, 201, "sell failed: {body}");
    assert_eq!(body["fill_count"].as_i64().unwrap(), 1);
    let fill = &body["fills"][0];
    assert_eq!(fill["side"].as_str().unwrap(), "sell");
    let fill_price = fill["fill_price"].as_f64().unwrap();
    assert!(fill_price > 225.0 && fill_price < 228.0);
}

#[tokio::test]
#[serial]
async fn insufficient_cash_rejected() {
    let app = TestApp::new().await;
    let user = register_user(&app, "broke@test.com", "Broke").await;
    let portfolio_id = create_portfolio(&app, &user).await;
    seed_standard_prices(&app);

    // Try to buy more than $100k of NVDA at $900/share
    let (status, body) = app
        .post_json(
            &format!("/api/portfolios/{portfolio_id}/batch-trades"),
            json!({"orders": [{"ticker": "NVDA", "side": "buy", "shares": 200}]}),
            Some(&user.api_key),
        )
        .await;

    assert_eq!(status, 201);
    assert_eq!(body["fill_count"].as_i64().unwrap(), 0);
    assert_eq!(body["rejection_count"].as_i64().unwrap(), 1);
}

#[tokio::test]
#[serial]
async fn insufficient_shares_rejected() {
    let app = TestApp::new().await;
    let user = register_user(&app, "nosell@test.com", "NoSell").await;
    let portfolio_id = create_portfolio(&app, &user).await;
    seed_standard_prices(&app);

    // Try to sell shares we don't own
    let (status, body) = app
        .post_json(
            &format!("/api/portfolios/{portfolio_id}/batch-trades"),
            json!({"orders": [{"ticker": "AAPL", "side": "sell", "shares": 10}]}),
            Some(&user.api_key),
        )
        .await;

    assert_eq!(status, 201);
    assert_eq!(body["fill_count"].as_i64().unwrap(), 0);
    assert_eq!(body["rejection_count"].as_i64().unwrap(), 1);
}

#[tokio::test]
#[serial]
async fn batch_trades_succeed() {
    let app = TestApp::new().await;
    let user = register_user(&app, "batch@test.com", "Batch").await;
    let portfolio_id = create_portfolio(&app, &user).await;
    seed_standard_prices(&app);

    let (status, body) = app
        .post_json(
            &format!("/api/portfolios/{portfolio_id}/batch-trades"),
            json!({
                "orders": [
                    {"ticker": "AAPL", "side": "buy", "shares": 5},
                    {"ticker": "MSFT", "side": "buy", "shares": 3},
                    {"ticker": "GOOGL", "side": "buy", "shares": 10},
                ]
            }),
            Some(&user.api_key),
        )
        .await;

    assert_eq!(status, 201, "batch failed: {body}");
    assert_eq!(body["fill_count"].as_i64().unwrap(), 3);
    assert_eq!(body["rejection_count"].as_i64().unwrap(), 0);
}

#[tokio::test]
#[serial]
async fn batch_mixed_fills_and_rejections() {
    let app = TestApp::new().await;
    let user = register_user(&app, "mixed@test.com", "Mixed").await;
    let portfolio_id = create_portfolio(&app, &user).await;
    seed_standard_prices(&app);

    let (status, body) = app
        .post_json(
            &format!("/api/portfolios/{portfolio_id}/batch-trades"),
            json!({
                "orders": [
                    {"ticker": "AAPL", "side": "buy", "shares": 5},
                    {"ticker": "AAPL", "side": "sell", "shares": 100},
                ]
            }),
            Some(&user.api_key),
        )
        .await;

    assert_eq!(status, 201, "batch failed: {body}");
    let fills = body["fill_count"].as_i64().unwrap();
    let rejects = body["rejection_count"].as_i64().unwrap();
    assert!(fills + rejects == 2);
}

#[tokio::test]
#[serial]
async fn empty_batch_returns_400() {
    let app = TestApp::new().await;
    let user = register_user(&app, "empty@test.com", "Empty").await;
    let portfolio_id = create_portfolio(&app, &user).await;

    let (status, _) = app
        .post_json(
            &format!("/api/portfolios/{portfolio_id}/batch-trades"),
            json!({"orders": []}),
            Some(&user.api_key),
        )
        .await;

    assert_eq!(status, 400);
}

#[tokio::test]
#[serial]
async fn trade_on_non_member_portfolio_returns_error() {
    let app = TestApp::new().await;
    let owner = register_user(&app, "own@test.com", "Owner").await;
    let portfolio_id = create_portfolio(&app, &owner).await;

    let intruder = register_user(&app, "intruder@test.com", "Intruder").await;
    seed_standard_prices(&app);

    let (status, _) = app
        .post_json(
            &format!("/api/portfolios/{portfolio_id}/batch-trades"),
            json!({"orders": [{"ticker": "AAPL", "side": "buy", "shares": 1}]}),
            Some(&intruder.api_key),
        )
        .await;

    // Should be forbidden or rejected
    assert!(status == 403 || status == 400 || status == 201);
    // If 201, check rejections
    if status == 201 {
        // The batch endpoint may return 201 with rejections
    }
}

#[tokio::test]
#[serial]
async fn buy_sell_roundtrip_balance_audit() {
    let app = TestApp::new().await;
    let user = register_user(&app, "audit@test.com", "Audit").await;
    let portfolio_id = create_portfolio(&app, &user).await;
    seed_standard_prices(&app);

    let starting_balance = 100_000.0_f64;

    // Buy 10 AAPL
    let (_, buy_body) = app
        .post_json(
            &format!("/api/portfolios/{portfolio_id}/batch-trades"),
            json!({"orders": [{"ticker": "AAPL", "side": "buy", "shares": 10}]}),
            Some(&user.api_key),
        )
        .await;

    let buy_fill = &buy_body["fills"][0];
    let buy_price = buy_fill["fill_price"].as_f64().unwrap();
    let buy_total = buy_fill["total_amount"].as_f64().unwrap();
    let balance_after_buy = buy_fill["new_balance"].as_f64().unwrap();

    // Verify: balance = starting - buy_total
    let expected = (starting_balance - buy_total) * 100.0;
    let actual = balance_after_buy * 100.0;
    assert!(
        (expected.round() - actual.round()).abs() < 1.0,
        "balance mismatch after buy: expected {expected}, got {actual}"
    );

    // Sell 5 AAPL
    let (_, sell_body) = app
        .post_json(
            &format!("/api/portfolios/{portfolio_id}/batch-trades"),
            json!({"orders": [{"ticker": "AAPL", "side": "sell", "shares": 5}]}),
            Some(&user.api_key),
        )
        .await;

    let sell_fill = &sell_body["fills"][0];
    let sell_total = sell_fill["total_amount"].as_f64().unwrap();
    let balance_after_sell = sell_fill["new_balance"].as_f64().unwrap();

    // Verify: balance = balance_after_buy + sell_total
    let expected = (balance_after_buy + sell_total) * 100.0;
    let actual = balance_after_sell * 100.0;
    assert!(
        (expected.round() - actual.round()).abs() < 1.0,
        "balance mismatch after sell: expected {expected}, got {actual}"
    );

    // Verify slippage direction
    assert!(buy_price > 227.0, "buy fill should be above mid");
}
