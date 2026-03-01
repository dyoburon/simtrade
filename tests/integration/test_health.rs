use serial_test::serial;

use super::helpers::app::TestApp;

#[tokio::test]
#[serial]
async fn health_check_returns_ok() {
    let app = TestApp::new().await;
    let (status, body) = app.get("/health", None).await;
    assert_eq!(status, 200);
    assert_eq!(body["_raw"].as_str().unwrap(), "ok");
}
