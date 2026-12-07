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
    routing::get,
};
use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{MySql, QueryBuilder};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/cash/summary", get(summary))
        .route("/api/categories", get(categories))
        .route(
            "/api/cash/transactions",
            get(list_transactions).post(create_transaction),
        )
        .route("/api/cash/transactions/{transaction_id}/proof", get(proof))
}
fn access(u: &AuthUser) -> Result<(), ApiError> {
    u.require(&[Role::Admin, Role::KepalaSekolah])
}
#[derive(Deserialize)]
pub struct DateRange {
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
}
#[derive(Serialize)]
pub struct CashSummary {
    pub ending_balance: Decimal,
    pub total_income: Decimal,
    pub total_expense: Decimal,
}
async fn summary(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<DateRange>,
) -> Result<Json<CashSummary>, ApiError> {
    access(&u)?;
    if q.end_date < q.start_date {
        return Err(ApiError::Invalid(
            "end_date must be on or after start_date".into(),
        ));
    }
    let start = q.start_date.and_hms_opt(0, 0, 0).unwrap();
    let end = q
        .end_date
        .succ_opt()
        .ok_or_else(|| ApiError::Invalid("invalid end_date".into()))?
        .and_hms_opt(0, 0, 0)
        .unwrap();
    let inc:Decimal=sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM transactions WHERE type='income' AND transaction_date>=? AND transaction_date<?").bind(start).bind(end).fetch_one(&s.pool).await?;
    let exp:Decimal=sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM transactions WHERE type='expense' AND transaction_date>=? AND transaction_date<?").bind(start).bind(end).fetch_one(&s.pool).await?;
    let ending:Decimal=sqlx::query_scalar("SELECT COALESCE(SUM(CASE WHEN type='income' THEN amount ELSE -amount END),0) FROM transactions WHERE transaction_date<?").bind(end).fetch_one(&s.pool).await?;
    Ok(Json(CashSummary {
        ending_balance: ending,
        total_income: inc,
        total_expense: exp,
    }))
}
#[derive(Serialize, sqlx::FromRow)]
pub struct Category {
    pub category_id: u64,
    pub category_name: String,
    pub kind: Option<String>,
}
async fn categories(
    State(s): State<AppState>,
    u: AuthUser,
) -> Result<Json<Vec<Category>>, ApiError> {
    access(&u)?;
    Ok(Json(
        sqlx::query_as(
            "SELECT category_id,category_name,type kind FROM categories ORDER BY category_name",
        )
        .fetch_all(&s.pool)
        .await?,
    ))
}
#[derive(Deserialize)]
pub struct TxQuery {
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
    pub category_id: Option<u64>,
    pub direction: Option<String>,
    pub page: Option<u64>,
    pub per_page: Option<u64>,
}
#[derive(Serialize, sqlx::FromRow)]
pub struct CashTx {
    pub transaction_id: u64,
    pub code: String,
    pub date: NaiveDateTime,
    pub description: String,
    pub category_name: String,
    pub has_proof: bool,
    pub direction: String,
    pub amount: Decimal,
    pub running_balance: Decimal,
}
async fn list_transactions(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<TxQuery>,
) -> Result<Json<super::payments::Page<CashTx>>, ApiError> {
    access(&u)?;
    let page = q.page.unwrap_or(1).max(1);
    let size = q.per_page.unwrap_or(10).clamp(1, 100);
    if q.start_date.zip(q.end_date).is_some_and(|(a, b)| b < a) {
        return Err(ApiError::Invalid(
            "end_date must be on or after start_date".into(),
        ));
    }
    let mut count = QueryBuilder::<MySql>::new(
        "SELECT CAST(COUNT(*) AS UNSIGNED) FROM transactions t WHERE 1=1",
    );
    let mut query = QueryBuilder::<MySql>::new(
        "SELECT t.transaction_id,COALESCE(t.code,CONCAT('TX-',t.transaction_id)) code,t.transaction_date date,COALESCE(t.description,'') description,c.category_name,(t.proof_url IS NOT NULL) has_proof,IF(t.type='income','in','out') direction,t.amount,(SELECT COALESCE(SUM(CASE WHEN x.type='income' THEN x.amount ELSE -x.amount END),0) FROM transactions x WHERE x.transaction_date<t.transaction_date OR (x.transaction_date=t.transaction_date AND x.transaction_id<=t.transaction_id)) running_balance FROM transactions t JOIN categories c ON c.category_id=t.category_id WHERE 1=1",
    );
    if let Some(d) = q.start_date {
        let dt = d.and_hms_opt(0, 0, 0).unwrap();
        count.push(" AND t.transaction_date>=").push_bind(dt);
        query.push(" AND t.transaction_date>=").push_bind(dt);
    }
    if let Some(d) = q.end_date {
        let dt = d
            .succ_opt()
            .ok_or_else(|| ApiError::Invalid("invalid end_date".into()))?
            .and_hms_opt(0, 0, 0)
            .unwrap();
        count.push(" AND t.transaction_date<").push_bind(dt);
        query.push(" AND t.transaction_date<").push_bind(dt);
    }
    if let Some(id) = q.category_id {
        count.push(" AND t.category_id=").push_bind(id);
        query.push(" AND t.category_id=").push_bind(id);
    }
    if let Some(dir) = q.direction.as_deref().filter(|x| *x != "all") {
        let kind = match dir {
            "in" => "income",
            "out" => "expense",
            _ => {
                return Err(ApiError::Invalid(
                    "direction must be all, in, or out".into(),
                ));
            }
        };
        count.push(" AND t.type=").push_bind(kind);
        query.push(" AND t.type=").push_bind(kind);
    }
    let total: u64 = count.build_query_scalar().fetch_one(&s.pool).await?;
    query
        .push(" ORDER BY t.transaction_date DESC,t.transaction_id DESC LIMIT ")
        .push_bind(size)
        .push(" OFFSET ")
        .push_bind((page - 1) * size);
    let items = query.build_query_as::<CashTx>().fetch_all(&s.pool).await?;
    Ok(Json(super::payments::Page {
        items,
        total,
        page,
        per_page: size,
    }))
}
#[derive(Deserialize)]
pub struct CreateTx {
    pub category_id: u64,
    pub direction: String,
    pub amount: Decimal,
    pub transaction_date: NaiveDateTime,
    pub description: String,
    pub proof_url: Option<String>,
}
#[derive(Serialize)]
pub struct CreatedTx {
    pub transaction_id: u64,
    pub code: String,
    pub ending_balance: Decimal,
}
async fn create_transaction(
    State(s): State<AppState>,
    u: AuthUser,
    Json(q): Json<CreateTx>,
) -> Result<Json<CreatedTx>, ApiError> {
    u.require(&[Role::Admin])?;
    positive(&q.amount)?;
    let kind = match q.direction.as_str() {
        "in" => "income",
        "out" => "expense",
        _ => return Err(ApiError::Invalid("direction must be in or out".into())),
    };
    if q.description.trim().is_empty() {
        return Err(ApiError::Invalid("description is required".into()));
    }
    let mut tx = s.pool.begin().await?;
    let account: Decimal = sqlx::query_scalar(
        "SELECT current_balance FROM cash_accounts WHERE account_id=1 FOR UPDATE",
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::Conflict("cash account is not initialized; apply migration 0002".into())
    })?;
    if kind == "expense" && q.amount > account {
        return Err(ApiError::Invalid(
            "insufficient available cash balance".into(),
        ));
    }
    let cat_kind: Option<String> =
        sqlx::query_scalar("SELECT type FROM categories WHERE category_id=?")
            .bind(q.category_id)
            .fetch_optional(&mut *tx)
            .await?;
    let cat_kind = cat_kind.ok_or(ApiError::NotFound)?;
    if cat_kind != "both" && cat_kind != kind {
        return Err(ApiError::Invalid(
            "category type does not match transaction direction".into(),
        ));
    }
    let result=sqlx::query("INSERT INTO transactions(user_id,category_id,description,proof_url,amount,type,transaction_date) VALUES (?,?,?,?,?,?,?)").bind(u.id).bind(q.category_id).bind(q.description.trim()).bind(q.proof_url.as_deref()).bind(q.amount).bind(kind).bind(q.transaction_date).execute(&mut *tx).await?;
    let id = result.last_insert_id();
    let code = format!("CASH-{id:010}");
    sqlx::query("UPDATE transactions SET code=? WHERE transaction_id=?")
        .bind(&code)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let balance = if kind == "income" {
        account + q.amount
    } else {
        account - q.amount
    };
    sqlx::query("UPDATE cash_accounts SET current_balance=? WHERE account_id=1")
        .bind(balance)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx,u.id,"cash.transaction_created","transaction",id,json!({"after":{"code":code,"direction":q.direction,"amount":q.amount,"category_id":q.category_id,"transaction_date":q.transaction_date,"description":q.description,"proof_url":q.proof_url,"ending_balance":balance}})).await?;
    tx.commit().await?;
    Ok(Json(CreatedTx {
        transaction_id: id,
        code,
        ending_balance: balance,
    }))
}
#[derive(Serialize)]
pub struct Proof {
    pub transaction_id: u64,
    pub code: String,
    pub proof_url: Option<String>,
    pub description: String,
    pub date: NaiveDateTime,
}
async fn proof(
    State(s): State<AppState>,
    u: AuthUser,
    Path(id): Path<u64>,
) -> Result<Json<Proof>, ApiError> {
    access(&u)?;
    let p=sqlx::query_as::<_,(u64,Option<String>,Option<String>,String,NaiveDateTime)>("SELECT transaction_id,code,proof_url,COALESCE(description,''),transaction_date FROM transactions WHERE transaction_id=?").bind(id).fetch_optional(&s.pool).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(Proof {
        transaction_id: p.0,
        code: p.1.unwrap_or_default(),
        proof_url: p.2,
        description: p.3,
        date: p.4,
    }))
}
