use std::env;
use std::sync::OnceLock;

use futures::StreamExt;
use rocket_db_pools::deadpool_redis::redis::{self, AsyncCommands, aio::MultiplexedConnection};
use subtle::ConstantTimeEq;
use tracing::error;

use crate::errors::db_error::DbError;

static IS_TESTING: OnceLock<bool> = OnceLock::new();

pub async fn get_notification_preferences(
    db: &mut MultiplexedConnection,
    device_uuid: &str,
) -> Result<Vec<(String, bool)>, DbError> {
    let prefix = if is_testing() { "test-alarm-settings" } else { "alarm-settings" };
    let key_prefix = format!("{prefix}:{device_uuid}:");
    let keys: Vec<String> =
        db.scan_match(format!("{key_prefix}*")).await.map_err(|_| DbError::DbScanError)?.collect().await;
    let mut preferences = Vec::with_capacity(keys.len());
    for key in keys {
        let value: Option<String> = db.hget(&key, "notificationSilenced").await.map_err(|_| DbError::DbScanError)?;
        let Some(value) = value else { continue };
        let silenced = match value.as_str() {
            "true" => true,
            "false" => false,
            _ => return Err(DbError::DbScanError),
        };
        let feature_uuid = key.strip_prefix(&key_prefix).ok_or(DbError::DbScanError)?;
        uuid::Uuid::parse_str(feature_uuid).map_err(|_| DbError::DbScanError)?;
        preferences.push((feature_uuid.to_string(), silenced));
    }
    Ok(preferences)
}

fn is_testing() -> bool {
    *IS_TESTING.get_or_init(|| env::var("ENV").ok().as_deref() == Some("testing"))
}

pub async fn update_notification_silenced(
    db: &mut MultiplexedConnection,
    device_uuid: &str,
    feature_uuid: &str,
    notification_silenced: bool,
) -> Result<(), DbError> {
    let prefix = if is_testing() { "test-alarm-settings" } else { "alarm-settings" };
    let key = format!("{prefix}:{device_uuid}:{feature_uuid}");
    let value = if notification_silenced { "true" } else { "false" };
    db.hset::<_, _, _, ()>(&key, "notificationSilenced", value).await.map_err(|e| {
        error!(target: "app", "update_notification_silenced - Failed to update alarm setting {}: {}", key, e);
        DbError::DbScanError
    })
}

pub async fn update_pending_alarm_api_token(
    db: &mut MultiplexedConnection,
    old_api_token: &str,
    new_api_token: &str,
) -> Result<(), DbError> {
    if old_api_token == new_api_token {
        return Ok(());
    }

    let pattern = if is_testing() { "test-alarm:*" } else { "alarm:*" };
    let keys: Vec<String> = db
        .scan_match::<&str, String>(pattern)
        .await
        .map_err(|e| {
            error!(target: "app", "update_pending_alarm_api_token - Failed to scan alarm events: {}", e);
            DbError::DbScanError
        })?
        .collect()
        .await;

    for key in keys {
        let api_token: Option<String> = db.hget(&key, "apiToken").await.map_err(|e| {
            error!(target: "app", "update_pending_alarm_api_token - Failed to read {}: {}", key, e);
            DbError::DbScanError
        })?;
        // match tokens using in-memory constant-time comparison for security reasons
        let tokens_match: bool =
            api_token.as_deref().map(|token| token.as_bytes().ct_eq(old_api_token.as_bytes()).into()).unwrap_or(false);
        if tokens_match {
            db.hset::<_, _, _, ()>(&key, "apiToken", new_api_token).await.map_err(|e| {
                error!(target: "app", "update_pending_alarm_api_token - Failed to update {}: {}", key, e);
                DbError::DbScanError
            })?;
        }
    }
    Ok(())
}

/// Delete pending events/index entries and notification preferences for one feature.
pub async fn delete_alarm_state(
    db: &mut MultiplexedConnection,
    device_uuid: &str,
    feature_uuid: &str,
) -> redis::RedisResult<()> {
    let testing = is_testing();
    let prefix = if testing { "test-alarm" } else { "alarm" };
    let pending_key = if testing { "test-alarms:pending" } else { "alarms:pending" };
    let settings_prefix = if testing { "test-alarm-settings" } else { "alarm-settings" };
    let pattern = format!("{prefix}:{device_uuid}:feature:{feature_uuid}:type:*");
    let settings_key = format!("{settings_prefix}:{device_uuid}:{feature_uuid}");

    let mut cursor = 0_u64;
    loop {
        let (next_cursor, entries): (u64, Vec<(String, f64)>) = redis::cmd("ZSCAN")
            .arg(pending_key)
            .arg(cursor)
            .arg("MATCH")
            .arg(&pattern)
            .arg("COUNT")
            .arg(100)
            .query_async(db)
            .await?;

        if !entries.is_empty() {
            let ids: Vec<String> = entries.into_iter().map(|(id, _)| id).collect();
            redis::pipe()
                .atomic()
                .cmd("ZREM")
                .arg(pending_key)
                .arg(&ids)
                .ignore()
                .cmd("DEL")
                .arg(&ids)
                .ignore()
                .query_async::<_, ()>(db)
                .await?;
        }
        cursor = next_cursor;
        if cursor == 0 {
            break;
        }
    }

    // Match online deletion: already absent is success; an existing key must be removed.
    let exists: bool = db.exists(&settings_key).await?;
    if exists {
        let removed: u64 = db.del(&settings_key).await?;
        if removed != 1 {
            return Err(redis::RedisError::from((redis::ErrorKind::ResponseError, "Cannot delete alarm settings")));
        }
    }
    Ok(())
}
