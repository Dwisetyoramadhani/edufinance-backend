use crate::{
    auth::{AuthUser, Claims},
    domain::models::Role,
    error::ApiError,
    shared::finance::{audit, positive},
    state::AppState,
};
use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordVerifier},
};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use jsonwebtoken::{EncodingKey, Header, encode};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi, ToSchema};
use utoipa_swagger_ui::SwaggerUi;

use crate::features::{budgets, cash, dashboard, payments, reports};

// Documentation-only operations let Swagger group the same runtime API by authorization role.
#[allow(dead_code)]
mod role_docs {
    #[utoipa::path(get, path="/api/payments/summary", tag="admin", tags=["kepala_sekolah"], params(("period"=String,Query)), responses((status=200,description="Payment summary")), security(("bearer_auth"=[])))]
    pub async fn payment_summary() {}
    #[utoipa::path(get, path="/api/bills", tag="admin", tags=["kepala_sekolah","siswa"], params(("search"=Option<String>,Query),("period"=Option<String>,Query),("status"=Option<String>,Query),("page"=Option<u64>,Query),("per_page"=Option<u64>,Query)), responses((status=200,description="Daftar tagihan; siswa hanya melihat tagihan sendiri")), security(("bearer_auth"=[])))]
    pub async fn bills_list() {}
    #[utoipa::path(get, path="/api/bills/{bill_id}", tag="admin", tags=["kepala_sekolah","siswa"], params(("bill_id"=u64,Path)), responses((status=200,description="Rincian tagihan dan riwayat")), security(("bearer_auth"=[])))]
    pub async fn bill_detail() {}
    #[utoipa::path(post, path="/api/bills/bulk", tag="admin", request_body=serde_json::Value, responses((status=200,description="Buat tagihan massal")), security(("bearer_auth"=[])))]
    pub async fn bills_bulk() {}
    #[utoipa::path(post, path="/api/payments", tag="admin", request_body=serde_json::Value, responses((status=200,description="Catat pembayaran terverifikasi dan kuitansi")), security(("bearer_auth"=[])))]
    pub async fn payment_create() {}
    #[utoipa::path(get, path="/api/bills/{bill_id}/receipt", tag="admin", tags=["kepala_sekolah","siswa"], params(("bill_id"=u64,Path)), responses((status=200,description="Data kuitansi pembayaran")), security(("bearer_auth"=[])))]
    pub async fn receipt() {}
    #[utoipa::path(get, path="/api/cash/summary", tag="admin", tags=["kepala_sekolah"], params(("start_date"=String,Query),("end_date"=String,Query)), responses((status=200,description="Ringkasan buku kas")), security(("bearer_auth"=[])))]
    pub async fn cash_summary() {}
    #[utoipa::path(get, path="/api/categories", tag="admin", tags=["kepala_sekolah"], responses((status=200,description="Kategori kas")), security(("bearer_auth"=[])))]
    pub async fn categories() {}
    #[utoipa::path(get, path="/api/cash/transactions", tag="admin", tags=["kepala_sekolah"], params(("start_date"=Option<String>,Query),("end_date"=Option<String>,Query),("category_id"=Option<u64>,Query),("direction"=Option<String>,Query),("page"=Option<u64>,Query),("per_page"=Option<u64>,Query)), responses((status=200,description="Mutasi kas paginated")), security(("bearer_auth"=[])))]
    pub async fn cash_transactions() {}
    #[utoipa::path(post, path="/api/cash/transactions", tag="admin", request_body=serde_json::Value, responses((status=200,description="Catat pemasukan atau pengeluaran")), security(("bearer_auth"=[])))]
    pub async fn cash_transaction_create() {}
    #[utoipa::path(get, path="/api/cash/transactions/{transaction_id}/proof", tag="admin", tags=["kepala_sekolah"], params(("transaction_id"=u64,Path)), responses((status=200,description="Metadata bukti transaksi")), security(("bearer_auth"=[])))]
    pub async fn proof() {}
    #[utoipa::path(get, path="/api/budgets", tag="admin", tags=["kepala_sekolah"], params(("activity"=Option<String>,Query),("unit"=Option<String>,Query),("status"=Option<String>,Query),("period"=Option<String>,Query)), responses((status=200,description="Daftar anggaran dan realisasi")), security(("bearer_auth"=[])))]
    pub async fn budgets_list() {}
    #[utoipa::path(post, path="/api/budgets", tag="admin", request_body=serde_json::Value, responses((status=200,description="Ajukan anggaran; total dihitung dari details")), security(("bearer_auth"=[])))]
    pub async fn budget_create() {}
    #[utoipa::path(post, path="/api/budgets/{budget_id}/approve", tag="kepala_sekolah", params(("budget_id"=u64,Path)), request_body=serde_json::Value, responses((status=200,description="Setujui atau tolak pengajuan")), security(("bearer_auth"=[])))]
    pub async fn budget_approve() {}
    #[utoipa::path(post, path="/api/budgets/{budget_id}/expenses", tag="admin", params(("budget_id"=u64,Path)), request_body=serde_json::Value, responses((status=200,description="Realisasikan anggaran yang telah disetujui")), security(("bearer_auth"=[])))]
    pub async fn budget_expense() {}
    #[utoipa::path(get, path="/api/reports/export", tag="admin", tags=["kepala_sekolah"], params(("type"=String,Query),("period"=Option<String>,Query),("format"=Option<String>,Query)), responses((status=200,description="Unduh laporan PDF")), security(("bearer_auth"=[])))]
    pub async fn report_export() {}
}

