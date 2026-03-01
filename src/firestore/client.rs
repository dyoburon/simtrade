use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::RwLock;

/// GCP access token with expiry.
struct GcpToken {
    access_token: String,
    expires_at: Instant,
}

pub struct FirestoreClient {
    project_id: String,
    http: reqwest::Client,
    token_cache: Arc<RwLock<Option<GcpToken>>>,
    /// Base URL for Firestore REST API.
    /// Set via FIRESTORE_EMULATOR_HOST for local dev.
    base_url: String,
    /// Whether we're running against the emulator (skip auth).
    is_emulator: bool,
}

impl FirestoreClient {
    pub fn new(project_id: &str) -> Self {
        let (base_url, is_emulator) = match std::env::var("FIRESTORE_EMULATOR_HOST") {
            Ok(host) => {
                let url = if host.starts_with("http") {
                    host
                } else {
                    format!("http://{host}")
                };
                tracing::info!("[Firestore] Using emulator at {url}");
                (
                    format!(
                        "{url}/v1/projects/{project_id}/databases/(default)/documents"
                    ),
                    true,
                )
            }
            Err(_) => (
                format!(
                    "https://firestore.googleapis.com/v1/projects/{project_id}/databases/(default)/documents"
                ),
                false,
            ),
        };

        Self {
            project_id: project_id.to_string(),
            http: reqwest::Client::new(),
            token_cache: Arc::new(RwLock::new(None)),
            base_url,
            is_emulator,
        }
    }

    // ── Auth ──────────────────────────────────────────────────────────

    /// Get a valid GCP access token. Uses metadata server on Cloud Run,
    /// skips auth entirely on emulator.
    async fn get_token(&self) -> anyhow::Result<String> {
        if self.is_emulator {
            return Ok(String::new());
        }

        // Check cache
        {
            let cache = self.token_cache.read().await;
            if let Some(ref tok) = *cache {
                if tok.expires_at > Instant::now() + Duration::from_secs(30) {
                    return Ok(tok.access_token.clone());
                }
            }
        }

        // Fetch from GCP metadata server
        let resp = self
            .http
            .get("http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token")
            .header("Metadata-Flavor", "Google")
            .send()
            .await?;

        let body: Value = resp.json().await?;
        let access_token = body["access_token"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("No access_token in metadata response"))?
            .to_string();
        let expires_in = body["expires_in"].as_u64().unwrap_or(3600);

        let mut cache = self.token_cache.write().await;
        *cache = Some(GcpToken {
            access_token: access_token.clone(),
            expires_at: Instant::now() + Duration::from_secs(expires_in),
        });

        Ok(access_token)
    }

    /// Build a request with auth headers.
    fn authed_request(
        &self,
        method: reqwest::Method,
        url: &str,
        token: &str,
    ) -> reqwest::RequestBuilder {
        let req = self.http.request(method, url);
        if self.is_emulator {
            req
        } else {
            req.bearer_auth(token)
        }
    }

    // ── CRUD Operations ──────────────────────────────────────────────

    /// GET a single document. Returns decoded fields as flat JSON,
    /// or None if the document doesn't exist.
    pub async fn get_document(
        &self,
        collection: &str,
        doc_id: &str,
    ) -> anyhow::Result<Option<Value>> {
        let token = self.get_token().await?;
        let url = format!("{}/{collection}/{doc_id}", self.base_url);

        let resp = self
            .authed_request(reqwest::Method::GET, &url, &token)
            .send()
            .await?;

        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("Firestore GET {collection}/{doc_id} failed ({status}): {body}");
        }

