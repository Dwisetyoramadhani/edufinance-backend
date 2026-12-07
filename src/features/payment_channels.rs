use crate::{
    auth::AuthUser, domain::models::Role, error::ApiError, shared::finance::audit, state::AppState,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, patch},
};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use std::path::{Component, Path as StdPath, PathBuf};

pub(crate) const MAX_PROOF_BYTES: usize = 5 * 1024 * 1024;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/payment-methods", get(list_payment_methods))
        .route("/api/payment-methods/{method}", patch(update_payment_method))
}

pub(crate) fn normalize_student_method(raw: &str) -> Result<&'static str, ApiError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "qris" => Ok("qris"),
        "bank_transfer" | "rekening_sekolah" | "transfer_bank" => Ok("bank_transfer"),
        _ => Err(ApiError::Invalid(
            "payment_method must be qris or bank_transfer (rekening_sekolah)".into(),
        )),
    }
}

pub(crate) fn normalize_admin_method(raw: &str) -> Result<&'static str, ApiError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cash" | "tunai" => Ok("cash"),
        other => normalize_student_method(other),
    }
}

pub(crate) fn detect_proof_type(bytes: &[u8]) -> Result<(&'static str, &'static str), ApiError> {
    if bytes.is_empty() {
        return Err(ApiError::Invalid("proof file cannot be empty".into()));
    }
    if bytes.len() > MAX_PROOF_BYTES {
        return Err(ApiError::Invalid(
            "proof file exceeds maximum size of 5 MB".into(),
        ));
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Ok(("jpg", "image/jpeg"))
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Ok(("png", "image/png"))
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Ok(("webp", "image/webp"))
    } else if bytes.starts_with(b"%PDF-") {
        Ok(("pdf", "application/pdf"))
    } else {
        Err(ApiError::Invalid(
            "proof file must be a valid JPG, PNG, WEBP, or PDF".into(),
        ))
    }
}

fn safe_join_proof(upload_dir: &StdPath, rel_path: &str) -> Result<PathBuf, ApiError> {
    let rel = StdPath::new(rel_path);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(ApiError::Invalid("invalid proof path".into()));
    }
    Ok(upload_dir.join(rel))
}

pub(crate) async fn save_proof_file(
    upload_dir: &StdPath,
    payment_id: u64,
    bytes: &[u8],
    ext: &str,
) -> Result<String, ApiError> {
    let subdir = upload_dir.join("payment-proofs");
    tokio::fs::create_dir_all(&subdir)
        .await
        .map_err(|_| ApiError::Internal)?;
    let mut rand_bytes = [0u8; 8];
    OsRng.fill_bytes(&mut rand_bytes);
    let hex: String = rand_bytes.iter().map(|b| format!("{b:02x}")).collect();
    let ts = chrono::Utc::now().timestamp();
    let rel_path = format!("payment-proofs/payment-{payment_id}-{ts}-{hex}.{ext}");
    let full_path = safe_join_proof(upload_dir, &rel_path)?;
    tokio::fs::write(&full_path, bytes)
        .await
        .map_err(|_| ApiError::Internal)?;
    Ok(rel_path)
}

pub(crate) async fn read_proof_file(upload_dir: &StdPath, rel_path: &str) -> Result<Vec<u8>, ApiError> {
    let full_path = safe_join_proof(upload_dir, rel_path)?;
    tokio::fs::read(&full_path).await.map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            ApiError::NotFound
        } else {
            ApiError::Internal
        }
    })
}

pub(crate) async fn remove_proof_file(upload_dir: &StdPath, rel_path: &str) {
    if let Ok(full_path) = safe_join_proof(upload_dir, rel_path) {
        let _ = tokio::fs::remove_file(full_path).await;
    }
}

#[derive(Serialize, FromRow)]
pub struct PaymentChannel {
    pub channel_id: u8,
    pub method: String,
    pub label: String,
    pub bank_name: Option<String>,
    pub account_number: Option<String>,
    pub account_holder: Option<String>,
    pub qris_image_url: Option<String>,
    pub instructions: Option<String>,
    pub is_active: bool,
}

