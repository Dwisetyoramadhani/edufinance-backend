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
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::NaiveDateTime;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, MySql, QueryBuilder};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/budgets", get(list).post(create))
        .route("/api/budgets/approvals", get(approval_logs))
        .route("/api/budgets/{budget_id}", get(detail))
        .route("/api/budgets/{budget_id}/approve", post(approve))
        .route("/api/budgets/{budget_id}/expenses", post(expense))
        .route("/api/budgets/{budget_id}/lpj", get(export_lpj))
}
fn read(u: &AuthUser) -> Result<(), ApiError> {
    u.require(&[Role::Admin, Role::KepalaSekolah])
}
#[derive(Deserialize)]
pub struct BudgetFilter {
    pub activity: Option<String>,
    pub unit: Option<String>,
    pub status: Option<String>,
    pub period: Option<String>,
}
#[derive(Serialize, FromRow)]
pub struct BudgetDetailItem {
    pub detail_id: u64,
    pub description: String,
    pub allocated_amount: Decimal,
    pub spent_amount: Decimal,
    pub remaining_amount: Decimal,
}
#[derive(Serialize)]
pub struct BudgetItem {
    pub budget_id: u64,
    pub unit_name: String,
    pub activity_name: String,
    pub period: String,
    pub proposed_amount: Decimal,
    pub realized_amount: Decimal,
    pub remaining_amount: Decimal,
    pub realization_pct: Decimal,
    pub status: String,
    pub proposer_name: String,
    pub approved_by: Option<String>,
    pub approved_at: Option<NaiveDateTime>,
    pub approval_notes: Option<String>,
    pub details: Vec<BudgetDetailItem>,
}
async fn fetch_budget_details(
    pool: &sqlx::MySqlPool,
    budget_id: u64,
) -> Result<Vec<BudgetDetailItem>, ApiError> {
    Ok(sqlx::query_as::<_, BudgetDetailItem>(
        "SELECT d.detail_id,d.description,d.allocated_amount,COALESCE(SUM(e.amount),0) spent_amount,\
         d.allocated_amount-COALESCE(SUM(e.amount),0) remaining_amount \
         FROM budget_details d LEFT JOIN expenses e ON e.detail_id=d.detail_id \
         WHERE d.budget_id=? GROUP BY d.detail_id ORDER BY d.detail_id",
    )
    .bind(budget_id)
    .fetch_all(pool)
    .await?)
}
fn realization_pct(proposed: Decimal, realized: Decimal) -> Decimal {
    if proposed > Decimal::ZERO {
        realized * Decimal::new(100, 0) / proposed
    } else {
        Decimal::ZERO
    }
}
async fn list(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<BudgetFilter>,
) -> Result<Json<Vec<BudgetItem>>, ApiError> {
    read(&u)?;
    let mut query = QueryBuilder::<MySql>::new(
        "SELECT b.budget_id,b.unit_name,b.activity_name,b.period,b.proposed_amount,b.status,\
         pu.username proposer_name,ap.approved_by,ap.approved_at,ap.approval_notes,\
         COALESCE(SUM(e.amount),0) realized \
         FROM budgets b \
         JOIN users pu ON pu.user_id=b.user_id \
         LEFT JOIN (\
             SELECT a1.budget_id,u2.username approved_by,a1.approved_at,a1.notes approval_notes \
             FROM approvals a1 JOIN users u2 ON u2.user_id=a1.user_id \
             WHERE a1.approval_id=(SELECT MAX(a2.approval_id) FROM approvals a2 WHERE a2.budget_id=a1.budget_id)\
         ) ap ON ap.budget_id=b.budget_id \
         LEFT JOIN budget_details d ON d.budget_id=b.budget_id \
         LEFT JOIN expenses e ON e.detail_id=d.detail_id WHERE 1=1",
    );
    if let Some(a) = q.activity.as_deref().filter(|x| !x.trim().is_empty()) {
        query
            .push(" AND b.activity_name LIKE ")
            .push_bind(format!("%{}%", a.trim()));
    }
    if let Some(x) = q.unit.as_deref().filter(|x| !x.trim().is_empty()) {
        query
            .push(" AND b.unit_name LIKE ")
            .push_bind(format!("%{}%", x.trim()));
    }
    if let Some(x) = q.status.as_deref().filter(|x| !x.is_empty() && *x != "all") {
        query.push(" AND b.status=").push_bind(x);
    }
    if let Some(x) = q.period.as_deref().filter(|x| !x.is_empty() && *x != "all") {
        query.push(" AND b.period=").push_bind(x);
    }
    query.push(
        " GROUP BY b.budget_id,pu.username,ap.approved_by,ap.approved_at,ap.approval_notes ORDER BY b.created_at DESC",
    );
    let heads = query.build().fetch_all(&s.pool).await?;
    let mut result = Vec::new();
    for row in heads {
        use sqlx::Row;
        let id: u64 = row.try_get("budget_id")?;
        let proposed: Decimal = row.try_get("proposed_amount")?;
        let realized: Decimal = row.try_get("realized")?;
        let details = fetch_budget_details(&s.pool, id).await?;
        result.push(BudgetItem {
            budget_id: id,
            unit_name: row.try_get("unit_name")?,
            activity_name: row.try_get("activity_name")?,
            period: row.try_get("period")?,
            proposed_amount: proposed,
            realized_amount: realized,
            remaining_amount: proposed - realized,
            realization_pct: realization_pct(proposed, realized),
            status: row.try_get("status")?,
            proposer_name: row.try_get("proposer_name")?,
            approved_by: row.try_get("approved_by")?,
            approved_at: row.try_get("approved_at")?,
            approval_notes: row.try_get("approval_notes")?,
            details,
        });
    }
    Ok(Json(result))
}

