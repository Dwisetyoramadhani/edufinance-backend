# EduFinance backend scaffold

REST API scaffold using Axum, SQLx/MySQL and serde. Run migrations `migrations/0001_init.sql`, `migrations/0002_frontend_api.sql`, then `migrations/0003_login_admin_audit.sql` against a MySQL 8 database, then configure `DATABASE_URL`, `JWT_SECRET` (a long random secret) and optionally `BIND_ADDR` before running `cargo run`.

## Menjalankan lokal

1. Pastikan MySQL 8 dan Rust/Cargo sudah terpasang. Buat database, lalu jalankan ketiga migrasi berurutan:

   ```bash
   mysql -u root -p -e "CREATE DATABASE edufinance CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;"
   mysql -u root -p edufinance < migrations/0001_init.sql
   mysql -u root -p edufinance < migrations/0002_frontend_api.sql
   mysql -u root -p edufinance < migrations/0003_login_admin_audit.sql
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

Login memakai satu field `identifier`: isi dengan NISN untuk siswa, atau username untuk admin/kepala sekolah. Contoh body: `{"identifier":"0012345678","password":"..."}`. Field `username` lama masih diterima sebagai alias untuk menjaga kompatibilitas. Password harus cocok dengan hash Argon2 di database.

Migrasi 0003 mengubah `students.nis` menjadi `nisn`, menambahkan flag admin root/status aktif, serta snapshot aktor dan data sebelum/sesudah di audit log. Setelah migrasi, tunjuk satu akun admin terpercaya sebagai root satu kali lewat database: `UPDATE users SET is_root_admin=TRUE WHERE username='username-admin' AND role='admin';`. Indeks database menolak lebih dari satu root. Root dapat melihat, membuat, mengubah, mengaktifkan, dan menonaktifkan akun admin melalui `/api/root/admins`; akun admin biasa tetap banyak dan tidak mendapat hak pengelolaan pengguna. PATCH akun menerima `username`, `password`, dan/atau `is_active`; password minimal 8 karakter. Tidak ada endpoint penghapusan akun. Login tidak dicatat sebagai audit event.

Jika belum ada akun root, buat hash password dengan `cargo run --bin make_password_hash` (program membaca password dari stdin), lalu gunakan hasil Argon2 PHC pada insert awal ke `users` dengan role `admin`, `is_root_admin=TRUE`, dan `is_active=TRUE`. Jangan simpan password plaintext di database. Audit menyimpan username dan role pelaku sebagai snapshot, plus `before_data`/`after_data`; perubahan akun dan operasi keuangan dicatat dalam transaksi yang sama.

## Data dummy untuk pengujian lokal

Setelah seluruh migrasi selesai, muat fixture demo berikut. File ini aman dijalankan ulang dan tidak menghapus data; akun root demo hanya dibuat jika database belum memiliki root admin.

```bash
mysql -u root -p edufinance < seeds/001_dummy_data.sql
```

Akun demo menggunakan password `Dummy1234`:

| Role | Identifier login |
| --- | --- |
| Admin root (hanya jika belum ada root) | `demo.root` |
| Admin | `demo.admin` |
| Kepala sekolah | `demo.kepsek` |
| Siswa | NISN `0000000001`, `0000000002`, atau `0000000003` |

Data tagihan dan transaksi menggunakan periode `2026-05`, dengan contoh tagihan lunas, cicilan, dan tunggakan; anggaran disetujui dan menunggu persetujuan; serta transaksi kas dengan bukti dummy. Gunakan data ini hanya di database lokal/testing, jangan di produksi. Untuk tes route terlindungi, login di `POST /auth/login`, lalu masukkan token hasilnya di tombol **Authorize** Swagger.

Swagger UI is served at `GET /swagger-ui/`; the generated OpenAPI JSON is at `GET /api-docs/openapi.json`. Operations are grouped by role tags: `admin`, `kepala_sekolah`, and `siswa`. Use a Bearer JWT in the UI's **Authorize** dialog for protected operations. The frontend route catalog below is the reference for detailed request/response shapes.

## Frontend API routes

Management routes require a Bearer token for `admin` or `kepala_sekolah`; write operations require `admin`, except budget approval which requires `kepala_sekolah`. Students can list and inspect only their own bills. All `/api` response amounts use decimal values.

- Dashboard: `GET /api/dashboard/summary`, `/api/dashboard/cashflow`, `/api/dashboard/budget-realization`, `/api/budgets/queue`, `/api/transactions/recent`, `/api/bills/active-arrears`, `/api/audit-logs`.
- Bills/payments: `GET /api/payments/summary`, `GET /api/bills`, `GET /api/bills/{bill_id}`, `POST /api/bills/bulk`, `POST /api/payments`, `GET /api/bills/{bill_id}/receipt`.
- Cashbook: `GET /api/cash/summary`, `GET /api/categories`, `GET|POST /api/cash/transactions`, `GET /api/cash/transactions/{transaction_id}/proof`.
- Budgets: `GET|POST /api/budgets`, `POST /api/budgets/{budget_id}/approve`, `POST /api/budgets/{budget_id}/expenses`.
- Admin management (admin root only): `GET|POST /api/root/admins`, `PATCH /api/root/admins/{user_id}`.
- Reports: `GET /api/reports/export?type=cash|payments|arrears|cashflow|budget_realization&period=YYYY-MM&format=pdf`.

Payment capture writes a verified payment, receipt code, income ledger entry, cash account balance and audit event atomically. Budget expenses similarly write both the expense record and cash ledger entry, after locking the budget detail and cash account. Cash outflows are rejected when the locked current balance is insufficient. Use all three migrations in order because the API depends on period, receipt, proof, category type, cash account, NISN, root-admin and audit snapshot columns.

Passwords in `users.password_hash` must be Argon2 PHC strings. `/auth/login` returns a one-hour Bearer JWT. Root admins can provision and manage admin accounts; student and kepala sekolah accounts still need to be provisioned separately. There is no password reset endpoint.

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
