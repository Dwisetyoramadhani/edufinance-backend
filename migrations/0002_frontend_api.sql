-- Schema extensions for the dashboard, billing, school cashbook and reports APIs.
ALTER TABLE bills
    ADD COLUMN period CHAR(7) NULL AFTER bill_type,
    ADD INDEX idx_bills_period (period);
UPDATE bills SET period = DATE_FORMAT(due_date, '%Y-%m') WHERE period IS NULL;
ALTER TABLE bills MODIFY period CHAR(7) NOT NULL;
ALTER TABLE bills ADD UNIQUE KEY uq_bill_student_type_period (student_id, bill_type, period);

ALTER TABLE payments
    ADD COLUMN receipt_code VARCHAR(40) NULL AFTER payment_id,
    ADD COLUMN note VARCHAR(255) NULL AFTER status,
    ADD UNIQUE KEY uq_payment_receipt_code (receipt_code);

ALTER TABLE categories
    ADD COLUMN type ENUM('income','expense','both') NOT NULL DEFAULT 'both';
INSERT IGNORE INTO categories(category_name, type) VALUES
    ('Pembayaran SPP','income'), ('Pengeluaran Anggaran','expense'),
    ('Pemasukan Lain','income'), ('Pengeluaran Lain','expense');

ALTER TABLE transactions
    ADD COLUMN code VARCHAR(40) NULL AFTER transaction_id,
    ADD COLUMN description VARCHAR(255) NULL AFTER category_id,
    ADD COLUMN proof_url VARCHAR(1000) NULL AFTER description,
    ADD COLUMN source_type VARCHAR(40) NULL AFTER transaction_date,
    ADD COLUMN source_id BIGINT UNSIGNED NULL AFTER source_type,
    ADD UNIQUE KEY uq_transaction_code (code),
    ADD UNIQUE KEY uq_transaction_source (source_type, source_id),
    ADD INDEX idx_transaction_type_date (type, transaction_date);

ALTER TABLE budgets
    MODIFY status ENUM('draft','pending','submitted','approved','rejected','closed') NOT NULL DEFAULT 'draft',
    ADD COLUMN period CHAR(7) NULL AFTER activity_name,
    ADD INDEX idx_budgets_period_status (period, status);
UPDATE budgets SET period = DATE_FORMAT(created_at, '%Y-%m') WHERE period IS NULL;
ALTER TABLE budgets MODIFY period CHAR(7) NOT NULL;

ALTER TABLE expenses
    ADD COLUMN description VARCHAR(255) NULL AFTER amount,
    ADD COLUMN proof_url VARCHAR(1000) NULL AFTER description;

ALTER TABLE approvals ADD COLUMN notes VARCHAR(1000) NULL AFTER decision;

CREATE TABLE cash_accounts (
    account_id TINYINT UNSIGNED NOT NULL PRIMARY KEY,
    current_balance DECIMAL(15,2) NOT NULL DEFAULT 0,
    updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP,
    CONSTRAINT chk_cash_account_id CHECK (account_id = 1)
) ENGINE=InnoDB;
INSERT INTO cash_accounts(account_id, current_balance)
SELECT 1, COALESCE(SUM(CASE WHEN type='income' THEN amount ELSE -amount END), 0) FROM transactions;
