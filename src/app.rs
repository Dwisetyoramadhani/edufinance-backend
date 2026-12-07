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

use crate::features::{
    admin_users, budgets, cash, dashboard, payment_channels, payments, reports, staff, students,
};

// Documentation-only operations let Swagger group the same runtime API by authorization role.
#[allow(dead_code)]
mod role_docs {
    #[utoipa::path(get, path="/api/payment-methods", tag="siswa", tags=["admin","kepala_sekolah"], responses((status=200,description="Daftar metode pembayaran siswa (QRIS & rekening sekolah)")), security(("bearer_auth"=[])))]
    pub async fn payment_methods_list() {}
    #[utoipa::path(patch, path="/api/payment-methods/{method}", tag="admin", params(("method"=String,Path,description="qris atau bank_transfer")), request_body=serde_json::Value, responses((status=200,description="Perbarui informasi QRIS atau rekening sekolah")), security(("bearer_auth"=[])))]
    pub async fn payment_methods_update() {}
    #[utoipa::path(get, path="/api/payments/summary", tag="admin", tags=["kepala_sekolah"], params(("period"=Option<String>,Query)), responses((status=200,description="Payment summary")), security(("bearer_auth"=[])))]
    pub async fn payment_summary() {}
    #[utoipa::path(get, path="/api/bills", tag="admin", tags=["kepala_sekolah","siswa"], params(("search"=Option<String>,Query),("period"=Option<String>,Query),("major"=Option<String>,Query),("status"=Option<String>,Query),("page"=Option<u64>,Query),("per_page"=Option<u64>,Query)), responses((status=200,description="Daftar tagihan; siswa hanya melihat tagihan sendiri")), security(("bearer_auth"=[])))]
    pub async fn bills_list() {}
    #[utoipa::path(get, path="/api/bills/{bill_id}", tag="admin", tags=["kepala_sekolah","siswa"], params(("bill_id"=u64,Path)), responses((status=200,description="Rincian tagihan dan riwayat")), security(("bearer_auth"=[])))]
    pub async fn bill_detail() {}
    #[utoipa::path(post, path="/api/bills/bulk", tag="admin", request_body=serde_json::Value, responses((status=200,description="Buat tagihan massal")), security(("bearer_auth"=[])))]
    pub async fn bills_bulk() {}
    #[utoipa::path(get, path="/api/payments", tag="admin", tags=["kepala_sekolah","siswa"], params(("status"=Option<String>,Query),("payment_method"=Option<String>,Query),("bill_id"=Option<u64>,Query),("period"=Option<String>,Query),("search"=Option<String>,Query),("page"=Option<u64>,Query),("per_page"=Option<u64>,Query)), responses((status=200,description="Daftar riwayat pembayaran; siswa hanya melihat miliknya")), security(("bearer_auth"=[])))]
    pub async fn payments_list() {}
    #[utoipa::path(post, path="/api/payments", tag="admin", request_body=serde_json::Value, responses((status=200,description="Catat pembayaran terverifikasi dan kuitansi")), security(("bearer_auth"=[])))]
    pub async fn payment_create() {}
    #[utoipa::path(post, path="/api/siswa/payments", tag="siswa", tags=["admin"], request_body(content=String, content_type="multipart/form-data", description="Fields: bill_id, amount, payment_method (qris|bank_transfer), note (opsional), proof (file JPG/PNG/WEBP/PDF maks 5MB)"), responses((status=200,description="Kirim pembayaran siswa beserta bukti pembayaran (status pending menunggu persetujuan admin)")), security(("bearer_auth"=[])))]
    pub async fn siswa_payment_submit() {}
    #[utoipa::path(get, path="/api/payments/{payment_id}/proof", tag="admin", tags=["kepala_sekolah","siswa"], params(("payment_id"=u64,Path)), responses((status=200,description="Metadata bukti pembayaran")), security(("bearer_auth"=[])))]
    pub async fn payment_proof_meta() {}
    #[utoipa::path(post, path="/api/payments/{payment_id}/proof", tag="siswa", tags=["admin"], params(("payment_id"=u64,Path)), request_body(content=String, content_type="multipart/form-data", description="Fields: proof (file JPG/PNG/WEBP/PDF maks 5MB), note (opsional)"), responses((status=200,description="Unggah atau ganti bukti pembayaran pada transaksi pending")), security(("bearer_auth"=[])))]
    pub async fn payment_proof_upload() {}
    #[utoipa::path(get, path="/api/payments/{payment_id}/proof/file", tag="admin", tags=["kepala_sekolah","siswa"], params(("payment_id"=u64,Path)), responses((status=200,description="Unduh/tampilkan file bukti pembayaran")), security(("bearer_auth"=[])))]
    pub async fn payment_proof_file() {}
    #[utoipa::path(post, path="/api/payments/{payment_id}/decision", tag="admin", params(("payment_id"=u64,Path)), request_body=serde_json::Value, responses((status=200,description="Setujui (verified/approved) atau tolak (rejected) pembayaran pending")), security(("bearer_auth"=[])))]
    pub async fn payment_decision() {}
    #[utoipa::path(get, path="/api/bills/{bill_id}/receipt", tag="admin", tags=["kepala_sekolah","siswa"], params(("bill_id"=u64,Path)), responses((status=200,description="Data kuitansi pembayaran")), security(("bearer_auth"=[])))]
    pub async fn receipt() {}
    #[utoipa::path(get, path="/api/users/summary", tag="admin", tags=["kepala_sekolah"], responses((status=200,description="Ringkasan KPI jumlah siswa, staff, dan total akun aktif")), security(("bearer_auth"=[])))]
    pub async fn users_summary() {}
    #[utoipa::path(get, path="/api/staff", tag="admin", tags=["kepala_sekolah"], params(("search"=Option<String>,Query),("position"=Option<String>,Query),("role"=Option<String>,Query),("status"=Option<String>,Query),("page"=Option<u64>,Query),("per_page"=Option<u64>,Query)), responses((status=200,description="Daftar akun staff (admin & kepala_sekolah) beserta profil")), security(("bearer_auth"=[])))]
    pub async fn staff_list() {}
    #[utoipa::path(get, path="/api/staff/positions", tag="admin", tags=["kepala_sekolah"], responses((status=200,description="Daftar jabatan staff unik")), security(("bearer_auth"=[])))]
    pub async fn staff_positions() {}
    #[utoipa::path(post, path="/api/staff", tag="admin", request_body=serde_json::Value, responses((status=200,description="Buat akun staff baru (admin atau kepala_sekolah)")), security(("bearer_auth"=[])))]
    pub async fn staff_create() {}
    #[utoipa::path(patch, path="/api/staff/{user_id}", tag="admin", params(("user_id"=u64,Path)), request_body=serde_json::Value, responses((status=200,description="Perbarui profil, jabatan, NIP, role, password, atau status staff")), security(("bearer_auth"=[])))]
    pub async fn staff_update() {}
    #[utoipa::path(delete, path="/api/staff/{user_id}", tag="admin", params(("user_id"=u64,Path)), responses((status=200,description="Hapus staff tanpa transaksi atau nonaktifkan jika memiliki riwayat transaksi")), security(("bearer_auth"=[])))]
    pub async fn staff_delete() {}
    #[utoipa::path(get, path="/api/students", tag="admin", tags=["kepala_sekolah"], params(("class"=Option<String>,Query),("major"=Option<String>,Query),("search"=Option<String>,Query),("page"=Option<u64>,Query),("per_page"=Option<u64>,Query)), responses((status=200,description="Daftar siswa beserta jurusan dan ringkasan tagihan")), security(("bearer_auth"=[])))]
    pub async fn students_list() {}
    #[utoipa::path(post, path="/api/students", tag="admin", request_body=serde_json::Value, responses((status=200,description="Buat akun siswa baru lengkap dengan kelas dan jurusan")), security(("bearer_auth"=[])))]
    pub async fn students_create() {}
    #[utoipa::path(patch, path="/api/students/{student_id}", tag="admin", params(("student_id"=u64,Path)), request_body=serde_json::Value, responses((status=200,description="Perbarui data siswa (NISN, nama, kelas, jurusan, password, status aktif)")), security(("bearer_auth"=[])))]
    pub async fn students_update() {}
    #[utoipa::path(delete, path="/api/students/{student_id}", tag="admin", params(("student_id"=u64,Path)), responses((status=200,description="Hapus siswa tanpa tagihan atau nonaktifkan jika memiliki riwayat tagihan")), security(("bearer_auth"=[])))]
    pub async fn students_delete() {}
    #[utoipa::path(get, path="/api/classes", tag="admin", tags=["kepala_sekolah"], responses((status=200,description="Daftar kelas siswa")), security(("bearer_auth"=[])))]
    pub async fn classes_list() {}
    #[utoipa::path(get, path="/api/majors", tag="admin", tags=["kepala_sekolah"], responses((status=200,description="Daftar jurusan siswa")), security(("bearer_auth"=[])))]
    pub async fn majors_list() {}
    #[utoipa::path(get, path="/api/siswa/summary", tag="siswa", responses((status=200,description="Ringkasan tagihan siswa yang login")), security(("bearer_auth"=[])))]
    pub async fn siswa_summary() {}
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
    #[utoipa::path(get, path="/api/budgets/approvals", tag="admin", tags=["kepala_sekolah"], params(("limit"=Option<u32>,Query),("decision"=Option<String>,Query)), responses((status=200,description="Riwayat persetujuan anggaran")), security(("bearer_auth"=[])))]
    pub async fn budget_approvals() {}
    #[utoipa::path(get, path="/api/budgets/{budget_id}", tag="admin", tags=["kepala_sekolah"], params(("budget_id"=u64,Path)), responses((status=200,description="Detail anggaran dan riwayat pengeluaran")), security(("bearer_auth"=[])))]
    pub async fn budget_detail() {}
    #[utoipa::path(post, path="/api/budgets", tag="admin", request_body=serde_json::Value, responses((status=200,description="Ajukan anggaran; total dihitung dari details")), security(("bearer_auth"=[])))]
    pub async fn budget_create() {}
    #[utoipa::path(post, path="/api/budgets/{budget_id}/approve", tag="kepala_sekolah", params(("budget_id"=u64,Path)), request_body=serde_json::Value, responses((status=200,description="Setujui atau tolak pengajuan")), security(("bearer_auth"=[])))]
    pub async fn budget_approve() {}
    #[utoipa::path(post, path="/api/budgets/{budget_id}/expenses", tag="admin", params(("budget_id"=u64,Path)), request_body=serde_json::Value, responses((status=200,description="Realisasikan anggaran yang telah disetujui")), security(("bearer_auth"=[])))]
    pub async fn budget_expense() {}
    #[utoipa::path(get, path="/api/budgets/{budget_id}/lpj", tag="admin", tags=["kepala_sekolah"], params(("budget_id"=u64,Path)), responses((status=200,description="Unduh LPJ anggaran PDF")), security(("bearer_auth"=[])))]
    pub async fn budget_lpj() {}
    #[utoipa::path(get, path="/api/reports/export", tag="admin", tags=["kepala_sekolah"], params(("type"=String,Query),("period"=Option<String>,Query),("format"=Option<String>,Query)), responses((status=200,description="Unduh laporan PDF")), security(("bearer_auth"=[])))]
    pub async fn report_export() {}
    #[utoipa::path(get, path="/api/root/admins", tag="admin", responses((status=200,description="Daftar akun admin; khusus admin root")), security(("bearer_auth"=[])))]
    pub async fn admins_list() {}
    #[utoipa::path(post, path="/api/root/admins", tag="admin", request_body=serde_json::Value, responses((status=200,description="Buat akun admin; khusus admin root")), security(("bearer_auth"=[])))]
    pub async fn admins_create() {}
    #[utoipa::path(patch, path="/api/root/admins/{user_id}", tag="admin", params(("user_id"=u64,Path)), request_body=serde_json::Value, responses((status=200,description="Ubah username, password, atau status aktif admin")), security(("bearer_auth"=[])))]
    pub async fn admins_update() {}
}

