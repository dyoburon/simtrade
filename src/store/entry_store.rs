use dashmap::DashMap;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Debug, Clone, Serialize)]
pub struct Position {
    pub shares: f64,
    pub invested: f64,
    pub avg_cost: f64,
}

#[derive(Debug)]
pub struct EntryState {
    pub balance: f64,
    pub positions: HashMap<String, Position>,
    pub trade_count: u32,
    pub members: HashSet<String>,
    pub owner_uid: String,
    pub dayvol: HashMap<(String, String), f64>,
}

#[derive(Debug, Clone)]
pub struct EntrySnapshot {
    pub balance: f64,
    pub trade_count: u32,
    pub positions: HashMap<String, Position>,
}

/// Result of an execute_trade call.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum TradeResult {
    Ok {
        ok: bool,
        new_balance: f64,
        new_shares: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        avg_cost: Option<f64>,
    },
    Err {
        err: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        available: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        required: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        requested: Option<f64>,
    },
}

impl TradeResult {
    pub fn is_ok(&self) -> bool {
        matches!(self, TradeResult::Ok { .. })
    }
}

pub struct EntryStore {
    entries: DashMap<String, Arc<Mutex<EntryState>>>,
    dirty: DashMap<String, ()>,
}

impl EntryStore {
    pub fn new() -> Self {
        Self {
            entries: DashMap::new(),
            dirty: DashMap::new(),
        }
    }

    pub fn seed_entry(&self, entry_id: &str, state: EntryState) {
        self.entries
            .insert(entry_id.to_string(), Arc::new(Mutex::new(state)));
        tracing::info!("[EntryStore] Seeded portfolio {entry_id}");
    }

    pub fn get_entry_lock(&self, entry_id: &str) -> Option<Arc<Mutex<EntryState>>> {
        self.entries.get(entry_id).map(|r| Arc::clone(r.value()))
    }

    pub fn mark_dirty(&self, entry_id: &str) {
        self.dirty.insert(entry_id.to_string(), ());
    }

    pub fn drain_dirty(&self) -> Vec<String> {
        let keys: Vec<String> = self.dirty.iter().map(|r| r.key().clone()).collect();
        for key in &keys {
            self.dirty.remove(key);
        }
        keys
    }

    /// Atomic balance + position update.
    pub async fn execute_trade(
        &self,
        entry_id: &str,
        side: &str,
        ticker: &str,
        shares: f64,
        fill_price: f64,
        date_str: &str,
    ) -> TradeResult {
        let lock = match self.get_entry_lock(entry_id) {
            Some(l) => l,
            None => {
                return TradeResult::Err {
                    err: "entry_not_found".into(),
                    available: None,
                    required: None,
                    requested: None,
                }
            }
        };

        let mut entry = lock.lock().await;
        let total = shares * fill_price;

        let default_pos = Position {
            shares: 0.0,
            invested: 0.0,
            avg_cost: 0.0,
        };
        let pos = entry
            .positions
            .get(ticker)
            .cloned()
            .unwrap_or(default_pos);

        if side == "buy" {
            if total > entry.balance {
                return TradeResult::Err {
                    err: "insufficient_cash".into(),
                    available: Some(entry.balance),
                    required: Some(total),
                    requested: None,
                };
            }

            let new_shares = pos.shares + shares;
            let new_invested = pos.invested + total;
            let new_avg_cost = new_invested / new_shares;

            entry.balance -= total;
            entry.positions.insert(
                ticker.to_string(),
                Position {
                    shares: new_shares,
                    invested: new_invested,
                    avg_cost: new_avg_cost,
                },
            );

            let dayvol_key = (ticker.to_string(), date_str.to_string());
            *entry.dayvol.entry(dayvol_key).or_insert(0.0) += shares;
            entry.trade_count += 1;

            let new_balance = entry.balance;
            drop(entry);
            self.mark_dirty(entry_id);

            TradeResult::Ok {
                ok: true,
                new_balance,
                new_shares,
                avg_cost: Some(new_avg_cost),
            }
        } else {
            // sell
            if shares > pos.shares {
                return TradeResult::Err {
                    err: "insufficient_shares".into(),
                    available: Some(pos.shares),
                    required: None,
                    requested: Some(shares),
                };
            }

            let mut new_shares = pos.shares - shares;
            let new_balance = entry.balance + total;
            entry.balance = new_balance;

            if new_shares <= 0.0 {
                entry.positions.remove(ticker);
                new_shares = 0.0;
            } else {
                let proportion = new_shares / pos.shares;
                let new_invested = pos.invested * proportion;
                entry.positions.insert(
                    ticker.to_string(),
                    Position {
                        shares: new_shares,
                        invested: new_invested,
                        avg_cost: pos.avg_cost,
                    },
                );
            }

            let dayvol_key = (ticker.to_string(), date_str.to_string());
            *entry.dayvol.entry(dayvol_key).or_insert(0.0) += shares;
            entry.trade_count += 1;

            drop(entry);
            self.mark_dirty(entry_id);

            TradeResult::Ok {
                ok: true,
                new_balance,
                new_shares,
                avg_cost: None,
            }
        }
    }

