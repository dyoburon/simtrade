use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use tokio::sync::RwLock;

const GOOGLE_CERTS_URL: &str =
    "https://www.googleapis.com/robot/v1/metadata/x509/securetoken@system.gserviceaccount.com";

/// Cached JWKS (Google public keys for Firebase token verification).
struct JwksCache {
    keys: HashMap<String, DecodingKey>,
    fetched_at: Instant,
    max_age: Duration,
}

pub struct FirebaseAuth {
    project_id: String,
    cache: Arc<RwLock<Option<JwksCache>>>,
    http: reqwest::Client,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct FirebaseClaims {
    pub sub: String,
    pub email: Option<String>,
    pub name: Option<String>,
    pub picture: Option<String>,
}

impl FirebaseAuth {
    pub fn new(project_id: &str, http: reqwest::Client) -> Self {
        Self {
            project_id: project_id.to_string(),
            cache: Arc::new(RwLock::new(None)),
            http,
        }
    }

    /// Verify a Firebase ID token. Returns claims on success, None on failure.
    pub async fn verify_token(&self, token: &str) -> Option<FirebaseClaims> {
        // Decode header to get kid
        let header = decode_header(token).ok()?;
        let kid = header.kid?;

        // Get the decoding key for this kid
        let key = self.get_key(&kid).await?;

        // Build validation
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_audience(&[&self.project_id]);
        validation.set_issuer(&[format!(
            "https://securetoken.google.com/{}",
            self.project_id
        )]);
        validation.validate_exp = true;

        // Decode and validate
        let token_data = decode::<FirebaseClaims>(token, &key, &validation).ok()?;
        Some(token_data.claims)
    }

    /// Get the decoding key for a given kid. Fetches/refreshes JWKS if needed.
    async fn get_key(&self, kid: &str) -> Option<DecodingKey> {
        // Try cache first
        {
            let cache = self.cache.read().await;
            if let Some(ref jwks) = *cache {
                if jwks.fetched_at.elapsed() < jwks.max_age {
                    return jwks.keys.get(kid).cloned();
                }
            }
        }

        // Cache miss or expired — refresh
        self.refresh_keys().await;

        // Try again
        let cache = self.cache.read().await;
        cache.as_ref()?.keys.get(kid).cloned()
    }

    /// Fetch Google's public keys and update the cache.
    async fn refresh_keys(&self) {
        let response = match self.http.get(GOOGLE_CERTS_URL).send().await {
            Ok(r) => r,
            Err(e) => {
                tracing::error!("Failed to fetch Firebase JWKS: {e}");
                return;
            }
        };

        // Parse max-age from Cache-Control header
        let max_age = response
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok())
            .and_then(parse_max_age)
            .unwrap_or(Duration::from_secs(3600));

        let certs: HashMap<String, String> = match response.json().await {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("Failed to parse Firebase JWKS: {e}");
                return;
            }
        };

        // Convert PEM certificates to DecodingKeys
        let mut keys = HashMap::new();
        for (kid, pem) in certs {
            match DecodingKey::from_rsa_pem(pem.as_bytes()) {
                Ok(key) => {
                    keys.insert(kid, key);
                }
                Err(e) => {
                    tracing::warn!("Failed to parse cert for kid: {e}");
                }
            }
        }

        let mut cache = self.cache.write().await;
        *cache = Some(JwksCache {
            keys,
            fetched_at: Instant::now(),
            max_age,
        });

        tracing::info!("[FirebaseAuth] Refreshed JWKS ({} keys)", cache.as_ref().unwrap().keys.len());
    }
}

/// Parse `max-age=NNN` from a Cache-Control header value.
fn parse_max_age(header: &str) -> Option<Duration> {
    for part in header.split(',') {
        let part = part.trim();
        if let Some(val) = part.strip_prefix("max-age=") {
            if let Ok(secs) = val.trim().parse::<u64>() {
                return Some(Duration::from_secs(secs));
            }
        }
    }
    None
}
