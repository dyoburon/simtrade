use serial_test::serial;

use super::helpers::app::TestApp;

#[tokio::test]
#[serial]
async fn no_auth_header_returns_401() {
    let app = TestApp::new().await;
    let (status, _) = app.get("/api/portfolios", None).await;
    assert_eq!(status, 401);
}

#[tokio::test]
#[serial]
async fn invalid_api_key_returns_401() {
    let app = TestApp::new().await;
    let (status, _) = app
        .get(
            "/api/portfolios",
            Some("st_invalid_key_here"),
        )
        .await;
    assert_eq!(status, 401);
}

#[tokio::test]
#[serial]
async fn malformed_bearer_token_returns_401() {
    let app = TestApp::new().await;

    let req = http::Request::builder()
        .method("GET")
        .uri("/api/portfolios")
        .header("authorization", "Bearer not-a-real-jwt")
        .body(axum::body::Body::empty())
        .unwrap();

    let (status, _) = app.request(req).await;
    assert_eq!(status, 401);
}

#[tokio::test]
#[serial]
async fn nonexistent_portfolio_returns_404() {
    let app = TestApp::new().await;
    let user = super::helpers::auth::register_user(&app, "test@test.com", "Test").await;

    let (status, _) = app
        .get(
            "/api/portfolios/nonexistent-portfolio-id/portfolio",
            Some(&user.api_key),
        )
        .await;

    assert_eq!(status, 404);
}