#[derive(OpenApi)]
#[openapi(
    info(title = "EduFinance API", version = "0.1.0", description = "REST API untuk pembayaran SPP dan pengelolaan anggaran sekolah."),
    paths(login, me, pay_bill, submit_budget, decide_budget,
        dashboard::summary, dashboard::cashflow, dashboard::budget_realization,
        dashboard::budget_queue, dashboard::recent_transactions, dashboard::active_arrears, dashboard::audit_logs,
        role_docs::payment_methods_list, role_docs::payment_methods_update,
        role_docs::payment_summary, role_docs::bills_list, role_docs::bill_detail, role_docs::bills_bulk,
        role_docs::payments_list, role_docs::payment_create, role_docs::siswa_payment_submit,
        role_docs::payment_proof_meta, role_docs::payment_proof_upload, role_docs::payment_proof_file,
        role_docs::payment_decision, role_docs::receipt,
        role_docs::users_summary, role_docs::staff_list, role_docs::staff_positions, role_docs::staff_create, role_docs::staff_update, role_docs::staff_delete,
        role_docs::students_list, role_docs::students_create, role_docs::students_update, role_docs::students_delete, role_docs::classes_list, role_docs::majors_list, role_docs::siswa_summary,
        role_docs::cash_summary, role_docs::categories,
        role_docs::cash_transactions, role_docs::cash_transaction_create, role_docs::proof,
        role_docs::budgets_list, role_docs::budget_approvals, role_docs::budget_detail, role_docs::budget_create, role_docs::budget_approve, role_docs::budget_expense, role_docs::budget_lpj,
        role_docs::report_export, role_docs::admins_list, role_docs::admins_create, role_docs::admins_update),
    components(schemas(LoginRequest, LoginResponse, MeResponse, StudentProfile, PaymentRequest, PaymentResponse, BudgetRequest, BudgetDetailRequest, BudgetResponse, DecisionRequest, ErrorBody)),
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
        .route("/auth/me", get(me))
        .route("/api/auth/me", get(me))
        .route("/bills/{bill_id}/payments", post(pay_bill))
        .route("/budgets", post(submit_budget))
        .route("/budgets/{budget_id}/decision", post(decide_budget))
        .merge(admin_users::router())
        .merge(dashboard::router())
        .merge(payment_channels::router())
        .merge(payments::router())
        .merge(cash::router())
        .merge(budgets::router())
        .merge(reports::router())
        .merge(staff::router())
        .merge(students::router())
        .merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi()))
        .with_state(state)
}

