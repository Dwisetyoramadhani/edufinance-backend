use crate::{domain::models::Role, error::ApiError, state::AppState};
use axum::{
    extract::FromRequestParts,
    http::{header::AUTHORIZATION, request::Parts},
};
use jsonwebtoken::{DecodingKey, Validation, decode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: u64,
    pub role: Role,
    pub exp: usize,
}
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: u64,
    pub role: Role,
    pub is_root_admin: bool,
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = ApiError;
    async fn from_request_parts(
        parts: &mut Parts,
        app: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let raw = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or(ApiError::Unauthorized)?;
        let token = raw.strip_prefix("Bearer ").ok_or(ApiError::Unauthorized)?;
        let data = decode::<Claims>(
            token,
            &DecodingKey::from_secret(app.jwt_secret.as_bytes()),
            &Validation::default(),
        )
        .map_err(|_| ApiError::Unauthorized)?;
        let current = sqlx::query_as::<_, (String, bool)>(
            "SELECT role,is_root_admin FROM users WHERE user_id=? AND is_active=TRUE",
        )
        .bind(data.claims.sub)
        .fetch_optional(&app.pool)
        .await?
        .ok_or(ApiError::Unauthorized)?;
        let role = match current.0.as_str() {
            "kepala_sekolah" => Role::KepalaSekolah,
            "admin" => Role::Admin,
            "siswa" => Role::Siswa,
            _ => return Err(ApiError::Unauthorized),
        };
        Ok(Self {
            id: data.claims.sub,
            role,
            is_root_admin: current.1,
        })
    }
}

impl AuthUser {
    pub fn require(&self, allowed: &[Role]) -> Result<(), ApiError> {
        if allowed.contains(&self.role) {
            Ok(())
        } else {
            Err(ApiError::Forbidden)
        }
    }

    pub fn require_root_admin(&self) -> Result<(), ApiError> {
        if self.role == Role::Admin && self.is_root_admin {
            Ok(())
        } else {
            Err(ApiError::Forbidden)
        }
    }
}
