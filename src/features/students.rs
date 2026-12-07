use crate::{
    auth::AuthUser, domain::models::Role, error::ApiError, features::payments::Page,
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::get,
};
use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, MySql, QueryBuilder};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/students", get(list_students))
        .route("/api/classes", get(list_classes))
        .route("/api/siswa/summary", get(siswa_summary))
}

#[derive(Deserialize)]
pub struct StudentListQuery {
    pub class: Option<String>,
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
        "SELECT st.student_id,st.user_id,u.username,st.nisn,st.name,st.class class_name,u.is_active,\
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
    if let Some(search) = q.search.as_deref().filter(|x| !x.trim().is_empty()) {
        let like = format!("%{}%", search.trim());
        count
            .push(" AND (st.name LIKE ")
            .push_bind(like.clone())
            .push(" OR st.nisn LIKE ")
            .push_bind(like.clone())
            .push(" OR st.class LIKE ")
            .push_bind(like.clone())
            .push(")");
        rows.push(" AND (st.name LIKE ")
            .push_bind(like.clone())
            .push(" OR st.nisn LIKE ")
            .push_bind(like.clone())
            .push(" OR st.class LIKE ")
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

#[derive(Serialize)]
pub struct SiswaSummary {
    pub student_id: u64,
    pub nisn: String,
    pub name: String,
    pub class_name: String,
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
    let student = sqlx::query_as::<_, (u64, String, String, String)>(
        "SELECT student_id,nisn,name,class FROM students WHERE user_id=?",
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
