use crate::{
    auth::AuthUser, domain::models::Role, error::ApiError, features::payments::Page,
    shared::finance::audit, state::AppState,
};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, SaltString},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{get, patch},
};
use chrono::{DateTime, Utc};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, MySql, QueryBuilder, Transaction};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/users/summary", get(users_summary))
        .route("/api/staff", get(list_staff).post(create_staff))
        .route("/api/staff/positions", get(list_positions))
        .route("/api/staff/{user_id}", patch(update_staff).delete(delete_staff))
}

#[derive(Serialize)]
pub struct UsersSummary {
    pub total_students: u64,
    pub active_students: u64,
    pub total_staff: u64,
    pub active_staff: u64,
    pub total_active_accounts: u64,
}

async fn users_summary(
    State(s): State<AppState>,
    u: AuthUser,
) -> Result<Json<UsersSummary>, ApiError> {
    u.require(&[Role::Admin, Role::KepalaSekolah])?;
    let (total_students, active_students): (u64, u64) = sqlx::query_as(
        "SELECT CAST(COUNT(*) AS UNSIGNED),\
         CAST(COALESCE(SUM(CASE WHEN u.is_active=TRUE THEN 1 ELSE 0 END),0) AS UNSIGNED) \
         FROM students st JOIN users u ON u.user_id=st.user_id",
    )
    .fetch_one(&s.pool)
    .await?;

    let (total_staff, active_staff): (u64, u64) = sqlx::query_as(
        "SELECT CAST(COUNT(*) AS UNSIGNED),\
         CAST(COALESCE(SUM(CASE WHEN is_active=TRUE THEN 1 ELSE 0 END),0) AS UNSIGNED) \
         FROM users WHERE role IN ('admin','kepala_sekolah')",
    )
    .fetch_one(&s.pool)
    .await?;

    Ok(Json(UsersSummary {
        total_students,
        active_students,
        total_staff,
        active_staff,
        total_active_accounts: active_students + active_staff,
    }))
}

#[derive(Deserialize)]
pub struct StaffListQuery {
    pub search: Option<String>,
    #[serde(alias = "jabatan")]
    pub position: Option<String>,
    pub role: Option<String>,
    pub status: Option<String>,
    pub page: Option<u64>,
    pub per_page: Option<u64>,
}

#[derive(Serialize, FromRow)]
pub struct StaffAccount {
    pub user_id: u64,
    pub username: String,
    pub full_name: Option<String>,
    pub role: String,
    pub position: Option<String>,
    pub nip: Option<String>,
    pub is_root_admin: bool,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
}

async fn list_staff(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<StaffListQuery>,
) -> Result<Json<Page<StaffAccount>>, ApiError> {
    u.require(&[Role::Admin, Role::KepalaSekolah])?;
    let page = q.page.unwrap_or(1).max(1);
    let size = q.per_page.unwrap_or(20).clamp(1, 100);

    let mut count = QueryBuilder::<MySql>::new(
        "SELECT CAST(COUNT(*) AS UNSIGNED) FROM users WHERE role IN ('admin','kepala_sekolah')",
    );
    let mut rows = QueryBuilder::<MySql>::new(
        "SELECT user_id,username,full_name,role,position,nip,is_root_admin,is_active,created_at \
         FROM users WHERE role IN ('admin','kepala_sekolah')",
    );

    if let Some(role) = q.role.as_deref().filter(|x| !x.trim().is_empty() && *x != "all") {
        if !["admin", "kepala_sekolah"].contains(&role) {
            return Err(ApiError::Invalid(
                "role must be all, admin, or kepala_sekolah".into(),
            ));
        }
        count.push(" AND role=").push_bind(role);
        rows.push(" AND role=").push_bind(role);
    }
    if let Some(pos) = q
        .position
        .as_deref()
        .map(str::trim)
        .filter(|x| !x.is_empty() && *x != "all")
    {
        count.push(" AND position=").push_bind(pos);
        rows.push(" AND position=").push_bind(pos);
    }
    if let Some(status) = q.status.as_deref().filter(|x| !x.trim().is_empty() && *x != "all") {
        let active = match status {
            "active" => true,
            "inactive" => false,
            _ => {
                return Err(ApiError::Invalid(
                    "status must be all, active, or inactive".into(),
                ));
            }
        };
        count.push(" AND is_active=").push_bind(active);
        rows.push(" AND is_active=").push_bind(active);
    }
    if let Some(search) = q.search.as_deref().filter(|x| !x.trim().is_empty()) {
        let like = format!("%{}%", search.trim());
        count
            .push(" AND (username LIKE ")
            .push_bind(like.clone())
            .push(" OR COALESCE(full_name,'') LIKE ")
            .push_bind(like.clone())
            .push(" OR COALESCE(nip,'') LIKE ")
            .push_bind(like.clone())
            .push(" OR COALESCE(position,'') LIKE ")
            .push_bind(like.clone())
            .push(")");
        rows.push(" AND (username LIKE ")
            .push_bind(like.clone())
            .push(" OR COALESCE(full_name,'') LIKE ")
            .push_bind(like.clone())
            .push(" OR COALESCE(nip,'') LIKE ")
            .push_bind(like.clone())
            .push(" OR COALESCE(position,'') LIKE ")
            .push_bind(like)
            .push(")");
    }

    let total: u64 = count.build_query_scalar().fetch_one(&s.pool).await?;
    rows.push(
        " ORDER BY is_root_admin DESC, FIELD(role,'kepala_sekolah','admin'), COALESCE(full_name,username) ASC LIMIT ",
    )
    .push_bind(size)
    .push(" OFFSET ")
    .push_bind((page - 1) * size);
    let items = rows
        .build_query_as::<StaffAccount>()
        .fetch_all(&s.pool)
        .await?;

    Ok(Json(Page {
        items,
        total,
        page,
        per_page: size,
    }))
}

