-- Students authenticate by NISN; staff authenticate by username.
ALTER TABLE students CHANGE COLUMN nis nisn VARCHAR(30) NOT NULL;

ALTER TABLE users
    ADD COLUMN is_root_admin BOOLEAN NOT NULL DEFAULT FALSE AFTER role,
    ADD COLUMN is_active BOOLEAN NOT NULL DEFAULT TRUE AFTER is_root_admin,
    ADD COLUMN root_admin_slot TINYINT
        GENERATED ALWAYS AS (CASE WHEN is_root_admin THEN 1 ELSE NULL END) STORED,
    ADD UNIQUE KEY uq_users_single_root_admin (root_admin_slot),
    ADD CONSTRAINT chk_root_admin_role CHECK (is_root_admin = FALSE OR role = 'admin');

ALTER TABLE audit_logs
    ADD COLUMN actor_username VARCHAR(100) NULL AFTER user_id,
    ADD COLUMN actor_role ENUM('kepala_sekolah','admin','siswa') NULL AFTER actor_username,
    ADD COLUMN before_data JSON NULL AFTER details,
    ADD COLUMN after_data JSON NULL AFTER before_data;

-- Choose the existing trusted admin account as the initial root admin:
-- UPDATE users SET is_root_admin = TRUE WHERE username = 'your-admin-username';
