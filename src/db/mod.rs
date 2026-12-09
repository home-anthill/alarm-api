pub mod alarm;
pub mod notification;
pub mod online;

use futures::TryStreamExt;
use rocket_db_pools::Database;
use rocket_db_pools::deadpool_redis::Pool;
use rocket_db_pools::deadpool_redis::redis::{AsyncCommands, RedisResult, aio::MultiplexedConnection};

async fn scan_keys(db: &mut MultiplexedConnection, pattern: &str) -> RedisResult<Vec<String>> {
    db.scan_match(pattern).await?.try_collect().await
}

#[derive(Database)]
#[database("online_redis_pool")]
pub struct OnlineRedisPool(Pool);

#[derive(Database)]
#[database("notifications_redis_pool")]
pub struct NotificationsRedisPool(Pool);

#[derive(Database)]
#[database("alarms_redis_pool")]
pub struct AlarmsRedisPool(Pool);
