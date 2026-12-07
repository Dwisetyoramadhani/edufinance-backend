use crate::{
    auth::AuthUser,
    domain::models::Role,
    error::ApiError,
    features::payment_channels::{
        MAX_PROOF_BYTES, detect_proof_type, normalize_admin_method, normalize_student_method,
        read_proof_file, remove_proof_file, save_proof_file,
    },
    shared::finance::{audit, positive},
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{Datelike, NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{MySql, QueryBuilder, Transaction};
use std::str::FromStr;

const MULTIPART_BODY_LIMIT: usize = MAX_PROOF_BYTES + 1024 * 1024;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/payments/summary", get(payment_summary))
        .route("/api/bills", get(list_bills))
        .route("/api/bills/{bill_id}", get(bill_detail))
        .route("/api/bills/bulk", post(bulk_bills))
        .route("/api/payments", get(list_payments).post(create_payment))
        .route(
            "/api/siswa/payments",
            post(submit_student_payment).layer(DefaultBodyLimit::max(MULTIPART_BODY_LIMIT)),
        )
        .route(
            "/api/payments/{payment_id}/proof",
            get(get_payment_proof)
                .post(upload_payment_proof)
                .layer(DefaultBodyLimit::max(MULTIPART_BODY_LIMIT)),
        )
        .route(
            "/api/payments/{payment_id}/proof/file",
            get(download_payment_proof_file),
        )
        .route("/api/payments/{payment_id}/decision", post(decide_payment))
        .route("/api/bills/{bill_id}/receipt", get(receipt))
}
#[derive(Deserialize)]
pub struct BillListQuery {
    pub search: Option<String>,
    pub period: Option<String>,
    #[serde(alias = "jurusan")]
    pub major: Option<String>,
    pub status: Option<String>,
    pub page: Option<u64>,
    pub per_page: Option<u64>,
}
#[derive(Deserialize)]
pub struct SummaryQuery {
    pub period: Option<String>,
}
#[derive(Serialize)]
pub struct PaymentSummary {
    pub collected_amount: Decimal,
    pub collected_tx_count: u64,
    pub paid_students_count: u64,
    pub paid_students_pct: Decimal,
    pub installment_students_count: u64,
    pub total_arrears_amount: Decimal,
    pub overdue_students_count: u64,
}
fn parse_period_bounds(p: &str) -> Result<(NaiveDate, NaiveDate), ApiError> {
    let start = NaiveDate::parse_from_str(&format!("{p}-01"), "%Y-%m-%d")
        .map_err(|_| ApiError::Invalid("period must use YYYY-MM format".into()))?;
    let end = if start.month() == 12 {
        NaiveDate::from_ymd_opt(start.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(start.year(), start.month() + 1, 1)
    }
    .ok_or_else(|| ApiError::Invalid("invalid period".into()))?;
    Ok((start, end))
}
async fn payment_summary(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<SummaryQuery>,
) -> Result<Json<PaymentSummary>, ApiError> {
    u.require(&[Role::Admin, Role::KepalaSekolah])?;
    let selected_period = q
        .period
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "all");

    let (collected_amount, collected_tx_count): (Decimal, u64) = if let Some(p) = selected_period {
        let (start, end) = parse_period_bounds(p)?;
        let start_dt = start.and_hms_opt(0, 0, 0).unwrap();
        let end_dt = end.and_hms_opt(0, 0, 0).unwrap();
        sqlx::query_as(
            "SELECT COALESCE(SUM(p.amount),0),CAST(COUNT(*) AS UNSIGNED) \
             FROM payments p WHERE p.status='verified' AND p.payment_date>=? AND p.payment_date<?",
        )
        .bind(start_dt)
        .bind(end_dt)
        .fetch_one(&s.pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT COALESCE(SUM(p.amount),0),CAST(COUNT(*) AS UNSIGNED) FROM payments p WHERE p.status='verified'",
        )
        .fetch_one(&s.pool)
        .await?
    };

    let (
        paid_students_count,
        students,
        installment_students_count,
        overdue_students_count,
        total_arrears_amount,
    ): (u64, u64, u64, u64, Decimal) = if let Some(p) = selected_period {
        let paid_students: u64 = sqlx::query_scalar(
            "SELECT CAST(COUNT(*) AS UNSIGNED) FROM (\
             SELECT b.student_id FROM bills b \
             LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id \
             WHERE b.period=? GROUP BY b.student_id HAVING SUM(b.amount)<=SUM(COALESCE(p.paid,0))\
             ) x",
        )
        .bind(p)
        .fetch_one(&s.pool)
        .await?;
        let students: u64 = sqlx::query_scalar(
            "SELECT CAST(COUNT(DISTINCT student_id) AS UNSIGNED) FROM bills WHERE period=?",
        )
        .bind(p)
        .fetch_one(&s.pool)
        .await?;
        let inst: u64 = sqlx::query_scalar(
            "SELECT CAST(COUNT(DISTINCT b.student_id) AS UNSIGNED) FROM bills b \
             JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id \
             WHERE b.period=? AND b.due_date>=CURDATE() AND p.paid>0 AND p.paid<b.amount",
        )
        .bind(p)
        .fetch_one(&s.pool)
        .await?;
        let overdue: u64 = sqlx::query_scalar(
            "SELECT CAST(COUNT(DISTINCT b.student_id) AS UNSIGNED) FROM bills b \
             LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id \
             WHERE b.period<=? AND b.due_date<CURDATE() AND b.amount>COALESCE(p.paid,0)",
        )
        .bind(p)
        .fetch_one(&s.pool)
        .await?;
        let arrears: Decimal = sqlx::query_scalar(
            "SELECT COALESCE(SUM(b.amount-COALESCE(p.paid,0)),0) FROM bills b \
             LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id \
             WHERE b.period<=? AND b.due_date<CURDATE() AND b.amount>COALESCE(p.paid,0)",
        )
        .bind(p)
        .fetch_one(&s.pool)
        .await?;
        (paid_students, students, inst, overdue, arrears)
    } else {
        let paid_students: u64 = sqlx::query_scalar(
            "SELECT CAST(COUNT(*) AS UNSIGNED) FROM (\
             SELECT b.student_id FROM bills b \
             LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id \
             GROUP BY b.student_id HAVING SUM(b.amount)<=SUM(COALESCE(p.paid,0))\
             ) x",
        )
        .fetch_one(&s.pool)
        .await?;
        let students: u64 =
            sqlx::query_scalar("SELECT CAST(COUNT(DISTINCT student_id) AS UNSIGNED) FROM bills")
                .fetch_one(&s.pool)
                .await?;
        let inst: u64 = sqlx::query_scalar(
            "SELECT CAST(COUNT(DISTINCT b.student_id) AS UNSIGNED) FROM bills b \
             JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id \
             WHERE b.due_date>=CURDATE() AND p.paid>0 AND p.paid<b.amount",
        )
        .fetch_one(&s.pool)
        .await?;
        let overdue: u64 = sqlx::query_scalar(
            "SELECT CAST(COUNT(DISTINCT b.student_id) AS UNSIGNED) FROM bills b \
             LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id \
             WHERE b.due_date<CURDATE() AND b.amount>COALESCE(p.paid,0)",
        )
        .fetch_one(&s.pool)
        .await?;
        let arrears: Decimal = sqlx::query_scalar(
            "SELECT COALESCE(SUM(b.amount-COALESCE(p.paid,0)),0) FROM bills b \
             LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id \
             WHERE b.due_date<CURDATE() AND b.amount>COALESCE(p.paid,0)",
        )
        .fetch_one(&s.pool)
        .await?;
        (paid_students, students, inst, overdue, arrears)
    };
    let pct = if students > 0 {
        Decimal::from(paid_students_count) * Decimal::new(100, 0) / Decimal::from(students)
    } else {
        Decimal::ZERO
    };
    Ok(Json(PaymentSummary {
        collected_amount,
        collected_tx_count,
        paid_students_count,
        paid_students_pct: pct,
        installment_students_count,
        total_arrears_amount,
        overdue_students_count,
    }))
}
#[derive(Serialize, sqlx::FromRow)]
pub struct BillListItem {
    pub bill_id: u64,
    pub student_id: u64,
    pub nisn: String,
    pub student_name: String,
    pub class_name: String,
    pub major: String,
    pub bill_type: String,
    pub period: String,
    pub due_date: NaiveDate,
    pub last_payment_date: Option<NaiveDateTime>,
    pub amount: Decimal,
    pub paid_amount: Decimal,
    pub pending_amount: Decimal,
    pub remaining_amount: Decimal,
    pub status: String,
    pub has_receipt: bool,
    pub has_pending_payment: bool,
}
#[derive(Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: u64,
    pub page: u64,
    pub per_page: u64,
}
fn can_read(user: &AuthUser) -> Result<(), ApiError> {
    user.require(&[Role::Admin, Role::KepalaSekolah, Role::Siswa])
}
async fn list_bills(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<BillListQuery>,
) -> Result<Json<Page<BillListItem>>, ApiError> {
    can_read(&u)?;
    let page = q.page.unwrap_or(1).max(1);
    let size = q.per_page.unwrap_or(5).clamp(1, 100);
    let mut count = QueryBuilder::<MySql>::new(
        "SELECT CAST(COUNT(*) AS UNSIGNED) FROM bills b JOIN students st ON st.student_id=b.student_id WHERE 1=1",
    );
    let mut rows = QueryBuilder::<MySql>::new(
        "SELECT b.bill_id,b.student_id,st.nisn,st.name student_name,st.class class_name,st.major,b.bill_type,b.period,b.due_date,p.last_payment_date,b.amount,COALESCE(p.paid_amount,0) paid_amount,COALESCE(pp.pending_amount,0) pending_amount,b.amount-COALESCE(p.paid_amount,0) remaining_amount,CASE WHEN b.amount<=COALESCE(p.paid_amount,0) THEN 'paid' WHEN b.due_date<CURDATE() THEN 'overdue' ELSE 'installment' END status,EXISTS(SELECT 1 FROM payments rp WHERE rp.bill_id=b.bill_id AND rp.status='verified') has_receipt,EXISTS(SELECT 1 FROM payments rp2 WHERE rp2.bill_id=b.bill_id AND rp2.status='pending') has_pending_payment FROM bills b JOIN students st ON st.student_id=b.student_id LEFT JOIN (SELECT bill_id,SUM(amount) paid_amount,MAX(payment_date) last_payment_date FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id LEFT JOIN (SELECT bill_id,SUM(amount) pending_amount FROM payments WHERE status='pending' GROUP BY bill_id) pp ON pp.bill_id=b.bill_id WHERE 1=1",
    );
    if u.role == Role::Siswa {
        let sid: Option<u64> =
            sqlx::query_scalar("SELECT student_id FROM students WHERE user_id=?")
                .bind(u.id)
                .fetch_optional(&s.pool)
                .await?;
        let sid = sid.ok_or(ApiError::Forbidden)?;
        count.push(" AND b.student_id=").push_bind(sid);
        rows.push(" AND b.student_id=").push_bind(sid);
    }
    if let Some(x) = q.search.as_deref().filter(|x| !x.trim().is_empty()) {
        let like = format!("%{}%", x.trim());
        count
            .push(" AND (st.name LIKE ")
            .push_bind(like.clone())
            .push(" OR st.nisn LIKE ")
            .push_bind(like.clone())
            .push(" OR st.class LIKE ")
            .push_bind(like.clone())
            .push(" OR st.major LIKE ")
            .push_bind(like.clone())
            .push(" OR b.bill_type LIKE ")
            .push_bind(like.clone())
            .push(")");
        rows.push(" AND (st.name LIKE ")
            .push_bind(like.clone())
            .push(" OR st.nisn LIKE ")
            .push_bind(like.clone())
            .push(" OR st.class LIKE ")
            .push_bind(like.clone())
            .push(" OR st.major LIKE ")
            .push_bind(like.clone())
            .push(" OR b.bill_type LIKE ")
            .push_bind(like)
            .push(")");
    }
    if let Some(p) = q.period.as_deref().filter(|x| !x.trim().is_empty() && *x != "all") {
        count.push(" AND b.period=").push_bind(p);
        rows.push(" AND b.period=").push_bind(p);
    }
    if let Some(m) = q.major.as_deref().filter(|x| !x.trim().is_empty() && *x != "all") {
        let trimmed = m.trim();
        count.push(" AND st.major=").push_bind(trimmed);
        rows.push(" AND st.major=").push_bind(trimmed);
    }
    if let Some(st) = q.status.as_deref().filter(|x| *x != "all") {
        let condition = match st {
            "paid" => "b.amount<=COALESCE(p.paid_amount,0)",
            "overdue" => "b.amount>COALESCE(p.paid_amount,0) AND b.due_date<CURDATE()",
            "installment" => "b.amount>COALESCE(p.paid_amount,0) AND b.due_date>=CURDATE()",
            _ => {
                return Err(ApiError::Invalid(
                    "status must be all, paid, installment, or overdue".into(),
                ));
            }
        };
        // Count query uses an equivalent payment aggregate alias.
        if st == "paid" {
            count.push(" AND b.amount<=COALESCE((SELECT SUM(px.amount) FROM payments px WHERE px.bill_id=b.bill_id AND px.status='verified'),0)");
        } else if st == "overdue" {
            count.push(" AND b.amount>COALESCE((SELECT SUM(px.amount) FROM payments px WHERE px.bill_id=b.bill_id AND px.status='verified'),0) AND b.due_date<CURDATE()");
        } else {
            count.push(" AND b.amount>COALESCE((SELECT SUM(px.amount) FROM payments px WHERE px.bill_id=b.bill_id AND px.status='verified'),0) AND b.due_date>=CURDATE()");
        }
        rows.push(" AND ").push(condition);
    }
    let total: u64 = count.build_query_scalar().fetch_one(&s.pool).await?;
    rows.push(" ORDER BY b.due_date DESC,b.bill_id DESC LIMIT ")
        .push_bind(size)
        .push(" OFFSET ")
        .push_bind((page - 1) * size);
    let items = rows
        .build_query_as::<BillListItem>()
        .fetch_all(&s.pool)
        .await?;
    Ok(Json(Page {
        items,
        total,
        page,
        per_page: size,
    }))
}
#[derive(Serialize, sqlx::FromRow)]
pub struct PaymentHistory {
    pub payment_id: u64,
    pub receipt_code: Option<String>,
    pub amount: Decimal,
    pub payment_method: String,
    pub payment_date: NaiveDateTime,
    pub status: String,
    pub note: Option<String>,
    pub proof_url: Option<String>,
    pub has_proof: bool,
    pub verified_by_name: Option<String>,
    pub verified_at: Option<NaiveDateTime>,
}
#[derive(Serialize)]
pub struct BillDetail {
    pub bill_id: u64,
    pub nisn: String,
    pub student_name: String,
    pub class_name: String,
    pub major: String,
    pub bill_type: String,
    pub total_amount: Decimal,
    pub paid_amount: Decimal,
    pub pending_amount: Decimal,
    pub remaining_amount: Decimal,
    pub status: String,
    pub payment_history: Vec<PaymentHistory>,
}
async fn bill_detail(
    State(s): State<AppState>,
    u: AuthUser,
    Path(id): Path<u64>,
) -> Result<Json<BillDetail>, ApiError> {
    can_read(&u)?;
    let mut tx = s.pool.begin().await?;
    let bill = sqlx::query_as::<_, (u64, String, String, String, String, String, Decimal, NaiveDate)>(
        "SELECT st.student_id,st.nisn,st.name,st.class,st.major,b.bill_type,b.amount,b.due_date \
         FROM bills b JOIN students st ON st.student_id=b.student_id WHERE b.bill_id=?",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if u.role == Role::Siswa {
        let uid: Option<u64> =
            sqlx::query_scalar("SELECT user_id FROM students WHERE student_id=?")
                .bind(bill.0)
                .fetch_optional(&mut *tx)
                .await?;
        if uid != Some(u.id) {
            return Err(ApiError::Forbidden);
        }
    }
    let paid: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount),0) FROM payments WHERE bill_id=? AND status='verified'",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let pending: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount),0) FROM payments WHERE bill_id=? AND status='pending'",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let hist = sqlx::query_as::<_, PaymentHistory>(
        "SELECT p.payment_id,p.receipt_code,p.amount,p.payment_method,p.payment_date,p.status,p.note,\
         p.proof_url,(p.proof_url IS NOT NULL OR p.proof_file_path IS NOT NULL) has_proof,\
         vu.username verified_by_name,p.verified_at \
         FROM payments p LEFT JOIN users vu ON vu.user_id=p.verified_by \
         WHERE p.bill_id=? ORDER BY p.payment_date DESC,p.payment_id DESC",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let status = if paid >= bill.6 {
        "paid"
    } else if bill.7 < chrono::Utc::now().date_naive() {
        "overdue"
    } else {
        "installment"
    };
    Ok(Json(BillDetail {
        bill_id: id,
        nisn: bill.1,
        student_name: bill.2,
        class_name: bill.3,
        major: bill.4,
        bill_type: bill.5,
        total_amount: bill.6,
        paid_amount: paid,
        pending_amount: pending,
        remaining_amount: bill.6 - paid,
        status: status.into(),
        payment_history: hist,
    }))
}
#[derive(Deserialize)]
pub struct BulkBillRequest {
    pub class_filter: Option<String>,
    #[serde(alias = "jurusan_filter")]
    pub major_filter: Option<String>,
    pub bill_type: String,
    pub amount: Decimal,
    pub due_date: NaiveDate,
    pub period: String,
}
#[derive(Serialize)]
pub struct BulkBillResponse {
    pub created_count: u64,
    pub skipped_count: u64,
}
async fn bulk_bills(
    State(s): State<AppState>,
    u: AuthUser,
    Json(q): Json<BulkBillRequest>,
) -> Result<Json<BulkBillResponse>, ApiError> {
    u.require(&[Role::Admin])?;
    positive(&q.amount)?;
    valid_period(&q.period)?;
    if q.bill_type.trim().is_empty() {
        return Err(ApiError::Invalid("bill_type is required".into()));
    }
    let mut tx = s.pool.begin().await?;
    let mut student_query =
        QueryBuilder::<MySql>::new("SELECT student_id FROM students WHERE 1=1");
    if let Some(c) = q
        .class_filter
        .as_deref()
        .map(str::trim)
        .filter(|x| !x.is_empty() && *x != "all")
    {
        student_query.push(" AND class=").push_bind(c);
    }
    if let Some(m) = q
        .major_filter
        .as_deref()
        .map(str::trim)
        .filter(|x| !x.is_empty() && *x != "all")
    {
        student_query.push(" AND major=").push_bind(m);
    }
    student_query.push(" ORDER BY student_id");
    let students: Vec<u64> = student_query
        .build_query_scalar()
        .fetch_all(&mut *tx)
        .await?;
    let total_targets = students.len() as u64;
    let mut created = 0;
    for sid in students {
        let r=sqlx::query("INSERT IGNORE INTO bills(student_id,bill_type,period,amount,due_date) VALUES (?,?,?,?,?)").bind(sid).bind(q.bill_type.trim()).bind(&q.period).bind(q.amount).bind(q.due_date).execute(&mut *tx).await?;
        created += r.rows_affected();
        if r.rows_affected() > 0 {
            audit(
                &mut tx,
                u.id,
                "bill.created",
                "bill",
                r.last_insert_id(),
                json!({"after": {"student_id": sid, "bill_type": q.bill_type, "period": q.period, "amount": q.amount, "due_date": q.due_date}}),
            ).await?;
        }
    }
    let skipped = total_targets.saturating_sub(created);
    audit(&mut tx,u.id,"bills.bulk_created","bill",0,json!({"period":q.period,"bill_type":q.bill_type,"amount":q.amount,"class_filter":q.class_filter,"major_filter":q.major_filter,"created_count":created,"skipped_count":skipped})).await?;
    tx.commit().await?;
    Ok(Json(BulkBillResponse {
        created_count: created,
        skipped_count: skipped,
    }))
}
fn valid_period(p: &str) -> Result<(), ApiError> {
    NaiveDate::parse_from_str(&format!("{p}-01"), "%Y-%m-%d")
        .map(|_| ())
        .map_err(|_| ApiError::Invalid("period must use YYYY-MM format".into()))
}
#[derive(Deserialize)]
pub struct CreatePaymentRequest {
    pub bill_id: u64,
    pub amount: Decimal,
    pub payment_date: Option<NaiveDateTime>,
    pub payment_method: Option<String>,
    pub note: Option<String>,
    pub proof_url: Option<String>,
}
#[derive(Serialize)]
pub struct CreatePaymentResponse {
    pub payment_id: u64,
    pub receipt_code: String,
    pub payment_method: String,
    pub bill_status: String,
    pub remaining_amount: Decimal,
}
async fn create_payment(
    State(s): State<AppState>,
    u: AuthUser,
    Json(q): Json<CreatePaymentRequest>,
) -> Result<Json<CreatePaymentResponse>, ApiError> {
    u.require(&[Role::Admin])?;
    positive(&q.amount)?;
    let method = match q.payment_method.as_deref() {
        Some(raw) if !raw.trim().is_empty() => normalize_admin_method(raw)?,
        _ => "cash",
    };
    let note = q
        .note
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned);
    if note.as_deref().is_some_and(|n| n.chars().count() > 255) {
        return Err(ApiError::Invalid("note must be at most 255 characters".into()));
    }
    let proof_url = q
        .proof_url
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);

    let mut tx = s.pool.begin().await?;
    let (student_id, total, due): (u64, Decimal, NaiveDate) =
        sqlx::query_as("SELECT student_id,amount,due_date FROM bills WHERE bill_id=? FOR UPDATE")
            .bind(q.bill_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(ApiError::NotFound)?;
    let paid: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount),0) FROM payments WHERE bill_id=? AND status <> 'rejected'",
    )
    .bind(q.bill_id)
    .fetch_one(&mut *tx)
    .await?;
    let remaining = total - paid;
    if q.amount > remaining {
        return Err(ApiError::Conflict(
            "payment exceeds remaining bill balance".into(),
        ));
    }
    let account: Decimal = sqlx::query_scalar(
        "SELECT current_balance FROM cash_accounts WHERE account_id=1 FOR UPDATE",
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::Conflict("cash account is not initialized; apply migration 0002".into())
    })?;
    let now = chrono::Utc::now().naive_utc();
    let date = q.payment_date.unwrap_or(now);
    let pr = sqlx::query(
        "INSERT INTO payments(bill_id,amount,payment_method,payment_date,status,note,proof_url,created_by,verified_by,verified_at) \
         VALUES (?,?,?,?,'verified',?,?,?,?,?)",
    )
    .bind(q.bill_id)
    .bind(q.amount)
    .bind(method)
    .bind(date)
    .bind(&note)
    .bind(&proof_url)
    .bind(u.id)
    .bind(u.id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    let pid = pr.last_insert_id();
    let (receipt, tx_id) = record_verified_payment_ledger(
        &mut tx,
        u.id,
        pid,
        q.bill_id,
        q.amount,
        date,
        account,
        proof_url.as_deref(),
    )
    .await?;
    audit(
        &mut tx,
        u.id,
        "payment.received",
        "payment",
        pid,
        json!({"after": {"bill_id": q.bill_id, "amount": q.amount, "payment_method": method, "receipt_code": receipt, "student_id": student_id, "transaction_id": tx_id, "proof_url": proof_url}}),
    )
    .await?;
    tx.commit().await?;
    let rem = remaining - q.amount;
    Ok(Json(CreatePaymentResponse {
        payment_id: pid,
        receipt_code: receipt,
        payment_method: method.into(),
        bill_status: compute_bill_status(rem, due, date.date()).into(),
        remaining_amount: rem,
    }))
}