#[derive(OpenApi)]
#[openapi(
    info(title = "EduFinance API", version = "0.1.0", description = "REST API untuk pembayaran SPP dan pengelolaan anggaran sekolah."),
    paths(login, pay_bill, submit_budget, decide_budget,
        dashboard::summary, dashboard::cashflow, dashboard::budget_realization,
        dashboard::budget_queue, dashboard::recent_transactions, dashboard::active_arrears, dashboard::audit_logs,
        role_docs::payment_summary, role_docs::bills_list, role_docs::bill_detail, role_docs::bills_bulk,
        role_docs::payment_create, role_docs::receipt, role_docs::cash_summary, role_docs::categories,
        role_docs::cash_transactions, role_docs::cash_transaction_create, role_docs::proof,
        role_docs::budgets_list, role_docs::budget_create, role_docs::budget_approve, role_docs::budget_expense,
        role_docs::report_export),
    components(schemas(LoginRequest, LoginResponse, PaymentRequest, PaymentResponse, BudgetRequest, BudgetDetailRequest, BudgetResponse, DecisionRequest, ErrorBody)),
    modifiers(&BearerAuth),
    tags((name = "admin", description = "Operasi yang tersedia untuk admin/bendahara"), (name = "kepala_sekolah", description = "Operasi kepala sekolah"), (name = "siswa", description = "Operasi mandiri siswa"), (name = "Authentication", description = "Login dan penerbitan JWT"))
)]
pub struct ApiDoc;

struct BearerAuth;
impl Modify for BearerAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        openapi
            .components
            .get_or_insert_with(Default::default)
            .add_security_scheme(
                "bearer_auth",
                SecurityScheme::Http(
                    HttpBuilder::new()
                        .scheme(HttpAuthScheme::Bearer)
                        .bearer_format("JWT")
                        .build(),
                ),
            );
    }
}

#[derive(Serialize, ToSchema)]
pub struct ErrorBody {
    pub error: String,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/auth/login", post(login))
        .route("/bills/{bill_id}/payments", post(pay_bill))
        .route("/budgets", post(submit_budget))
        .route("/budgets/{budget_id}/decision", post(decide_budget))
        .merge(dashboard::router())
        .merge(payments::router())
        .merge(cash::router())
        .merge(budgets::router())
        .merge(reports::router())
        .merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi()))
        .with_state(state)
}

#[derive(Deserialize, ToSchema)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}
#[derive(Serialize, ToSchema)]
pub struct LoginResponse {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: usize,
}
#[utoipa::path(post, path = "/auth/login", tag = "Authentication", request_body = LoginRequest,
    responses((status = 200, description = "Login berhasil", body = LoginResponse), (status = 401, description = "Username atau password salah", body = ErrorBody)))]
