use crate::error::ApiError;
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::{MySql, Transaction};

pub fn positive(amount: &Decimal) -> Result<(), ApiError> {
    if *amount <= Decimal::ZERO {
        Err(ApiError::Invalid(
            "amount must be a positive decimal value".into(),
        ))
    } else {
        Ok(())
    }
}

pub async fn audit(
    tx: &mut Transaction<'_, MySql>,
    user_id: u64,
    action: &str,
    entity: &str,
    entity_id: u64,
    details: Value,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO audit_logs(user_id,action,entity_type,entity_id,details) VALUES (?,?,?,?,?)",
    )
    .bind(user_id)
    .bind(action)
    .bind(entity)
    .bind(entity_id)
    .bind(details)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