#[derive(Deserialize, ToSchema)]
pub struct LoginRequest {
    #[serde(alias = "username")]
    /// NISN untuk siswa; username untuk admin dan kepala sekolah.
    pub identifier: String,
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
    let identifier = req.identifier.trim();
    let rows = sqlx::query_as::<_, (u64, String, String)>(
        "SELECT u.user_id,u.password_hash,u.role \
         FROM users u LEFT JOIN students s ON s.user_id=u.user_id \
         WHERE u.is_active=TRUE AND \
           ((u.role='siswa' AND s.nisn=?) OR \
            (u.role IN ('admin','kepala_sekolah') AND (u.username=? OR u.nip=?)))",
    )
    .bind(identifier)
    .bind(identifier)
    .bind(identifier)
    .fetch_all(&state.pool)
    .await?;
    if rows.len() != 1 {
        return Err(ApiError::Unauthorized);
    }
    let row = &rows[0];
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

#[derive(Serialize, ToSchema)]
pub struct StudentProfile {
    pub student_id: u64,
    pub nisn: String,
    pub name: String,
    pub class_name: String,
    pub major: String,
}

#[derive(Serialize, ToSchema)]
pub struct MeResponse {
    pub user_id: u64,
    pub username: String,
    pub full_name: Option<String>,
    pub position: Option<String>,
    pub nip: Option<String>,
    pub role: String,
    pub is_root_admin: bool,
    pub is_active: bool,
    pub student: Option<StudentProfile>,
}

#[utoipa::path(get, path = "/api/auth/me", tag = "Authentication",
    responses((status = 200, description = "Profil pengguna aktif", body = MeResponse), (status = 401, description = "Token tidak valid", body = ErrorBody)), security(("bearer_auth" = [])))]
