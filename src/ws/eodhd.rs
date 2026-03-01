use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use lru::LruCache;
use serde_json::json;
use tokio::sync::Mutex;

use crate::store::price_store::{PriceData, PriceStore};

const EODHD_WS_US: &str = "wss://ws.eodhistoricaldata.com/ws/us-quote";
const EODHD_WS_CRYPTO: &str = "wss://ws.eodhistoricaldata.com/ws/crypto";
const MAX_TICKERS: usize = 50;
const RECONNECT_BASE_DELAY: Duration = Duration::from_secs(5);
const RECONNECT_MAX_DELAY: Duration = Duration::from_secs(60);

/// Handle for the EODHD WebSocket pools.
/// Manages two pools (US equities + crypto) each capped at 50 tickers.
pub struct EohdHandle {
    price_store: Arc<PriceStore>,
    us_pool: Arc<WsPool>,
    crypto_pool: Arc<WsPool>,
}

impl EohdHandle {
    pub fn new(price_store: Arc<PriceStore>) -> Self {
        Self {
            price_store: Arc::clone(&price_store),
            us_pool: Arc::new(WsPool::new("us", EODHD_WS_US, false)),
            crypto_pool: Arc::new(WsPool::new("crypto", EODHD_WS_CRYPTO, true)),
        }
    }

    /// Start both WebSocket pools. Should be called once at startup.
    pub async fn start(&self, api_key: &str) {
        let us = Arc::clone(&self.us_pool);
        let ps1 = Arc::clone(&self.price_store);
        let key1 = api_key.to_string();
        tokio::spawn(async move {
            us.run(&key1, ps1).await;
        });

        let crypto = Arc::clone(&self.crypto_pool);
        let ps2 = Arc::clone(&self.price_store);
        let key2 = api_key.to_string();
        tokio::spawn(async move {
            crypto.run(&key2, ps2).await;
        });

        tracing::info!("[EODHD] Started US + Crypto WebSocket pools");
    }

    /// Subscribe to a ticker on the appropriate pool.
    /// Returns true if subscribed, false if at capacity and eviction failed.
    pub async fn subscribe(&self, ticker: &str) -> bool {
        let pool = if Self::is_crypto(ticker) {
            &self.crypto_pool
        } else {
            &self.us_pool
        };
        pool.subscribe(ticker).await
    }

    /// Check if a ticker is a crypto symbol (e.g. BTC-USD).
    pub fn is_crypto(ticker: &str) -> bool {
        ticker.ends_with("-USD") && !ticker.contains('.')
    }
}

/// A single WebSocket connection pool for one EODHD stream type.
struct WsPool {
    name: String,
    ws_url: String,
    is_crypto: bool,
    subscribed: Mutex<HashSet<String>>,
    /// LRU for eviction — stores ticker → last access time
    lru: Mutex<LruCache<String, Instant>>,
    /// Sender to push subscribe/unsubscribe commands to the WS task
    cmd_tx: tokio::sync::mpsc::Sender<WsCommand>,
    cmd_rx: Mutex<Option<tokio::sync::mpsc::Receiver<WsCommand>>>,
}

enum WsCommand {
    Subscribe(String),
    Unsubscribe(String),
}

impl WsPool {
    fn new(name: &str, ws_url: &str, is_crypto: bool) -> Self {
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::channel(256);
        Self {
            name: name.to_string(),
            ws_url: ws_url.to_string(),
            is_crypto,
            subscribed: Mutex::new(HashSet::new()),
            lru: Mutex::new(LruCache::new(
                std::num::NonZeroUsize::new(MAX_TICKERS).unwrap(),
            )),
            cmd_tx,
            cmd_rx: Mutex::new(Some(cmd_rx)),
        }
    }