#[allow(clippy::too_many_arguments)]
async fn record_verified_payment_ledger(
    tx: &mut Transaction<'_, MySql>,
    actor_id: u64,
    payment_id: u64,
    bill_id: u64,
    amount: Decimal,
    payment_date: NaiveDateTime,
    current_cash_balance: Decimal,
    proof_url: Option<&str>,
) -> Result<(String, u64), ApiError> {
    let receipt = format!("EFS-{}-{}", payment_date.format("%Y%m%d"), payment_id);
    sqlx::query("UPDATE payments SET receipt_code=? WHERE payment_id=?")
        .bind(&receipt)
        .bind(payment_id)
        .execute(&mut **tx)
        .await?;
    let cat: u64 = sqlx::query_scalar(
        "SELECT category_id FROM categories WHERE category_name='Pembayaran SPP'",
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| {
        ApiError::Conflict("default SPP category missing; apply migration 0002".into())
    })?;
    let tr = sqlx::query(
        "INSERT INTO transactions(code,user_id,category_id,description,proof_url,amount,type,transaction_date,source_type,source_id) \
         VALUES (?, ?, ?, ?, ?, ?, 'income', ?, 'payment', ?)",
    )
    .bind(&receipt)
    .bind(actor_id)
    .bind(cat)
    .bind(format!("Pembayaran {} untuk tagihan #{}", receipt, bill_id))
    .bind(proof_url)
    .bind(amount)
    .bind(payment_date)
    .bind(payment_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query("UPDATE cash_accounts SET current_balance=? WHERE account_id=1")
        .bind(current_cash_balance + amount)
        .execute(&mut **tx)
        .await?;
    Ok((receipt, tr.last_insert_id()))
}

fn compute_bill_status(remaining: Decimal, due_date: NaiveDate, ref_date: NaiveDate) -> &'static str {
    if remaining <= Decimal::ZERO {
        "paid"
    } else if due_date < ref_date {
        "overdue"
    } else {
        "installment"
    }
}