        let doc: Value = resp.json().await?;
        Ok(Some(decode_document(&doc)))
    }

    /// Create a document with auto-generated ID. Returns the new document ID.
    pub async fn create_document(
        &self,
        collection: &str,
        data: Value,
    ) -> anyhow::Result<String> {
        let token = self.get_token().await?;
        let url = format!("{}/{collection}", self.base_url);

        let body = json!({ "fields": encode_fields(&data) });

        let resp = self
            .authed_request(reqwest::Method::POST, &url, &token)
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("Firestore POST {collection} failed ({status}): {body}");
        }

        let result: Value = resp.json().await?;
        // name = "projects/{id}/databases/(default)/documents/{collection}/{docId}"
        let name = result["name"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("No name in create response"))?;
        let doc_id = name
            .rsplit('/')
            .next()
            .ok_or_else(|| anyhow::anyhow!("Could not parse doc ID from name"))?;

        Ok(doc_id.to_string())
    }

    /// Set a document with a specific ID (creates or overwrites).
    pub async fn set_document(
        &self,
        collection: &str,
        doc_id: &str,
        data: Value,
    ) -> anyhow::Result<()> {
        let token = self.get_token().await?;
        let url = format!("{}/{collection}/{doc_id}", self.base_url);

        let body = json!({ "fields": encode_fields(&data) });

        let resp = self
            .authed_request(reqwest::Method::PATCH, &url, &token)
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("Firestore SET {collection}/{doc_id} failed ({status}): {body}");
        }

        Ok(())
    }

    /// Update specific fields of a document. Only the fields in `update_mask`
    /// are written.
    pub async fn update_document(
        &self,
        collection: &str,
        doc_id: &str,
        fields: Value,
        update_mask: &[&str],
    ) -> anyhow::Result<()> {
        let token = self.get_token().await?;

        let mask_params: String = update_mask
            .iter()
            .map(|f| format!("updateMask.fieldPaths={f}"))
            .collect::<Vec<_>>()
            .join("&");
        let url = format!(
            "{}/{collection}/{doc_id}?{mask_params}",
            self.base_url
        );

        let body = json!({ "fields": encode_fields(&fields) });

        let resp = self
            .authed_request(reqwest::Method::PATCH, &url, &token)
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("Firestore PATCH {collection}/{doc_id} failed ({status}): {body}");
        }

        Ok(())
    }

    /// Delete a document.
    pub async fn delete_document(
        &self,
        collection: &str,
        doc_id: &str,
    ) -> anyhow::Result<()> {
        let token = self.get_token().await?;
        let url = format!("{}/{collection}/{doc_id}", self.base_url);

        let resp = self
            .authed_request(reqwest::Method::DELETE, &url, &token)
            .send()
            .await?;

        let status = resp.status();
        // 404 is fine — the document is already gone
        if !status.is_success() && status != reqwest::StatusCode::NOT_FOUND {
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("Firestore DELETE {collection}/{doc_id} failed ({status}): {body}");
        }

        Ok(())
    }

    /// Run a structured query against a collection.
    /// Returns a list of decoded documents, each with an `_id` field.
    pub async fn query(
        &self,
        collection: &str,
        filters: Vec<QueryFilter>,
        order_by: Option<(&str, Direction)>,
        limit: Option<i32>,
    ) -> anyhow::Result<Vec<Value>> {
        let token = self.get_token().await?;
        let url = format!("{}:runQuery", self.base_url);

        // Build where clause
        let where_clause = match filters.len() {
            0 => None,
            1 => Some(build_field_filter(&filters[0])),
            _ => Some(json!({
                "compositeFilter": {
                    "op": "AND",
                    "filters": filters.iter().map(build_field_filter).collect::<Vec<_>>()
                }
            })),
        };

        let mut structured_query = json!({
            "from": [{ "collectionId": collection }],
        });

        if let Some(wc) = where_clause {
            structured_query["where"] = wc;
        }

        if let Some((field, dir)) = order_by {
            structured_query["orderBy"] = json!([{
                "field": { "fieldPath": field },
                "direction": match dir {
                    Direction::Ascending => "ASCENDING",
                    Direction::Descending => "DESCENDING",
                }
            }]);
        }

        if let Some(lim) = limit {
            structured_query["limit"] = json!(lim);
        }

        let body = json!({ "structuredQuery": structured_query });

        let resp = self
            .authed_request(reqwest::Method::POST, &url, &token)
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("Firestore runQuery {collection} failed ({status}): {body}");
        }

        let results: Vec<Value> = resp.json().await?;
        let mut docs = Vec::new();

        for result in &results {
            if let Some(doc) = result.get("document") {
                let mut decoded = decode_document(doc);
                // Extract doc ID from name
                if let Some(name) = doc["name"].as_str() {
                    if let Some(id) = name.rsplit('/').next() {
                        decoded["_id"] = json!(id);
                    }
                }
                docs.push(decoded);
            }
            // Skip results without "document" (e.g., readTime-only entries)
        }

        Ok(docs)
    }

    /// Query documents from a subcollection.
    pub async fn query_subcollection(
        &self,
        parent_collection: &str,
        parent_id: &str,
        subcollection: &str,
        order_by: Option<(&str, Direction)>,
        limit: Option<i32>,
    ) -> anyhow::Result<Vec<Value>> {
        let token = self.get_token().await?;
        // For runQuery on subcollections, POST to the parent document path
        let url = format!(
            "{}/{parent_collection}/{parent_id}:runQuery",
            self.base_url
        );

        let mut structured_query = json!({
            "from": [{ "collectionId": subcollection }],
        });

        if let Some((field, dir)) = order_by {
            structured_query["orderBy"] = json!([{
                "field": { "fieldPath": field },
                "direction": match dir {
                    Direction::Ascending => "ASCENDING",
                    Direction::Descending => "DESCENDING",
                }
            }]);
        }

        if let Some(lim) = limit {
            structured_query["limit"] = json!(lim);
        }

        let body = json!({ "structuredQuery": structured_query });

        let resp = self
            .authed_request(reqwest::Method::POST, &url, &token)
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!(
                "Firestore runQuery subcollection {parent_collection}/{parent_id}/{subcollection} failed ({status}): {body}"
            );
        }

        let results: Vec<Value> = resp.json().await?;
        let mut docs = Vec::new();

        for result in &results {
            if let Some(doc) = result.get("document") {
                let mut decoded = decode_document(doc);
                if let Some(name) = doc["name"].as_str() {
                    if let Some(id) = name.rsplit('/').next() {
                        decoded["_id"] = json!(id);
                    }
                }
                docs.push(decoded);
            }
        }

        Ok(docs)
    }

    /// Atomic batch write. Each write can be a set, update, or delete.
    pub async fn batch_write(&self, writes: Vec<BatchWrite>) -> anyhow::Result<()> {
        if writes.is_empty() {
            return Ok(());
        }

        let token = self.get_token().await?;
        let url = if self.is_emulator {
            let base = self.base_url.strip_suffix("/documents").unwrap_or(&self.base_url);
            format!("{base}:batchWrite")
        } else {
            format!(
                "https://firestore.googleapis.com/v1/projects/{}/databases/(default)/documents:batchWrite",
                self.project_id
            )
        };

        let doc_base = format!(
            "projects/{}/databases/(default)/documents",
            self.project_id
        );

        let write_ops: Vec<Value> = writes
            .iter()
            .map(|w| match w {
                BatchWrite::Set {
                    collection,
                    doc_id,
                    data,
                } => {
                    json!({
                        "update": {
                            "name": format!("{doc_base}/{collection}/{doc_id}"),
                            "fields": encode_fields(data)
                        }
                    })
                }
                BatchWrite::Update {
                    collection,
                    doc_id,
                    fields,
                    update_mask,
                } => {
                    json!({
                        "update": {
                            "name": format!("{doc_base}/{collection}/{doc_id}"),
                            "fields": encode_fields(fields)
                        },
                        "updateMask": {
                            "fieldPaths": update_mask
                        }
                    })
                }
                BatchWrite::Delete {
                    collection,
                    doc_id,
                } => {
                    json!({
                        "delete": format!("{doc_base}/{collection}/{doc_id}")
                    })
                }
            })
            .collect();

        let body = json!({ "writes": write_ops });

        let resp = self
            .authed_request(reqwest::Method::POST, &url, &token)
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("Firestore batchWrite failed ({status}): {body}");
        }

        Ok(())
    }

    /// Helper: read a user document.
    pub async fn get_user(&self, uid: &str) -> anyhow::Result<Option<Value>> {
        self.get_document("users", uid).await
    }

    /// Helper: get the document path for use in transforms.
    pub fn doc_path(&self, collection: &str, doc_id: &str) -> String {
        format!(
            "projects/{}/databases/(default)/documents/{collection}/{doc_id}",
            self.project_id
        )
    }
}

