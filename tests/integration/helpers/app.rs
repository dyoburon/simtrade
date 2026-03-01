use std::sync::Arc;

use axum::body::Body;
use axum::Router;
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

use simtrade::auth::api_key::ApiKeyAuth;
use simtrade::auth::firebase::FirebaseAuth;
use simtrade::config::Config;
use simtrade::db::postgres::init_schema;
use simtrade::firestore::client::FirestoreClient;
use simtrade::routes::build_router;
use simtrade::state::AppState;
use simtrade::store::entry_store::EntryStore;
use simtrade::store::price_store::{PriceData, PriceStore};
use simtrade::store::rate_limiter::RateLimiter;
use simtrade::store::trade_queue::make_trade_channel;
use simtrade::ws::eodhd::EohdHandle;

pub struct TestApp {
    pub router: Router,
    pub state: AppState,
}

impl TestApp {
    pub async fn new() -> Self {
        let database_url =
            std::env::var("DATABASE_URL").expect("DATABASE_URL must be set for integration tests");

        let pg = sqlx::postgres::PgPoolOptions::new()
            .max_connections(5)
            .connect(&database_url)
            .await
            .expect("Failed to connect to test Postgres");

        // Clean slate
        sqlx::raw_sql("DROP TABLE IF EXISTS trades, entry_balances, positions")
            .execute(&pg)
            .await
            .unwrap();
        init_schema(&pg).await.unwrap();

        // Clear Firestore emulator data
        if let Ok(host) = std::env::var("FIRESTORE_EMULATOR_HOST") {
            let project = std::env::var("FIREBASE_PROJECT_ID").unwrap_or("test-project".into());
            let url = format!(
                "http://{host}/emulator/v1/projects/{project}/databases/(default)/documents"
            );
            let _ = reqwest::Client::new().delete(&url).send().await;
        }

        let config = Config {
            port: 0,
            database_url,
            eodhd_api_key: "fake-key".into(),
            firebase_project_id: std::env::var("FIREBASE_PROJECT_ID")
                .unwrap_or_else(|_| "test-project".into()),
            firebase_service_account_json: None,
            admin_email: std::env::var("ADMIN_EMAIL")
                .unwrap_or_else(|_| "admin@test.com".into()),
            api_key_prefix: "st_".into(),
            allowed_origins: vec!["http://localhost:3000".into()],
            default_starting_balance: 100_000.0,
        };

        let firestore = Arc::new(FirestoreClient::new(&config.firebase_project_id));
        let firebase_auth = Arc::new(FirebaseAuth::new(
            &config.firebase_project_id,
            reqwest::Client::new(),
        ));
        let api_key_auth = Arc::new(ApiKeyAuth::new(Arc::clone(&firestore), config.api_key_prefix.clone()));

        let price_store = Arc::new(PriceStore::new());
        let entry_store = Arc::new(EntryStore::new());
        let rate_limiter = Arc::new(RateLimiter::new(10_000)); // High limit for tests

        let (trade_tx, _trade_rx) = make_trade_channel(10_000);
        let eodhd = Arc::new(EohdHandle::new(Arc::clone(&price_store)));

        let state = AppState {
            config: Arc::new(config),
            pg,
            price_store,
            entry_store,
            rate_limiter,
            trade_tx,
            firestore,
            firebase_auth,
            api_key_auth,
            eodhd,
        };

        let router = build_router(state.clone());

        TestApp { router, state }
    }

    /// Send a request and return (StatusCode, parsed JSON).
    pub async fn request(
        &self,
        req: http::Request<Body>,
    ) -> (http::StatusCode, Value) {
        let response = self.router.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let json: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
            serde_json::json!({"_raw": String::from_utf8_lossy(&body).to_string()})
        });
        (status, json)
    }

    pub async fn get(&self, uri: &str, api_key: Option<&str>) -> (http::StatusCode, Value) {
        let mut builder = http::Request::builder().method("GET").uri(uri);
        if let Some(key) = api_key {
            builder = builder.header("x-api-key", key);
        }
        let req = builder.body(Body::empty()).unwrap();
        self.request(req).await
    }

    pub async fn post_json(
        &self,
        uri: &str,
        body: Value,
        api_key: Option<&str>,
    ) -> (http::StatusCode, Value) {
        let mut builder = http::Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(key) = api_key {
            builder = builder.header("x-api-key", key);
        }
        let req = builder
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        self.request(req).await
    }

    pub async fn patch_json(
        &self,
        uri: &str,
        body: Value,
        api_key: Option<&str>,
    ) -> (http::StatusCode, Value) {
        let mut builder = http::Request::builder()
            .method("PATCH")
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(key) = api_key {
            builder = builder.header("x-api-key", key);
        }
        let req = builder
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        self.request(req).await
    }

    /// Inject a price into PriceStore for trade tests.
    pub fn set_price(&self, ticker: &str, price: f64) {
        self.state.price_store.set(
            ticker,
            PriceData {
                price,
                volume: 1_000_000.0,
                high: price * 1.02,
                low: price * 0.98,
                bid: price - 0.01,
                ask: price + 0.01,
                bid_size: 10_000.0,
                ask_size: 10_000.0,
                timestamp: chrono::Utc::now().timestamp(),
                updated_at: std::time::Instant::now(),
            },
        );
    }
}