#[derive(Serialize, FromRow)]
pub struct BudgetExpenseItem {
    pub expense_id: u64,
    pub detail_id: u64,
    pub detail_description: String,
    pub amount: Decimal,
    pub description: Option<String>,
    pub proof_url: Option<String>,
    pub expense_date: NaiveDateTime,
    pub created_by_name: String,
}

#[derive(Serialize)]
pub struct BudgetDetailResponse {
    pub budget_id: u64,
    pub unit_name: String,
    pub activity_name: String,
    pub period: String,
    pub proposed_amount: Decimal,
    pub realized_amount: Decimal,
    pub remaining_amount: Decimal,
    pub realization_pct: Decimal,
    pub status: String,
    pub proposer_name: String,
    pub approved_by: Option<String>,
    pub approved_at: Option<NaiveDateTime>,
    pub approval_notes: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub details: Vec<BudgetDetailItem>,
    pub expenses: Vec<BudgetExpenseItem>,
}

async fn detail(
    State(s): State<AppState>,
    u: AuthUser,
    Path(budget_id): Path<u64>,
) -> Result<Json<BudgetDetailResponse>, ApiError> {
    read(&u)?;
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT b.budget_id,b.unit_name,b.activity_name,b.period,b.proposed_amount,b.status,b.created_at,\
         pu.username proposer_name,ap.approved_by,ap.approved_at,ap.approval_notes,\
         COALESCE(SUM(e.amount),0) realized \
         FROM budgets b \
         JOIN users pu ON pu.user_id=b.user_id \
         LEFT JOIN (\
             SELECT a1.budget_id,u2.username approved_by,a1.approved_at,a1.notes approval_notes \
             FROM approvals a1 JOIN users u2 ON u2.user_id=a1.user_id \
             WHERE a1.approval_id=(SELECT MAX(a2.approval_id) FROM approvals a2 WHERE a2.budget_id=a1.budget_id)\
         ) ap ON ap.budget_id=b.budget_id \
         LEFT JOIN budget_details d ON d.budget_id=b.budget_id \
         LEFT JOIN expenses e ON e.detail_id=d.detail_id \
         WHERE b.budget_id=? \
         GROUP BY b.budget_id,pu.username,ap.approved_by,ap.approved_at,ap.approval_notes",
    )
    .bind(budget_id)
    .fetch_optional(&s.pool)
    .await?
    .ok_or(ApiError::NotFound)?;

    let proposed: Decimal = row.try_get("proposed_amount")?;
    let realized: Decimal = row.try_get("realized")?;
    let details = fetch_budget_details(&s.pool, budget_id).await?;
    let expenses = sqlx::query_as::<_, BudgetExpenseItem>(
        "SELECT e.expense_id,e.detail_id,d.description detail_description,e.amount,e.description,\
         e.proof_url,e.expense_date,u.username created_by_name \
         FROM expenses e \
         JOIN budget_details d ON d.detail_id=e.detail_id \
         JOIN users u ON u.user_id=e.created_by \
         WHERE d.budget_id=? ORDER BY e.expense_date DESC,e.expense_id DESC",
    )
    .bind(budget_id)
    .fetch_all(&s.pool)
    .await?;

    Ok(Json(BudgetDetailResponse {
        budget_id: row.try_get("budget_id")?,
        unit_name: row.try_get("unit_name")?,
        activity_name: row.try_get("activity_name")?,
        period: row.try_get("period")?,
        proposed_amount: proposed,
        realized_amount: realized,
        remaining_amount: proposed - realized,
        realization_pct: realization_pct(proposed, realized),
        status: row.try_get("status")?,
        proposer_name: row.try_get("proposer_name")?,
        approved_by: row.try_get("approved_by")?,
        approved_at: row.try_get("approved_at")?,
        approval_notes: row.try_get("approval_notes")?,
        created_at: row.try_get("created_at")?,
        details,
        expenses,
    }))
}