async fn list_positions(
    State(s): State<AppState>,
    u: AuthUser,
) -> Result<Json<Vec<String>>, ApiError> {
    u.require(&[Role::Admin, Role::KepalaSekolah])?;
    let positions = sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT position FROM users \
         WHERE role IN ('admin','kepala_sekolah') AND position IS NOT NULL AND position <> '' \
         ORDER BY position ASC",
    )
    .fetch_all(&s.pool)
    .await?;
    Ok(Json(positions))
}

#[derive(Deserialize)]
pub struct CreateStaffRequest {
    pub username: Option<String>,
    pub full_name: String,
    pub role: Option<String>,
    #[serde(alias = "jabatan")]
    pub position: Option<String>,
    pub nip: Option<String>,
    pub password: String,
    pub is_active: Option<bool>,
}

fn slugify_username(full_name: &str) -> String {
    let mut out = String::new();
    let mut prev_dot = true;
    for ch in full_name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dot = false;
        } else if !prev_dot {
            out.push('.');
            prev_dot = true;
        }
    }
    let trimmed = out.trim_matches('.');
    trimmed.chars().take(100).collect()
}

async fn create_staff(
    State(s): State<AppState>,
    actor: AuthUser,
    Json(req): Json<CreateStaffRequest>,
) -> Result<Json<StaffAccount>, ApiError> {
    actor.require(&[Role::Admin])?;
    let full_name = req.full_name.trim();
    if full_name.is_empty() || full_name.len() > 150 {
        return Err(ApiError::Invalid(
            "full_name must contain 1 to 150 characters".into(),
        ));
    }
    if req.password.chars().count() < 8 {
        return Err(ApiError::Invalid(
            "password must contain at least 8 characters".into(),
        ));
    }
    let position_raw = req
        .position
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    if position_raw.is_some_and(|v| v.len() > 100) {
        return Err(ApiError::Invalid(
            "position must be at most 100 characters".into(),
        ));
    }
    let role: &str = match req.role.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        Some("admin") => "admin",
        Some("kepala_sekolah") => "kepala_sekolah",
        Some(_) => {
            return Err(ApiError::Invalid(
                "role must be admin or kepala_sekolah".into(),
            ));
        }
        None => {
            if position_raw.is_some_and(|p| p.eq_ignore_ascii_case("kepala sekolah")) {
                "kepala_sekolah"
            } else {
                "admin"
            }
        }
    };
    let position = match position_raw {
        Some(v) => Some(v.to_owned()),
        None if role == "kepala_sekolah" => Some("Kepala Sekolah".to_owned()),
        None => None,
    };
    let nip = match req.nip.as_deref().map(str::trim) {
        Some("") | None => None,
        Some(v) if v.len() > 50 => {
            return Err(ApiError::Invalid("nip must be at most 50 characters".into()));
        }
        Some(v) => Some(v.to_owned()),
    };
    let username = match req.username.as_deref().map(str::trim) {
        Some("") => return Err(ApiError::Invalid("username cannot be empty".into())),
        Some(v) if v.len() > 100 => {
            return Err(ApiError::Invalid(
                "username must contain 1 to 100 characters".into(),
            ));
        }
        Some(v) => v.to_owned(),
        None => nip
            .clone()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| slugify_username(full_name)),
    };
    if username.is_empty() || username.len() > 100 {
        return Err(ApiError::Invalid(
            "username must contain 1 to 100 characters".into(),
        ));
    }
    let is_active = req.is_active.unwrap_or(true);
    let password_hash = hash_password(&req.password)?;

    let mut tx = s.pool.begin().await?;
    ensure_username_not_nisn(&mut tx, &username).await?;

    let inserted = sqlx::query(
        "INSERT INTO users(username,full_name,position,nip,password_hash,role,is_root_admin,is_active) \
         VALUES (?,?,?,?,?,?,FALSE,?)",
    )
    .bind(&username)
    .bind(full_name)
    .bind(&position)
    .bind(&nip)
    .bind(password_hash)
    .bind(role)
    .bind(is_active)
    .execute(&mut *tx)
    .await
    .map_err(map_staff_unique_error)?;
    let user_id = inserted.last_insert_id();

    let created = sqlx::query_as::<_, StaffAccount>(
        "SELECT user_id,username,full_name,role,position,nip,is_root_admin,is_active,created_at \
         FROM users WHERE user_id=?",
    )
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;

    audit(
        &mut tx,
        actor.id,
        "staff.created",
        "user",
        user_id,
        json!({ "after": &created }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(created))
}

