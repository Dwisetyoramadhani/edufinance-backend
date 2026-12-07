use crate::{auth::AuthUser, error::ApiError, shared::finance::audit, state::AppState};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, SaltString},
};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, patch},
};
use chrono::{DateTime, Utc};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/root/admins", get(list_admins).post(create_admin))
        .route("/api/root/admins/{user_id}", patch(update_admin))
}

#[derive(Serialize, FromRow)]
pub struct AdminAccount {
    pub user_id: u64,
    pub username: String,
    pub full_name: Option<String>,
    pub position: Option<String>,
    pub nip: Option<String>,
    pub is_root_admin: bool,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
}

async fn list_admins(
    State(state): State<AppState>,
    actor: AuthUser,
) -> Result<Json<Vec<AdminAccount>>, ApiError> {
    actor.require_root_admin()?;
    let admins = sqlx::query_as::<_, AdminAccount>(
        "SELECT user_id,username,full_name,position,nip,is_root_admin,is_active,created_at \
         FROM users WHERE role='admin' ORDER BY is_root_admin DESC,username",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(admins))
}

#[derive(Deserialize)]
pub struct CreateAdminRequest {
    pub username: String,
    pub password: String,
}

#[derive(Serialize)]
pub struct AdminCreated {
    pub user_id: u64,
    pub username: String,
    pub is_active: bool,
}

async fn create_admin(
    State(state): State<AppState>,
    actor: AuthUser,
    Json(request): Json<CreateAdminRequest>,
) -> Result<Json<AdminCreated>, ApiError> {
    actor.require_root_admin()?;
    validate_credentials(&request.username, &request.password)?;
    let password_hash = hash_password(&request.password)?;
    let mut tx = state.pool.begin().await?;
    ensure_username_available_for_staff(&mut tx, request.username.trim()).await?;
    let insert = sqlx::query(
        "INSERT INTO users(username,password_hash,role,is_root_admin,is_active) \
         VALUES (?,?,'admin',FALSE,TRUE)",
    )
    .bind(request.username.trim())
    .bind(password_hash)
    .execute(&mut *tx)
    .await
    .map_err(map_duplicate_username)?;
    let user_id = insert.last_insert_id();
    audit(
        &mut tx,
        actor.id,
        "admin.created",
        "user",
        user_id,
        json!({
            "after": {"user_id": user_id, "username": request.username.trim(), "role": "admin", "is_root_admin": false, "is_active": true}
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(AdminCreated {
        user_id,
        username: request.username.trim().to_owned(),
        is_active: true,
    }))
}

#[derive(Deserialize)]
pub struct UpdateAdminRequest {
    pub username: Option<String>,
    pub password: Option<String>,
    pub is_active: Option<bool>,
}

async fn update_admin(
    State(state): State<AppState>,
    actor: AuthUser,
    Path(user_id): Path<u64>,
    Json(request): Json<UpdateAdminRequest>,
) -> Result<Json<AdminAccount>, ApiError> {
    actor.require_root_admin()?;
    if actor.id == user_id {
        return Err(ApiError::Invalid(
            "root admin cannot edit its own account here".into(),
        ));
    }
    if request.username.is_none() && request.password.is_none() && request.is_active.is_none() {
        return Err(ApiError::Invalid(
            "provide at least one field to update".into(),
        ));
    }
    let username = request.username.as_deref().map(str::trim);
    if username.is_some_and(str::is_empty) {
        return Err(ApiError::Invalid("username cannot be empty".into()));
    }
    if let Some(password) = &request.password {
        if password.chars().count() < 8 {
            return Err(ApiError::Invalid(
                "password must contain at least 8 characters".into(),
            ));
        }
    }
    let password_hash = request.password.as_deref().map(hash_password).transpose()?;
    let mut tx = state.pool.begin().await?;
    let before = sqlx::query_as::<_, AdminAccount>(
        "SELECT user_id,username,full_name,position,nip,is_root_admin,is_active,created_at FROM users \
         WHERE user_id=? AND role='admin' AND is_root_admin=FALSE FOR UPDATE",
    )
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let next_username = username.unwrap_or(&before.username);
    ensure_username_available_for_staff(&mut tx, next_username).await?;
    let next_active = request.is_active.unwrap_or(before.is_active);
    sqlx::query(
        "UPDATE users SET username=?,password_hash=COALESCE(?,password_hash),is_active=? WHERE user_id=?",
    )
    .bind(next_username)
    .bind(password_hash)
    .bind(next_active)
    .bind(user_id)
    .execute(&mut *tx)
    .await
    .map_err(map_duplicate_username)?;
    let before_username = before.username.clone();
    let before_active = before.is_active;
    let after = AdminAccount {
        user_id: before.user_id,
        username: next_username.to_owned(),
        full_name: before.full_name,
        position: before.position,
        nip: before.nip,
        is_root_admin: before.is_root_admin,
        is_active: next_active,
        created_at: before.created_at,
    };
    audit(
        &mut tx,
        actor.id,
        "admin.updated",
        "user",
        user_id,
        json!({
            "before": {"user_id": after.user_id, "username": before_username, "role": "admin", "is_active": before_active},
            "after": {"user_id": after.user_id, "username": after.username, "role": "admin", "is_active": after.is_active, "password_changed": request.password.is_some()}
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(after))
}

fn validate_credentials(username: &str, password: &str) -> Result<(), ApiError> {
    if username.trim().is_empty() || username.trim().len() > 100 {
        return Err(ApiError::Invalid(
            "username must contain 1 to 100 characters".into(),
        ));
    }
    if password.chars().count() < 8 {
        return Err(ApiError::Invalid(
            "password must contain at least 8 characters".into(),
        ));
    }
    Ok(())
}

fn hash_password(password: &str) -> Result<String, ApiError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| ApiError::Internal)
}

fn map_duplicate_username(error: sqlx::Error) -> ApiError {
    match &error {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            ApiError::Conflict("username is already in use".into())
        }
        _ => ApiError::Database(error),
    }
}

async fn ensure_username_available_for_staff(
    tx: &mut sqlx::Transaction<'_, sqlx::MySql>,
    username: &str,
) -> Result<(), ApiError> {
    let collides: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM students WHERE nisn=?)")
        .bind(username)
        .fetch_one(&mut **tx)
        .await?;
    if collides {
        Err(ApiError::Conflict(
            "username is already assigned as a student NISN".into(),
        ))
    } else {
        Ok(())
    }
}
