-- Add student major (jurusan) column for student profiles, filtering, and reporting.
ALTER TABLE students
    ADD COLUMN major VARCHAR(100) NOT NULL DEFAULT '' AFTER class,
    ADD INDEX idx_students_major (major);
