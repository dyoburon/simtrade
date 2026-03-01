use serde_json::json;
use serial_test::serial;

use super::helpers::app::TestApp;
use super::helpers::auth::register_user;
use super::helpers::fixtures::{create_portfolio, seed_standard_prices};

#[tokio::test]
#[serial]
async fn empty_portfolio_shows_starting_balance() {
    let app = TestApp::new().await;
    let user = register_user(&app, "port@test.com", "Portfolio").await;
    let portfolio_id = create_portfolio(&app, &user).await;

    let (status, body) = app
        .get(
            &format!("/api/portfolios/{portfolio_id}/portfolio"),
            Some(&user.api_key),
        )
        .await;

    assert_eq!(status, 200, "portfolio failed: {body}");
    assert_eq!(body["cash_balance"].as_f64().unwrap(), 100_000.0);
    assert!(body["positions"].as_array().unwrap().is_empty());
    assert_eq!(body["total_value"].as_f64().unwrap(), 100_000.0);
    assert_eq!(body["total_return_pct"].as_f64().unwrap(), 0.0);
}

#[tokio::test]
#[serial]
async fn portfolio_after_buy_shows_position() {
    let app = TestApp::new().await;
    let user = register_user(&app, "buyer@test.com", "Buyer").await;
    let portfolio_id = create_portfolio(&app, &user).await;
    seed_standard_prices(&app);

    // Buy 10 AAPL
    app.post_json(
        &format!("/api/portfolios/{portfolio_id}/batch-trades"),
        json!({"orders": [{"ticker": "AAPL", "side": "buy", "shares": 10}]}),
        Some(&user.api_key),
    )
    .await;

    let (status, body) = app
        .get(
            &format!("/api/portfolios/{portfolio_id}/portfolio"),
            Some(&user.api_key),
        )
        .await;

    assert_eq!(status, 200, "portfolio failed: {body}");

    // Cash should be less than starting balance
    let cash = body["cash_balance"].as_f64().unwrap();
    assert!(cash < 100_000.0);

    // Should have 1 position
    let positions = body["positions"].as_array().unwrap();
    assert_eq!(positions.len(), 1);
    assert_eq!(positions[0]["ticker"].as_str().unwrap(), "AAPL");
    assert_eq!(positions[0]["shares"].as_f64().unwrap(), 10.0);

    // Total value should be approximately starting balance (small slippage loss)
    let total = body["total_value"].as_f64().unwrap();
    assert!(total > 99_900.0 && total < 100_100.0);
}

#[tokio::test]
#[serial]
async fn portfolio_non_member_returns_404() {
    let app = TestApp::new().await;
    let owner = register_user(&app, "own@test.com", "Owner").await;
    let portfolio_id = create_portfolio(&app, &owner).await;

    let other = register_user(&app, "other@test.com", "Other").await;

    let (status, _) = app
        .get(
            &format!("/api/portfolios/{portfolio_id}/portfolio"),
            Some(&other.api_key),
        )
        .await;

    // Non-member gets 403 (forbidden)
    assert!(status == 403 || status == 404);
}
