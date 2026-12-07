use super::rocket;
use crate::tests_integration::db_utils::drop_all_test_alarm_keys;
use rocket::http::Status;
use rocket::local::asynchronous::Client;
use rocket_db_pools::deadpool_redis::redis::{self, AsyncCommands};
use serde_json::{Value, json};
use uuid::Uuid;

#[rocket::async_test]
async fn device_notification_preferences_are_empty_when_unset() {
    let client = Client::tracked(rocket()).await.unwrap();
    let device = Uuid::new_v4();
    let response = client.get(format!("/alarms/{device}/notification-preferences")).dispatch().await;
    assert_eq!(response.status(), Status::Ok);
    assert_eq!(response.into_json::<Value>().await.unwrap(), json!([]));
}

#[rocket::async_test]
async fn device_notification_preferences_reflect_true_and_false_writes() {
    let client = Client::tracked(rocket()).await.unwrap();
    let device = Uuid::new_v4();
    let feature = Uuid::new_v4();
    for silenced in [true, false] {
        let response = client
            .put(format!("/alarms/{device}/features/{feature}/notifications"))
            .json(&json!({"notificationSilenced": silenced}))
            .dispatch()
            .await;
        assert_eq!(response.status(), Status::Ok);
        let response = client.get(format!("/alarms/{device}/notification-preferences")).dispatch().await;
        assert_eq!(response.status(), Status::Ok);
        assert_eq!(
            response.into_json::<Value>().await.unwrap(),
            json!([{"featureUuid": feature.to_string(), "notificationSilenced": silenced}])
        );
    }
    assert_eq!(client.delete(format!("/alarms/{device}/features/{feature}")).dispatch().await.status(), Status::Ok);
}

#[rocket::async_test]
async fn device_notification_preferences_are_isolated_by_device() {
    let client = Client::tracked(rocket()).await.unwrap();
    let device = Uuid::new_v4();
    let feature = Uuid::new_v4();
    let response = client
        .put(format!("/alarms/{device}/features/{feature}/notifications"))
        .json(&json!({"notificationSilenced": true}))
        .dispatch()
        .await;
    assert_eq!(response.status(), Status::Ok);

    // find notification-preferences of another device
    let another_device = Uuid::new_v4();
    let response = client.get(format!("/alarms/{}/notification-preferences", another_device)).dispatch().await;

    assert_eq!(response.status(), Status::Ok);
    assert_eq!(response.into_json::<Value>().await.unwrap(), json!([]));
    assert_eq!(client.delete(format!("/alarms/{device}/features/{feature}")).dispatch().await.status(), Status::Ok);
}

#[rocket::async_test]
async fn device_notification_preferences_require_an_explicit_boolean() {
    let client = Client::tracked(rocket()).await.unwrap();
    let device = Uuid::new_v4();
    let feature = Uuid::new_v4();
    for input in [json!({}), json!({"notificationSilenced": null})] {
        let response =
            client.put(format!("/alarms/{device}/features/{feature}/notifications")).json(&input).dispatch().await;
        assert!(!response.status().class().is_success());
    }
}

#[rocket::async_test]
async fn device_notification_preferences_report_redis_errors() {
    let client = Client::tracked(rocket()).await.unwrap();
    let device = Uuid::new_v4();
    let feature = Uuid::new_v4();
    let mut db =
        redis::Client::open("redis://localhost:6379/3").unwrap().get_multiplexed_async_connection().await.unwrap();
    let key = format!("test-alarm-settings:{device}:{feature}");
    // A string where a settings hash is expected must fail, not default to enabled.
    db.set::<_, _, ()>(&key, "wrong-type").await.unwrap();
    let response = client.get(format!("/alarms/{device}/notification-preferences")).dispatch().await;
    assert_eq!(response.status(), Status::InternalServerError);
    db.del::<_, ()>(&key).await.unwrap();
}

#[rocket::async_test]
async fn delete_feature_alarms_removes_events_preferences_and_expired_index_entries() {
    let client = Client::tracked(rocket()).await.unwrap();
    let mut db =
        redis::Client::open("redis://localhost:6379/3").unwrap().get_multiplexed_async_connection().await.unwrap();
    drop_all_test_alarm_keys(&db).await;
    let device = Uuid::new_v4();
    let feature = Uuid::new_v4();
    let settings = format!("test-alarm-settings:{device}:{feature}");
    db.hset::<_, _, _, ()>(&settings, "notificationSilenced", "true").await.unwrap();
    let mut removed = Vec::new();
    for i in 0..150 {
        let alarm_type = if i % 2 == 0 { "motion" } else { "level" };
        let key = format!("test-alarm:{device}:feature:{feature}:type:{alarm_type}:nonce:{i}");
        // Include a pending entry whose event hash has already expired.
        if i != 0 {
            db.hset::<_, _, _, ()>(&key, "deviceUuid", device.to_string()).await.unwrap();
        }
        db.zadd::<_, _, _, ()>("test-alarms:pending", &key, i).await.unwrap();
        removed.push(key);
    }
    let response = client.delete(format!("/alarms/{device}/features/{feature}")).dispatch().await;
    assert_eq!(response.status(), Status::Ok);
    assert_eq!(response.into_json::<Value>().await.unwrap(), json!({}));
    removed.push(settings);
    for key in removed {
        assert!(!db.exists::<_, bool>(key).await.unwrap());
    }
    assert_eq!(db.zcard::<_, usize>("test-alarms:pending").await.unwrap(), 0);
    drop_all_test_alarm_keys(&db).await;
}

