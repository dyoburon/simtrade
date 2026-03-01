use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use crate::error::AppError;
use crate::state::AppState;

/// Authenticated user extracted from request headers.
/// Tries X-API-Key first, then Authorization: Bearer.
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub uid: String,
    pub email: String,
    pub name: String,
    pub is_admin: bool,
    pub auth_method: String,
}

impl<S> FromRequestParts<S> for AuthUser
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let app_state = AppState::from_ref(state);
        extract_auth_user(parts, &app_state).await
    }
}

/// Admin user — wraps AuthUser, rejects non-admins with 403.
#[derive(Debug, Clone)]
pub struct AdminUser(pub AuthUser);

impl<S> FromRequestParts<S> for AdminUser
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let app_state = AppState::from_ref(state);
        let user = extract_auth_user(parts, &app_state).await?;
        if !user.is_admin {
            return Err(AppError::Forbidden("Admin access required".into()));
        }
        Ok(AdminUser(user))
    }
}

use axum::extract::FromRef;

async fn extract_auth_user(parts: &mut Parts, state: &AppState) -> Result<AuthUser, AppError> {
    // Try X-API-Key first
    if let Some(key) = parts
        .headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
    {
        if let Some(user) = state.api_key_auth.validate(key).await {
            return Ok(AuthUser {
                is_admin: user.email.to_lowercase() == state.config.admin_email.to_lowercase(),
                uid: user.uid,
                email: user.email,
                name: user.name,
                auth_method: "api_key".into(),
            });
        }
        return Err(AppError::Unauthorized);
    }

    // Fall back to Authorization: Bearer <token>
    let auth_header = parts
        .headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .ok_or(AppError::Unauthorized)?;

    let token = auth_header
        .strip_prefix("Bearer ")
        .ok_or(AppError::Unauthorized)?;

    let claims = state
        .firebase_auth
        .verify_token(token)
        .await
        .ok_or(AppError::Unauthorized)?;

    let email = claims.email.unwrap_or_default();
    let is_admin = email.to_lowercase() == state.config.admin_email.to_lowercase();

    Ok(AuthUser {
        uid: claims.sub,
        email,
        name: claims.name.unwrap_or_default(),
        is_admin,
        auth_method: "firebase".into(),
    })
}