    pub async fn snapshot(&self, entry_id: &str) -> Option<EntrySnapshot> {
        let lock = self.get_entry_lock(entry_id)?;
        let entry = lock.lock().await;
        Some(EntrySnapshot {
            balance: entry.balance,
            trade_count: entry.trade_count,
            positions: entry
                .positions
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        })
    }

    pub async fn get_balance(&self, entry_id: &str) -> Option<f64> {
        let lock = self.get_entry_lock(entry_id)?;
        let entry = lock.lock().await;
        Some(entry.balance)
    }

    pub async fn get_positions(&self, entry_id: &str) -> Option<HashMap<String, Position>> {
        let lock = self.get_entry_lock(entry_id)?;
        let entry = lock.lock().await;
        Some(entry.positions.clone())
    }

    pub async fn get_trade_count(&self, entry_id: &str) -> Option<u32> {
        let lock = self.get_entry_lock(entry_id)?;
        let entry = lock.lock().await;
        Some(entry.trade_count)
    }

    pub async fn get_members(&self, entry_id: &str) -> Option<HashSet<String>> {
        let lock = self.get_entry_lock(entry_id)?;
        let entry = lock.lock().await;
        Some(entry.members.clone())
    }

    pub async fn get_daily_volume(
        &self,
        entry_id: &str,
        ticker: &str,
        date_str: &str,
    ) -> f64 {
        let lock = match self.get_entry_lock(entry_id) {
            Some(l) => l,
            None => return 0.0,
        };
        let entry = lock.lock().await;
        let key = (ticker.to_string(), date_str.to_string());
        entry.dayvol.get(&key).copied().unwrap_or(0.0)
    }

    pub fn all_entry_ids(&self) -> Vec<String> {
        self.entries.iter().map(|r| r.key().clone()).collect()
    }
}

