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
use chrono::{NaiveDate, NaiveDateTime};
use rand_core::OsRng;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, MySql, QueryBuilder, Transaction};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/students", get(list_students).post(create_student))
        .route(
            "/api/students/{student_id}",
            patch(update_student).delete(delete_student),
        )
        .route("/api/classes", get(list_classes))
        .route("/api/majors", get(list_majors))
        .route("/api/siswa/summary", get(siswa_summary))
}

#[derive(Deserialize)]
pub struct StudentListQuery {
    pub class: Option<String>,
    #[serde(alias = "jurusan")]
    pub major: Option<String>,
    pub search: Option<String>,
    pub page: Option<u64>,
    pub per_page: Option<u64>,
}

#[derive(Serialize, FromRow)]
pub struct StudentListItem {
    pub student_id: u64,
    pub user_id: u64,
    pub username: String,
    pub nisn: String,
    pub name: String,
    pub class_name: String,
    pub major: String,
    pub is_active: bool,
    pub total_billed: Decimal,
    pub total_paid: Decimal,
    pub total_arrears: Decimal,
}

async fn list_students(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<StudentListQuery>,
) -> Result<Json<Page<StudentListItem>>, ApiError> {
    u.require(&[Role::Admin, Role::KepalaSekolah])?;
    let page = q.page.unwrap_or(1).max(1);
    let size = q.per_page.unwrap_or(20).clamp(1, 100);

    let mut count = QueryBuilder::<MySql>::new(
        "SELECT CAST(COUNT(*) AS UNSIGNED) FROM students st JOIN users u ON u.user_id=st.user_id WHERE 1=1",
    );
    let mut rows = QueryBuilder::<MySql>::new(
        "SELECT st.student_id,st.user_id,u.username,st.nisn,st.name,st.class class_name,st.major,u.is_active,\
         COALESCE(b.total_billed,0) total_billed,\
         COALESCE(p.total_paid,0) total_paid,\
         COALESCE(b.total_billed,0)-COALESCE(p.total_paid,0) total_arrears \
         FROM students st \
         JOIN users u ON u.user_id=st.user_id \
         LEFT JOIN (SELECT student_id,SUM(amount) total_billed FROM bills GROUP BY student_id) b ON b.student_id=st.student_id \
         LEFT JOIN (SELECT b2.student_id,SUM(p2.amount) total_paid FROM payments p2 JOIN bills b2 ON b2.bill_id=p2.bill_id WHERE p2.status='verified' GROUP BY b2.student_id) p ON p.student_id=st.student_id \
         WHERE 1=1",
    );

    if let Some(c) = q.class.as_deref().filter(|x| !x.trim().is_empty() && *x != "all") {
        let trimmed = c.trim();
        count.push(" AND st.class=").push_bind(trimmed);
        rows.push(" AND st.class=").push_bind(trimmed);
    }
    if let Some(m) = q.major.as_deref().filter(|x| !x.trim().is_empty() && *x != "all") {
        let trimmed = m.trim();
        count.push(" AND st.major=").push_bind(trimmed);
        rows.push(" AND st.major=").push_bind(trimmed);
    }
    if let Some(search) = q.search.as_deref().filter(|x| !x.trim().is_empty()) {
        let like = format!("%{}%", search.trim());
        count
            .push(" AND (st.name LIKE ")
            .push_bind(like.clone())
            .push(" OR st.nisn LIKE ")
            .push_bind(like.clone())
            .push(" OR st.class LIKE ")
            .push_bind(like.clone())
            .push(" OR st.major LIKE ")
            .push_bind(like.clone())
            .push(")");
        rows.push(" AND (st.name LIKE ")
            .push_bind(like.clone())
            .push(" OR st.nisn LIKE ")
            .push_bind(like.clone())
            .push(" OR st.class LIKE ")
            .push_bind(like.clone())
            .push(" OR st.major LIKE ")
            .push_bind(like)
            .push(")");
    }

    let total: u64 = count.build_query_scalar().fetch_one(&s.pool).await?;
    rows.push(" ORDER BY st.class ASC,st.name ASC LIMIT ")
        .push_bind(size)
        .push(" OFFSET ")
        .push_bind((page - 1) * size);
    let items = rows
        .build_query_as::<StudentListItem>()
        .fetch_all(&s.pool)
        .await?;

    Ok(Json(Page {
        items,
        total,
        page,
        per_page: size,
    }))
}

