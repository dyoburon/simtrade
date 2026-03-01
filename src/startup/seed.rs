use std::collections::HashMap;

use sqlx::PgPool;

use crate::db::postgres::{load_balances_bulk, load_positions_bulk};
use crate::firestore::client::FirestoreClient;
use crate::store::entry_store::{EntryState, EntryStore, Position};

const STARTING_BALANCE: f64 = 100_000.0;

/// Seed all portfolios from Firestore + Postgres into the in-memory store.
pub async fn seed_portfolios(
    firestore: &FirestoreClient,
    pg: &PgPool,
    entry_store: &EntryStore,
    default_balance: f64,
) -> anyhow::Result<()> {
    // Load all portfolios from Firestore
    let portfolios = firestore
        .query("portfolios", vec![], None, None)
        .await?;

    if portfolios.is_empty() {
        tracing::info!("[Seed] No portfolios found");
        return Ok(());
    }

    // Collect portfolio IDs
    let portfolio_ids: Vec<String> = portfolios
        .iter()
        .filter_map(|p| p["_id"].as_str().map(|s| s.to_string()))
        .collect();

    // Load financial state from Postgres
    let balances = load_balances_bulk(pg, &portfolio_ids).await.unwrap_or_default();
    let pg_positions = load_positions_bulk(pg, &portfolio_ids).await.unwrap_or_default();

    // Build lookup maps
    let mut balance_map: HashMap<String, (f64, i32)> = HashMap::new();
    for b in &balances {
        balance_map.insert(b.entry_id.clone(), (b.cash_balance, b.trade_count));
    }

    let mut position_map: HashMap<String, HashMap<String, Position>> = HashMap::new();
    for p in &pg_positions {
        position_map
            .entry(p.entry_id.clone())
            .or_default()
            .insert(
                p.ticker.clone(),
                Position {
                    shares: p.shares,
                    avg_cost: p.avg_cost,
                    invested: p.invested,
                },
            );
    }

    // Seed each portfolio
    let mut count = 0;
    for portfolio_data in &portfolios {
        let pid = match portfolio_data["_id"].as_str() {
            Some(id) => id,
            None => continue,
        };

        let members: std::collections::HashSet<String> = portfolio_data
            .get("member_uids")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        // Use Postgres balance if available, otherwise Firestore
        let (balance, trade_count) = balance_map
            .get(pid)
            .copied()
            .unwrap_or_else(|| {
                let fb = portfolio_data
                    .get("cash_balance")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(default_balance.max(STARTING_BALANCE));
                (fb, 0)
            });

        let positions = position_map.remove(pid).unwrap_or_default();

        let owner_uid = portfolio_data
            .get("owner_uid")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let state = EntryState {
            balance,
            positions,
            trade_count: trade_count as u32,
            members,
            owner_uid,
            dayvol: HashMap::new(),
        };

        entry_store.seed_entry(pid, state);
        count += 1;
    }

    tracing::info!(
        "[Seed] Seeded {count} portfolios ({} with Postgres state)",
        balance_map.len()
    );

    Ok(())
}
