use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use tokio::sync::mpsc;

use crate::db::postgres::{insert_trades_bulk, replace_positions, upsert_entry_balance};
use crate::store::entry_store::EntryStore;
use crate::store::trade_queue::TradeRecord;

const FLUSH_INTERVAL: Duration = Duration::from_secs(5);
const BATCH_SIZE: usize = 10_000;

/// Background task: drains trade queue and dirty entry state into Postgres.
///
/// Runs in a loop:
/// 1. Drain up to BATCH_SIZE trades from the mpsc channel -> bulk INSERT
/// 2. Drain dirty entry IDs -> upsert balance + replace positions
pub async fn run(
    mut trade_rx: mpsc::Receiver<TradeRecord>,
    pg: PgPool,
    entry_store: Arc<EntryStore>,
) {
    tracing::info!("[TradeFlusher] Started (interval={FLUSH_INTERVAL:?}, batch_size={BATCH_SIZE})");

    let mut interval = tokio::time::interval(FLUSH_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        // Wait for next tick or first trade to arrive
        tokio::select! {
            _ = interval.tick() => {}
            Some(first) = trade_rx.recv() => {
                flush_trades_batch(&pg, &mut trade_rx, Some(first)).await;
                flush_dirty_state(&pg, &entry_store).await;
                continue;
            }
        }

        // Interval fired -- flush whatever we have
        flush_trades_batch(&pg, &mut trade_rx, None).await;
        flush_dirty_state(&pg, &entry_store).await;
    }
}

/// Drain up to BATCH_SIZE trades from the channel and bulk-insert to Postgres.
async fn flush_trades_batch(
    pg: &PgPool,
    rx: &mut mpsc::Receiver<TradeRecord>,
    first: Option<TradeRecord>,
) {
    let mut batch: Vec<TradeRecord> = Vec::with_capacity(BATCH_SIZE);

    if let Some(t) = first {
        batch.push(t);
    }

    // Non-blocking drain
    while batch.len() < BATCH_SIZE {
        match rx.try_recv() {
            Ok(t) => batch.push(t),
            Err(_) => break,
        }
    }

    if batch.is_empty() {
        return;
    }

    let count = batch.len();
    match insert_trades_bulk(pg, &batch).await {
        Ok(()) => {
            tracing::info!("[TradeFlusher] Flushed {count} trades to Postgres");
        }
        Err(e) => {
            tracing::error!("[TradeFlusher] Postgres error, {count} trades lost: {e}");
        }
    }
}

/// Flush dirty entry state (balances + positions) to Postgres.
async fn flush_dirty_state(pg: &PgPool, entry_store: &EntryStore) {
    let dirty = entry_store.drain_dirty();
    if dirty.is_empty() {
        return;
    }

    let count = dirty.len();
    let mut success = 0;
    let mut failed = Vec::new();

    for entry_id in &dirty {
        let snapshot = match entry_store.snapshot(entry_id).await {
            Some(s) => s,
            None => continue,
        };

        // Upsert balance + trade count
        if let Err(e) = upsert_entry_balance(
            pg,
            entry_id,
            snapshot.balance,
            snapshot.trade_count as i32,
        )
        .await
        {
            tracing::error!("[TradeFlusher] Balance upsert failed for {entry_id}: {e}");
            failed.push(entry_id.clone());
            continue;
        }

        // Replace positions
        if let Err(e) = replace_positions(pg, entry_id, &snapshot.positions).await {
            tracing::error!("[TradeFlusher] Position replace failed for {entry_id}: {e}");
            failed.push(entry_id.clone());
            continue;
        }

        success += 1;
    }

    // Re-mark failed entries as dirty for retry
    for entry_id in &failed {
        entry_store.mark_dirty(entry_id);
    }

    if success > 0 {
        tracing::info!("[TradeFlusher] Synced state for {success}/{count} portfolios");
    }
    if !failed.is_empty() {
        tracing::warn!(
            "[TradeFlusher] Failed {} portfolios (will retry): {:?}",
            failed.len(),
            failed
        );
    }
}
