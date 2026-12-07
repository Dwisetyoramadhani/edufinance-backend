use sqlx::MySqlPool;
use std::path::PathBuf;

#[derive(Clone)]
pub struct AppState {
    pub pool: MySqlPool,
    pub jwt_secret: String,
    pub upload_dir: PathBuf,
}
