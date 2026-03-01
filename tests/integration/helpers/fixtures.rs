use serde_json::json;

use super::app::TestApp;
use super::auth::TestUser;

/// Create a portfolio for the user. Returns portfolio_id.
pub async fn create_portfolio(app: &TestApp, user: &TestUser) -> String {
    let (status, body) = app
        .post_json(
            "/api/portfolios",
            json!({}),
            Some(&user.api_key),
        )
        .await;

    assert_eq!(status, 201, "create portfolio failed: {body}");
    body["portfolio_id"].as_str().unwrap().to_string()
}

/// Seed standard stock prices for trade tests.
pub fn seed_standard_prices(app: &TestApp) {
    app.set_price("AAPL", 227.50);
    app.set_price("MSFT", 430.00);
    app.set_price("GOOGL", 175.00);
    app.set_price("TSLA", 350.00);
    app.set_price("NVDA", 900.00);
    app.set_price("BTC-USD", 95_000.0);
    app.set_price("ETH-USD", 3_500.0);
}
