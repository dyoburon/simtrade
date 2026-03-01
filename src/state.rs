use std::sync::Arc;
use tokio::sync::mpsc;

use crate::auth::api_key::ApiKeyAuth;
use crate::auth::firebase::FirebaseAuth;
use crate::config::Config;
use crate::firestore::client::FirestoreClient;
use crate::store::entry_store::EntryStore;
use crate::store::price_store::PriceStore;
use crate::store::rate_limiter::RateLimiter;
use crate::store::trade_queue::TradeRecord;
use crate::ws::eodhd::EohdHandle;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub pg: sqlx::PgPool,
    pub price_store: Arc<PriceStore>,
    pub entry_store: Arc<EntryStore>,
    pub rate_limiter: Arc<RateLimiter>,
    pub trade_tx: mpsc::Sender<TradeRecord>,
    pub firestore: Arc<FirestoreClient>,
    pub firebase_auth: Arc<FirebaseAuth>,
    pub api_key_auth: Arc<ApiKeyAuth>,
    pub eodhd: Arc<EohdHandle>,
}
