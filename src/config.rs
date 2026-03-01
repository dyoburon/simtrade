use anyhow::{Context, Result};

#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    pub database_url: String,
    pub eodhd_api_key: String,
    pub firebase_project_id: String,
    pub firebase_service_account_json: Option<String>,
    pub admin_email: String,
    pub api_key_prefix: String,
    pub allowed_origins: Vec<String>,
    pub default_starting_balance: f64,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let allowed_origins = std::env::var("CORS_ORIGINS")
            .unwrap_or_else(|_| "http://localhost:3000".into())
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let default_starting_balance = std::env::var("DEFAULT_STARTING_BALANCE")
            .unwrap_or_else(|_| "100000".into())
            .parse()
            .unwrap_or(100_000.0);

        Ok(Config {
            port: std::env::var("PORT")
                .unwrap_or_else(|_| "8080".into())
                .parse()
                .context("PORT must be a valid u16")?,
            database_url: std::env::var("DATABASE_URL")
                .context("DATABASE_URL is required")?,
            eodhd_api_key: std::env::var("EODHD_API_KEY")
                .context("EODHD_API_KEY is required")?,
            firebase_project_id: std::env::var("FIREBASE_PROJECT_ID")
                .context("FIREBASE_PROJECT_ID is required")?,
            firebase_service_account_json: std::env::var("FIREBASE_SERVICE_ACCOUNT_JSON").ok(),
            admin_email: std::env::var("ADMIN_EMAIL")
                .context("ADMIN_EMAIL is required")?,
            api_key_prefix: std::env::var("API_KEY_PREFIX")
                .unwrap_or_else(|_| "st_".into()),
            allowed_origins,
            default_starting_balance,
        })
    }
}
