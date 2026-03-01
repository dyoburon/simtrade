use serde_json::json;
use serial_test::serial;

use super::helpers::app::TestApp;
use super::helpers::auth::register_user;

#[tokio::test]
#[serial]
async fn register_bot_success() {
    let app = TestApp::new().await;
    let (status, body) = app
        .post_json(
            "/api/auth/register",
            json!({
                "email": "bot@test.com",
                "name": "Test Bot",
                "display_name": "TestBot",
            }),
            None,
        )
        .await;

    assert_eq!(status, 201);
    assert!(body["uid"].as_str().unwrap().starts_with("bot_"));
    assert!(body["api_key"].as_str().unwrap().starts_with("st_"));
    assert!(body["message"].as_str().is_some());
}

#[tokio::test]
#[serial]
async fn register_duplicate_email_returns_409() {
    let app = TestApp::new().await;
    register_user(&app, "dupe@test.com", "First").await;

    let (status, _) = app
        .post_json(
            "/api/auth/register",
            json!({
                "email": "dupe@test.com",
                "name": "Second",
                "display_name": "Second",
            }),
            None,
        )
        .await;

    assert_eq!(status, 409);
}

#[tokio::test]
#[serial]
async fn register_missing_email_returns_400() {
    let app = TestApp::new().await;
    let (status, _) = app
        .post_json(
            "/api/auth/register",
            json!({
                "name": "NoEmail",
                "display_name": "NoEmail",
            }),
            None,
        )
        .await;

    assert_eq!(status, 400);
}

#[tokio::test]
#[serial]
async fn register_empty_display_name_returns_400() {
    let app = TestApp::new().await;
    let (status, _) = app
        .post_json(
            "/api/auth/register",
            json!({
                "email": "x@test.com",
                "name": "Name",
                "display_name": "",
            }),
            None,
        )
        .await;

    assert_eq!(status, 400);
}

#[tokio::test]
#[serial]
async fn register_display_name_too_long_returns_400() {
    let app = TestApp::new().await;
    let long_name = "a".repeat(31);
    let (status, _) = app
        .post_json(
            "/api/auth/register",
            json!({
                "email": "x@test.com",
                "name": "Name",
                "display_name": long_name,
            }),
            None,
        )
        .await;

    assert_eq!(status, 400);
}

#[tokio::test]
#[serial]
async fn api_key_authenticates_subsequent_requests() {
    let app = TestApp::new().await;
    let user = register_user(&app, "auth@test.com", "AuthUser").await;

    // Use the API key to hit an authenticated endpoint
    let (status, body) = app.get("/api/portfolios", Some(&user.api_key)).await;
    assert_eq!(status, 200);
    assert!(body["portfolios"].is_array());
}
