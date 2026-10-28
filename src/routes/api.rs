use rocket::http::Status;
use rocket::serde::json::{Json, json};
use rocket_db_pools::Connection;
use tracing::{error, info};
use uuid::Uuid;

use crate::db::alarm::{
    delete_alarm_state, get_notification_preferences, update_notification_silenced, update_pending_alarm_api_token,
};
use crate::db::notification::update_notification_api_token;
use crate::db::online::{update_fcm_token_by_api_token, update_online_api_token};
use crate::db::{AlarmsRedisPool, NotificationsRedisPool, OnlineRedisPool};
use crate::errors::api_error::ApiResponse;
use crate::models::inputs::{InitFCMTTokenInput, UpdateApiTokenInput, UpdateFeatureNotificationInput};

const MAX_FCM_TOKEN_LEN: usize = 512;

#[rocket::get("/alarms/<device_uuid>/notification-preferences")]
pub async fn get_device_notification_preferences(
    mut alarms_db: Connection<AlarmsRedisPool>,
    device_uuid: Uuid,
) -> ApiResponse {
    match get_notification_preferences(&mut alarms_db, &device_uuid.to_string()).await {
        Ok(preferences) => ApiResponse {
            json: json!(preferences.into_iter().map(|(feature_uuid, silenced)|
                json!({"featureUuid": feature_uuid, "notificationSilenced": silenced})).collect::<Vec<_>>()),
            code: Status::Ok.code,
        },
        Err(err) => {
            error!(target: "app", "Cannot read notification preferences: {}", err);
            error_response(Status::InternalServerError, "Database error")
        }
    }
}

fn error_response(status: Status, message: &str) -> ApiResponse {
    ApiResponse { json: json!({ "message": message, "code": status.code }), code: status.code }
}

/// init fcm token
#[rocket::post("/fcmtoken", format = "json", data = "<input>")]
pub async fn post_init_fcmtoken(
    mut online_db: Connection<OnlineRedisPool>,
    input: Json<InitFCMTTokenInput>,
) -> ApiResponse {
    info!(target: "app", "REST - POST - post_init_fcmtoken");

    let api_token = match Uuid::parse_str(&input.api_token) {
        Ok(val) => val.to_string(),
        Err(_) => return error_response(Status::BadRequest, "Invalid apiToken"),
    };
    if input.fcm_token.is_empty() || input.fcm_token.len() > MAX_FCM_TOKEN_LEN {
        return error_response(Status::BadRequest, "Invalid fcmToken");
    }

    if let Err(e) = update_fcm_token_by_api_token(&mut online_db, &api_token, &input.fcm_token).await {
        error!(target: "app", "REST - POST - post_init_fcmtoken - update failed: {}", e);
        return error_response(Status::InternalServerError, "Database error");
    }

    ApiResponse { json: json!({}), code: Status::Ok.code }
}

/// update per-feature notification silence preference
#[rocket::put("/alarms/<device_uuid>/features/<feature_uuid>/notifications", format = "json", data = "<input>")]
pub async fn put_feature_notification(
    mut alarms_db: Connection<AlarmsRedisPool>,
    device_uuid: Uuid,
    feature_uuid: Uuid,
    input: Json<UpdateFeatureNotificationInput>,
) -> ApiResponse {
    info!(target: "app", "REST - PUT - put_feature_notification");

    if let Err(e) = update_notification_silenced(
        &mut alarms_db,
        &device_uuid.to_string(),
        &feature_uuid.to_string(),
        input.notification_silenced,
    )
    .await
    {
        error!(target: "app", "REST - PUT - put_feature_notification - update failed: {}", e);
        return error_response(Status::InternalServerError, "Database error");
    }

    ApiResponse { json: json!({}), code: Status::Ok.code }
}

/// update apiToken references stored in Redis online state
#[rocket::put("/api-token", format = "json", data = "<input>")]
pub async fn put_api_token(
    mut online_db: Connection<OnlineRedisPool>,
    mut notifications_db: Connection<NotificationsRedisPool>,
    mut alarms_db: Connection<AlarmsRedisPool>,
    input: Json<UpdateApiTokenInput>,
) -> ApiResponse {
    info!(target: "app", "REST - PUT - put_api_token");

    let old_api_token = match Uuid::parse_str(&input.old_api_token) {
        Ok(val) => val.to_string(),
        Err(_) => return error_response(Status::BadRequest, "Invalid oldApiToken"),
    };
    let new_api_token = match Uuid::parse_str(&input.new_api_token) {
        Ok(val) => val.to_string(),
        Err(_) => return error_response(Status::BadRequest, "Invalid newApiToken"),
    };

    let mut device_features = Vec::with_capacity(input.device_features.len());
    for device_feature in &input.device_features {
        let device_uuid = device_feature.device_uuid.to_string();
        let feature_uuid = device_feature.feature_uuid.to_string();
        device_features.push((device_uuid, feature_uuid));
    }

    if let Err(e) = update_online_api_token(&mut online_db, &old_api_token, &new_api_token, &device_features).await {
        error!(target: "app", "REST - PUT - put_api_token - update failed: {}", e);
        return error_response(Status::InternalServerError, "Database error");
    }
    if let Err(e) = update_notification_api_token(&mut notifications_db, &old_api_token, &new_api_token).await {
        error!(target: "app", "REST - PUT - put_api_token - notification history migration failed: {}", e);
        return error_response(Status::InternalServerError, "Database error");
    }
    if let Err(e) = update_pending_alarm_api_token(&mut alarms_db, &old_api_token, &new_api_token).await {
        error!(target: "app", "REST - PUT - put_api_token - pending alarm migration failed: {}", e);
        return error_response(Status::InternalServerError, "Database error");
    }

    ApiResponse { json: json!({}), code: Status::Ok.code }
}

/// Delete per-feature alarm state before the device is removed upstream.
#[rocket::delete("/alarms/<device_uuid>/features/<feature_uuid>")]
pub async fn delete_feature_alarms(
    mut db: Connection<AlarmsRedisPool>,
    device_uuid: Uuid,
    feature_uuid: Uuid,
) -> ApiResponse {
    info!(target: "app", "REST - DELETE - delete_feature_alarms called");
    if let Err(e) = delete_alarm_state(&mut db, &device_uuid.to_string(), &feature_uuid.to_string()).await {
        error!(target: "app", "REST - DELETE - delete_feature_alarms - Redis delete failed: {}", e);
        return error_response(Status::InternalServerError, "Database error");
    }
    ApiResponse { json: json!({}), code: Status::Ok.code }
}
