use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};

use crate::store::entry_store::Position;
use crate::store::trade_queue::TradeRecord;

/// Create tables if they don't exist. Called once at startup.
pub async fn init_schema(pg: &PgPool) -> anyhow::Result<()> {
    sqlx::raw_sql(
        r#"
        CREATE TABLE IF NOT EXISTS trades (
            id              BIGSERIAL PRIMARY KEY,
            entry_id        VARCHAR(64) NOT NULL,
            ticker          VARCHAR(10) NOT NULL,
            side            VARCHAR(4) NOT NULL,
            shares          DOUBLE PRECISION NOT NULL,
            fill_price      DOUBLE PRECISION NOT NULL,
            executed_at     TIMESTAMPTZ NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_trades_entry ON trades (entry_id, executed_at DESC);

        CREATE TABLE IF NOT EXISTS entry_balances (
            entry_id        VARCHAR(64) PRIMARY KEY,
            cash_balance    DOUBLE PRECISION NOT NULL DEFAULT 100000.00,
            trade_count     INTEGER NOT NULL DEFAULT 0,
            updated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
        );

        CREATE TABLE IF NOT EXISTS positions (
            entry_id        VARCHAR(64) NOT NULL,
            ticker          VARCHAR(10) NOT NULL,
            shares          DOUBLE PRECISION NOT NULL DEFAULT 0,
            avg_cost        DOUBLE PRECISION NOT NULL DEFAULT 0,
            invested        DOUBLE PRECISION NOT NULL DEFAULT 0,
            updated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            PRIMARY KEY (entry_id, ticker)
        );
        CREATE INDEX IF NOT EXISTS idx_positions_entry ON positions (entry_id);
        "#,
    )
    .execute(pg)
    .await?;

    tracing::info!("[Postgres] Schema initialized");
    Ok(())
}

/// Bulk insert trades using UNNEST arrays.
pub async fn insert_trades_bulk(pg: &PgPool, records: &[TradeRecord]) -> anyhow::Result<()> {
    if records.is_empty() {
        return Ok(());
    }

    let entry_ids: Vec<&str> = records.iter().map(|r| r.entry_id.as_str()).collect();
    let tickers: Vec<&str> = records.iter().map(|r| r.ticker.as_str()).collect();
    let sides: Vec<&str> = records.iter().map(|r| r.side.as_str()).collect();
    let shares: Vec<f64> = records.iter().map(|r| r.shares).collect();
    let prices: Vec<f64> = records.iter().map(|r| r.fill_price).collect();
    let timestamps: Vec<DateTime<Utc>> = records.iter().map(|r| r.executed_at).collect();

    sqlx::query(
        r#"
        INSERT INTO trades (entry_id, ticker, side, shares, fill_price, executed_at)
        SELECT * FROM UNNEST($1::text[], $2::text[], $3::text[], $4::float8[], $5::float8[], $6::timestamptz[])
        "#,
    )
    .persistent(false)
    .bind(&entry_ids)
    .bind(&tickers)
    .bind(&sides)
    .bind(&shares)
    .bind(&prices)
    .bind(&timestamps)
    .execute(pg)
    .await?;

    Ok(())
}

/// Upsert entry balance + trade count.
pub async fn upsert_entry_balance(
    pg: &PgPool,
    entry_id: &str,
    balance: f64,
    trade_count: i32,
) -> anyhow::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO entry_balances (entry_id, cash_balance, trade_count, updated_at)
        VALUES ($1, $2, $3, NOW())
        ON CONFLICT (entry_id) DO UPDATE SET
            cash_balance = EXCLUDED.cash_balance,
            trade_count = EXCLUDED.trade_count,
            updated_at = NOW()
        "#,
    )
    .persistent(false)
    .bind(entry_id)
    .bind(balance)
    .bind(trade_count)
    .execute(pg)
    .await?;

    Ok(())
}

