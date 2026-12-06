# EduFinance backend scaffold

REST API scaffold using Axum, SQLx/MySQL and serde. Run migrations `migrations/0001_init.sql` then `migrations/0002_frontend_api.sql` against a MySQL 8 database, then configure `DATABASE_URL`, `JWT_SECRET` (a long random secret) and optionally `BIND_ADDR` before running `cargo run`.

## Menjalankan lokal

1. Pastikan MySQL 8 dan Rust/Cargo sudah terpasang. Buat database, lalu jalankan dua migrasi berurutan:

   ```bash
   mysql -u root -p -e "CREATE DATABASE edufinance CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;"
   mysql -u root -p edufinance < migrations/0001_init.sql
   mysql -u root -p edufinance < migrations/0002_frontend_api.sql
   ```

2. Dari direktori proyek, siapkan environment dan start server:

   ```bash
   export DATABASE_URL='mysql://USER:PASSWORD@127.0.0.1:3306/edufinance'
   export JWT_SECRET="$(openssl rand -base64 48)"
   export BIND_ADDR='127.0.0.1:3000'
   cargo run
   ```

   Alternatifnya, simpan nilai tersebut di `.env` pada root proyek; `dotenvy` akan membacanya saat aplikasi mulai. Jangan commit file `.env` atau secret ke Git.

3. Cek `http://127.0.0.1:3000/health`, buka Swagger di `http://127.0.0.1:3000/swagger-ui/`, atau lihat spesifikasi di `http://127.0.0.1:3000/api-docs/openapi.json`.

Belum ada endpoint pendaftaran/pembuatan pengguna. Untuk login, database harus sudah memiliki pengguna dengan password hash Argon2 PHC yang valid dan salah satu role yang didukung. Tanpa data pengguna, server tetap bisa berjalan, tetapi endpoint terlindungi tidak bisa dipakai.

Swagger UI is served at `GET /swagger-ui/`; the generated OpenAPI JSON is at `GET /api-docs/openapi.json`. Operations are grouped by role tags: `admin`, `kepala_sekolah`, and `siswa`. Use a Bearer JWT in the UI's **Authorize** dialog for protected operations. The frontend route catalog below is the reference for detailed request/response shapes.

## Frontend API routes

Management routes require a Bearer token for `admin` or `kepala_sekolah`; write operations require `admin`, except budget approval which requires `kepala_sekolah`. Students can list and inspect only their own bills. All `/api` response amounts use decimal values.

- Dashboard: `GET /api/dashboard/summary`, `/api/dashboard/cashflow`, `/api/dashboard/budget-realization`, `/api/budgets/queue`, `/api/transactions/recent`, `/api/bills/active-arrears`, `/api/audit-logs`.
- Bills/payments: `GET /api/payments/summary`, `GET /api/bills`, `GET /api/bills/{bill_id}`, `POST /api/bills/bulk`, `POST /api/payments`, `GET /api/bills/{bill_id}/receipt`.
- Cashbook: `GET /api/cash/summary`, `GET /api/categories`, `GET|POST /api/cash/transactions`, `GET /api/cash/transactions/{transaction_id}/proof`.
- Budgets: `GET|POST /api/budgets`, `POST /api/budgets/{budget_id}/approve`, `POST /api/budgets/{budget_id}/expenses`.
- Reports: `GET /api/reports/export?type=cash|payments|arrears|cashflow|budget_realization&period=YYYY-MM&format=pdf`.

Payment capture writes a verified payment, receipt code, income ledger entry, cash account balance and audit event atomically. Budget expenses similarly write both the expense record and cash ledger entry, after locking the budget detail and cash account. Cash outflows are rejected when the locked current balance is insufficient. Use the two migrations in order because the later endpoints depend on period, receipt, proof, category type and cash account columns.

Passwords in `users.password_hash` must be Argon2 PHC strings. `/auth/login` returns a one-hour Bearer JWT. This project does not include user provisioning or password reset endpoints.

## Layout

```text
migrations/0001_init.sql
migrations/0002_frontend_api.sql
src/
  app.rs                 # router assembly, Swagger/OpenAPI and legacy endpoints
  auth.rs                # JWT claims and authenticated-user extractor / role guard
  config.rs              # environment configuration
  domain/models.rs       # core domain models and role enum
  features/
    dashboard.rs         # dashboard handlers and DTOs
    payments.rs          # bills, payments, bulk billing, receipts
    cash.rs              # cashbook and categories
    budgets.rs           # budgets, approvals and expenses
    reports.rs           # PDF report export
    mod.rs               # feature module declarations
  shared/finance.rs      # amount validation and audit-log writer
  error.rs               # HTTP error mapping
  state.rs               # shared SQLx pool and JWT key
  main.rs                # process entry point
```

## Implemented routes

- `POST /auth/login`
- `POST /bills/{bill_id}/payments` — siswa may pay only their own bill; admin may record on behalf. Payments start as `pending`, and pending plus verified payments reserve bill balance.
- `POST /budgets` — admin submits a budget and its allocation details atomically.
- `POST /budgets/{budget_id}/decision` — kepala_sekolah approves or rejects a submitted budget.

Financial records are append-oriented: this scaffold exposes no delete operation for payments, approvals, expenses or audit records. Add reversals/corrections as new, linked records if the product needs them. Audit writes share the business transaction, so failed business operations do not leave success audit entries.

## Production follow-up

Add user provisioning, payment verification/rejection workflow, request rate limiting, key rotation, and database-managed migration tooling before deployment. The submitted budget validates allocations do not exceed the proposed amount. Monetary values use `DECIMAL(15,2)` and `rust_decimal::Decimal`.