#[derive(Deserialize)]
pub struct CreateStudentRequest {
    pub nisn: String,
    pub name: String,
    #[serde(alias = "class")]
    pub class_name: String,
    #[serde(alias = "jurusan")]
    pub major: Option<String>,
    pub password: String,
    pub username: Option<String>,
    pub is_active: Option<bool>,
}

#[derive(Serialize)]
pub struct StudentAccountResponse {
    pub student_id: u64,
    pub user_id: u64,
    pub username: String,
    pub nisn: String,
    pub name: String,
    pub class_name: String,
    pub major: String,
    pub is_active: bool,
}

async fn create_student(
    State(s): State<AppState>,
    actor: AuthUser,
    Json(req): Json<CreateStudentRequest>,
) -> Result<Json<StudentAccountResponse>, ApiError> {
    actor.require(&[Role::Admin])?;
    let nisn = req.nisn.trim();
    let name = req.name.trim();
    let class_name = req.class_name.trim();
    let major = req.major.as_deref().map(str::trim).unwrap_or("");
    if nisn.is_empty() || nisn.len() > 30 {
        return Err(ApiError::Invalid(
            "nisn must contain 1 to 30 characters".into(),
        ));
    }
    if name.is_empty() || name.len() > 150 {
        return Err(ApiError::Invalid(
            "name must contain 1 to 150 characters".into(),
        ));
    }
    if class_name.is_empty() || class_name.len() > 50 {
        return Err(ApiError::Invalid(
            "class_name must contain 1 to 50 characters".into(),
        ));
    }
    if major.len() > 100 {
        return Err(ApiError::Invalid(
            "major (jurusan) must be at most 100 characters".into(),
        ));
    }
    if req.password.chars().count() < 8 {
        return Err(ApiError::Invalid(
            "password must contain at least 8 characters".into(),
        ));
    }
    let username = match req.username.as_deref().map(str::trim) {
        Some("") => return Err(ApiError::Invalid("username cannot be empty".into())),
        Some(v) if v.len() > 100 => {
            return Err(ApiError::Invalid(
                "username must contain 1 to 100 characters".into(),
            ));
        }
        Some(v) => v.to_owned(),
        None => format!("siswa.{nisn}"),
    };
    let is_active = req.is_active.unwrap_or(true);
    let password_hash = hash_password(&req.password)?;

    let mut tx = s.pool.begin().await?;
    ensure_nisn_not_staff_username(&mut tx, nisn).await?;

    let user_insert = sqlx::query(
        "INSERT INTO users(username,password_hash,role,is_root_admin,is_active) VALUES (?,?,'siswa',FALSE,?)",
    )
    .bind(&username)
    .bind(password_hash)
    .bind(is_active)
    .execute(&mut *tx)
    .await
    .map_err(|e| map_unique_error(e, "username is already in use"))?;
    let user_id = user_insert.last_insert_id();

    let student_insert = sqlx::query(
        "INSERT INTO students(user_id,nisn,name,class,major) VALUES (?,?,?,?,?)",
    )
    .bind(user_id)
    .bind(nisn)
    .bind(name)
    .bind(class_name)
    .bind(major)
    .execute(&mut *tx)
    .await
    .map_err(|e| map_unique_error(e, "nisn is already registered"))?;
    let student_id = student_insert.last_insert_id();

    let created = StudentAccountResponse {
        student_id,
        user_id,
        username,
        nisn: nisn.to_owned(),
        name: name.to_owned(),
        class_name: class_name.to_owned(),
        major: major.to_owned(),
        is_active,
    };

    audit(
        &mut tx,
        actor.id,
        "student.created",
        "student",
        student_id,
        json!({ "after": &created }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(created))
}

#[derive(Deserialize)]
pub struct UpdateStudentRequest {
    pub nisn: Option<String>,
    pub name: Option<String>,
    #[serde(alias = "class")]
    pub class_name: Option<String>,
    #[serde(alias = "jurusan")]
    pub major: Option<String>,
    pub password: Option<String>,
    pub is_active: Option<bool>,
}

async fn update_student(
    State(s): State<AppState>,
    actor: AuthUser,
    Path(student_id): Path<u64>,
    Json(req): Json<UpdateStudentRequest>,
) -> Result<Json<StudentAccountResponse>, ApiError> {
    actor.require(&[Role::Admin])?;
    if req.nisn.is_none()
        && req.name.is_none()
        && req.class_name.is_none()
        && req.major.is_none()
        && req.password.is_none()
        && req.is_active.is_none()
    {
        return Err(ApiError::Invalid(
            "provide at least one field to update".into(),
        ));
    }

    let nisn = req.nisn.as_deref().map(str::trim);
    if nisn.is_some_and(|v| v.is_empty() || v.len() > 30) {
        return Err(ApiError::Invalid(
            "nisn must contain 1 to 30 characters".into(),
        ));
    }
    let name = req.name.as_deref().map(str::trim);
    if name.is_some_and(|v| v.is_empty() || v.len() > 150) {
        return Err(ApiError::Invalid(
            "name must contain 1 to 150 characters".into(),
        ));
    }
    let class_name = req.class_name.as_deref().map(str::trim);
    if class_name.is_some_and(|v| v.is_empty() || v.len() > 50) {
        return Err(ApiError::Invalid(
            "class_name must contain 1 to 50 characters".into(),
        ));
    }
    let major = req.major.as_deref().map(str::trim);
    if major.is_some_and(|v| v.is_empty() || v.len() > 100) {
        return Err(ApiError::Invalid(
            "major (jurusan) must contain 1 to 100 characters".into(),
        ));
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
    let before: Option<(u64, String, String, String, String, String, bool)> = sqlx::query_as(
        "SELECT st.user_id,u.username,st.nisn,st.name,st.class,st.major,u.is_active \
         FROM students st JOIN users u ON u.user_id=st.user_id \
         WHERE st.student_id=? FOR UPDATE",
    )
    .bind(student_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (user_id, username, cur_nisn, cur_name, cur_class, cur_major, cur_active) =
        before.ok_or(ApiError::NotFound)?;

    let next_nisn = nisn.unwrap_or(&cur_nisn);
    if next_nisn != cur_nisn {
        ensure_nisn_not_staff_username(&mut tx, next_nisn).await?;
    }
    let next_name = name.unwrap_or(&cur_name);
    let next_class = class_name.unwrap_or(&cur_class);
    let next_major = major.unwrap_or(&cur_major);
    let next_active = req.is_active.unwrap_or(cur_active);

    sqlx::query("UPDATE students SET nisn=?,name=?,class=?,major=? WHERE student_id=?")
        .bind(next_nisn)
        .bind(next_name)
        .bind(next_class)
        .bind(next_major)
        .bind(student_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| map_unique_error(e, "nisn is already registered"))?;

    sqlx::query(
        "UPDATE users SET password_hash=COALESCE(?,password_hash),is_active=? WHERE user_id=?",
    )
    .bind(password_hash)
    .bind(next_active)
    .bind(user_id)
    .execute(&mut *tx)
    .await?;

    let after = StudentAccountResponse {
        student_id,
        user_id,
        username: username.clone(),
        nisn: next_nisn.to_owned(),
        name: next_name.to_owned(),
        class_name: next_class.to_owned(),
        major: next_major.to_owned(),
        is_active: next_active,
    };

    audit(
        &mut tx,
        actor.id,
        "student.updated",
        "student",
        student_id,
        json!({
            "before": {
                "student_id": student_id,
                "user_id": user_id,
                "username": username,
                "nisn": cur_nisn,
                "name": cur_name,
                "class_name": cur_class,
                "major": cur_major,
                "is_active": cur_active
            },
            "after": {
                "student_id": after.student_id,
                "user_id": after.user_id,
                "username": after.username,
                "nisn": after.nisn,
                "name": after.name,
                "class_name": after.class_name,
                "major": after.major,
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
pub struct DeleteStudentResponse {
    pub student_id: u64,
    pub user_id: u64,
    pub deleted: bool,
    pub deactivated: bool,
    pub message: String,
}

async fn delete_student(
    State(s): State<AppState>,
    actor: AuthUser,
    Path(student_id): Path<u64>,
) -> Result<Json<DeleteStudentResponse>, ApiError> {
    actor.require(&[Role::Admin])?;
    let mut tx = s.pool.begin().await?;
    let target: Option<(u64, String, String, String, String, String, bool)> = sqlx::query_as(
        "SELECT st.user_id,u.username,st.nisn,st.name,st.class,st.major,u.is_active \
         FROM students st JOIN users u ON u.user_id=st.user_id \
         WHERE st.student_id=? FOR UPDATE",
    )
    .bind(student_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (user_id, username, nisn, name, class_name, major, is_active) =
        target.ok_or(ApiError::NotFound)?;

    let has_records: bool = sqlx::query_scalar(
        "SELECT (\
            EXISTS(SELECT 1 FROM bills WHERE student_id=?) OR \
            EXISTS(SELECT 1 FROM payments WHERE created_by=?)\
         )",
    )
    .bind(student_id)
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;

    let snapshot = json!({
        "student_id": student_id,
        "user_id": user_id,
        "username": username,
        "nisn": nisn,
        "name": name,
        "class_name": class_name,
        "major": major,
        "is_active": is_active
    });

    let resp = if has_records {
        sqlx::query("UPDATE users SET is_active=FALSE WHERE user_id=?")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        audit(
            &mut tx,
            actor.id,
            "student.deactivated",
            "student",
            student_id,
            json!({
                "before": snapshot,
                "after": {"student_id": student_id, "user_id": user_id, "is_active": false, "reason": "referenced_by_billing_records"}
            }),
        )
        .await?;
        DeleteStudentResponse {
            student_id,
            user_id,
            deleted: false,
            deactivated: true,
            message: "Siswa memiliki riwayat tagihan/pembayaran sehingga akun dinonaktifkan untuk menjaga jejak audit.".into(),
        }
    } else {
        audit(
            &mut tx,
            actor.id,
            "student.deleted",
            "student",
            student_id,
            json!({ "before": snapshot, "after": null }),
        )
        .await?;
        sqlx::query("DELETE FROM students WHERE student_id=?")
            .bind(student_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM users WHERE user_id=?")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        DeleteStudentResponse {
            student_id,
            user_id,
            deleted: true,
            deactivated: false,
            message: "Akun siswa berhasil dihapus permanen.".into(),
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

fn map_unique_error(error: sqlx::Error, message: &str) -> ApiError {
    match &error {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            ApiError::Conflict(message.to_owned())
        }
        _ => ApiError::Database(error),
    }
}

async fn ensure_nisn_not_staff_username(
    tx: &mut Transaction<'_, MySql>,
    nisn: &str,
) -> Result<(), ApiError> {
    let collides: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM users WHERE role IN ('admin','kepala_sekolah') AND username=?)",
    )
    .bind(nisn)
    .fetch_one(&mut **tx)
    .await?;
    if collides {
        Err(ApiError::Conflict(
            "nisn collides with an existing staff username".into(),
        ))
    } else {
        Ok(())
    }
}

async fn list_classes(
    State(s): State<AppState>,
    u: AuthUser,
) -> Result<Json<Vec<String>>, ApiError> {
    u.require(&[Role::Admin, Role::KepalaSekolah])?;
    let classes =
        sqlx::query_scalar::<_, String>("SELECT DISTINCT class FROM students ORDER BY class ASC")
            .fetch_all(&s.pool)
            .await?;
    Ok(Json(classes))
}

async fn list_majors(
    State(s): State<AppState>,
    u: AuthUser,
) -> Result<Json<Vec<String>>, ApiError> {
    u.require(&[Role::Admin, Role::KepalaSekolah])?;
    let majors = sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT major FROM students WHERE major <> '' ORDER BY major ASC",
    )
    .fetch_all(&s.pool)
    .await?;
    Ok(Json(majors))
}

#[derive(Serialize)]
pub struct SiswaSummary {
    pub student_id: u64,
    pub nisn: String,
    pub name: String,
    pub class_name: String,
    pub major: String,
    pub total_bills_amount: Decimal,
    pub total_paid_amount: Decimal,
    pub pending_amount: Decimal,
    pub pending_payments_count: u64,
    pub total_remaining_amount: Decimal,
    pub active_bills_count: u64,
    pub overdue_bills_count: u64,
    pub nearest_due_date: Option<NaiveDate>,
    pub last_payment_amount: Option<Decimal>,
    pub last_payment_date: Option<NaiveDateTime>,
}

async fn siswa_summary(
    State(s): State<AppState>,
    u: AuthUser,
) -> Result<Json<SiswaSummary>, ApiError> {
    u.require(&[Role::Siswa])?;
    let student = sqlx::query_as::<_, (u64, String, String, String, String)>(
        "SELECT student_id,nisn,name,class,major FROM students WHERE user_id=?",
    )
    .bind(u.id)
    .fetch_optional(&s.pool)
    .await?
    .ok_or(ApiError::NotFound)?;

    let (total_bills, total_paid, active_count, overdue_count, nearest_due): (
        Decimal,
        Decimal,
        u64,
        u64,
        Option<NaiveDate>,
    ) = sqlx::query_as(
        "SELECT \
         COALESCE(SUM(b.amount),0),\
         COALESCE(SUM(COALESCE(p.paid,0)),0),\
         CAST(COALESCE(SUM(CASE WHEN b.amount>COALESCE(p.paid,0) THEN 1 ELSE 0 END),0) AS UNSIGNED),\
         CAST(COALESCE(SUM(CASE WHEN b.amount>COALESCE(p.paid,0) AND b.due_date<CURDATE() THEN 1 ELSE 0 END),0) AS UNSIGNED),\
         MIN(CASE WHEN b.amount>COALESCE(p.paid,0) THEN b.due_date ELSE NULL END) \
         FROM bills b \
         LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id \
         WHERE b.student_id=?",
    )
    .bind(student.0)
    .fetch_one(&s.pool)
    .await?;

    let (pending_amount, pending_payments_count): (Decimal, u64) = sqlx::query_as(
        "SELECT COALESCE(SUM(p.amount),0),CAST(COUNT(*) AS UNSIGNED) \
         FROM payments p JOIN bills b ON b.bill_id=p.bill_id \
         WHERE b.student_id=? AND p.status='pending'",
    )
    .bind(student.0)
    .fetch_one(&s.pool)
    .await?;

    let last_payment: Option<(Decimal, NaiveDateTime)> = sqlx::query_as(
        "SELECT p.amount,p.payment_date \
         FROM payments p JOIN bills b ON b.bill_id=p.bill_id \
         WHERE b.student_id=? AND p.status='verified' \
         ORDER BY p.payment_date DESC,p.payment_id DESC LIMIT 1",
    )
    .bind(student.0)
    .fetch_optional(&s.pool)
    .await?;

    Ok(Json(SiswaSummary {
        student_id: student.0,
        nisn: student.1,
        name: student.2,
        class_name: student.3,
        major: student.4,
        total_bills_amount: total_bills,
        total_paid_amount: total_paid,
        pending_amount,
        pending_payments_count,
        total_remaining_amount: (total_bills - total_paid).max(Decimal::ZERO),
        active_bills_count: active_count,
        overdue_bills_count: overdue_count,
        nearest_due_date: nearest_due,
        last_payment_amount: last_payment.as_ref().map(|x| x.0),
        last_payment_date: last_payment.map(|x| x.1),
    }))
}
