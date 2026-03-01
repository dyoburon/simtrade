use chrono::{DateTime, Utc};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub struct TradeRecord {
    pub entry_id: String,
    pub ticker: String,
    pub side: String,
    pub shares: f64,
    pub fill_price: f64,
    pub executed_at: DateTime<Utc>,
}

pub fn make_trade_channel(capacity: usize) -> (mpsc::Sender<TradeRecord>, mpsc::Receiver<TradeRecord>) {
    mpsc::channel(capacity)
}