#[derive(Serialize)]
pub struct StudentPaymentResponse {
    pub payment_id: u64,
    pub bill_id: u64,
    pub amount: Decimal,
    pub payment_method: String,
    pub status: String,
    pub proof_url: String,
    pub proof_mime_type: String,
    pub note: Option<String>,
    pub remaining_amount: Decimal,
    pub payment_date: NaiveDateTime,
}

async fn read_multipart_bytes(field: axum::extract::multipart::Field<'_>) -> Result<Vec<u8>, ApiError> {
    let bytes = field
        .bytes()
        .await
        .map_err(|_| ApiError::Invalid("failed to read uploaded proof file".into()))?;
    Ok(bytes.to_vec())
}

async fn submit_student_payment(
    State(s): State<AppState>,
    u: AuthUser,
    mut multipart: Multipart,
) -> Result<Json<StudentPaymentResponse>, ApiError> {
    u.require(&[Role::Siswa, Role::Admin])?;

    let mut bill_id: Option<u64> = None;
    let mut amount: Option<Decimal> = None;
    let mut payment_method_raw: Option<String> = None;
    let mut note: Option<String> = None;
    let mut proof_bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| ApiError::Invalid("invalid multipart form data".into()))?
    {
        let name = field.name().unwrap_or_default().to_owned();
        match name.as_str() {
            "bill_id" => {
                let text = field
                    .text()
                    .await
                    .map_err(|_| ApiError::Invalid("invalid bill_id field".into()))?;
                bill_id = Some(
                    text.trim()
                        .parse::<u64>()
                        .map_err(|_| ApiError::Invalid("bill_id must be a positive integer".into()))?,
                );
            }
            "amount" => {
                let text = field
                    .text()
                    .await
                    .map_err(|_| ApiError::Invalid("invalid amount field".into()))?;
                amount = Some(
                    Decimal::from_str(text.trim())
                        .map_err(|_| ApiError::Invalid("amount must be a valid decimal".into()))?,
                );
            }
            "payment_method" | "method" => {
                let text = field
                    .text()
                    .await
                    .map_err(|_| ApiError::Invalid("invalid payment_method field".into()))?;
                payment_method_raw = Some(text);
            }
            "note" => {
                let text = field
                    .text()
                    .await
                    .map_err(|_| ApiError::Invalid("invalid note field".into()))?;
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    if trimmed.chars().count() > 255 {
                        return Err(ApiError::Invalid("note must be at most 255 characters".into()));
                    }
                    note = Some(trimmed.to_owned());
                }
            }
            "proof" | "proof_file" | "file" => {
                proof_bytes = Some(read_multipart_bytes(field).await?);
            }
            _ => {}
        }
    }

    let bill_id = bill_id.ok_or_else(|| ApiError::Invalid("bill_id is required".into()))?;
    let amount = amount.ok_or_else(|| ApiError::Invalid("amount is required".into()))?;
    positive(&amount)?;
    let method = normalize_student_method(
        payment_method_raw
            .as_deref()
            .ok_or_else(|| ApiError::Invalid("payment_method is required".into()))?,
    )?;
    let proof_bytes = proof_bytes
        .ok_or_else(|| ApiError::Invalid("proof file is required".into()))?;
    let (ext, mime) = detect_proof_type(&proof_bytes)?;

    let mut tx = s.pool.begin().await?;
    let channel_active: Option<bool> = sqlx::query_scalar(
        "SELECT is_active FROM payment_channels WHERE method=?",
    )
    .bind(method)
    .fetch_optional(&mut *tx)
    .await?;
    if channel_active != Some(true) {
        return Err(ApiError::Invalid(
            "selected payment method is currently unavailable".into(),
        ));
    }

    let (student_id, bill_total): (u64, Decimal) =
        sqlx::query_as("SELECT student_id,amount FROM bills WHERE bill_id=? FOR UPDATE")
            .bind(bill_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(ApiError::NotFound)?;

    if u.role == Role::Siswa {
        let owner: Option<u64> =
            sqlx::query_scalar("SELECT user_id FROM students WHERE student_id=?")
                .bind(student_id)
                .fetch_optional(&mut *tx)
                .await?;
        if owner != Some(u.id) {
            return Err(ApiError::Forbidden);
        }
    }

    let reserved: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount),0) FROM payments WHERE bill_id=? AND status <> 'rejected'",
    )
    .bind(bill_id)
    .fetch_one(&mut *tx)
    .await?;
    let remaining = bill_total - reserved;
    if amount > remaining {
        return Err(ApiError::Conflict(
            "payment exceeds remaining bill balance".into(),
        ));
    }

    let now = chrono::Utc::now().naive_utc();
    let inserted = sqlx::query(
        "INSERT INTO payments(bill_id,amount,payment_method,payment_date,status,note,created_by) \
         VALUES (?,?,?,?,'pending',?,?)",
    )
    .bind(bill_id)
    .bind(amount)
    .bind(method)
    .bind(now)
    .bind(&note)
    .bind(u.id)
    .execute(&mut *tx)
    .await?;
    let payment_id = inserted.last_insert_id();

    let rel_path = save_proof_file(&s.upload_dir, payment_id, &proof_bytes, ext).await?;
    let proof_url = format!("/api/payments/{payment_id}/proof/file");

    let finalize: Result<(), ApiError> = async {
        sqlx::query(
            "UPDATE payments SET proof_url=?,proof_file_path=?,proof_mime_type=? WHERE payment_id=?",
        )
        .bind(&proof_url)
        .bind(&rel_path)
        .bind(mime)
        .bind(payment_id)
        .execute(&mut *tx)
        .await?;

        audit(
            &mut tx,
            u.id,
            "payment.submitted",
            "payment",
            payment_id,
            json!({
                "after": {
                    "bill_id": bill_id,
                    "student_id": student_id,
                    "amount": amount,
                    "payment_method": method,
                    "status": "pending",
                    "proof_url": proof_url,
                    "proof_mime_type": mime,
                    "note": note,
                    "remaining_after_pending": remaining - amount
                }
            }),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    .await;

    if let Err(err) = finalize {
        remove_proof_file(&s.upload_dir, &rel_path).await;
        return Err(err);
    }

    Ok(Json(StudentPaymentResponse {
        payment_id,
        bill_id,
        amount,
        payment_method: method.into(),
        status: "pending".into(),
        proof_url,
        proof_mime_type: mime.into(),
        note,
        remaining_amount: remaining - amount,
        payment_date: now,
    }))
}

#[derive(Serialize)]
pub struct PaymentProofMetadata {
    pub payment_id: u64,
    pub bill_id: u64,
    pub payment_method: String,
    pub status: String,
    pub proof_url: Option<String>,
    pub proof_mime_type: Option<String>,
    pub has_proof: bool,
    pub note: Option<String>,
    pub payment_date: NaiveDateTime,
}

async fn upload_payment_proof(
    State(s): State<AppState>,
    u: AuthUser,
    Path(payment_id): Path<u64>,
    mut multipart: Multipart,
) -> Result<Json<PaymentProofMetadata>, ApiError> {
    u.require(&[Role::Siswa, Role::Admin])?;

    let mut proof_bytes: Option<Vec<u8>> = None;
    let mut note: Option<String> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| ApiError::Invalid("invalid multipart form data".into()))?
    {
        let name = field.name().unwrap_or_default().to_owned();
        match name.as_str() {
            "proof" | "proof_file" | "file" => {
                proof_bytes = Some(read_multipart_bytes(field).await?);
            }
            "note" => {
                let text = field
                    .text()
                    .await
                    .map_err(|_| ApiError::Invalid("invalid note field".into()))?;
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    if trimmed.chars().count() > 255 {
                        return Err(ApiError::Invalid("note must be at most 255 characters".into()));
                    }
                    note = Some(trimmed.to_owned());
                }
            }
            _ => {}
        }
    }

    let proof_bytes = proof_bytes
        .ok_or_else(|| ApiError::Invalid("proof file is required".into()))?;
    let (ext, mime) = detect_proof_type(&proof_bytes)?;

    let mut tx = s.pool.begin().await?;
    let row: Option<(
        u64,
        u64,
        String,
        String,
        NaiveDateTime,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT p.bill_id,b.student_id,p.payment_method,p.status,p.payment_date,p.note,p.proof_url,p.proof_file_path \
         FROM payments p JOIN bills b ON b.bill_id=p.bill_id WHERE p.payment_id=? FOR UPDATE",
    )
    .bind(payment_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (bill_id, student_id, payment_method, status, payment_date, current_note, old_url, old_file) =
        row.ok_or(ApiError::NotFound)?;

    if u.role == Role::Siswa {
        let owner: Option<u64> =
            sqlx::query_scalar("SELECT user_id FROM students WHERE student_id=?")
                .bind(student_id)
                .fetch_optional(&mut *tx)
                .await?;
        if owner != Some(u.id) {
            return Err(ApiError::Forbidden);
        }
    }
    if status != "pending" {
        return Err(ApiError::Conflict(
            "proof can only be uploaded for pending payments".into(),
        ));
    }

    let next_note = note.or(current_note.clone());
    let rel_path = save_proof_file(&s.upload_dir, payment_id, &proof_bytes, ext).await?;
    let proof_url = format!("/api/payments/{payment_id}/proof/file");

    let finalize: Result<(), ApiError> = async {
        sqlx::query(
            "UPDATE payments SET proof_url=?,proof_file_path=?,proof_mime_type=?,note=? WHERE payment_id=?",
        )
        .bind(&proof_url)
        .bind(&rel_path)
        .bind(mime)
        .bind(&next_note)
        .bind(payment_id)
        .execute(&mut *tx)
        .await?;

        audit(
            &mut tx,
            u.id,
            "payment.proof_uploaded",
            "payment",
            payment_id,
            json!({
                "before": {"proof_url": old_url, "note": current_note},
                "after": {"proof_url": proof_url, "proof_mime_type": mime, "note": next_note}
            }),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    .await;

    if let Err(err) = finalize {
        remove_proof_file(&s.upload_dir, &rel_path).await;
        return Err(err);
    }

    if let Some(old_path) = old_file {
        remove_proof_file(&s.upload_dir, &old_path).await;
    }

    Ok(Json(PaymentProofMetadata {
        payment_id,
        bill_id,
        payment_method,
        status,
        proof_url: Some(proof_url),
        proof_mime_type: Some(mime.into()),
        has_proof: true,
        note: next_note,
        payment_date,
    }))
}

async fn get_payment_proof(
    State(s): State<AppState>,
    u: AuthUser,
    Path(payment_id): Path<u64>,
) -> Result<Json<PaymentProofMetadata>, ApiError> {
    can_read(&u)?;
    let row: Option<(
        u64,
        u64,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        NaiveDateTime,
    )> = sqlx::query_as(
        "SELECT p.bill_id,st.user_id,p.payment_method,p.status,p.proof_url,p.proof_file_path,p.proof_mime_type,p.note,p.payment_date \
         FROM payments p JOIN bills b ON b.bill_id=p.bill_id JOIN students st ON st.student_id=b.student_id \
         WHERE p.payment_id=?",
    )
    .bind(payment_id)
    .fetch_optional(&s.pool)
    .await?;
    let (bill_id, owner_id, payment_method, status, proof_url, proof_file_path, proof_mime_type, note, payment_date) =
        row.ok_or(ApiError::NotFound)?;
    if u.role == Role::Siswa && owner_id != u.id {
        return Err(ApiError::Forbidden);
    }
    let has_proof = proof_url.is_some() || proof_file_path.is_some();
    Ok(Json(PaymentProofMetadata {
        payment_id,
        bill_id,
        payment_method,
        status,
        proof_url,
        proof_mime_type,
        has_proof,
        note,
        payment_date,
    }))
}

async fn download_payment_proof_file(
    State(s): State<AppState>,
    u: AuthUser,
    Path(payment_id): Path<u64>,
) -> Result<Response, ApiError> {
    can_read(&u)?;
    let row: Option<(u64, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT st.user_id,p.proof_file_path,p.proof_mime_type \
         FROM payments p JOIN bills b ON b.bill_id=p.bill_id JOIN students st ON st.student_id=b.student_id \
         WHERE p.payment_id=?",
    )
    .bind(payment_id)
    .fetch_optional(&s.pool)
    .await?;
    let (owner_id, proof_file_path, proof_mime_type) = row.ok_or(ApiError::NotFound)?;
    if u.role == Role::Siswa && owner_id != u.id {
        return Err(ApiError::Forbidden);
    }
    let rel_path = proof_file_path.ok_or(ApiError::NotFound)?;
    let bytes = read_proof_file(&s.upload_dir, &rel_path).await?;
    let mime = proof_mime_type.unwrap_or_else(|| "application/octet-stream".to_owned());

    let mut response = bytes.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&mime).unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("inline"),
    );
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=300"),
    );
    Ok(response)
}

