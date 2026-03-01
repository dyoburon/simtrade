use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::firestore::client::FirestoreClient;

pub struct ApiKeyAuth {
    firestore: Arc<FirestoreClient>,
    key_prefix: String,
}

#[derive(Debug, Clone)]
pub struct ApiKeyUser {
    pub uid: String,
    pub email: String,
    pub name: String,
}

impl ApiKeyAuth {
    pub fn new(firestore: Arc<FirestoreClient>, key_prefix: String) -> Self {
        Self { firestore, key_prefix }
    }

    /// Validate an API key by hashing and looking up in Firestore.
    /// Returns user info on success, None if invalid.
    pub async fn validate(&self, key: &str) -> Option<ApiKeyUser> {
        if !key.starts_with(&self.key_prefix) {
            return None;
        }

        let hash = sha256_hex(key);

        // 1. Look up api_keys/{hash} to get uid
        let lookup_doc = self
            .firestore
            .get_document("api_keys", &hash)
            .await
            .ok()??;

        let uid = lookup_doc
            .get("uid")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())?;

        // 2. Look up users/{uid} to get email + name
        let user_doc = self
            .firestore
            .get_document("users", &uid)
            .await
            .ok()??;

        let email = user_doc
            .get("email")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let name = user_doc
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        Some(ApiKeyUser { uid, email, name })
    }
}

pub fn sha256_hex(input: &str) -> String {
    let hash = Sha256::digest(input.as_bytes());
    hex::encode(hash)
}
