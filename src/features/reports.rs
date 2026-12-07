use crate::{auth::AuthUser, domain::models::Role, error::ApiError, state::AppState};
use axum::{
    Router,
    extract::{Query, State},
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{Datelike, NaiveDate};
use serde::Deserialize;
use sqlx::Row;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/reports/export", get(export))
}
#[derive(Deserialize)]
pub struct ExportQuery {
    pub r#type: String,
    pub period: Option<String>,
    pub format: Option<String>,
}
async fn export(
    State(s): State<AppState>,
    u: AuthUser,
    Query(q): Query<ExportQuery>,
) -> Result<Response, ApiError> {
    u.require(&[Role::Admin, Role::KepalaSekolah])?;
    if q.format.as_deref().unwrap_or("pdf") != "pdf" {
        return Err(ApiError::Invalid("format must be pdf".into()));
    }
    let period = q
        .period
        .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m").to_string());
    let start = NaiveDate::parse_from_str(&format!("{period}-01"), "%Y-%m-%d")
        .map_err(|_| ApiError::Invalid("period must use YYYY-MM format".into()))?;
    let end = if start.month() == 12 {
        NaiveDate::from_ymd_opt(start.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(start.year(), start.month() + 1, 1)
    }
    .ok_or_else(|| ApiError::Invalid("invalid period".into()))?;
    let mut lines = vec![format!("EduFinance - {} report - {}", q.r#type, period)];
    match q.r#type.as_str() {
        "cash" => {
            let rows=sqlx::query("SELECT DATE_FORMAT(transaction_date,'%Y-%m-%d') dt,COALESCE(description,'') description,type,amount FROM transactions WHERE transaction_date>=? AND transaction_date<? ORDER BY transaction_date").bind(start).bind(end).fetch_all(&s.pool).await?;
            lines.push("Date | Description | Direction | Amount".into());
            for r in rows {
                lines.push(format!(
                    "{} | {} | {} | {}",
                    r.try_get::<String, _>("dt")?,
                    r.try_get::<String, _>("description")?,
                    r.try_get::<String, _>("type")?,
                    r.try_get::<rust_decimal::Decimal, _>("amount")?
                ));
            }
        }
        "payments" => {
            let rows=sqlx::query("SELECT DATE_FORMAT(p.payment_date,'%Y-%m-%d') dt,st.nisn,st.name,p.receipt_code,p.amount FROM payments p JOIN bills b ON b.bill_id=p.bill_id JOIN students st ON st.student_id=b.student_id WHERE p.status='verified' AND p.payment_date>=? AND p.payment_date<? ORDER BY p.payment_date").bind(start).bind(end).fetch_all(&s.pool).await?;
            lines.push("Date | NIS | Student | Receipt | Amount".into());
            for r in rows {
                lines.push(format!(
                    "{} | {} | {} | {} | {}",
                    r.try_get::<String, _>("dt")?,
                    r.try_get::<String, _>("nisn")?,
                    r.try_get::<String, _>("name")?,
                    r.try_get::<Option<String>, _>("receipt_code")?
                        .unwrap_or_default(),
                    r.try_get::<rust_decimal::Decimal, _>("amount")?
                ));
            }
        }
        "arrears" => {
            let rows=sqlx::query("SELECT st.nisn,st.name,st.class,st.major,b.bill_type,b.period,b.amount-COALESCE(p.paid,0) remaining,b.due_date FROM bills b JOIN students st ON st.student_id=b.student_id LEFT JOIN (SELECT bill_id,SUM(amount) paid FROM payments WHERE status='verified' GROUP BY bill_id) p ON p.bill_id=b.bill_id WHERE b.amount>COALESCE(p.paid,0) AND b.due_date<CURDATE() ORDER BY b.due_date").fetch_all(&s.pool).await?;
            lines.push("NIS | Student | Class | Major | Bill | Period | Remaining | Due".into());
            for r in rows {
                lines.push(format!(
                    "{} | {} | {} | {} | {} | {} | {} | {}",
                    r.try_get::<String, _>("nisn")?,
                    r.try_get::<String, _>("name")?,
                    r.try_get::<String, _>("class")?,
                    r.try_get::<String, _>("major")?,
                    r.try_get::<String, _>("bill_type")?,
                    r.try_get::<String, _>("period")?,
                    r.try_get::<rust_decimal::Decimal, _>("remaining")?,
                    r.try_get::<NaiveDate, _>("due_date")?
                ));
            }
        }
        "cashflow" => {
            let rows=sqlx::query("SELECT DATE_FORMAT(transaction_date,'%Y-%m') month,type,SUM(amount) amount FROM transactions WHERE transaction_date>=? AND transaction_date<? GROUP BY month,type ORDER BY month").bind(start).bind(end).fetch_all(&s.pool).await?;
            lines.push("Month | Direction | Amount".into());
            for r in rows {
                lines.push(format!(
                    "{} | {} | {}",
                    r.try_get::<String, _>("month")?,
                    r.try_get::<String, _>("type")?,
                    r.try_get::<rust_decimal::Decimal, _>("amount")?
                ));
            }
        }
        "budget_realization" | "budgets" => {
            let rows=sqlx::query("SELECT b.unit_name,b.activity_name,b.proposed_amount,COALESCE(SUM(e.amount),0) used FROM budgets b LEFT JOIN budget_details d ON d.budget_id=b.budget_id LEFT JOIN expenses e ON e.detail_id=d.detail_id AND e.expense_date>=? AND e.expense_date<? WHERE b.period=? AND b.status='approved' GROUP BY b.budget_id ORDER BY b.unit_name").bind(start).bind(end).bind(&period).fetch_all(&s.pool).await?;
            lines.push("Unit | Activity | Ceiling | Used".into());
            for r in rows {
                lines.push(format!(
                    "{} | {} | {} | {}",
                    r.try_get::<String, _>("unit_name")?,
                    r.try_get::<String, _>("activity_name")?,
                    r.try_get::<rust_decimal::Decimal, _>("proposed_amount")?,
                    r.try_get::<rust_decimal::Decimal, _>("used")?
                ));
            }
        }
        _ => {
            return Err(ApiError::Invalid(
                "type must be cash, payments, arrears, cashflow, or budget_realization".into(),
            ));
        }
    }
    let body = make_pdf(&lines);
    let mut response = body.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/pdf"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=edufinance-report.pdf"),
    );
    Ok(response)
}
pub(crate) fn make_pdf(lines: &[String]) -> Vec<u8> {
    let pages: Vec<&[String]> = if lines.is_empty() {
        vec![&[]]
    } else {
        lines.chunks(48).collect()
    };
    let kids = (0..pages.len())
        .map(|i| format!("{} 0 R", 4 + i * 2))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for (page_idx, rows) in pages.iter().enumerate() {
        let mut content = String::from("BT\n/F1 9 Tf\n40 800 Td\n");
        for (i, line) in rows.iter().enumerate() {
            if i > 0 {
                content.push_str("0 -15 Td\n")
            }
            let clean: String = line
                .chars()
                .map(|c| if c.is_ascii() { c } else { '?' })
                .collect();
            let safe = clean
                .replace('\\', "\\\\")
                .replace('(', "\\(")
                .replace(')', "\\)");
            content.push_str(&format!("({safe}) Tj\n"));
        }
        content.push_str("ET");
        let page_id = 4 + page_idx * 2;
        let content_id = page_id + 1;
        objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"));
        objs.push(format!(
            "<< /Length {} >>\nstream\n{}\nendstream",
            content.len(),
            content
        ));
    }
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0usize];
    for (i, obj) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", i + 1, obj).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for off in offsets.iter().skip(1) {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF",
            objs.len() + 1
        )
        .as_bytes(),
    );
    pdf
}