#[derive(Deserialize)]
pub struct ApprovalLogQuery {
    pub limit: Option<u32>,
    pub decision: Option<String>,
}

#[derive(Serialize, FromRow)]
pub struct BudgetApprovalLog {
    pub approval_id: u64,
    pub budget_id: u64,
    pub activity_name: String,
    pub unit_name: String,
    pub period: String,
    pub proposer_name: String,
    pub approver_name: String,
    pub decision: String,
    pub notes: Option<String>,
    pub approved_at: NaiveDateTime,
    pub proposed_amount: Decimal,
    pub realized_amount: Decimal,
    pub realization_pct: Decimal,
}

async fn approval_logs(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<ApprovalLogQuery>,
) -> Result<Json<Vec<BudgetApprovalLog>>, ApiError> {
    read(&u)?;
    let limit = q.limit.unwrap_or(20).clamp(1, 100);
    let mut query = QueryBuilder::<MySql>::new(
        "SELECT a.approval_id,b.budget_id,b.activity_name,b.unit_name,b.period,\
         pu.username proposer_name,au.username approver_name,a.decision,a.notes,a.approved_at,\
         b.proposed_amount,COALESCE(ex.realized,0) realized_amount,\
         CASE WHEN b.proposed_amount>0 THEN COALESCE(ex.realized,0)*100/b.proposed_amount ELSE 0 END realization_pct \
         FROM approvals a \
         JOIN budgets b ON b.budget_id=a.budget_id \
         JOIN users pu ON pu.user_id=b.user_id \
         JOIN users au ON au.user_id=a.user_id \
         LEFT JOIN (\
             SELECT d.budget_id,SUM(e.amount) realized \
             FROM expenses e JOIN budget_details d ON d.detail_id=e.detail_id \
             GROUP BY d.budget_id\
         ) ex ON ex.budget_id=b.budget_id WHERE 1=1",
    );
    if let Some(dec) = q.decision.as_deref().filter(|d| *d != "all") {
        if !["approved", "rejected"].contains(&dec) {
            return Err(ApiError::Invalid(
                "decision must be all, approved, or rejected".into(),
            ));
        }
        query.push(" AND a.decision=").push_bind(dec);
    }
    query
        .push(" ORDER BY a.approved_at DESC,a.approval_id DESC LIMIT ")
        .push_bind(limit);
    let logs = query
        .build_query_as::<BudgetApprovalLog>()
        .fetch_all(&s.pool)
        .await?;
    Ok(Json(logs))
}