/// Delete + re-insert all positions for an entry (clean slate approach).
pub async fn replace_positions(
    pg: &PgPool,
    entry_id: &str,
    positions: &HashMap<String, Position>,
) -> anyhow::Result<()> {
    let mut tx = pg.begin().await?;

    sqlx::query("DELETE FROM positions WHERE entry_id = $1")
        .persistent(false)
        .bind(entry_id)
        .execute(&mut *tx)
        .await?;

    if !positions.is_empty() {
        let entry_ids: Vec<&str> = positions.keys().map(|_| entry_id).collect();
        let tickers: Vec<&str> = positions.keys().map(|k| k.as_str()).collect();
        let shares: Vec<f64> = positions.values().map(|p| p.shares).collect();
        let avg_costs: Vec<f64> = positions.values().map(|p| p.avg_cost).collect();
        let invested: Vec<f64> = positions.values().map(|p| p.invested).collect();

        sqlx::query(
            r#"
            INSERT INTO positions (entry_id, ticker, shares, avg_cost, invested, updated_at)
            SELECT *, NOW() FROM UNNEST($1::text[], $2::text[], $3::float8[], $4::float8[], $5::float8[])
            "#,
        )
        .persistent(false)
        .bind(&entry_ids)
        .bind(&tickers)
        .bind(&shares)
        .bind(&avg_costs)
        .bind(&invested)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

/// Paginated trade history for a portfolio.
#[derive(Debug, serde::Serialize)]
pub struct TradeRow {
    pub id: i64,
    pub ticker: String,
    pub side: String,
    pub shares: f64,
    pub fill_price: f64,
    pub executed_at: DateTime<Utc>,
}

pub async fn get_trade_history(
    pg: &PgPool,
    entry_id: &str,
    limit: i64,
) -> anyhow::Result<Vec<TradeRow>> {
    let rows: Vec<TradeRow> = sqlx::query(
        r#"
        SELECT id, ticker, side, shares, fill_price, executed_at
        FROM trades
        WHERE entry_id = $1
        ORDER BY executed_at DESC
        LIMIT $2
        "#,
    )
    .persistent(false)
    .bind(entry_id)
    .bind(limit)
    .fetch_all(pg)
    .await?
    .iter()
    .map(|row| TradeRow {
        id: row.get("id"),
        ticker: row.get("ticker"),
        side: row.get("side"),
        shares: row.get("shares"),
        fill_price: row.get("fill_price"),
        executed_at: row.get("executed_at"),
    })
    .collect();

    Ok(rows)
}

/// Bulk load balances for startup seeding.
#[derive(Debug)]
pub struct BalanceRow {
    pub entry_id: String,
    pub cash_balance: f64,
    pub trade_count: i32,
}

pub async fn load_balances_bulk(
    pg: &PgPool,
    entry_ids: &[String],
) -> anyhow::Result<Vec<BalanceRow>> {
    let rows: Vec<BalanceRow> = sqlx::query(
        r#"
        SELECT entry_id, cash_balance, COALESCE(trade_count, 0) as trade_count
        FROM entry_balances
        WHERE entry_id = ANY($1::text[])
        "#,
    )
    .persistent(false)
    .bind(entry_ids)
    .fetch_all(pg)
    .await?
    .iter()
    .map(|row| BalanceRow {
        entry_id: row.get("entry_id"),
        cash_balance: row.get("cash_balance"),
        trade_count: row.get("trade_count"),
    })
    .collect();

    Ok(rows)
}

/// Bulk load positions for startup seeding.
#[derive(Debug)]
pub struct PositionRow {
    pub entry_id: String,
    pub ticker: String,
    pub shares: f64,
    pub avg_cost: f64,
    pub invested: f64,
}

pub async fn load_positions_bulk(
    pg: &PgPool,
    entry_ids: &[String],
) -> anyhow::Result<Vec<PositionRow>> {
    let rows: Vec<PositionRow> = sqlx::query(
        r#"
        SELECT entry_id, ticker, shares, avg_cost, invested
        FROM positions
        WHERE entry_id = ANY($1::text[])
        "#,
    )
    .persistent(false)
    .bind(entry_ids)
    .fetch_all(pg)
    .await?
    .iter()
    .map(|row| PositionRow {
        entry_id: row.get("entry_id"),
        ticker: row.get("ticker"),
        shares: row.get("shares"),
        avg_cost: row.get("avg_cost"),
        invested: row.get("invested"),
    })
    .collect();

    Ok(rows)
}
