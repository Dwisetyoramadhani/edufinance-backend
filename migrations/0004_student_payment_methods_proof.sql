-- Student payment methods (QRIS & school bank account), payment proof uploads, and admin verification metadata.
ALTER TABLE payments
    ADD COLUMN payment_method ENUM('cash','qris','bank_transfer') NOT NULL DEFAULT 'cash' AFTER amount,
    ADD COLUMN proof_url VARCHAR(1000) NULL AFTER note,
    ADD COLUMN proof_file_path VARCHAR(500) NULL AFTER proof_url,
    ADD COLUMN proof_mime_type VARCHAR(100) NULL AFTER proof_file_path,
    ADD COLUMN verified_by BIGINT UNSIGNED NULL AFTER created_by,
    ADD COLUMN verified_at DATETIME NULL AFTER verified_by,
    ADD CONSTRAINT fk_payments_verified_by FOREIGN KEY (verified_by) REFERENCES users(user_id),
    ADD INDEX idx_payments_status_date (status, payment_date);

CREATE TABLE payment_channels (
    channel_id TINYINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    method ENUM('qris','bank_transfer') NOT NULL UNIQUE,
    label VARCHAR(120) NOT NULL,
    bank_name VARCHAR(100) NULL,
    account_number VARCHAR(60) NULL,
    account_holder VARCHAR(150) NULL,
    qris_image_url VARCHAR(1000) NULL,
    instructions VARCHAR(500) NULL,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP
) ENGINE=InnoDB;

INSERT IGNORE INTO payment_channels (
    method, label, bank_name, account_number, account_holder, qris_image_url, instructions, is_active
) VALUES
(
    'qris',
    'QRIS Sekolah',
    NULL,
    NULL,
    'SMKN 4 Bojonegoro',
    '/images/qris-sekolah.png',
    'Scan kode QRIS sekolah menggunakan aplikasi mobile banking atau e-wallet, lalu unggah bukti pembayaran untuk diverifikasi admin.',
    TRUE
),
(
    'bank_transfer',
    'Transfer Rekening Sekolah',
    'Bank Jatim',
    '004123456789',
    'Bendahara SMKN 4 Bojonegoro',
    NULL,
    'Transfer sesuai nominal tagihan ke rekening resmi sekolah, lalu unggah foto/PDF bukti transfer untuk diverifikasi admin.',
    TRUE
);