async fn export_lpj(
    State(s): State<AppState>,
    u: AuthUser,
    Path(budget_id): Path<u64>,
) -> Result<Response, ApiError> {
    read(&u)?;
    let detail_resp = detail(State(s), u, Path(budget_id)).await?;
    let b = detail_resp.0;
    let mut lines = vec![
        format!("EduFinance - LPJ Anggaran #{}", b.budget_id),
        format!("Kegiatan: {} ({})", b.activity_name, b.unit_name),
        format!("Periode: {} | Status: {}", b.period, b.status),
        format!(
            "Pagu: {} | Realisasi: {} ({:.1}%) | Sisa: {}",
            b.proposed_amount, b.realized_amount, b.realization_pct, b.remaining_amount
        ),
        format!(
            "Pengusul: {} | Pengesah: {}",
            b.proposer_name,
            b.approved_by.as_deref().unwrap_or("-")
        ),
        String::new(),
        "Rincian Pos Anggaran (Pos | Alokasi | Realisasi | Sisa):".to_owned(),
    ];
    for d in &b.details {
        lines.push(format!(
            "{} | {} | {} | {}",
            d.description, d.allocated_amount, d.spent_amount, d.remaining_amount
        ));
    }
    lines.push(String::new());
    lines.push("Riwayat Pengeluaran (Tanggal | Pos | Nominal | Keterangan):".to_owned());
    for e in &b.expenses {
        lines.push(format!(
            "{} | {} | {} | {}",
            e.expense_date.format("%Y-%m-%d"),
            e.detail_description,
            e.amount,
            e.description.as_deref().unwrap_or("-")
        ));
    }
    let pdf = super::reports::make_pdf(&lines);
    let mut response = pdf.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/pdf"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=edufinance-lpj-{budget_id}.pdf"))
            .map_err(|_| ApiError::Internal)?,
    );
    Ok(response)
}
#[derive(Deserialize)]
pub struct DetailInput {
    pub description: String,
    pub allocated_amount: Decimal,
}
#[derive(Deserialize)]
pub struct CreateBudget {
    pub unit_name: String,
    pub activity_name: String,
    pub period: String,
    pub details: Vec<DetailInput>,
}
#[derive(Serialize)]
pub struct BudgetCreated {
    pub budget_id: u64,
    pub proposed_amount: Decimal,
    pub status: String,
}
async fn create(
    State(s): State<AppState>,
    u: AuthUser,
    Json(q): Json<CreateBudget>,
) -> Result<Json<BudgetCreated>, ApiError> {
    u.require(&[Role::Admin])?;
    valid_period(&q.period)?;
    if q.unit_name.trim().is_empty() || q.activity_name.trim().is_empty() || q.details.is_empty() {
        return Err(ApiError::Invalid(
            "unit_name, activity_name, and details are required".into(),
        ));
    }
    let mut total = Decimal::ZERO;
    let detail_snapshot: Vec<_> = q
        .details
        .iter()
        .map(|detail| json!({"description": detail.description, "allocated_amount": detail.allocated_amount}))
        .collect();
    for d in &q.details {
        positive(&d.allocated_amount)?;
        if d.description.trim().is_empty() {
            return Err(ApiError::Invalid("detail description is required".into()));
        }
        total += d.allocated_amount;
    }
    let mut tx = s.pool.begin().await?;
    let b=sqlx::query("INSERT INTO budgets(user_id,unit_name,activity_name,period,proposed_amount,status) VALUES (?,?,?,?,?,'pending')").bind(u.id).bind(q.unit_name.trim()).bind(q.activity_name.trim()).bind(&q.period).bind(total).execute(&mut *tx).await?;
    let id = b.last_insert_id();
    for d in q.details {
        sqlx::query(
            "INSERT INTO budget_details(budget_id,description,allocated_amount) VALUES (?,?,?)",
        )
        .bind(id)
        .bind(d.description.trim())
        .bind(d.allocated_amount)
        .execute(&mut *tx)
        .await?;
    }
    audit(
        &mut tx,
        u.id,
        "budget.submitted",
        "budget",
        id,
        json!({"after": {"unit_name": q.unit_name, "activity_name": q.activity_name, "period": q.period, "proposed_amount": total, "details": detail_snapshot}}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(BudgetCreated {
        budget_id: id,
        proposed_amount: total,
        status: "pending".into(),
    }))
}
fn valid_period(p: &str) -> Result<(), ApiError> {
    chrono::NaiveDate::parse_from_str(&format!("{p}-01"), "%Y-%m-%d")
        .map(|_| ())
        .map_err(|_| ApiError::Invalid("period must use YYYY-MM format".into()))
}
#[derive(Deserialize)]
pub struct Decision {
    pub decision: String,
    pub notes: Option<String>,
}
#[derive(Serialize)]
pub struct BudgetDecisionResponse {
    pub budget_id: u64,
    pub status: String,
}
async fn approve(
    State(s): State<AppState>,
    u: AuthUser,
    Path(id): Path<u64>,
    Json(q): Json<Decision>,
) -> Result<Json<BudgetDecisionResponse>, ApiError> {
    u.require(&[Role::KepalaSekolah])?;
    if !["approved", "rejected"].contains(&q.decision.as_str()) {
        return Err(ApiError::Invalid(
            "decision must be approved or rejected".into(),
        ));
    }
    let mut tx = s.pool.begin().await?;
    let current: Option<String> =
        sqlx::query_scalar("SELECT status FROM budgets WHERE budget_id=? FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let current = current.ok_or(ApiError::NotFound)?;
    if current != "pending" && current != "submitted" {
        return Err(ApiError::Conflict(
            "only pending budgets can be decided".into(),
        ));
    }
    sqlx::query("UPDATE budgets SET status=? WHERE budget_id=?")
        .bind(&q.decision)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO approvals(user_id,budget_id,decision,notes) VALUES (?,?,?,?)")
        .bind(u.id)
        .bind(id)
        .bind(&q.decision)
        .bind(q.notes.as_deref())
        .execute(&mut *tx)
        .await?;
    audit(
        &mut tx,
        u.id,
        "budget.decided",
        "budget",
        id,
        json!({
            "before": {"status": current},
            "after": {"status": q.decision, "notes": q.notes}
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(BudgetDecisionResponse {
        budget_id: id,
        status: q.decision,
    }))
}
#[derive(Deserialize)]
pub struct ExpenseInput {
    pub detail_id: u64,
    pub amount: Decimal,
    pub expense_date: NaiveDateTime,
    pub description: Option<String>,
    pub proof_url: Option<String>,
}
#[derive(Serialize)]
pub struct ExpenseCreated {
    pub expense_id: u64,
    pub remaining_allocation: Decimal,
    pub realization_pct: Decimal,
}
async fn expense(
    State(s): State<AppState>,
    u: AuthUser,
    Path(id): Path<u64>,
    Json(q): Json<ExpenseInput>,
) -> Result<Json<ExpenseCreated>, ApiError> {
    u.require(&[Role::Admin])?;
    positive(&q.amount)?;
    let mut tx = s.pool.begin().await?;
    let (budget_id,limit,status):(u64,Decimal,String)=sqlx::query_as("SELECT b.budget_id,d.allocated_amount,b.status FROM budget_details d JOIN budgets b ON b.budget_id=d.budget_id WHERE d.detail_id=? FOR UPDATE").bind(q.detail_id).fetch_optional(&mut *tx).await?.ok_or(ApiError::NotFound)?;
    if budget_id != id {
        return Err(ApiError::Invalid(
            "detail_id does not belong to this budget".into(),
        ));
    }
    if status != "approved" {
        return Err(ApiError::Conflict(
            "expenses require an approved budget".into(),
        ));
    }
    let cash: Decimal = sqlx::query_scalar(
        "SELECT current_balance FROM cash_accounts WHERE account_id=1 FOR UPDATE",
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::Conflict("cash account is not initialized; apply migration 0002".into())
    })?;
    if q.amount > cash {
        return Err(ApiError::Invalid(
            "insufficient available cash balance".into(),
        ));
    }
    let spent: Decimal =
        sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM expenses WHERE detail_id=?")
            .bind(q.detail_id)
            .fetch_one(&mut *tx)
            .await?;
    if spent + q.amount > limit {
        return Err(ApiError::Conflict(
            "expense exceeds remaining detail allocation".into(),
        ));
    }
    let category: u64 = sqlx::query_scalar(
        "SELECT category_id FROM categories WHERE category_name='Pengeluaran Anggaran'",
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::Conflict("default budget expense category missing; apply migration 0002".into())
    })?;
    let er=sqlx::query("INSERT INTO expenses(detail_id,amount,description,proof_url,expense_date,created_by) VALUES (?,?,?,?,?,?)").bind(q.detail_id).bind(q.amount).bind(q.description.as_deref()).bind(q.proof_url.as_deref()).bind(q.expense_date).bind(u.id).execute(&mut *tx).await?;
    let eid = er.last_insert_id();
    let tr=sqlx::query("INSERT INTO transactions(user_id,category_id,description,proof_url,amount,type,transaction_date,source_type,source_id) VALUES (?,?,?,?,?,'expense',?,'expense',?)").bind(u.id).bind(category).bind(q.description.as_deref().unwrap_or("Realisasi anggaran")).bind(q.proof_url.as_deref()).bind(q.amount).bind(q.expense_date).bind(eid).execute(&mut *tx).await?;
    let balance = cash - q.amount;
    sqlx::query("UPDATE cash_accounts SET current_balance=? WHERE account_id=1")
        .bind(balance)
        .execute(&mut *tx)
        .await?;
    let total_realized:Decimal=sqlx::query_scalar("SELECT COALESCE(SUM(e.amount),0) FROM expenses e JOIN budget_details d ON d.detail_id=e.detail_id WHERE d.budget_id=?").bind(id).fetch_one(&mut *tx).await?;
    let proposed: Decimal =
        sqlx::query_scalar("SELECT proposed_amount FROM budgets WHERE budget_id=?")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    let pct = if proposed > Decimal::ZERO {
        total_realized * Decimal::new(100, 0) / proposed
    } else {
        Decimal::ZERO
    };
    audit(&mut tx,u.id,"budget.expense_recorded","expense",eid,json!({"after":{"budget_id":id,"detail_id":q.detail_id,"amount":q.amount,"expense_date":q.expense_date,"description":q.description,"proof_url":q.proof_url,"cash_transaction_id":tr.last_insert_id(),"remaining_cash":balance}})).await?;
    tx.commit().await?;
    Ok(Json(ExpenseCreated {
        expense_id: eid,
        remaining_allocation: limit - spent - q.amount,
        realization_pct: pct,
    }))
}
