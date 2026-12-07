-- Demo credentials for local testing only: password = Dummy1234
-- Run after migrations 0001, 0002, and 0003. Safe to rerun; demo rows are inserted only once.
START TRANSACTION;

-- Create a root admin only when this database does not already have one.
INSERT INTO users (username, password_hash, role, is_root_admin, is_active)
SELECT
    'demo.root',
    '$argon2id$v=19$m=19456,t=2,p=1$wJNngoYolh28+HGSV6C2zQ$hH58mOJ0fRILTux3qxtYK+mH/m/cKSf5b+UNwASOd3U',
    'admin', TRUE, TRUE
WHERE NOT EXISTS (SELECT 1 FROM users WHERE is_root_admin = TRUE)
  AND NOT EXISTS (SELECT 1 FROM users WHERE username = 'demo.root');

INSERT IGNORE INTO users (username, password_hash, role, is_root_admin, is_active) VALUES
('demo.admin', '$argon2id$v=19$m=19456,t=2,p=1$wJNngoYolh28+HGSV6C2zQ$hH58mOJ0fRILTux3qxtYK+mH/m/cKSf5b+UNwASOd3U', 'admin', FALSE, TRUE),
('demo.kepsek', '$argon2id$v=19$m=19456,t=2,p=1$wJNngoYolh28+HGSV6C2zQ$hH58mOJ0fRILTux3qxtYK+mH/m/cKSf5b+UNwASOd3U', 'kepala_sekolah', FALSE, TRUE),
('demo.siswa01', '$argon2id$v=19$m=19456,t=2,p=1$wJNngoYolh28+HGSV6C2zQ$hH58mOJ0fRILTux3qxtYK+mH/m/cKSf5b+UNwASOd3U', 'siswa', FALSE, TRUE),
('demo.siswa02', '$argon2id$v=19$m=19456,t=2,p=1$wJNngoYolh28+HGSV6C2zQ$hH58mOJ0fRILTux3qxtYK+mH/m/cKSf5b+UNwASOd3U', 'siswa', FALSE, TRUE),
('demo.siswa03', '$argon2id$v=19$m=19456,t=2,p=1$wJNngoYolh28+HGSV6C2zQ$hH58mOJ0fRILTux3qxtYK+mH/m/cKSf5b+UNwASOd3U', 'siswa', FALSE, TRUE);

UPDATE users SET full_name = 'Administrator Utama', position = 'Operator Keuangan' WHERE username = 'demo.root' AND full_name IS NULL;
UPDATE users SET full_name = 'Siti Rahmawati, S.E.', position = 'Bendahara Sekolah', nip = '198405122010012014' WHERE username = 'demo.admin' AND full_name IS NULL;
UPDATE users SET full_name = 'Drs. H. Supriyadi, M.Pd.', position = 'Kepala Sekolah', nip = '196805121995121001' WHERE username = 'demo.kepsek' AND full_name IS NULL;

INSERT IGNORE INTO students (user_id, nisn, name, class, major)
SELECT user_id, '0000000001', 'Siswa Demo Satu', 'X-A', 'Rekayasa Perangkat Lunak' FROM users WHERE username = 'demo.siswa01';
INSERT IGNORE INTO students (user_id, nisn, name, class, major)
SELECT user_id, '0000000002', 'Siswa Demo Dua', 'X-A', 'Teknik Komputer & Jaringan' FROM users WHERE username = 'demo.siswa02';
INSERT IGNORE INTO students (user_id, nisn, name, class, major)
SELECT user_id, '0000000003', 'Siswa Demo Tiga', 'X-B', 'Akuntansi & Keuangan Lembaga' FROM users WHERE username = 'demo.siswa03';

UPDATE students SET major = 'Rekayasa Perangkat Lunak' WHERE nisn = '0000000001' AND major = '';
UPDATE students SET major = 'Teknik Komputer & Jaringan' WHERE nisn = '0000000002' AND major = '';
UPDATE students SET major = 'Akuntansi & Keuangan Lembaga' WHERE nisn = '0000000003' AND major = '';