async fn me(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<MeResponse>, ApiError> {
    let row: (u64, String, Option<String>, Option<String>, Option<String>, String, bool, bool) =
        sqlx::query_as(
            "SELECT user_id,username,full_name,position,nip,role,is_root_admin,is_active \
             FROM users WHERE user_id=? AND is_active=TRUE",
        )
        .bind(user.id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or(ApiError::Unauthorized)?;

    let student = if row.5 == "siswa" {
        sqlx::query_as::<_, (u64, String, String, String, String)>(
            "SELECT student_id,nisn,name,class,major FROM students WHERE user_id=?",
        )
        .bind(user.id)
        .fetch_optional(&state.pool)
        .await?
        .map(|s| StudentProfile {
            student_id: s.0,
            nisn: s.1,
            name: s.2,
            class_name: s.3,
            major: s.4,
        })
    } else {
        None
    };

    Ok(Json(MeResponse {
        user_id: row.0,
        username: row.1,
        full_name: row.2,
        position: row.3,
        nip: row.4,
        role: row.5,
        is_root_admin: row.6,
        is_active: row.7,
        student,
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct PaymentRequest {
    pub amount: Decimal,
    /// Metode pembayaran: qris atau bank_transfer (rekening_sekolah) untuk siswa; admin juga dapat memakai cash.
    pub payment_method: Option<String>,
    pub proof_url: Option<String>,
    pub note: Option<String>,
}
#[derive(Serialize, ToSchema)]
pub struct PaymentResponse {
    pub payment_id: u64,
    pub bill_id: u64,
    pub amount: Decimal,
    pub payment_method: String,
    pub status: String,
    pub proof_url: Option<String>,
    pub remaining: Decimal,
}

#[utoipa::path(post, path = "/bills/{bill_id}/payments", tag = "siswa", tags = ["admin"],
    params(("bill_id" = u64, Path, description = "ID tagihan SPP")), request_body = PaymentRequest,
    responses((status = 200, description = "Pembayaran tercatat dengan status pending", body = PaymentResponse), (status = 400, description = "Nominal atau metode tidak valid", body = ErrorBody), (status = 401, description = "Token tidak valid", body = ErrorBody), (status = 403, description = "Siswa hanya dapat membayar tagihannya sendiri", body = ErrorBody), (status = 404, description = "Tagihan tidak ditemukan", body = ErrorBody), (status = 409, description = "Nominal melebihi sisa tagihan", body = ErrorBody)), security(("bearer_auth" = [])))]
async fn pay_bill(
    State(state): State<AppState>,
    user: AuthUser,
    Path(bill_id): Path<u64>,
    Json(req): Json<PaymentRequest>,
) -> Result<Json<PaymentResponse>, ApiError> {
    user.require(&[Role::Siswa, Role::Admin])?;
    positive(&req.amount)?;
    let method = match (user.role, req.payment_method.as_deref()) {
        (Role::Siswa, Some(raw)) if !raw.trim().is_empty() => {
            payment_channels::normalize_student_method(raw)?
        }
        (Role::Siswa, _) => "qris",
        (_, Some(raw)) if !raw.trim().is_empty() => payment_channels::normalize_admin_method(raw)?,
        (_, _) => "cash",
    };
    let note = req
        .note
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned);
    if note.as_deref().is_some_and(|n| n.chars().count() > 255) {
        return Err(ApiError::Invalid(
            "note must be at most 255 characters".into(),
        ));
    }
    let proof_url = req
        .proof_url
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);

    let mut tx = state.pool.begin().await?;
    if method == "qris" || method == "bank_transfer" {
        let active: Option<bool> =
            sqlx::query_scalar("SELECT is_active FROM payment_channels WHERE method=?")
                .bind(method)
                .fetch_optional(&mut *tx)
                .await?;
        if active != Some(true) {
            return Err(ApiError::Invalid(
                "selected payment method is currently unavailable".into(),
            ));
        }
    }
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
        "INSERT INTO payments (bill_id,amount,payment_method,status,note,proof_url,created_by) VALUES (?,?,?,'pending',?,?,?)",
    )
    .bind(bill_id)
    .bind(req.amount)
    .bind(method)
    .bind(&note)
    .bind(&proof_url)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;
    audit(
        &mut tx,
        user.id,
        "payment.created",
        "payment",
        result.last_insert_id(),
        json!({"after": {"bill_id": bill_id, "amount": req.amount, "payment_method": method, "status": "pending", "proof_url": proof_url, "note": note, "remaining": remaining - req.amount}}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(PaymentResponse {
        payment_id: result.last_insert_id(),
        bill_id,
        amount: req.amount,
        payment_method: method.into(),
        status: "pending".into(),
        proof_url,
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
    let details_snapshot: Vec<_> = req
        .details
        .iter()
        .map(|detail| json!({"description": detail.description, "allocated_amount": detail.allocated_amount}))
        .collect();
    let result = sqlx::query("INSERT INTO budgets(user_id,unit_name,activity_name,period,proposed_amount,status) VALUES (?,?,?,?,?,'submitted')")
        .bind(user.id).bind(req.unit_name.trim()).bind(req.activity_name.trim()).bind(&period).bind(req.proposed_amount).execute(&mut *tx).await?;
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
        json!({"after": {"unit_name": req.unit_name, "activity_name": req.activity_name, "period": period, "proposed_amount": req.proposed_amount, "details": details_snapshot}}),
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
        json!({
            "before": {"status": current.as_deref()},
            "after": {"status": status}
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(BudgetResponse {
        budget_id,
        status: status.into(),
    }))
}