async fn list_payment_methods(
    State(s): State<AppState>,
    u: AuthUser,
) -> Result<Json<Vec<PaymentChannel>>, ApiError> {
    u.require(&[Role::Admin, Role::KepalaSekolah, Role::Siswa])?;
    let sql = if u.role == Role::Siswa {
        "SELECT channel_id,method,label,bank_name,account_number,account_holder,qris_image_url,instructions,is_active \
         FROM payment_channels WHERE is_active=TRUE ORDER BY channel_id ASC"
    } else {
        "SELECT channel_id,method,label,bank_name,account_number,account_holder,qris_image_url,instructions,is_active \
         FROM payment_channels ORDER BY channel_id ASC"
    };
    let channels = sqlx::query_as::<_, PaymentChannel>(sql)
        .fetch_all(&s.pool)
        .await?;
    Ok(Json(channels))
}

#[derive(Deserialize)]
pub struct UpdatePaymentChannelRequest {
    pub label: Option<String>,
    pub bank_name: Option<String>,
    pub account_number: Option<String>,
    pub account_holder: Option<String>,
    pub qris_image_url: Option<String>,
    pub instructions: Option<String>,
    pub is_active: Option<bool>,
}

async fn update_payment_method(
    State(s): State<AppState>,
    u: AuthUser,
    Path(raw_method): Path<String>,
    Json(req): Json<UpdatePaymentChannelRequest>,
) -> Result<Json<PaymentChannel>, ApiError> {
    u.require(&[Role::Admin])?;
    let method = normalize_student_method(&raw_method)?;
    if req.label.is_none()
        && req.bank_name.is_none()
        && req.account_number.is_none()
        && req.account_holder.is_none()
        && req.qris_image_url.is_none()
        && req.instructions.is_none()
        && req.is_active.is_none()
    {
        return Err(ApiError::Invalid(
            "provide at least one field to update".into(),
        ));
    }

    let mut tx = s.pool.begin().await?;
    let before = sqlx::query_as::<_, PaymentChannel>(
        "SELECT channel_id,method,label,bank_name,account_number,account_holder,qris_image_url,instructions,is_active \
         FROM payment_channels WHERE method=? FOR UPDATE",
    )
    .bind(method)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;

    let next_label = match req.label.as_deref().map(str::trim) {
        Some("") => return Err(ApiError::Invalid("label cannot be empty".into())),
        Some(v) => v.to_owned(),
        None => before.label.clone(),
    };
    let next_bank_name = match req.bank_name {
        Some(v) => {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        None => before.bank_name.clone(),
    };
    let next_account_number = match req.account_number {
        Some(v) => {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        None => before.account_number.clone(),
    };
    let next_account_holder = match req.account_holder {
        Some(v) => {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        None => before.account_holder.clone(),
    };
    let next_qris_image_url = match req.qris_image_url {
        Some(v) => {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        None => before.qris_image_url.clone(),
    };
    let next_instructions = match req.instructions {
        Some(v) => {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        None => before.instructions.clone(),
    };
    let next_is_active = req.is_active.unwrap_or(before.is_active);

    sqlx::query(
        "UPDATE payment_channels \
         SET label=?,bank_name=?,account_number=?,account_holder=?,qris_image_url=?,instructions=?,is_active=? \
         WHERE channel_id=?",
    )
    .bind(&next_label)
    .bind(&next_bank_name)
    .bind(&next_account_number)
    .bind(&next_account_holder)
    .bind(&next_qris_image_url)
    .bind(&next_instructions)
    .bind(next_is_active)
    .bind(before.channel_id)
    .execute(&mut *tx)
    .await?;

    let after = PaymentChannel {
        channel_id: before.channel_id,
        method: before.method.clone(),
        label: next_label,
        bank_name: next_bank_name,
        account_number: next_account_number,
        account_holder: next_account_holder,
        qris_image_url: next_qris_image_url,
        instructions: next_instructions,
        is_active: next_is_active,
    };

    audit(
        &mut tx,
        u.id,
        "payment_channel.updated",
        "payment_channel",
        u64::from(before.channel_id),
        json!({
            "before": &before,
            "after": &after,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(after))
}