#[rocket::async_test]
async fn delete_feature_alarms_preserves_other_devices_and_features() {
    let client = Client::tracked(rocket()).await.unwrap();
    let mut db =
        redis::Client::open("redis://localhost:6379/3").unwrap().get_multiplexed_async_connection().await.unwrap();
    drop_all_test_alarm_keys(&db).await;
    let device = Uuid::new_v4();
    let feature = Uuid::new_v4();
    let mut preserved = Vec::new();
    for (other_device, other_feature) in [(device, Uuid::new_v4()), (Uuid::new_v4(), feature)] {
        let key = format!("test-alarm:{other_device}:feature:{other_feature}:type:level:nonce:keep");
        let setting = format!("test-alarm-settings:{other_device}:{other_feature}");
        db.hset::<_, _, _, ()>(&key, "deviceUuid", other_device.to_string()).await.unwrap();
        db.hset::<_, _, _, ()>(&setting, "notificationSilenced", "true").await.unwrap();
        db.zadd::<_, _, _, ()>("test-alarms:pending", &key, 1).await.unwrap();
        preserved.extend([key, setting]);
    }
    let response = client.delete(format!("/alarms/{device}/features/{feature}")).dispatch().await;
    assert_eq!(response.status(), Status::Ok);
    assert_eq!(db.zcard::<_, usize>("test-alarms:pending").await.unwrap(), 2);
    for key in preserved {
        assert!(db.exists::<_, bool>(key).await.unwrap());
    }
    drop_all_test_alarm_keys(&db).await;
}

#[rocket::async_test]
async fn delete_feature_alarms_is_repeatable() {
    let client = Client::tracked(rocket()).await.unwrap();
    let device = Uuid::new_v4();
    let feature = Uuid::new_v4();
    let response = client
        .put(format!("/alarms/{device}/features/{feature}/notifications"))
        .json(&json!({"notificationSilenced": true}))
        .dispatch()
        .await;
    assert_eq!(response.status(), Status::Ok);
    for _ in 0..2 {
        let response = client.delete(format!("/alarms/{device}/features/{feature}")).dispatch().await;
        assert_eq!(response.status(), Status::Ok);
        assert_eq!(response.into_json::<Value>().await.unwrap(), json!({}));
    }
}

#[rocket::async_test]
async fn delete_feature_alarms_returns_database_error_and_can_be_retried() {
    let client = Client::tracked(rocket()).await.unwrap();
    let mut db =
        redis::Client::open("redis://localhost:6379/3").unwrap().get_multiplexed_async_connection().await.unwrap();
    drop_all_test_alarm_keys(&db).await;
    let device = Uuid::new_v4();
    let feature = Uuid::new_v4();
    let settings = format!("test-alarm-settings:{device}:{feature}");
    db.hset::<_, _, _, ()>(&settings, "notificationSilenced", "true").await.unwrap();
    db.set::<_, _, ()>("test-alarms:pending", "invalid sorted set").await.unwrap();
    let url = format!("/alarms/{device}/features/{feature}");
    let response = client.delete(&url).dispatch().await;
    assert_eq!(response.status(), Status::InternalServerError);
    assert_eq!(response.into_json::<Value>().await.unwrap(), json!({"message": "Database error", "code": 500}));
    assert!(db.exists::<_, bool>(&settings).await.unwrap());
    db.del::<_, ()>("test-alarms:pending").await.unwrap();
    assert_eq!(client.delete(&url).dispatch().await.status(), Status::Ok);
    assert!(!db.exists::<_, bool>(&settings).await.unwrap());
}

#[rocket::async_test]
async fn delete_feature_alarms_rejects_invalid_uuid_paths() {
    let client = Client::tracked(rocket()).await.unwrap();
    let uuid = Uuid::new_v4();
    for url in [format!("/alarms/invalid/features/{uuid}"), format!("/alarms/{uuid}/features/invalid")] {
        assert_eq!(client.delete(url).dispatch().await.status(), Status::UnprocessableEntity);
    }
}

#[rocket::async_test]
async fn device_notification_preferences_are_isolated_by_feature() {
    let client = Client::tracked(rocket()).await.unwrap();
    let device = Uuid::new_v4();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    for (feature, silenced) in [(first, true), (second, false)] {
        let response = client
            .put(format!("/alarms/{device}/features/{feature}/notifications"))
            .json(&json!({"notificationSilenced": silenced}))
            .dispatch()
            .await;
        assert_eq!(response.status(), Status::Ok);
    }
    let response = client.get(format!("/alarms/{device}/notification-preferences")).dispatch().await;
    assert_eq!(response.status(), Status::Ok);
    let preferences = response.into_json::<Vec<Value>>().await.unwrap();
    assert_eq!(preferences.len(), 2);
    assert!(preferences.contains(&json!({"featureUuid": first.to_string(), "notificationSilenced": true})));
    assert!(preferences.contains(&json!({"featureUuid": second.to_string(), "notificationSilenced": false})));
    for feature in [first, second] {
        assert_eq!(client.delete(format!("/alarms/{device}/features/{feature}")).dispatch().await.status(), Status::Ok);
    }
}
