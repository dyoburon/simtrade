use serde_json::json;

use super::app::TestApp;

pub struct TestUser {
    pub uid: String,
    pub api_key: String,
    pub email: String,
}

/// Register a bot account via POST /api/auth/register (unauthenticated).
pub async fn register_user(app: &TestApp, email: &str, display_name: &str) -> TestUser {
    let (status, body) = app
        .post_json(
            "/api/auth/register",
            json!({
                "email": email,
                "name": display_name,
                "display_name": display_name,
            }),
            None,
        )
        .await;

    assert_eq!(status, 201, "register failed: {body}");

    TestUser {
        uid: body["uid"].as_str().unwrap().to_string(),
        api_key: body["api_key"].as_str().unwrap().to_string(),
        email: email.to_string(),
    }
}

/// Register the admin user (email matches ADMIN_EMAIL config).
pub async fn register_admin(app: &TestApp) -> TestUser {
    let admin_email = app.state.config.admin_email.clone();
    register_user(app, &admin_email, "Test Admin").await
}