    /// Subscribe a ticker. Evicts LRU if at capacity.
    async fn subscribe(&self, ticker: &str) -> bool {
        let ticker = ticker.to_uppercase();

        let mut subs = self.subscribed.lock().await;
        if subs.contains(&ticker) {
            // Touch LRU
            let mut lru = self.lru.lock().await;
            lru.get(&ticker);
            return true;
        }

        if subs.len() >= MAX_TICKERS {
            // Evict LRU
            let mut lru = self.lru.lock().await;
            if let Some((evicted, _)) = lru.pop_lru() {
                subs.remove(&evicted);
                let _ = self.cmd_tx.try_send(WsCommand::Unsubscribe(evicted.clone()));
                tracing::info!("[EODHD/{}] Evicted {evicted} for {ticker}", self.name);
            } else {
                return false;
            }
        }

        subs.insert(ticker.clone());
        let mut lru = self.lru.lock().await;
        lru.put(ticker.clone(), Instant::now());
        let _ = self.cmd_tx.try_send(WsCommand::Subscribe(ticker));

        true
    }

    /// WebSocket connection loop with auto-reconnect.
    async fn run(&self, api_key: &str, price_store: Arc<PriceStore>) {
        let mut cmd_rx = self.cmd_rx.lock().await.take().unwrap();
        let mut reconnect_delay = RECONNECT_BASE_DELAY;

        loop {
            let url = format!("{}?api_token={}", self.ws_url, api_key);

            match tokio_tungstenite::connect_async(&url).await {
                Ok((ws_stream, _)) => {
                    reconnect_delay = RECONNECT_BASE_DELAY; // Reset on success
                    tracing::info!("[EODHD/{}] Connected", self.name);

                    let (mut sink, mut stream) = ws_stream.split();

                    // Resubscribe all tickers
                    {
                        let subs = self.subscribed.lock().await;
                        if !subs.is_empty() {
                            let tickers: Vec<&str> =
                                subs.iter().map(|s| s.as_str()).collect();
                            // Subscribe in batches of 10
                            for batch in tickers.chunks(10) {
                                let symbols = batch.join(",");
                                let msg = json!({"action": "subscribe", "symbols": symbols});
                                if let Err(e) = sink
                                    .send(tokio_tungstenite::tungstenite::Message::Text(
                                        msg.to_string().into(),
                                    ))
                                    .await
                                {
                                    tracing::error!(
                                        "[EODHD/{}] Resubscribe error: {e}",
                                        self.name
                                    );
                                }
                            }
                        }
                    }

                    // Per-ticker throttle for crypto (1/sec)
                    let throttle_sec: f64 = if self.is_crypto { 1.0 } else { 0.0 };
                    let mut last_forwarded: std::collections::HashMap<String, Instant> =
                        std::collections::HashMap::new();

                    // Ping every 30s to keep connection alive (Cloud Run drops idle WS)
                    let mut ping_interval = tokio::time::interval(Duration::from_secs(30));
                    ping_interval.tick().await; // consume first immediate tick

                    // Message counter for sampled logging
                    let msg_count = AtomicU64::new(0);

                    // Main loop: receive messages + process commands
                    loop {
                        tokio::select! {
                            // Keepalive ping
                            _ = ping_interval.tick() => {
                                if let Err(e) = sink.send(
                                    tokio_tungstenite::tungstenite::Message::Ping(vec![].into())
                                ).await {
                                    tracing::error!("[EODHD/{}] Ping error: {e}", self.name);
                                    break;
                                }
                            }
                            // Incoming WS message
                            msg = stream.next() => {
                                match msg {
                                    Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) => {
                                        let n = msg_count.fetch_add(1, Ordering::Relaxed);
                                        // Log first 3 messages + every 100th after that
                                        if n < 3 || n % 100 == 0 {
                                            let preview: String = text.chars().take(200).collect();
                                            tracing::info!(
                                                "[EODHD/{}] msg #{n}: {preview}",
                                                self.name
                                            );
                                        }
                                        Self::handle_message(
                                            &text,
                                            &price_store,
                                            throttle_sec,
                                            &mut last_forwarded,
                                            &self.name,
                                        );
                                    }
                                    Some(Ok(_)) => {} // Ping/Pong/Binary/Close
                                    Some(Err(e)) => {
                                        tracing::error!("[EODHD/{}] WS error: {e}", self.name);
                                        break;
                                    }
                                    None => {
                                        tracing::warn!("[EODHD/{}] WS stream ended", self.name);
                                        break;
                                    }
                                }
                            }
                            // Subscribe/unsubscribe commands
                            cmd = cmd_rx.recv() => {
                                match cmd {
                                    Some(WsCommand::Subscribe(ticker)) => {
                                        let msg = json!({"action": "subscribe", "symbols": &ticker});
                                        tracing::info!(
                                            "[EODHD/{}] Sending subscribe: {}",
                                            self.name, msg
                                        );
                                        if let Err(e) = sink.send(
                                            tokio_tungstenite::tungstenite::Message::Text(msg.to_string().into())
                                        ).await {
                                            tracing::error!("[EODHD/{}] Subscribe send error: {e}", self.name);
                                        }
                                    }
                                    Some(WsCommand::Unsubscribe(ticker)) => {
                                        let msg = json!({"action": "unsubscribe", "symbols": &ticker});
                                        if let Err(e) = sink.send(
                                            tokio_tungstenite::tungstenite::Message::Text(msg.to_string().into())
                                        ).await {
                                            tracing::error!("[EODHD/{}] Unsubscribe send error: {e}", self.name);
                                        }
                                    }
                                    None => break,
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::error!("[EODHD/{}] Connect error: {e}", self.name);
                }
            }

            // Reconnect with exponential backoff
            tracing::info!(
                "[EODHD/{}] Reconnecting in {:?}",
                self.name,
                reconnect_delay
            );
            tokio::time::sleep(reconnect_delay).await;
            reconnect_delay = (reconnect_delay * 2).min(RECONNECT_MAX_DELAY);
        }
    }

    /// Parse and store a price tick.
    fn handle_message(
        text: &str,
        price_store: &PriceStore,
        throttle_sec: f64,
        last_forwarded: &mut std::collections::HashMap<String, Instant>,
        pool_name: &str,
    ) {
        let data: serde_json::Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(_) => return,
        };

        // Normalize ticker to uppercase to match resolve_prices lookups
        let ticker = match data.get("s").and_then(|v| v.as_str()) {
            Some(s) => s.to_uppercase(),
            None => return,
        };

        // Throttle synthetic interpolation ticks (crypto)
        if throttle_sec > 0.0 {
            let now = Instant::now();
            if let Some(last) = last_forwarded.get(&ticker) {
                if now.duration_since(*last).as_secs_f64() < throttle_sec {
                    return;
                }
            }
            last_forwarded.insert(ticker.clone(), now);
        }

        // US quote stream: {"s":"AAPL","ap":227.33,"as":200,"bp":227.30,"bs":100,"t":...}
        let price_data = if data.get("ap").is_some() && data.get("bp").is_some() {
            let ask = parse_f64(&data["ap"]);
            let bid = parse_f64(&data["bp"]);
            let mid = if ask > 0.0 && bid > 0.0 {
                (ask + bid) / 2.0
            } else if ask > 0.0 {
                ask
            } else {
                bid
            };
            PriceData {
                price: mid,
                volume: 0.0,
                high: 0.0,
                low: 0.0,
                bid,
                ask,
                bid_size: parse_f64(&data["bs"]),
                ask_size: parse_f64(&data["as"]),
                timestamp: parse_i64(&data["t"]),
                updated_at: Instant::now(),
            }
        } else {
            // Crypto trade stream: {"s":"BTC-USD","p":"66543.49","q":"1",...,"t":...}
            // Note: EODHD sends numeric values as strings in the crypto stream.
            // "q" is per-trade quantity, not daily volume — leave volume at 0
            // so the trade engine uses its default (1M).
            PriceData {
                price: parse_f64(&data["p"]),
                volume: 0.0,
                high: 0.0,
                low: 0.0,
                bid: 0.0,
                ask: 0.0,
                bid_size: 0.0,
                ask_size: 0.0,
                timestamp: parse_i64(&data["t"]),
                updated_at: Instant::now(),
            }
        };

        tracing::debug!(
            "[EODHD/{pool_name}] Stored {ticker} price={:.4}",
            price_data.price
        );
        price_store.set(&ticker, price_data);
    }
}

/// Parse a JSON value as f64, handling both number and string-encoded numbers.
/// EODHD sends numeric values as strings in the crypto stream.
fn parse_f64(v: &serde_json::Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
        .unwrap_or(0.0)
}

/// Parse a JSON value as i64, handling both number and string-encoded numbers.
fn parse_i64(v: &serde_json::Value) -> i64 {
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        .unwrap_or(0)
}
