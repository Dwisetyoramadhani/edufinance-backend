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
    let actor =
        sqlx::query_as::<_, (String, String)>("SELECT username,role FROM users WHERE user_id=?")
            .bind(user_id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ApiError::Unauthorized)?;
    let before = details.get("before").cloned();
    let after = details
        .get("after")
        .cloned()
        .unwrap_or_else(|| details.clone());
    sqlx::query(
        "INSERT INTO audit_logs(user_id,actor_username,actor_role,action,entity_type,entity_id,details,before_data,after_data) VALUES (?,?,?,?,?,?,?,?,?)",
    )
    .bind(user_id)
    .bind(actor.0)
    .bind(actor.1)
    .bind(action)
    .bind(entity)
    .bind(entity_id)
    .bind(details)
    .bind(before)
    .bind(after)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
