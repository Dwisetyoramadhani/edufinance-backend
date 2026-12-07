use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    KepalaSekolah,
    Admin,
    Siswa,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct User {
    pub user_id: u64,
    pub username: String,
    pub role: String,
    pub is_root_admin: bool,
    pub is_active: bool,
}
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Student {
    pub student_id: u64,
    pub user_id: u64,
    pub nisn: String,
    pub name: String,
    pub class: String,
    pub major: String,
}
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Bill {
    pub bill_id: u64,
    pub student_id: u64,
    pub bill_type: String,
    pub amount: Decimal,
    pub due_date: NaiveDate,
}
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Payment {
    pub payment_id: u64,
    pub bill_id: u64,
    pub amount: Decimal,
    pub payment_date: NaiveDateTime,
    pub status: String,
}