-- Example SPP bills for May 2026: paid, installment, and overdue.
INSERT IGNORE INTO bills (student_id, bill_type, period, amount, due_date)
SELECT student_id, 'SPP', '2026-05', 500000, '2026-05-10'
FROM students WHERE nisn IN ('0000000001', '0000000002', '0000000003');

INSERT INTO payments (receipt_code, bill_id, amount, payment_date, status, note, created_by)
SELECT 'DEMO-SPP-PAID-202605', b.bill_id, 500000, '2026-05-05 09:00:00', 'verified', 'Seed data: lunas', u.user_id
FROM bills b
JOIN students s ON s.student_id = b.student_id AND s.nisn = '0000000001'
JOIN users u ON u.username = 'demo.admin'
WHERE b.bill_type = 'SPP' AND b.period = '2026-05'
  AND NOT EXISTS (SELECT 1 FROM payments WHERE receipt_code = 'DEMO-SPP-PAID-202605');

INSERT INTO payments (receipt_code, bill_id, amount, payment_date, status, note, created_by)
SELECT 'DEMO-SPP-PART-202605', b.bill_id, 300000, '2026-05-12 10:30:00', 'verified', 'Seed data: cicilan', u.user_id
FROM bills b
JOIN students s ON s.student_id = b.student_id AND s.nisn = '0000000002'
JOIN users u ON u.username = 'demo.admin'
WHERE b.bill_type = 'SPP' AND b.period = '2026-05'
  AND NOT EXISTS (SELECT 1 FROM payments WHERE receipt_code = 'DEMO-SPP-PART-202605');

-- Mirror verified payments into the cash ledger, as the payment endpoint does.
INSERT IGNORE INTO transactions (code, user_id, category_id, description, amount, type, transaction_date, source_type, source_id)
SELECT p.receipt_code, p.created_by, c.category_id, CONCAT('Pembayaran demo ', p.receipt_code), p.amount, 'income', p.payment_date, 'payment', p.payment_id
FROM payments p
JOIN categories c ON c.category_name = 'Pembayaran SPP'
WHERE p.receipt_code IN ('DEMO-SPP-PAID-202605', 'DEMO-SPP-PART-202605');

-- Approved budget with a partial expense, plus a pending budget for approval tests.
INSERT INTO budgets (user_id, unit_name, activity_name, period, proposed_amount, status)
SELECT u.user_id, 'Sarana', 'Perawatan ruang kelas (demo)', '2026-05', 1000000, 'approved'
FROM users u
WHERE u.username = 'demo.admin'
  AND NOT EXISTS (SELECT 1 FROM budgets WHERE activity_name = 'Perawatan ruang kelas (demo)' AND period = '2026-05');

INSERT INTO budgets (user_id, unit_name, activity_name, period, proposed_amount, status)
SELECT u.user_id, 'Laboratorium', 'Pengadaan proyektor (demo)', '2026-05', 2000000, 'pending'
FROM users u
WHERE u.username = 'demo.admin'
  AND NOT EXISTS (SELECT 1 FROM budgets WHERE activity_name = 'Pengadaan proyektor (demo)' AND period = '2026-05');

INSERT INTO budget_details (budget_id, description, allocated_amount)
SELECT b.budget_id, 'Pengecatan kelas', 600000
FROM budgets b
WHERE b.activity_name = 'Perawatan ruang kelas (demo)' AND b.period = '2026-05'
  AND NOT EXISTS (SELECT 1 FROM budget_details d WHERE d.budget_id = b.budget_id AND d.description = 'Pengecatan kelas');
