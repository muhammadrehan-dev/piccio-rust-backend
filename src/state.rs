use std::sync::Arc;

use deadpool_redis::Pool as RedisPool;
use sqlx::PgPool;

use crate::{
    config::Config, services::push_service::PushService, ws::registry::ConnectionRegistry,
};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: PgPool,
    pub redis: RedisPool,
    pub ws_registry: Arc<ConnectionRegistry>,
    pub push_service: Arc<PushService>,
}

impl AppState {
    pub fn new(config: Config, db: PgPool, redis: RedisPool) -> Self {
        let push_service = Arc::new(PushService::from_config(&config));
        Self {
            config: Arc::new(config),
            db,
            redis,
            ws_registry: Arc::new(ConnectionRegistry::new()),
            push_service,
        }
    }
}