#[derive(Deserialize)]
pub struct PaymentListQuery {
    pub status: Option<String>,
    pub payment_method: Option<String>,
    pub bill_id: Option<u64>,
    pub period: Option<String>,
    pub search: Option<String>,
    pub page: Option<u64>,
    pub per_page: Option<u64>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct PaymentListItem {
    pub payment_id: u64,
    pub receipt_code: Option<String>,
    pub bill_id: u64,
    pub bill_type: String,
    pub period: String,
    pub student_id: u64,
    pub nisn: String,
    pub student_name: String,
    pub class_name: String,
    pub major: String,
    pub amount: Decimal,
    pub payment_method: String,
    pub payment_date: NaiveDateTime,
    pub status: String,
    pub note: Option<String>,
    pub proof_url: Option<String>,
    pub has_proof: bool,
    pub bill_amount: Decimal,
    pub remaining_amount: Decimal,
    pub bill_status: String,
    pub created_by_name: String,
    pub verified_by_name: Option<String>,
    pub verified_at: Option<NaiveDateTime>,
}

async fn list_payments(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<PaymentListQuery>,
) -> Result<Json<Page<PaymentListItem>>, ApiError> {
    can_read(&u)?;
    let page = q.page.unwrap_or(1).max(1);
    let size = q.per_page.unwrap_or(20).clamp(1, 100);

    let mut count = QueryBuilder::<MySql>::new(
        "SELECT CAST(COUNT(*) AS UNSIGNED) FROM payments p \
         JOIN bills b ON b.bill_id=p.bill_id \
         JOIN students st ON st.student_id=b.student_id \
         WHERE 1=1",
    );
    let mut rows = QueryBuilder::<MySql>::new(
        "SELECT p.payment_id,p.receipt_code,p.bill_id,b.bill_type,b.period,st.student_id,st.nisn,\
         st.name student_name,st.class class_name,st.major,p.amount,p.payment_method,p.payment_date,p.status,p.note,\
         p.proof_url,(p.proof_url IS NOT NULL OR p.proof_file_path IS NOT NULL) has_proof,\
         b.amount bill_amount,\
         b.amount-COALESCE(vp.verified_paid,0) remaining_amount,\
         CASE WHEN b.amount<=COALESCE(vp.verified_paid,0) THEN 'paid' WHEN b.due_date<CURDATE() THEN 'overdue' ELSE 'installment' END bill_status,\
         u.username created_by_name,vu.username verified_by_name,p.verified_at \
         FROM payments p \
         JOIN bills b ON b.bill_id=p.bill_id \
         JOIN students st ON st.student_id=b.student_id \
         JOIN users u ON u.user_id=p.created_by \
         LEFT JOIN users vu ON vu.user_id=p.verified_by \
         LEFT JOIN (SELECT bill_id,SUM(amount) verified_paid FROM payments WHERE status='verified' GROUP BY bill_id) vp ON vp.bill_id=b.bill_id \
         WHERE 1=1",
    );

    if u.role == Role::Siswa {
        let sid: Option<u64> =
            sqlx::query_scalar("SELECT student_id FROM students WHERE user_id=?")
                .bind(u.id)
                .fetch_optional(&s.pool)
                .await?;
        let sid = sid.ok_or(ApiError::Forbidden)?;
        count.push(" AND b.student_id=").push_bind(sid);
        rows.push(" AND b.student_id=").push_bind(sid);
    }

    if let Some(status) = q.status.as_deref().filter(|x| *x != "all") {
        if !["pending", "verified", "rejected"].contains(&status) {
            return Err(ApiError::Invalid(
                "status must be all, pending, verified, or rejected".into(),
            ));
        }
        count.push(" AND p.status=").push_bind(status);
        rows.push(" AND p.status=").push_bind(status);
    }
    if let Some(method_raw) = q
        .payment_method
        .as_deref()
        .filter(|x| !x.trim().is_empty() && *x != "all")
    {
        let method = normalize_admin_method(method_raw)?;
        count.push(" AND p.payment_method=").push_bind(method);
        rows.push(" AND p.payment_method=").push_bind(method);
    }
    if let Some(bill_id) = q.bill_id {
        count.push(" AND p.bill_id=").push_bind(bill_id);
        rows.push(" AND p.bill_id=").push_bind(bill_id);
    }
    if let Some(period) = q.period.as_deref().filter(|p| !p.trim().is_empty() && *p != "all") {
        valid_period(period)?;
        let (start, end) = parse_period_bounds(period)?;
        let start_dt = start.and_hms_opt(0, 0, 0).unwrap();
        let end_dt = end.and_hms_opt(0, 0, 0).unwrap();
        count
            .push(" AND p.payment_date>=")
            .push_bind(start_dt)
            .push(" AND p.payment_date<")
            .push_bind(end_dt);
        rows.push(" AND p.payment_date>=")
            .push_bind(start_dt)
            .push(" AND p.payment_date<")
            .push_bind(end_dt);
    }
    if let Some(search) = q.search.as_deref().filter(|x| !x.trim().is_empty()) {
        let like = format!("%{}%", search.trim());
        count
            .push(" AND (COALESCE(p.receipt_code,'') LIKE ")
            .push_bind(like.clone())
            .push(" OR st.name LIKE ")
            .push_bind(like.clone())
            .push(" OR st.nisn LIKE ")
            .push_bind(like.clone())
            .push(" OR b.bill_type LIKE ")
            .push_bind(like.clone())
            .push(")");
        rows.push(" AND (COALESCE(p.receipt_code,'') LIKE ")
            .push_bind(like.clone())
            .push(" OR st.name LIKE ")
            .push_bind(like.clone())
            .push(" OR st.nisn LIKE ")
            .push_bind(like.clone())
            .push(" OR b.bill_type LIKE ")
            .push_bind(like)
            .push(")");
    }

    let total: u64 = count.build_query_scalar().fetch_one(&s.pool).await?;
    rows.push(" ORDER BY p.payment_date DESC,p.payment_id DESC LIMIT ")
        .push_bind(size)
        .push(" OFFSET ")
        .push_bind((page - 1) * size);
    let items = rows
        .build_query_as::<PaymentListItem>()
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
pub struct DecidePaymentRequest {
    pub decision: String,
    pub note: Option<String>,
}

#[derive(Serialize)]
pub struct DecidePaymentResponse {
    pub payment_id: u64,
    pub status: String,
    pub payment_method: String,
    pub receipt_code: Option<String>,
    pub bill_status: String,
    pub remaining_amount: Decimal,
}

async fn decide_payment(
    State(s): State<AppState>,
    u: AuthUser,
    Path(payment_id): Path<u64>,
    Json(q): Json<DecidePaymentRequest>,
) -> Result<Json<DecidePaymentResponse>, ApiError> {
    u.require(&[Role::Admin])?;
    let decision = match q.decision.trim().to_ascii_lowercase().as_str() {
        "verified" | "approved" => "verified",
        "rejected" => "rejected",
        _ => {
            return Err(ApiError::Invalid(
                "decision must be verified (approved) or rejected".into(),
            ));
        }
    };

    let mut tx = s.pool.begin().await?;
    let payment: Option<(
        u64,
        Decimal,
        String,
        NaiveDateTime,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT bill_id,amount,payment_method,payment_date,status,note,proof_url,proof_file_path \
         FROM payments WHERE payment_id=? FOR UPDATE",
    )
    .bind(payment_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (
        bill_id,
        amount,
        payment_method,
        payment_date,
        current_status,
        current_note,
        proof_url,
        proof_file_path,
    ) = payment.ok_or(ApiError::NotFound)?;
    if current_status != "pending" {
        return Err(ApiError::Conflict(
            "only pending payments can be verified or rejected".into(),
        ));
    }

    let (student_id, bill_total, due): (u64, Decimal, NaiveDate) =
        sqlx::query_as("SELECT student_id,amount,due_date FROM bills WHERE bill_id=? FOR UPDATE")
            .bind(bill_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(ApiError::NotFound)?;

    let verified_paid: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount),0) FROM payments WHERE bill_id=? AND status='verified'",
    )
    .bind(bill_id)
    .fetch_one(&mut *tx)
    .await?;

    let next_note = q
        .note
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .or(current_note.clone());
    if next_note.as_deref().is_some_and(|n| n.chars().count() > 255) {
        return Err(ApiError::Invalid("note must be at most 255 characters".into()));
    }

    let now = chrono::Utc::now().naive_utc();
    let (receipt_code, remaining_amount) = if decision == "verified" {
        if (payment_method == "qris" || payment_method == "bank_transfer")
            && proof_url.is_none()
            && proof_file_path.is_none()
        {
            return Err(ApiError::Conflict(
                "payment proof is required before approving QRIS or bank_transfer payments".into(),
            ));
        }
        if verified_paid + amount > bill_total {
            return Err(ApiError::Conflict(
                "payment exceeds remaining bill balance".into(),
            ));
        }
        let account: Decimal = sqlx::query_scalar(
            "SELECT current_balance FROM cash_accounts WHERE account_id=1 FOR UPDATE",
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            ApiError::Conflict("cash account is not initialized; apply migration 0002".into())
        })?;

        sqlx::query(
            "UPDATE payments SET status='verified',note=?,verified_by=?,verified_at=? WHERE payment_id=?",
        )
        .bind(&next_note)
        .bind(u.id)
        .bind(now)
        .bind(payment_id)
        .execute(&mut *tx)
        .await?;

        let (receipt, tx_id) = record_verified_payment_ledger(
            &mut tx,
            u.id,
            payment_id,
            bill_id,
            amount,
            payment_date,
            account,
            proof_url.as_deref(),
        )
        .await?;

        audit(
            &mut tx,
            u.id,
            "payment.verified",
            "payment",
            payment_id,
            json!({
                "before": {"status": current_status, "note": current_note},
                "after": {
                    "status": "verified",
                    "payment_method": payment_method,
                    "receipt_code": receipt,
                    "bill_id": bill_id,
                    "student_id": student_id,
                    "amount": amount,
                    "proof_url": proof_url,
                    "transaction_id": tx_id,
                    "verified_by": u.id,
                    "verified_at": now,
                    "note": next_note
                }
            }),
        )
        .await?;
        (Some(receipt), bill_total - verified_paid - amount)
    } else {
        sqlx::query(
            "UPDATE payments SET status='rejected',note=?,verified_by=?,verified_at=? WHERE payment_id=?",
        )
        .bind(&next_note)
        .bind(u.id)
        .bind(now)
        .bind(payment_id)
        .execute(&mut *tx)
        .await?;
        audit(
            &mut tx,
            u.id,
            "payment.rejected",
            "payment",
            payment_id,
            json!({
                "before": {"status": current_status, "note": current_note},
                "after": {
                    "status": "rejected",
                    "payment_method": payment_method,
                    "bill_id": bill_id,
                    "student_id": student_id,
                    "amount": amount,
                    "verified_by": u.id,
                    "verified_at": now,
                    "note": next_note
                }
            }),
        )
        .await?;
        (None, bill_total - verified_paid)
    };

