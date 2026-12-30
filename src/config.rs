use std::env;

#[derive(Clone, Debug)]
pub struct Config {
    pub app_host: String,
    pub app_port: u16,
    pub database_url: String,
    pub redis_url: String,
    pub jwt_secret: String,
    pub jwt_access_ttl_seconds: i64,
    pub jwt_refresh_ttl_seconds: i64,
    pub stun_urls: Vec<String>,
    pub turn_urls: Vec<String>,
    pub turn_shared_secret: String,
    pub turn_ttl_seconds: u64,
    pub livekit_url: String,
    pub livekit_api_key: String,
    pub livekit_api_secret: String,
    pub media_storage_dir: String,
    pub max_media_bytes: usize,
    pub avatar_storage_dir: String,
    pub public_base_url: String,
    pub fcm_project_id: Option<String>,
    pub fcm_service_account_path: Option<String>,
    pub admin_api_key: String,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let app_host = env::var("APP_HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
        let app_port = env::var("APP_PORT")
            .unwrap_or_else(|_| "8080".to_string())
            .parse::<u16>()
            .map_err(|e| format!("Invalid APP_PORT: {e}"))?;
        let database_url =
            env::var("DATABASE_URL").map_err(|_| "DATABASE_URL must be set".to_string())?;
        let redis_url =
            env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379".to_string());
        let jwt_secret =
            env::var("JWT_SECRET").map_err(|_| "JWT_SECRET must be set".to_string())?;
        let jwt_access_ttl_seconds = env::var("JWT_ACCESS_TTL_SECONDS")
            .unwrap_or_else(|_| "900".to_string())
            .parse::<i64>()
            .map_err(|e| format!("Invalid JWT_ACCESS_TTL_SECONDS: {e}"))?;
        let jwt_refresh_ttl_seconds = env::var("JWT_REFRESH_TTL_SECONDS")
            .unwrap_or_else(|_| "2592000".to_string())
            .parse::<i64>()
            .map_err(|e| format!("Invalid JWT_REFRESH_TTL_SECONDS: {e}"))?;

        let stun_urls = split_csv(&env::var("STUN_URLS").unwrap_or_else(|_| "stun:stun.l.google.com:19302".to_string()));
        let turn_urls = split_csv(&env::var("TURN_URLS").unwrap_or_default());
        let turn_shared_secret = env::var("TURN_SHARED_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "TURN_SHARED_SECRET must be set and non-empty".to_string())?;
        let turn_ttl_seconds = env::var("TURN_TTL_SECONDS")
            .unwrap_or_else(|_| "43200".to_string())
            .parse::<u64>()
            .map_err(|e| format!("Invalid TURN_TTL_SECONDS: {e}"))?;

        let livekit_url =
            env::var("LIVEKIT_URL").unwrap_or_else(|_| "ws://localhost:7880".to_string());
        let livekit_api_key = env::var("LIVEKIT_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "LIVEKIT_API_KEY must be set and non-empty".to_string())?;
        let livekit_api_secret = env::var("LIVEKIT_API_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "LIVEKIT_API_SECRET must be set and non-empty".to_string())?;

        let media_storage_dir = env::var("MEDIA_STORAGE_DIR")
            .unwrap_or_else(|_| "/var/www/piccio/storage/media".to_string());
        let max_media_bytes = env::var("MAX_MEDIA_BYTES")
            .unwrap_or_else(|_| "26214400".to_string())
            .parse::<usize>()
            .map_err(|e| format!("Invalid MAX_MEDIA_BYTES: {e}"))?;
        let avatar_storage_dir = env::var("AVATAR_STORAGE_DIR")
            .unwrap_or_else(|_| "/var/www/piccio/storage/avatars".to_string());
        let public_base_url = env::var("PUBLIC_BASE_URL")
            .unwrap_or_else(|_| "https://piccio.muhammadrehan-dev.me".to_string())
            .trim_end_matches('/')
            .to_string();

        let fcm_project_id = env::var("FCM_PROJECT_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let fcm_service_account_path = env::var("FCM_SERVICE_ACCOUNT_PATH")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let admin_api_key = env::var("ADMIN_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "ADMIN_API_KEY must be set and non-empty".to_string())?;

        Ok(Self {
            app_host,
            app_port,
            database_url,
            redis_url,
            jwt_secret,
            jwt_access_ttl_seconds,
            jwt_refresh_ttl_seconds,
            stun_urls,
            turn_urls,
            turn_shared_secret,
            turn_ttl_seconds,
            livekit_url,
            livekit_api_key,
            livekit_api_secret,
            media_storage_dir,
            max_media_bytes,
            avatar_storage_dir,
            public_base_url,
            fcm_project_id,
            fcm_service_account_path,
            admin_api_key,
        })
    }
}

fn split_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}