INSERT INTO budget_details (budget_id, description, allocated_amount)
SELECT b.budget_id, 'Perbaikan meja', 400000
FROM budgets b
WHERE b.activity_name = 'Perawatan ruang kelas (demo)' AND b.period = '2026-05'
  AND NOT EXISTS (SELECT 1 FROM budget_details d WHERE d.budget_id = b.budget_id AND d.description = 'Perbaikan meja');

INSERT INTO budget_details (budget_id, description, allocated_amount)
SELECT b.budget_id, 'Proyektor kelas', 2000000
FROM budgets b
WHERE b.activity_name = 'Pengadaan proyektor (demo)' AND b.period = '2026-05'
  AND NOT EXISTS (SELECT 1 FROM budget_details d WHERE d.budget_id = b.budget_id AND d.description = 'Proyektor kelas');

INSERT INTO approvals (user_id, budget_id, decision, notes)
SELECT u.user_id, b.budget_id, 'approved', 'Seed data untuk pengujian'
FROM users u
JOIN budgets b ON b.activity_name = 'Perawatan ruang kelas (demo)' AND b.period = '2026-05'
WHERE u.username = 'demo.kepsek'
  AND NOT EXISTS (SELECT 1 FROM approvals a WHERE a.budget_id = b.budget_id);

INSERT INTO expenses (detail_id, amount, description, expense_date, created_by)
SELECT d.detail_id, 100000, 'Pembelian cat (demo)', '2026-05-15 13:00:00', u.user_id
FROM budget_details d
JOIN budgets b ON b.budget_id = d.budget_id AND b.activity_name = 'Perawatan ruang kelas (demo)' AND b.period = '2026-05'
JOIN users u ON u.username = 'demo.admin'
WHERE d.description = 'Pengecatan kelas'
  AND NOT EXISTS (SELECT 1 FROM expenses e WHERE e.detail_id = d.detail_id AND e.description = 'Pembelian cat (demo)');

INSERT IGNORE INTO transactions (code, user_id, category_id, description, amount, type, transaction_date, source_type, source_id)
SELECT CONCAT('DEMO-EXP-', e.expense_id), e.created_by, c.category_id, e.description, e.amount, 'expense', e.expense_date, 'expense', e.expense_id
FROM expenses e
JOIN budget_details d ON d.detail_id = e.detail_id
JOIN budgets b ON b.budget_id = d.budget_id AND b.activity_name = 'Perawatan ruang kelas (demo)' AND b.period = '2026-05'
JOIN categories c ON c.category_name = 'Pengeluaran Anggaran'
WHERE e.description = 'Pembelian cat (demo)';

-- One ordinary cash income with proof metadata for cashbook UI testing.
INSERT IGNORE INTO transactions (code, user_id, category_id, description, proof_url, amount, type, transaction_date)
SELECT 'DEMO-CASH-IN-001', u.user_id, c.category_id, 'Donasi kegiatan sekolah (demo)', 'https://example.test/bukti-donasi.pdf', 50000, 'income', '2026-05-20 08:00:00'
FROM users u
JOIN categories c ON c.category_name = 'Pemasukan Lain'
WHERE u.username = 'demo.admin';

INSERT INTO audit_logs (user_id, actor_username, actor_role, action, entity_type, entity_id, details, after_data)
SELECT u.user_id, u.username, u.role, 'seed.demo_data', 'seed', 1,
       JSON_OBJECT('description', 'Fixture demo untuk pengetesan lokal'),
       JSON_OBJECT('users', 5, 'students', 3, 'period', '2026-05')
FROM users u
WHERE u.username = 'demo.admin'
  AND NOT EXISTS (SELECT 1 FROM audit_logs WHERE action = 'seed.demo_data' AND entity_type = 'seed');

-- Keep the cached balance aligned with the ledger after these idempotent inserts.
UPDATE cash_accounts
SET current_balance = (
    SELECT COALESCE(SUM(CASE WHEN type = 'income' THEN amount ELSE -amount END), 0)
    FROM transactions
)
WHERE account_id = 1;

COMMIT;