/// Helper to create an EntryState with defaults.
pub fn new_entry_state(
    balance: f64,
    owner_uid: &str,
    member_uids: Vec<String>,
) -> EntryState {
    EntryState {
        balance,
        positions: HashMap::new(),
        trade_count: 0,
        members: member_uids.into_iter().collect(),
        owner_uid: owner_uid.to_string(),
        dayvol: HashMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store() -> EntryStore {
        let store = EntryStore::new();
        store.seed_entry(
            "entry1",
            new_entry_state(100_000.0, "user1", vec!["user1".into()]),
        );
        store
    }

    #[tokio::test]
    async fn test_buy_reduces_balance() {
        let store = test_store();
        let result = store.execute_trade("entry1", "buy", "AAPL", 10.0, 150.0, "2026-03-01").await;
        assert!(result.is_ok());

        let balance = store.get_balance("entry1").await.unwrap();
        assert!((balance - 98_500.0).abs() < 0.01);
    }

    #[tokio::test]
    async fn test_buy_creates_position() {
        let store = test_store();
        store.execute_trade("entry1", "buy", "AAPL", 10.0, 150.0, "2026-03-01").await;

        let positions = store.get_positions("entry1").await.unwrap();
        let pos = positions.get("AAPL").unwrap();
        assert!((pos.shares - 10.0).abs() < 0.001);
        assert!((pos.avg_cost - 150.0).abs() < 0.01);
        assert!((pos.invested - 1500.0).abs() < 0.01);
    }

    #[tokio::test]
    async fn test_buy_updates_avg_cost() {
        let store = test_store();
        store.execute_trade("entry1", "buy", "AAPL", 10.0, 100.0, "2026-03-01").await;
        store.execute_trade("entry1", "buy", "AAPL", 10.0, 200.0, "2026-03-01").await;

        let positions = store.get_positions("entry1").await.unwrap();
        let pos = positions.get("AAPL").unwrap();
        assert!((pos.shares - 20.0).abs() < 0.001);
        assert!((pos.avg_cost - 150.0).abs() < 0.01);
    }

    #[tokio::test]
    async fn test_sell_increases_balance() {
        let store = test_store();
        store.execute_trade("entry1", "buy", "AAPL", 10.0, 150.0, "2026-03-01").await;
        let result = store.execute_trade("entry1", "sell", "AAPL", 5.0, 160.0, "2026-03-01").await;
        assert!(result.is_ok());

        let balance = store.get_balance("entry1").await.unwrap();
        assert!((balance - 99_300.0).abs() < 0.01);
    }

    #[tokio::test]
    async fn test_sell_all_removes_position() {
        let store = test_store();
        store.execute_trade("entry1", "buy", "AAPL", 10.0, 150.0, "2026-03-01").await;
        store.execute_trade("entry1", "sell", "AAPL", 10.0, 160.0, "2026-03-01").await;

        let positions = store.get_positions("entry1").await.unwrap();
        assert!(positions.get("AAPL").is_none());
    }

    #[tokio::test]
    async fn test_sell_partial_keeps_avg_cost() {
        let store = test_store();
        store.execute_trade("entry1", "buy", "AAPL", 10.0, 150.0, "2026-03-01").await;
        store.execute_trade("entry1", "sell", "AAPL", 5.0, 200.0, "2026-03-01").await;

        let positions = store.get_positions("entry1").await.unwrap();
        let pos = positions.get("AAPL").unwrap();
        assert!((pos.shares - 5.0).abs() < 0.001);
        assert!((pos.avg_cost - 150.0).abs() < 0.01);
    }

    #[tokio::test]
    async fn test_insufficient_cash() {
        let store = test_store();
        let result = store.execute_trade("entry1", "buy", "AAPL", 1000.0, 150.0, "2026-03-01").await;
        assert!(!result.is_ok());
        match result {
            TradeResult::Err { err, .. } => assert_eq!(err, "insufficient_cash"),
            _ => panic!("Expected error"),
        }
    }

    #[tokio::test]
    async fn test_insufficient_shares() {
        let store = test_store();
        store.execute_trade("entry1", "buy", "AAPL", 10.0, 100.0, "2026-03-01").await;
        let result = store.execute_trade("entry1", "sell", "AAPL", 20.0, 100.0, "2026-03-01").await;
        assert!(!result.is_ok());
        match result {
            TradeResult::Err { err, .. } => assert_eq!(err, "insufficient_shares"),
            _ => panic!("Expected error"),
        }
    }

    #[tokio::test]
    async fn test_entry_not_found() {
        let store = test_store();
        let result = store.execute_trade("nonexistent", "buy", "AAPL", 10.0, 100.0, "2026-03-01").await;
        assert!(!result.is_ok());
        match result {
            TradeResult::Err { err, .. } => assert_eq!(err, "entry_not_found"),
            _ => panic!("Expected error"),
        }
    }

    #[tokio::test]
    async fn test_trade_count_increments() {
        let store = test_store();
        store.execute_trade("entry1", "buy", "AAPL", 5.0, 100.0, "2026-03-01").await;
        store.execute_trade("entry1", "buy", "MSFT", 5.0, 200.0, "2026-03-01").await;
        store.execute_trade("entry1", "sell", "AAPL", 5.0, 110.0, "2026-03-01").await;

        let count = store.get_trade_count("entry1").await.unwrap();
        assert_eq!(count, 3);
    }

    #[tokio::test]
    async fn test_dayvol_accumulates() {
        let store = test_store();
        store.execute_trade("entry1", "buy", "AAPL", 10.0, 100.0, "2026-03-01").await;
        store.execute_trade("entry1", "buy", "AAPL", 5.0, 105.0, "2026-03-01").await;

        let vol = store.get_daily_volume("entry1", "AAPL", "2026-03-01").await;
        assert!((vol - 15.0).abs() < 0.001);
    }

    #[tokio::test]
    async fn test_dirty_tracking() {
        let store = test_store();
        assert!(store.drain_dirty().is_empty());

        store.execute_trade("entry1", "buy", "AAPL", 5.0, 100.0, "2026-03-01").await;
        let dirty = store.drain_dirty();
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty[0], "entry1");

        assert!(store.drain_dirty().is_empty());
    }

    #[tokio::test]
    async fn test_snapshot() {
        let store = test_store();
        store.execute_trade("entry1", "buy", "AAPL", 10.0, 100.0, "2026-03-01").await;

        let snap = store.snapshot("entry1").await.unwrap();
        assert!((snap.balance - 99_000.0).abs() < 0.01);
        assert_eq!(snap.trade_count, 1);
        assert!(snap.positions.contains_key("AAPL"));
    }

    #[tokio::test]
    async fn test_multiple_tickers() {
        let store = test_store();
        store.execute_trade("entry1", "buy", "AAPL", 10.0, 150.0, "2026-03-01").await;
        store.execute_trade("entry1", "buy", "MSFT", 5.0, 400.0, "2026-03-01").await;

        let positions = store.get_positions("entry1").await.unwrap();
        assert_eq!(positions.len(), 2);
        assert!((positions["AAPL"].shares - 10.0).abs() < 0.001);
        assert!((positions["MSFT"].shares - 5.0).abs() < 0.001);

        let balance = store.get_balance("entry1").await.unwrap();
        assert!((balance - 96_500.0).abs() < 0.01);
    }
}
