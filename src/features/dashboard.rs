use crate::{auth::AuthUser, domain::models::Role, error::ApiError, state::AppState};
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::get,
};
use chrono::{Datelike, NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/dashboard/summary", get(summary))
        .route("/api/dashboard/cashflow", get(cashflow))
        .route("/api/dashboard/budget-realization", get(budget_realization))
        .route("/api/budgets/queue", get(budget_queue))
        .route("/api/transactions/recent", get(recent_transactions))
        .route("/api/bills/active-arrears", get(active_arrears))
        .route("/api/audit-logs", get(audit_logs))
}
fn can_view(user: &AuthUser) -> Result<(), ApiError> {
    user.require(&[Role::Admin, Role::KepalaSekolah])
}
fn parse_period(value: &str) -> Result<(NaiveDate, NaiveDate), ApiError> {
    let start = NaiveDate::parse_from_str(&format!("{value}-01"), "%Y-%m-%d")
        .map_err(|_| ApiError::Invalid("period must use YYYY-MM format".into()))?;
    let end = if start.month() == 12 {
        NaiveDate::from_ymd_opt(start.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(start.year(), start.month() + 1, 1)
    }
    .ok_or_else(|| ApiError::Invalid("invalid period".into()))?;
    Ok((start, end))
}
#[derive(Deserialize)]
pub struct PeriodQuery {
    pub period: Option<String>,
}
#[derive(Serialize)]
pub struct DashboardSummary {
    pub cash_balance: Decimal,
    pub monthly_income: Decimal,
    pub monthly_expense: Decimal,
    pub active_arrears: u64,
    pub active_arrears_amount: Decimal,
    pub pending_budgets_count: u64,
}
#[utoipa::path(get, path="/api/dashboard/summary", tag="admin", tags=["kepala_sekolah"], params(("period"=Option<String>, Query)), responses((status=200,description="Saldo, pemasukan, pengeluaran, dan tunggakan")), security(("bearer_auth"=[])))]
pub(crate) async fn summary(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<PeriodQuery>,
) -> Result<Json<DashboardSummary>, ApiError> {
    can_view(&u)?;
    let period = q
        .period
        .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m").to_string());
    let (start, end) = parse_period(&period)?;
    let cash_balance: Decimal =
        sqlx::query_scalar("SELECT current_balance FROM cash_accounts WHERE account_id=1")
            .fetch_optional(&s.pool)
            .await?
            .unwrap_or(Decimal::ZERO);
    let monthly_income = month_total(&s.pool, &start, &end, "income").await?;
    let monthly_expense = month_total(&s.pool, &start, &end, "expense").await?;
    let (active_arrears, active_arrears_amount): (u64, Decimal) = sqlx::query_as(
        "SELECT CAST(COUNT(*) AS UNSIGNED),COALESCE(SUM(b.amount-COALESCE(p.paid,0)),0) \
         FROM bills b LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id \
         WHERE b.due_date < CURDATE() AND b.amount > COALESCE(p.paid,0)",
    )
    .fetch_one(&s.pool)
    .await?;
    let pending_budgets_count: u64 = sqlx::query_scalar(
        "SELECT CAST(COUNT(*) AS UNSIGNED) FROM budgets WHERE status IN ('pending','submitted')",
    )
    .fetch_one(&s.pool)
    .await?;
    Ok(Json(DashboardSummary {
        cash_balance,
        monthly_income,
        monthly_expense,
        active_arrears,
        active_arrears_amount,
        pending_budgets_count,
    }))
}
async fn month_total(
    pool: &sqlx::MySqlPool,
    start: &NaiveDate,
    end: &NaiveDate,
    kind: &str,
) -> Result<Decimal, ApiError> {
    Ok(sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM transactions WHERE type=? AND transaction_date>=? AND transaction_date<?").bind(kind).bind(start).bind(end).fetch_one(pool).await?)
}
#[derive(Deserialize)]
pub struct CashflowQuery {
    pub months: Option<u32>,
    pub end_period: String,
}
#[derive(Serialize)]
pub struct CashflowPoint {
    pub month: String,
    pub income_millions: Decimal,
    pub expense_millions: Decimal,
}
#[utoipa::path(get, path="/api/dashboard/cashflow", tag="admin", tags=["kepala_sekolah"], params(("months"=Option<u32>,Query), ("end_period"=String,Query)), responses((status=200,description="Arus kas per bulan, nominal dalam jutaan")), security(("bearer_auth"=[])))]
pub(crate) async fn cashflow(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<CashflowQuery>,
) -> Result<Json<Vec<CashflowPoint>>, ApiError> {
    can_view(&u)?;
    let months = q.months.unwrap_or(6);
    if !(1..=24).contains(&months) {
        return Err(ApiError::Invalid("months must be between 1 and 24".into()));
    }
    let (end_start, end) = parse_period(&q.end_period)?;
    let first = end_start
        .checked_sub_months(chrono::Months::new(months - 1))
        .ok_or_else(|| ApiError::Invalid("invalid month range".into()))?;
    let rows=sqlx::query_as::<_,(String,String,Decimal)>("SELECT DATE_FORMAT(transaction_date,'%Y-%m') month,type,COALESCE(SUM(amount),0) amount FROM transactions WHERE transaction_date>=? AND transaction_date<? GROUP BY month,type")
        .bind(first).bind(end).fetch_all(&s.pool).await?;
    let mut result = Vec::new();
    let mut cursor = first;
    for _ in 0..months {
        let key = cursor.format("%Y-%m").to_string();
        let mut income = Decimal::ZERO;
        let mut expense = Decimal::ZERO;
        for (m, t, a) in &rows {
            if *m == key {
                if t == "income" {
                    income = *a
                } else {
                    expense = *a
                }
            }
        }
        let label = match cursor.month() {
            1 => "Jan",
            2 => "Feb",
            3 => "Mar",
            4 => "Apr",
            5 => "Mei",
            6 => "Jun",
            7 => "Jul",
            8 => "Agu",
            9 => "Sep",
            10 => "Okt",
            11 => "Nov",
            _ => "Des",
        };
        result.push(CashflowPoint {
            month: label.into(),
            income_millions: income / Decimal::new(1_000_000, 0),
            expense_millions: expense / Decimal::new(1_000_000, 0),
        });
        cursor = if cursor.month() == 12 {
            NaiveDate::from_ymd_opt(cursor.year() + 1, 1, 1)
        } else {
            NaiveDate::from_ymd_opt(cursor.year(), cursor.month() + 1, 1)
        }
        .ok_or_else(|| ApiError::Invalid("invalid month".into()))?;
    }
    Ok(Json(result))
}
#[derive(Serialize)]
pub struct Realization {
    pub percentage: Decimal,
    pub used_amount: Decimal,
    pub ceiling_amount: Decimal,
}
#[utoipa::path(get, path="/api/dashboard/budget-realization", tag="admin", tags=["kepala_sekolah"], params(("period"=Option<String>,Query)), responses((status=200,description="Realisasi anggaran periode")), security(("bearer_auth"=[])))]
pub(crate) async fn budget_realization(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<PeriodQuery>,
) -> Result<Json<Realization>, ApiError> {
    can_view(&u)?;
    let selected_period = q
        .period
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "all");
    let (ceiling, used): (Decimal, Decimal) = if let Some(period) = selected_period {
        let (start, end) = parse_period(period)?;
        let ceiling: Decimal = sqlx::query_scalar(
            "SELECT COALESCE(SUM(proposed_amount),0) FROM budgets WHERE status='approved' AND period=?",
        )
        .bind(period)
        .fetch_one(&s.pool)
        .await?;
        let used: Decimal = sqlx::query_scalar(
            "SELECT COALESCE(SUM(e.amount),0) FROM expenses e \
             JOIN budget_details d ON d.detail_id=e.detail_id \
             JOIN budgets b ON b.budget_id=d.budget_id \
             WHERE b.status='approved' AND b.period=? AND e.expense_date>=? AND e.expense_date<?",
        )
        .bind(period)
        .bind(start)
        .bind(end)
        .fetch_one(&s.pool)
        .await?;
        (ceiling, used)
    } else {
        let ceiling: Decimal = sqlx::query_scalar(
            "SELECT COALESCE(SUM(proposed_amount),0) FROM budgets WHERE status='approved'",
        )
        .fetch_one(&s.pool)
        .await?;
        let used: Decimal = sqlx::query_scalar(
            "SELECT COALESCE(SUM(e.amount),0) FROM expenses e \
             JOIN budget_details d ON d.detail_id=e.detail_id \
             JOIN budgets b ON b.budget_id=d.budget_id \
             WHERE b.status='approved'",
        )
        .fetch_one(&s.pool)
        .await?;
        (ceiling, used)
    };
    let percentage = if ceiling > Decimal::ZERO {
        used * Decimal::new(100, 0) / ceiling
    } else {
        Decimal::ZERO
    };
    Ok(Json(Realization {
        percentage,
        used_amount: used,
        ceiling_amount: ceiling,
    }))
}
#[derive(Deserialize)]
pub struct LimitQuery {
    pub limit: Option<u32>,
}
#[derive(Serialize, FromRow)]
pub struct QueueItem {
    pub id: u64,
    pub activity_name: String,
    pub unit_name: String,
    pub date_info: NaiveDateTime,
    pub amount: Decimal,
    pub status: String,
}
#[utoipa::path(get, path="/api/budgets/queue", tag="admin", tags=["kepala_sekolah"], params(("limit"=Option<u32>,Query)), responses((status=200,description="Antrean pengajuan anggaran")), security(("bearer_auth"=[])))]
pub(crate) async fn budget_queue(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<LimitQuery>,
) -> Result<Json<Vec<QueueItem>>, ApiError> {
    can_view(&u)?;
    let n = q.limit.unwrap_or(3).clamp(1, 100);
    Ok(Json(sqlx::query_as("SELECT budget_id id,activity_name,unit_name,created_at date_info,proposed_amount amount,status FROM budgets WHERE status IN ('pending','submitted') ORDER BY created_at DESC LIMIT ?").bind(n).fetch_all(&s.pool).await?))
}
#[derive(Serialize, FromRow)]
pub struct RecentTransaction {
    pub id: u64,
    pub date: NaiveDateTime,
    pub description: String,
    pub category_name: String,
    pub direction: String,
    pub amount: Decimal,
}
#[utoipa::path(get, path="/api/transactions/recent", tag="admin", tags=["kepala_sekolah"], params(("limit"=Option<u32>,Query)), responses((status=200,description="Transaksi terakhir")), security(("bearer_auth"=[])))]
pub(crate) async fn recent_transactions(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<LimitQuery>,
) -> Result<Json<Vec<RecentTransaction>>, ApiError> {
    can_view(&u)?;
    let n = q.limit.unwrap_or(4).clamp(1, 100);
    Ok(Json(sqlx::query_as("SELECT t.transaction_id id,t.transaction_date date,COALESCE(t.description,'') description,c.category_name,IF(t.type='income','in','out') direction,t.amount FROM transactions t JOIN categories c ON c.category_id=t.category_id ORDER BY t.transaction_date DESC,t.transaction_id DESC LIMIT ?").bind(n).fetch_all(&s.pool).await?))
}
#[derive(Serialize, FromRow)]
pub struct ArrearItem {
    pub bill_id: u64,
    pub student_name: String,
    pub class_name: String,
    pub major: String,
    pub subtitle: String,
    pub amount: Decimal,
    pub status: String,
}
#[utoipa::path(get, path="/api/bills/active-arrears", tag="admin", tags=["kepala_sekolah"], params(("limit"=Option<u32>,Query)), responses((status=200,description="Daftar tunggakan aktif")), security(("bearer_auth"=[])))]
pub(crate) async fn active_arrears(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<LimitQuery>,
) -> Result<Json<Vec<ArrearItem>>, ApiError> {
    can_view(&u)?;
    let n = q.limit.unwrap_or(3).clamp(1, 100);
    Ok(Json(sqlx::query_as("SELECT b.bill_id,s.name student_name,s.class class_name,s.major,CONCAT(b.bill_type,' · ',b.period) subtitle,b.amount-COALESCE(p.paid,0) amount,IF(b.due_date<CURDATE(),'overdue','installment') status FROM bills b JOIN students s ON s.student_id=b.student_id LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id WHERE b.amount>COALESCE(p.paid,0) ORDER BY b.due_date ASC LIMIT ?").bind(n).fetch_all(&s.pool).await?))
}
#[derive(Deserialize)]
pub struct AuditQuery {
    pub page: Option<u64>,
    pub per_page: Option<u64>,
}
#[derive(Serialize)]
pub struct AuditItem {
    pub id: u64,
    pub actor_role: Option<String>,
    pub actor_name: Option<String>,
    pub action: String,
    pub entity: String,
    pub details: Option<serde_json::Value>,
    pub before_data: Option<serde_json::Value>,
    pub after_data: Option<serde_json::Value>,
    pub created_at: NaiveDateTime,
}
#[derive(FromRow)]
struct AuditDb {
    id: u64,
    actor_role: Option<String>,
    actor_name: Option<String>,
    action: String,
    entity: String,
    details: Option<serde_json::Value>,
    before_data: Option<serde_json::Value>,
    after_data: Option<serde_json::Value>,
    created_at: NaiveDateTime,
}
#[derive(Serialize)]
pub struct AuditPage {
    pub items: Vec<AuditItem>,
    pub total: u64,
}
#[utoipa::path(get, path="/api/audit-logs", tag="admin", tags=["kepala_sekolah"], params(("page"=Option<u64>,Query), ("per_page"=Option<u64>,Query)), responses((status=200,description="Audit log paginated")), security(("bearer_auth"=[])))]
pub(crate) async fn audit_logs(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<AuditQuery>,
) -> Result<Json<AuditPage>, ApiError> {
    can_view(&u)?;
    let page = q.page.unwrap_or(1).max(1);
    let per = q.per_page.unwrap_or(20).clamp(1, 100);
    let total: u64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS UNSIGNED) FROM audit_logs")
        .fetch_one(&s.pool)
        .await?;
    let rows=sqlx::query_as::<_,AuditDb>("SELECT a.audit_id id,COALESCE(a.actor_role,u.role) actor_role,COALESCE(a.actor_username,u.username) actor_name,a.action,a.entity_type entity,a.details,a.before_data,a.after_data,a.created_at FROM audit_logs a LEFT JOIN users u ON u.user_id=a.user_id ORDER BY a.created_at DESC,a.audit_id DESC LIMIT ? OFFSET ?").bind(per).bind((page-1)*per).fetch_all(&s.pool).await?;
    Ok(Json(AuditPage {
        items: rows
            .into_iter()
            .map(|r| AuditItem {
                id: r.id,
                actor_role: r.actor_role,
                actor_name: r.actor_name,
                action: r.action,
                entity: r.entity,
                details: r.details,
                before_data: r.before_data,
                after_data: r.after_data,
                created_at: r.created_at,
            })
            .collect(),
        total,
    }))
}