// ── Query Types ──────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum Direction {
    Ascending,
    Descending,
}

#[derive(Debug, Clone)]
pub struct QueryFilter {
    pub field: String,
    pub op: FilterOp,
    pub value: Value,
}

#[derive(Debug, Clone)]
pub enum FilterOp {
    Equal,
    ArrayContains,
}

fn build_field_filter(f: &QueryFilter) -> Value {
    json!({
        "fieldFilter": {
            "field": { "fieldPath": &f.field },
            "op": match f.op {
                FilterOp::Equal => "EQUAL",
                FilterOp::ArrayContains => "ARRAY_CONTAINS",
            },
            "value": encode_value(&f.value)
        }
    })
}

// ── Batch Write Types ────────────────────────────────────────────────

pub enum BatchWrite {
    Set {
        collection: String,
        doc_id: String,
        data: Value,
    },
    Update {
        collection: String,
        doc_id: String,
        fields: Value,
        update_mask: Vec<String>,
    },
    Delete {
        collection: String,
        doc_id: String,
    },
}

// ── Firestore Value Encoding/Decoding ────────────────────────────────
//
// Firestore REST API uses typed wrappers:
//   { "stringValue": "hello" }
//   { "integerValue": "42" }
//   { "doubleValue": 3.14 }
//   { "booleanValue": true }
//   { "nullValue": null }
//   { "arrayValue": { "values": [...] } }
//   { "mapValue": { "fields": { ... } } }