    tx.commit().await?;
    let today = chrono::Utc::now().date_naive();
    Ok(Json(DecidePaymentResponse {
        payment_id,
        status: decision.into(),
        payment_method,
        receipt_code,
        bill_status: compute_bill_status(remaining_amount, due, today).into(),
        remaining_amount,
    }))
}

#[derive(Serialize)]
pub struct Receipt {
    pub receipt_code: String,
    pub payment_id: u64,
    pub bill_id: u64,
    pub student_name: String,
    pub nisn: String,
    pub class_name: String,
    pub major: String,
    pub amount: Decimal,
    pub payment_method: String,
    pub payment_date: NaiveDateTime,
    pub bill_type: String,
}
async fn receipt(
    State(s): State<AppState>,
    u: AuthUser,
    Path(id): Path<u64>,
) -> Result<Json<Receipt>, ApiError> {
    can_read(&u)?;
    let r = sqlx::query_as::<
        _,
        (
            u64,
            u64,
            String,
            String,
            String,
            Decimal,
            String,
            NaiveDateTime,
            String,
            String,
            String,
        ),
    >(
        "SELECT p.payment_id,p.bill_id,COALESCE(p.receipt_code,''),st.name,st.nisn,p.amount,p.payment_method,p.payment_date,st.class,st.major,b.bill_type \
         FROM payments p JOIN bills b ON b.bill_id=p.bill_id JOIN students st ON st.student_id=b.student_id \
         WHERE p.bill_id=? AND p.status='verified' ORDER BY p.payment_date DESC,p.payment_id DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&s.pool)
    .await?
    .ok_or(ApiError::NotFound)?;
    if u.role == Role::Siswa {
        let own: Option<u64> = sqlx::query_scalar(
            "SELECT user_id FROM students WHERE student_id=(SELECT student_id FROM bills WHERE bill_id=?)",
        )
        .bind(id)
        .fetch_optional(&s.pool)
        .await?;
        if own != Some(u.id) {
            return Err(ApiError::Forbidden);
        }
    }
    Ok(Json(Receipt {
        payment_id: r.0,
        bill_id: r.1,
        receipt_code: r.2,
        student_name: r.3,
        nisn: r.4,
        amount: r.5,
        payment_method: r.6,
        payment_date: r.7,
        class_name: r.8,
        major: r.9,
        bill_type: r.10,
    }))
}
