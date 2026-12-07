-- Add staff profile columns (full_name, position/jabatan, nip) on users table.
ALTER TABLE users
    ADD COLUMN full_name VARCHAR(150) NULL AFTER username,
    ADD COLUMN position VARCHAR(100) NULL AFTER full_name,
    ADD COLUMN nip VARCHAR(50) NULL AFTER position,
    ADD UNIQUE KEY uq_users_nip (nip),
    ADD INDEX idx_users_role_active (role, is_active),
    ADD INDEX idx_users_position (position);
