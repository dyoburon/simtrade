use dashmap::DashMap;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct PriceData {
    pub price: f64,
    pub volume: f64,
    pub high: f64,
    pub low: f64,
    pub bid: f64,
    pub ask: f64,
    pub bid_size: f64,
    pub ask_size: f64,
    pub timestamp: i64,
    pub updated_at: Instant,
}

pub struct PriceStore {
    prices: DashMap<String, PriceData>,
}

impl PriceStore {
    pub fn new() -> Self {
        Self {
            prices: DashMap::new(),
        }
    }

    pub fn set(&self, ticker: &str, data: PriceData) {
        self.prices.insert(ticker.to_string(), data);
    }

    pub fn get(&self, ticker: &str) -> Option<PriceData> {
        self.prices.get(ticker).map(|r| r.clone())
    }
}