/// Encode a serde_json::Value into Firestore wire format.
pub fn encode_value(v: &Value) -> Value {
    match v {
        Value::Null => json!({ "nullValue": null }),
        Value::Bool(b) => json!({ "booleanValue": b }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                // Firestore integerValue is a string
                json!({ "integerValue": i.to_string() })
            } else if let Some(f) = n.as_f64() {
                json!({ "doubleValue": f })
            } else {
                json!({ "stringValue": n.to_string() })
            }
        }
        Value::String(s) => json!({ "stringValue": s }),
        Value::Array(arr) => {
            let values: Vec<Value> = arr.iter().map(encode_value).collect();
            json!({ "arrayValue": { "values": values } })
        }
        Value::Object(map) => {
            let mut fields = serde_json::Map::new();
            for (k, val) in map {
                fields.insert(k.clone(), encode_value(val));
            }
            json!({ "mapValue": { "fields": fields } })
        }
    }
}

/// Decode a Firestore typed value to a plain serde_json::Value.
pub fn decode_value(v: &Value) -> Value {
    if let Some(s) = v.get("stringValue") {
        return s.clone();
    }
    if let Some(i) = v.get("integerValue") {
        // Firestore returns integers as strings
        if let Some(s) = i.as_str() {
            if let Ok(n) = s.parse::<i64>() {
                return json!(n);
            }
        }
        return i.clone();
    }
    if let Some(f) = v.get("doubleValue") {
        return f.clone();
    }
    if let Some(b) = v.get("booleanValue") {
        return b.clone();
    }
    if v.get("nullValue").is_some() {
        return Value::Null;
    }
    if let Some(arr) = v.get("arrayValue") {
        let values = arr
            .get("values")
            .and_then(|v| v.as_array())
            .map(|vals| vals.iter().map(decode_value).collect::<Vec<_>>())
            .unwrap_or_default();
        return json!(values);
    }
    if let Some(map) = v.get("mapValue") {
        if let Some(fields) = map.get("fields").and_then(|f| f.as_object()) {
            let mut result = serde_json::Map::new();
            for (k, val) in fields {
                result.insert(k.clone(), decode_value(val));
            }
            return Value::Object(result);
        }
        return json!({});
    }
    if let Some(ts) = v.get("timestampValue") {
        return ts.clone();
    }
    if let Some(r) = v.get("referenceValue") {
        return r.clone();
    }
    if let Some(g) = v.get("geoPointValue") {
        return g.clone();
    }
    if let Some(b) = v.get("bytesValue") {
        return b.clone();
    }
    // Unknown type — return as-is
    v.clone()
}

/// Encode a flat JSON object's values into Firestore field format.
/// Input: `{"name": "Alice", "age": 30}`
/// Output: `{"name": {"stringValue": "Alice"}, "age": {"integerValue": "30"}}`
pub fn encode_fields(data: &Value) -> Value {
    if let Some(obj) = data.as_object() {
        let mut fields = serde_json::Map::new();
        for (k, v) in obj {
            fields.insert(k.clone(), encode_value(v));
        }
        Value::Object(fields)
    } else {
        json!({})
    }
}

/// Decode a Firestore document (with "fields" key) to flat JSON.
/// Also extracts the document ID from the "name" field.
pub fn decode_document(doc: &Value) -> Value {
    let mut result = serde_json::Map::new();

    // Extract document ID from the name path
    if let Some(name) = doc["name"].as_str() {
        if let Some(id) = name.rsplit('/').next() {
            result.insert("_id".to_string(), json!(id));
        }
    }

    // Decode all fields
    if let Some(fields) = doc.get("fields").and_then(|f| f.as_object()) {
        for (k, v) in fields {
            result.insert(k.clone(), decode_value(v));
        }
    }

    Value::Object(result)
}