#[derive(Deserialize)]
pub struct UpdateStaffRequest {
    pub username: Option<String>,
    pub full_name: Option<String>,
    pub role: Option<String>,
    #[serde(alias = "jabatan")]
    pub position: Option<String>,
    pub nip: Option<String>,
    pub password: Option<String>,
    pub is_active: Option<bool>,
}

async fn update_staff(
    State(s): State<AppState>,
    actor: AuthUser,
    Path(user_id): Path<u64>,
    Json(req): Json<UpdateStaffRequest>,
) -> Result<Json<StaffAccount>, ApiError> {
    actor.require(&[Role::Admin])?;
    if req.username.is_none()
        && req.full_name.is_none()
        && req.role.is_none()
        && req.position.is_none()
        && req.nip.is_none()
        && req.password.is_none()
        && req.is_active.is_none()
    {
        return Err(ApiError::Invalid(
            "provide at least one field to update".into(),
        ));
    }

    let username = req.username.as_deref().map(str::trim);
    if username.is_some_and(|v| v.is_empty() || v.len() > 100) {
        return Err(ApiError::Invalid(
            "username must contain 1 to 100 characters".into(),
        ));
    }
    let full_name = req.full_name.as_deref().map(str::trim);
    if full_name.is_some_and(|v| v.is_empty() || v.len() > 150) {
        return Err(ApiError::Invalid(
            "full_name must contain 1 to 150 characters".into(),
        ));
    }
    let role = req.role.as_deref().map(str::trim);
    if role.is_some_and(|r| !["admin", "kepala_sekolah"].contains(&r)) {
        return Err(ApiError::Invalid(
            "role must be admin or kepala_sekolah".into(),
        ));
    }
    if req
        .position
        .as_deref()
        .map(str::trim)
        .is_some_and(|v| v.len() > 100)
    {
        return Err(ApiError::Invalid(
            "position must be at most 100 characters".into(),
        ));
    }
    if req
        .nip
        .as_deref()
        .map(str::trim)
        .is_some_and(|v| v.len() > 50)
    {
        return Err(ApiError::Invalid("nip must be at most 50 characters".into()));
    }
    if let Some(password) = &req.password {
        if password.chars().count() < 8 {
            return Err(ApiError::Invalid(
                "password must contain at least 8 characters".into(),
            ));
        }
    }
    let password_hash = req.password.as_deref().map(hash_password).transpose()?;

    let mut tx = s.pool.begin().await?;
    let before = sqlx::query_as::<_, StaffAccount>(
        "SELECT user_id,username,full_name,role,position,nip,is_root_admin,is_active,created_at \
         FROM users WHERE user_id=? AND role IN ('admin','kepala_sekolah') FOR UPDATE",
    )
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;

    if before.is_root_admin && actor.id != user_id {
        return Err(ApiError::Forbidden);
    }
    if before.is_root_admin && role.is_some_and(|r| r != "admin") {
        return Err(ApiError::Invalid(
            "root admin role cannot be changed".into(),
        ));
    }
    if actor.id == user_id && req.is_active == Some(false) {
        return Err(ApiError::Invalid(
            "cannot deactivate your own account".into(),
        ));
    }

    let next_username = username.unwrap_or(&before.username);
    if next_username != before.username {
        ensure_username_not_nisn(&mut tx, next_username).await?;
    }
    let next_full_name = match full_name {
        Some(v) => Some(v.to_owned()),
        None => before.full_name.clone(),
    };
    let next_role = role.unwrap_or(&before.role);
    let next_position = match req.position.as_deref().map(str::trim) {
        Some("") => None,
        Some(v) => Some(v.to_owned()),
        None => before.position.clone(),
    };
    let next_nip = match req.nip.as_deref().map(str::trim) {
        Some("") => None,
        Some(v) => Some(v.to_owned()),
        None => before.nip.clone(),
    };
    let next_active = req.is_active.unwrap_or(before.is_active);

    sqlx::query(
        "UPDATE users \
         SET username=?,full_name=?,role=?,position=?,nip=?,password_hash=COALESCE(?,password_hash),is_active=? \
         WHERE user_id=?",
    )
    .bind(next_username)
    .bind(&next_full_name)
    .bind(next_role)
    .bind(&next_position)
    .bind(&next_nip)
    .bind(password_hash)
    .bind(next_active)
    .bind(user_id)
    .execute(&mut *tx)
    .await
    .map_err(map_staff_unique_error)?;

    let after = StaffAccount {
        user_id: before.user_id,
        username: next_username.to_owned(),
        full_name: next_full_name,
        role: next_role.to_owned(),
        position: next_position,
        nip: next_nip,
        is_root_admin: before.is_root_admin,
        is_active: next_active,
        created_at: before.created_at,
    };

    audit(
        &mut tx,
        actor.id,
        "staff.updated",
        "user",
        user_id,
        json!({
            "before": &before,
            "after": {
                "user_id": after.user_id,
                "username": after.username,
                "full_name": after.full_name,
                "role": after.role,
                "position": after.position,
                "nip": after.nip,
                "is_active": after.is_active,
                "password_changed": req.password.is_some()
            }
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(after))
}

#[derive(Serialize)]
pub struct DeleteStaffResponse {
    pub user_id: u64,
    pub deleted: bool,
    pub deactivated: bool,
    pub message: String,
}

async fn delete_staff(
    State(s): State<AppState>,
    actor: AuthUser,
    Path(user_id): Path<u64>,
) -> Result<Json<DeleteStaffResponse>, ApiError> {
    actor.require(&[Role::Admin])?;
    if actor.id == user_id {
        return Err(ApiError::Invalid("cannot delete your own account".into()));
    }

    let mut tx = s.pool.begin().await?;
    let target = sqlx::query_as::<_, StaffAccount>(
        "SELECT user_id,username,full_name,role,position,nip,is_root_admin,is_active,created_at \
         FROM users WHERE user_id=? AND role IN ('admin','kepala_sekolah') FOR UPDATE",
    )
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;

    if target.is_root_admin {
        return Err(ApiError::Forbidden);
    }

    let has_references: bool = sqlx::query_scalar(
        "SELECT (\
            EXISTS(SELECT 1 FROM payments WHERE created_by=? OR verified_by=?) OR \
            EXISTS(SELECT 1 FROM transactions WHERE user_id=?) OR \
            EXISTS(SELECT 1 FROM budgets WHERE user_id=?) OR \
            EXISTS(SELECT 1 FROM expenses WHERE created_by=?) OR \
            EXISTS(SELECT 1 FROM approvals WHERE user_id=?)\
         )",
    )
    .bind(user_id)
    .bind(user_id)
    .bind(user_id)
    .bind(user_id)
    .bind(user_id)
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;

    let resp = if has_references {
        sqlx::query("UPDATE users SET is_active=FALSE WHERE user_id=?")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        audit(
            &mut tx,
            actor.id,
            "staff.deactivated",
            "user",
            user_id,
            json!({
                "before": &target,
                "after": {"user_id": user_id, "is_active": false, "reason": "referenced_by_financial_records"}
            }),
        )
        .await?;
        DeleteStaffResponse {
            user_id,
            deleted: false,
            deactivated: true,
            message: "Akun memiliki riwayat transaksi keuangan sehingga dinonaktifkan untuk menjaga jejak audit.".into(),
        }
    } else {
        audit(
            &mut tx,
            actor.id,
            "staff.deleted",
            "user",
            user_id,
            json!({ "before": &target, "after": null }),
        )
        .await?;
        sqlx::query("DELETE FROM users WHERE user_id=?")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        DeleteStaffResponse {
            user_id,
            deleted: true,
            deactivated: false,
            message: "Akun staff berhasil dihapus permanen.".into(),
        }
    };

    tx.commit().await?;
    Ok(Json(resp))
}

fn hash_password(password: &str) -> Result<String, ApiError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| ApiError::Internal)
}

fn map_staff_unique_error(error: sqlx::Error) -> ApiError {
    match &error {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            let msg = db.message();
            if msg.contains("uq_users_nip") || msg.contains("nip") {
                ApiError::Conflict("nip is already in use".into())
            } else {
                ApiError::Conflict("username is already in use".into())
            }
        }
        _ => ApiError::Database(error),
    }
}

async fn ensure_username_not_nisn(
    tx: &mut Transaction<'_, MySql>,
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
