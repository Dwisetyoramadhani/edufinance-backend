use crate::{
    auth::AuthUser,
    domain::models::Role,
    error::ApiError,
    shared::finance::{audit, positive},
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{get, post},
};
use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{MySql, QueryBuilder, Transaction};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/payments/summary", get(payment_summary))
        .route("/api/bills", get(list_bills))
        .route("/api/bills/{bill_id}", get(bill_detail))
        .route("/api/bills/bulk", post(bulk_bills))
        .route("/api/payments", post(create_payment))
        .route("/api/bills/{bill_id}/receipt", get(receipt))
}
#[derive(Deserialize)]
pub struct BillListQuery {
    pub search: Option<String>,
    pub period: Option<String>,
    pub status: Option<String>,
    pub page: Option<u64>,
    pub per_page: Option<u64>,
}
#[derive(Deserialize)]
pub struct SummaryQuery {
    pub period: String,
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
async fn payment_summary(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<SummaryQuery>,
) -> Result<Json<PaymentSummary>, ApiError> {
    u.require(&[Role::Admin, Role::KepalaSekolah])?;
    valid_period(&q.period)?;
    let collected_amount:Decimal=sqlx::query_scalar("SELECT COALESCE(SUM(p.amount),0) FROM payments p JOIN bills b ON b.bill_id=p.bill_id WHERE p.status='verified' AND b.period=?").bind(&q.period).fetch_one(&s.pool).await?;
    let collected_tx_count:u64=sqlx::query_scalar("SELECT COUNT(*) FROM payments p JOIN bills b ON b.bill_id=p.bill_id WHERE p.status='verified' AND b.period=?").bind(&q.period).fetch_one(&s.pool).await?;
    let paid_students_count:u64=sqlx::query_scalar("SELECT COUNT(*) FROM (SELECT b.student_id FROM bills b LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id WHERE b.period=? GROUP BY b.student_id HAVING SUM(b.amount)<=SUM(COALESCE(p.paid,0))) x").bind(&q.period).fetch_one(&s.pool).await?;
    let students: u64 =
        sqlx::query_scalar("SELECT COUNT(DISTINCT student_id) FROM bills WHERE period=?")
            .bind(&q.period)
            .fetch_one(&s.pool)
            .await?;
    let installment_students_count:u64=sqlx::query_scalar("SELECT COUNT(DISTINCT b.student_id) FROM bills b JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id WHERE b.period=? AND b.due_date>=CURDATE() AND p.paid>0 AND p.paid<b.amount").bind(&q.period).fetch_one(&s.pool).await?;
    let overdue_students_count:u64=sqlx::query_scalar("SELECT COUNT(DISTINCT b.student_id) FROM bills b LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id WHERE b.period=? AND b.due_date<CURDATE() AND b.amount>COALESCE(p.paid,0)").bind(&q.period).fetch_one(&s.pool).await?;
    let total_arrears_amount:Decimal=sqlx::query_scalar("SELECT COALESCE(SUM(b.amount-COALESCE(p.paid,0)),0) FROM bills b LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id WHERE b.period=? AND b.due_date<CURDATE() AND b.amount>COALESCE(p.paid,0)").bind(&q.period).fetch_one(&s.pool).await?;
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
    pub nis: String,
    pub student_name: String,
    pub class_name: String,
    pub bill_type: String,
    pub amount: Decimal,
    pub paid_amount: Decimal,
    pub remaining_amount: Decimal,
    pub status: String,
    pub has_receipt: bool,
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
        "SELECT COUNT(*) FROM bills b JOIN students st ON st.student_id=b.student_id WHERE 1=1",
    );
    let mut rows = QueryBuilder::<MySql>::new(
        "SELECT b.bill_id,b.student_id,st.nis,st.name student_name,st.class class_name,b.bill_type,b.amount,COALESCE(p.paid_amount,0) paid_amount,b.amount-COALESCE(p.paid_amount,0) remaining_amount,CASE WHEN b.amount<=COALESCE(p.paid_amount,0) THEN 'paid' WHEN b.due_date<CURDATE() THEN 'overdue' ELSE 'installment' END status,EXISTS(SELECT 1 FROM payments rp WHERE rp.bill_id=b.bill_id AND rp.status='verified') has_receipt FROM bills b JOIN students st ON st.student_id=b.student_id LEFT JOIN (SELECT bill_id,SUM(amount) paid_amount FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id WHERE 1=1",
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
            .push(" OR st.nis LIKE ")
            .push_bind(like.clone())
            .push(" OR b.bill_type LIKE ")
            .push_bind(like)
            .push(")");
        rows.push(" AND (st.name LIKE ")
            .push_bind(format!("%{}%", x.trim()))
            .push(" OR st.nis LIKE ")
            .push_bind(format!("%{}%", x.trim()))
            .push(" OR b.bill_type LIKE ")
            .push_bind(format!("%{}%", x.trim()))
            .push(")");
    }
    if let Some(p) = q.period.as_deref() {
        count.push(" AND b.period=").push_bind(p);
        rows.push(" AND b.period=").push_bind(p);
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
    pub amount: Decimal,
    pub payment_date: NaiveDateTime,
    pub note: Option<String>,
}
#[derive(Serialize)]
pub struct BillDetail {
    pub bill_id: u64,
    pub nis: String,
    pub student_name: String,
    pub class_name: String,
    pub bill_type: String,
    pub total_amount: Decimal,
    pub paid_amount: Decimal,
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
    let bill=sqlx::query_as::<_,(u64,String,String,String,String,Decimal,NaiveDate)>("SELECT st.student_id,st.nis,st.name,st.class,b.bill_type,b.amount,b.due_date FROM bills b JOIN students st ON st.student_id=b.student_id WHERE b.bill_id=?").bind(id).fetch_optional(&mut *tx).await?.ok_or(ApiError::NotFound)?;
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
    let hist=sqlx::query_as::<_,PaymentHistory>("SELECT payment_id,amount,payment_date,note FROM payments WHERE bill_id=? ORDER BY payment_date DESC,payment_id DESC").bind(id).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let status = if paid >= bill.5 {
        "paid"
    } else if bill.6 < chrono::Utc::now().date_naive() {
        "overdue"
    } else {
        "installment"
    };
    Ok(Json(BillDetail {
        bill_id: id,
        nis: bill.1,
        student_name: bill.2,
        class_name: bill.3,
        bill_type: bill.4,
        total_amount: bill.5,
        paid_amount: paid,
        remaining_amount: bill.5 - paid,
        status: status.into(),
        payment_history: hist,
    }))
}
#[derive(Deserialize)]
pub struct BulkBillRequest {
    pub class_filter: Option<String>,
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
    let students: Vec<u64> = if let Some(c) = q.class_filter.as_deref() {
        sqlx::query_scalar("SELECT student_id FROM students WHERE class=? ORDER BY student_id")
            .bind(c)
            .fetch_all(&mut *tx)
            .await?
    } else {
        sqlx::query_scalar("SELECT student_id FROM students ORDER BY student_id")
            .fetch_all(&mut *tx)
            .await?
    };
    let mut created = 0;
    for sid in students {
        let r=sqlx::query("INSERT IGNORE INTO bills(student_id,bill_type,period,amount,due_date) VALUES (?,?,?,?,?)").bind(sid).bind(q.bill_type.trim()).bind(&q.period).bind(q.amount).bind(q.due_date).execute(&mut *tx).await?;
        created += r.rows_affected();
    }
    let skipped = students_count(&mut tx, &q).await?.saturating_sub(created);
    audit(&mut tx,u.id,"bills.bulk_created","bill",0,json!({"period":q.period,"bill_type":q.bill_type,"amount":q.amount,"class_filter":q.class_filter,"created_count":created,"skipped_count":skipped})).await?;
    tx.commit().await?;
    Ok(Json(BulkBillResponse {
        created_count: created,
        skipped_count: skipped,
    }))
}
async fn students_count(
    tx: &mut Transaction<'_, MySql>,
    q: &BulkBillRequest,
) -> Result<u64, ApiError> {
    let n: i64 = if let Some(c) = q.class_filter.as_deref() {
        sqlx::query_scalar("SELECT COUNT(*) FROM students WHERE class=?")
            .bind(c)
            .fetch_one(&mut **tx)
            .await?
    } else {
        sqlx::query_scalar("SELECT COUNT(*) FROM students")
            .fetch_one(&mut **tx)
            .await?
    };
    Ok(n.max(0) as u64)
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
}
#[derive(Serialize)]
pub struct CreatePaymentResponse {
    pub payment_id: u64,
    pub receipt_code: String,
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
    let date = q
        .payment_date
        .unwrap_or_else(|| chrono::Utc::now().naive_utc());
    let pr=sqlx::query("INSERT INTO payments(bill_id,amount,payment_date,status,created_by) VALUES (?,?,?,'verified',?)").bind(q.bill_id).bind(q.amount).bind(date).bind(u.id).execute(&mut *tx).await?;
    let pid = pr.last_insert_id();
    let receipt = format!("EFS-{}-{}", date.format("%Y%m%d"), pid);
    sqlx::query("UPDATE payments SET receipt_code=? WHERE payment_id=?")
        .bind(&receipt)
        .bind(pid)
        .execute(&mut *tx)
        .await?;
    let cat: u64 = sqlx::query_scalar(
        "SELECT category_id FROM categories WHERE category_name='Pembayaran SPP'",
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::Conflict("default SPP category missing; apply migration 0002".into())
    })?;
    let tr=sqlx::query("INSERT INTO transactions(code,user_id,category_id,description,amount,type,transaction_date,source_type,source_id) VALUES (?, ?, ?, ?, ?, 'income', ?, 'payment', ?)").bind(&receipt).bind(u.id).bind(cat).bind(format!("Pembayaran {} untuk tagihan #{}",receipt,q.bill_id)).bind(q.amount).bind(date).bind(pid).execute(&mut *tx).await?;
    sqlx::query("UPDATE cash_accounts SET current_balance=? WHERE account_id=1")
        .bind(account + q.amount)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx,u.id,"payment.received","payment",pid,json!({"bill_id":q.bill_id,"amount":q.amount,"receipt_code":receipt,"student_id":student_id,"transaction_id":tr.last_insert_id()})).await?;
    tx.commit().await?;
    let rem = remaining - q.amount;
    let status = if rem == Decimal::ZERO {
        "paid"
    } else if due < date.date() {
        "overdue"
    } else {
        "installment"
    };
    Ok(Json(CreatePaymentResponse {
        payment_id: pid,
        receipt_code: receipt,
        bill_status: status.into(),
        remaining_amount: rem,
    }))
}
#[derive(Serialize)]
pub struct Receipt {
    pub receipt_code: String,
    pub payment_id: u64,
    pub bill_id: u64,
    pub student_name: String,
    pub nis: String,
    pub class_name: String,
    pub amount: Decimal,
    pub payment_date: NaiveDateTime,
    pub bill_type: String,
}
async fn receipt(
    State(s): State<AppState>,
    u: AuthUser,
    Path(id): Path<u64>,
) -> Result<Json<Receipt>, ApiError> {
    can_read(&u)?;
    let r=sqlx::query_as::<_,(u64,u64,String,String,String,Decimal,NaiveDateTime,String,String)>("SELECT p.payment_id,p.bill_id,COALESCE(p.receipt_code,''),st.name,st.nis, p.amount,p.payment_date,st.class,b.bill_type FROM payments p JOIN bills b ON b.bill_id=p.bill_id JOIN students st ON st.student_id=b.student_id WHERE p.bill_id=? AND p.status='verified' ORDER BY p.payment_date DESC LIMIT 1").bind(id).fetch_optional(&s.pool).await?.ok_or(ApiError::NotFound)?;
    if u.role == Role::Siswa {
        let own:Option<u64>=sqlx::query_scalar("SELECT user_id FROM students WHERE student_id=(SELECT student_id FROM bills WHERE bill_id=?)").bind(id).fetch_optional(&s.pool).await?;
        if own != Some(u.id) {
            return Err(ApiError::Forbidden);
        }
    }
    Ok(Json(Receipt {
        payment_id: r.0,
        bill_id: r.1,
        receipt_code: r.2,
        student_name: r.3,
        nis: r.4,
        amount: r.5,
        payment_date: r.6,
        class_name: r.7,
        bill_type: r.8,
    }))
}