async fn login(
    State(state): State<AppState>,
    Json(req): Json<LoginRequest>,
) -> Result<Json<LoginResponse>, ApiError> {
    let row = sqlx::query_as::<_, (u64, String, String)>(
        "SELECT user_id,password_hash,role FROM users WHERE username=?",
    )
    .bind(req.username.trim())
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::Unauthorized)?;
    let hash = PasswordHash::new(&row.1).map_err(|_| ApiError::Unauthorized)?;
    Argon2::default()
        .verify_password(req.password.as_bytes(), &hash)
        .map_err(|_| ApiError::Unauthorized)?;
    let role = match row.2.as_str() {
        "kepala_sekolah" => Role::KepalaSekolah,
        "admin" => Role::Admin,
        "siswa" => Role::Siswa,
        _ => return Err(ApiError::Unauthorized),
    };
    let expires_in = 3600;
    let token = encode(
        &Header::default(),
        &Claims {
            sub: row.0,
            role,
            exp: (chrono::Utc::now().timestamp() as usize) + expires_in,
        },
        &EncodingKey::from_secret(state.jwt_secret.as_bytes()),
    )
    .map_err(|_| ApiError::Unauthorized)?;
    Ok(Json(LoginResponse {
        access_token: token,
        token_type: "Bearer",
        expires_in,
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct PaymentRequest {
    pub amount: Decimal,
}
#[derive(Serialize, ToSchema)]
pub struct PaymentResponse {
    pub payment_id: u64,
    pub bill_id: u64,
    pub amount: Decimal,
    pub status: String,
    pub remaining: Decimal,
}

#[utoipa::path(post, path = "/bills/{bill_id}/payments", tag = "siswa", tags = ["admin"],
    params(("bill_id" = u64, Path, description = "ID tagihan SPP")), request_body = PaymentRequest,
    responses((status = 200, description = "Pembayaran tercatat dengan status pending", body = PaymentResponse), (status = 400, description = "Nominal tidak valid", body = ErrorBody), (status = 401, description = "Token tidak valid", body = ErrorBody), (status = 403, description = "Siswa hanya dapat membayar tagihannya sendiri", body = ErrorBody), (status = 404, description = "Tagihan tidak ditemukan", body = ErrorBody), (status = 409, description = "Nominal melebihi sisa tagihan", body = ErrorBody)), security(("bearer_auth" = [])))]
async fn pay_bill(
    State(state): State<AppState>,
    user: AuthUser,
    Path(bill_id): Path<u64>,
    Json(req): Json<PaymentRequest>,
) -> Result<Json<PaymentResponse>, ApiError> {
    user.require(&[Role::Siswa, Role::Admin])?;
    positive(&req.amount)?;
    let mut tx = state.pool.begin().await?;
    let bill = sqlx::query_as::<_, (u64, Decimal)>(
        "SELECT b.student_id, b.amount FROM bills b WHERE b.bill_id=? FOR UPDATE",
    )
    .bind(bill_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if user.role == Role::Siswa {
        let owner: Option<u64> =
            sqlx::query_scalar("SELECT user_id FROM students WHERE student_id=?")
                .bind(bill.0)
                .fetch_optional(&mut *tx)
                .await?;
        if owner != Some(user.id) {
            return Err(ApiError::Forbidden);
        }
    }
    // Pending payments reserve balance too. Locking the bill serializes requests for this bill.
    let paid: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount),0) FROM payments WHERE bill_id=? AND status <> 'rejected'",
    )
    .bind(bill_id)
    .fetch_one(&mut *tx)
    .await?;
    let remaining = bill.1 - paid;
    if req.amount > remaining {
        return Err(ApiError::Conflict(
            "payment exceeds remaining bill balance".into(),
        ));
    }
    let result = sqlx::query(
        "INSERT INTO payments (bill_id,amount,status,created_by) VALUES (?,?,'pending',?)",
    )
    .bind(bill_id)
    .bind(req.amount)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;
    audit(
        &mut tx,
        user.id,
        "payment.created",
        "payment",
        result.last_insert_id(),
        json!({"bill_id": bill_id, "amount": req.amount}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(PaymentResponse {
        payment_id: result.last_insert_id(),
        bill_id,
        amount: req.amount,
        status: "pending".into(),
        remaining: remaining - req.amount,
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct BudgetRequest {
    pub unit_name: String,
    pub activity_name: String,
    pub proposed_amount: Decimal,
    pub details: Vec<BudgetDetailRequest>,
}
#[derive(Deserialize, ToSchema)]
pub struct BudgetDetailRequest {
    pub description: String,
    pub allocated_amount: Decimal,
}
#[derive(Serialize, ToSchema)]
pub struct BudgetResponse {
    pub budget_id: u64,
    pub status: String,
}

#[utoipa::path(post, path = "/budgets", tag = "admin", request_body = BudgetRequest,
    responses((status = 200, description = "Anggaran diajukan", body = BudgetResponse), (status = 400, description = "Data atau alokasi tidak valid", body = ErrorBody), (status = 401, description = "Token tidak valid", body = ErrorBody), (status = 403, description = "Hanya admin", body = ErrorBody)), security(("bearer_auth" = [])))]
async fn submit_budget(
    State(state): State<AppState>,
    user: AuthUser,
    Json(req): Json<BudgetRequest>,
) -> Result<Json<BudgetResponse>, ApiError> {
    user.require(&[Role::Admin])?;
    positive(&req.proposed_amount)?;
    if req.unit_name.trim().is_empty()
        || req.activity_name.trim().is_empty()
        || req.details.is_empty()
    {
        return Err(ApiError::Invalid(
            "unit, activity and at least one detail are required".into(),
        ));
    }
    let mut allocated = Decimal::ZERO;
    for d in &req.details {
        positive(&d.allocated_amount)?;
        allocated += d.allocated_amount;
    }
    if allocated > req.proposed_amount {
        return Err(ApiError::Invalid(
            "detail allocations exceed proposed amount".into(),
        ));
    }
    let mut tx = state.pool.begin().await?;
    let period = chrono::Utc::now().format("%Y-%m").to_string();
    let result = sqlx::query("INSERT INTO budgets(user_id,unit_name,activity_name,period,proposed_amount,status) VALUES (?,?,?,?,?,'submitted')")
        .bind(user.id).bind(req.unit_name.trim()).bind(req.activity_name.trim()).bind(period).bind(req.proposed_amount).execute(&mut *tx).await?;
    let budget_id = result.last_insert_id();
    for d in req.details {
        sqlx::query(
            "INSERT INTO budget_details(budget_id,description,allocated_amount) VALUES (?,?,?)",
        )
        .bind(budget_id)
        .bind(d.description.trim())
        .bind(d.allocated_amount)
        .execute(&mut *tx)
        .await?;
    }
    audit(
        &mut tx,
        user.id,
        "budget.submitted",
        "budget",
        budget_id,
        json!({"proposed_amount": req.proposed_amount, "allocated": allocated}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(BudgetResponse {
        budget_id,
        status: "submitted".into(),
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct DecisionRequest {
    pub decision: String,
}
#[utoipa::path(post, path = "/budgets/{budget_id}/decision", tag = "kepala_sekolah",
    params(("budget_id" = u64, Path, description = "ID anggaran")), request_body = DecisionRequest,
    responses((status = 200, description = "Keputusan tersimpan", body = BudgetResponse), (status = 400, description = "Keputusan tidak valid", body = ErrorBody), (status = 401, description = "Token tidak valid", body = ErrorBody), (status = 403, description = "Hanya kepala_sekolah", body = ErrorBody), (status = 404, description = "Anggaran tidak ditemukan", body = ErrorBody), (status = 409, description = "Anggaran bukan berstatus submitted", body = ErrorBody)), security(("bearer_auth" = [])))]
async fn decide_budget(
    State(state): State<AppState>,
    user: AuthUser,
    Path(budget_id): Path<u64>,
    Json(req): Json<DecisionRequest>,
) -> Result<Json<BudgetResponse>, ApiError> {
    user.require(&[Role::KepalaSekolah])?;
    let status = match req.decision.as_str() {
        "approved" => "approved",
        "rejected" => "rejected",
        _ => {
            return Err(ApiError::Invalid(
                "decision must be approved or rejected".into(),
            ));
        }
    };
    let mut tx = state.pool.begin().await?;
    let current: Option<String> =
        sqlx::query_scalar("SELECT status FROM budgets WHERE budget_id=? FOR UPDATE")
            .bind(budget_id)
            .fetch_optional(&mut *tx)
            .await?;
    if current.is_none() {
        return Err(ApiError::NotFound);
    }
    if current.as_deref() != Some("submitted") {
        return Err(ApiError::Conflict(
            "only submitted budgets can be decided".into(),
        ));
    }
    sqlx::query("UPDATE budgets SET status=? WHERE budget_id=?")
        .bind(status)
        .bind(budget_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO approvals(user_id,budget_id,decision) VALUES (?,?,?)")
        .bind(user.id)
        .bind(budget_id)
        .bind(status)
        .execute(&mut *tx)
        .await?;
    audit(
        &mut tx,
        user.id,
        "budget.decided",
        "budget",
        budget_id,
        json!({"decision": status}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(BudgetResponse {
        budget_id,
        status: status.into(),
    }))
}
