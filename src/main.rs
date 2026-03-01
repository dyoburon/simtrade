use std::net::SocketAddr;
use std::sync::Arc;

use simtrade::auth::api_key::ApiKeyAuth;
use simtrade::auth::firebase::FirebaseAuth;
use simtrade::config::Config;
use simtrade::db;
use simtrade::firestore::client::FirestoreClient;
use simtrade::routes::build_router;
use simtrade::startup;
use simtrade::state::AppState;
use simtrade::store::entry_store::EntryStore;
use simtrade::store::price_store::PriceStore;
use simtrade::store::rate_limiter::RateLimiter;
use simtrade::store::trade_queue::make_trade_channel;
use simtrade::workers;
use simtrade::ws::eodhd::EohdHandle;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Load .env
    dotenvy::dotenv().ok();

    // Init tracing
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("simtrade=info".parse().unwrap()),
        )
        .init();

    // Load config
    let config = Config::from_env()?;
    let port = config.port;

    // Connect Postgres
    let pg = sqlx::postgres::PgPoolOptions::new()
        .max_connections(10)
        .connect(&config.database_url)
        .await?;
    tracing::info!("Connected to Postgres");

    // Init Firestore client
    let firestore = Arc::new(FirestoreClient::new(&config.firebase_project_id));

    // Init Firebase auth
    let firebase_auth = Arc::new(FirebaseAuth::new(
        &config.firebase_project_id,
        reqwest::Client::new(),
    ));

    // Init API key auth
    let api_key_auth = Arc::new(ApiKeyAuth::new(Arc::clone(&firestore), config.api_key_prefix.clone()));

    // Init in-memory stores
    let price_store = Arc::new(PriceStore::new());
    let entry_store = Arc::new(EntryStore::new());
    let rate_limiter = Arc::new(RateLimiter::new(100));

    // Init Postgres schema
    db::postgres::init_schema(&pg).await?;

    // Trade channel (capacity 100K)
    let (trade_tx, trade_rx) = make_trade_channel(100_000);

    // EODHD WebSocket handle
    let eodhd = Arc::new(EohdHandle::new(Arc::clone(&price_store)));

    // Seed portfolios from Firestore + Postgres
    if let Err(e) = startup::seed::seed_portfolios(
        &firestore, &pg, &entry_store, config.default_starting_balance,
    ).await {
        tracing::error!("Seed failed (continuing anyway): {e}");
    }

    // Start EODHD WebSocket pools
    eodhd.start(&config.eodhd_api_key).await;

    // Spawn TradeFlusher
    {
        let pg = pg.clone();
        let es = Arc::clone(&entry_store);
        tokio::spawn(async move {
            workers::trade_flusher::run(trade_rx, pg, es).await;
        });
    }

    // Build state + router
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

    let app = build_router(state);

    // Bind and serve
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    tracing::info!("Listening on {addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}
