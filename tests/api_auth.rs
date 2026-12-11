mod common;

use axum::http::{Method, StatusCode};
use common::{ADMIN, ADMIN_PIN, TestApp};
use serde_json::json;

const SETUP: &str = "/api/v1/auth/setup";
const LOGIN: &str = "/api/v1/auth/login";
const ME: &str = "/api/v1/auth/me";
const USERS: &str = "/api/v1/admin/users";

#[tokio::test]
async fn first_run_setup_creates_admin_once() {
    let app = TestApp::new().await;
    assert_eq!(app.get_json("/api/v1/health").await.1["needs_setup"], true);

    let res = app
        .post(SETUP, None, json!({"username": " Rohan ", "pin": "0420"}))
        .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.json);
    assert_eq!(res.json["user"]["username"], "Rohan");
    assert_eq!(res.json["user"]["is_admin"], true);
    assert!(res.json["expires_at"].as_i64().unwrap() > 0);

    let token = res.json["token"].as_str().unwrap();
    let me = app.get(ME, Some(token)).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.json["username"], "Rohan");
    assert_eq!(me.json["is_admin"], true);

    assert_eq!(app.get_json("/api/v1/health").await.1["needs_setup"], false);
    let again = app
        .post(SETUP, None, json!({"username": "other", "pin": "1111"}))
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(again.json["error"]["code"], "conflict");
}

#[tokio::test]
async fn setup_validates_input() {
    let app = TestApp::new().await;
    for (username, pin) in [
        ("a", "123"),
        ("a", "12345"),
        ("a", "12a4"),
        ("", "1234"),
        ("a b", "1234"),
    ] {
        let res = app
            .post(SETUP, None, json!({"username": username, "pin": pin}))
            .await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{username:?}/{pin:?}");
        assert_eq!(res.json["error"]["code"], "bad_request");
    }
    // Nothing was created.
    assert_eq!(app.get_json("/api/v1/health").await.1["needs_setup"], true);
}

#[tokio::test]
async fn malformed_json_is_a_json_error() {
    let app = TestApp::new().await;
    let res = app.post(SETUP, None, json!({"username": "a"})).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(res.json["error"]["code"], "bad_request");
}

#[tokio::test]
async fn login_success_and_failures_look_the_same() {
    let (app, _) = TestApp::with_admin().await;
    let token = app.login("ADMIN", ADMIN_PIN).await; // username is case-insensitive
    assert_eq!(app.get(ME, Some(&token)).await.json["username"], ADMIN);

    let wrong_pin = app
        .post(LOGIN, None, json!({"username": ADMIN, "pin": "9999"}))
        .await;
    let no_user = app
        .post(LOGIN, None, json!({"username": "ghost", "pin": "9999"}))
        .await;
    assert_eq!(wrong_pin.status, StatusCode::UNAUTHORIZED);
    assert_eq!(no_user.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        wrong_pin.json, no_user.json,
        "must not reveal which usernames exist"
    );
}

#[tokio::test]
async fn username_lockout_after_five_failures() {
    let (app, _) = TestApp::with_admin().await;
    for _ in 0..5 {
        let res = app
            .post(LOGIN, None, json!({"username": ADMIN, "pin": "0000"}))
            .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    }
    // Even the right PIN is refused while locked.
    let res = app
        .post(LOGIN, None, json!({"username": ADMIN, "pin": ADMIN_PIN}))
        .await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(res.json["error"]["code"], "rate_limited");
    let retry: u64 = res.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&retry), "retry-after {retry}");
}

#[tokio::test]
async fn ip_limit_blocks_spraying_across_usernames() {
    let (app, _) = TestApp::with_admin().await;
    let attacker = Some("100.64.0.9");
    for i in 0..30 {
        let body = json!({"username": format!("user{}", i % 10), "pin": "0000"});
        let res = app
            .request_from(Method::POST, LOGIN, None, Some(body), attacker)
            .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    }
    let body = json!({"username": ADMIN, "pin": ADMIN_PIN});
    let res = app
        .request_from(Method::POST, LOGIN, None, Some(body.clone()), attacker)
        .await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
    // Another device is unaffected.
    let res = app
        .request_from(Method::POST, LOGIN, None, Some(body), Some("100.64.0.10"))
        .await;
    assert_eq!(res.status, StatusCode::OK);
}

#[tokio::test]
async fn bad_tokens_are_rejected() {
    let (app, token) = TestApp::with_admin().await;
    assert_eq!(app.get(ME, None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        app.get(ME, Some("garbage")).await.status,
        StatusCode::UNAUTHORIZED
    );
    let forged = shelfd::auth::token::TokenKeys::from_secret(&[1; 32])
        .issue(1, 0)
        .token;
    assert_eq!(
        app.get(ME, Some(&forged)).await.status,
        StatusCode::UNAUTHORIZED
    );
    // The scheme is case-insensitive.
    let req = axum::http::Request::get(ME)
        .header("authorization", format!("bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let res = tower::ServiceExt::oneshot(app.router.clone(), req)
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_manages_users() {
    let (app, admin) = TestApp::with_admin().await;

    let res = app
        .post(
            USERS,
            Some(&admin),
            json!({"username": "kid", "pin": "5555"}),
        )
        .await;
    assert_eq!(res.status, StatusCode::CREATED, "{}", res.json);
    assert_eq!(res.json["is_admin"], false);
    let kid_id = res.json["id"].as_i64().unwrap();

    let dup = app
        .post(
            USERS,
            Some(&admin),
            json!({"username": "KID", "pin": "5555"}),
        )
        .await;
    assert_eq!(dup.status, StatusCode::CONFLICT);

    let list = app.get(USERS, Some(&admin)).await;
    let names: Vec<_> = list
        .json
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["username"].clone())
        .collect();
    assert_eq!(names, [json!("admin"), json!("kid")]);

    // Non-admins cannot use admin routes.
    let kid = app.login("kid", "5555").await;
    assert_eq!(
        app.get(USERS, Some(&kid)).await.status,
        StatusCode::FORBIDDEN
    );
    let res = app
        .post(USERS, Some(&kid), json!({"username": "x", "pin": "1111"}))
        .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);

    // Resetting a PIN signs the user out everywhere.
    let uri = format!("{USERS}/{kid_id}/pin");
    let res = app.put(&uri, Some(&admin), json!({"pin": "6666"})).await;
    assert_eq!(res.status, StatusCode::NO_CONTENT);
    assert_eq!(
        app.get(ME, Some(&kid)).await.status,
        StatusCode::UNAUTHORIZED
    );
    let kid = app.login("kid", "6666").await;

    // Admins cannot delete themselves; deleting others revokes their tokens.
    let me_id = app.get(ME, Some(&admin)).await.json["id"].as_i64().unwrap();
    let res = app.delete(&format!("{USERS}/{me_id}"), Some(&admin)).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    let res = app.delete(&format!("{USERS}/{kid_id}"), Some(&admin)).await;
    assert_eq!(res.status, StatusCode::NO_CONTENT);
    assert_eq!(
        app.get(ME, Some(&kid)).await.status,
        StatusCode::UNAUTHORIZED
    );
    let res = app.delete(&format!("{USERS}/{kid_id}"), Some(&admin)).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    let res = app.delete(&format!("{USERS}/abc"), Some(&admin)).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(res.json["error"]["code"], "bad_request");
}

#[tokio::test]
async fn changing_own_pin_rotates_tokens() {
    let (app, old) = TestApp::with_admin().await;
    let other_device = app.login(ADMIN, ADMIN_PIN).await;

    let res = app
        .put(
            "/api/v1/auth/pin",
            Some(&old),
            json!({"current_pin": "0000", "new_pin": "2222"}),
        )
        .await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    let res = app
        .put(
            "/api/v1/auth/pin",
            Some(&old),
            json!({"current_pin": ADMIN_PIN, "new_pin": "22"}),
        )
        .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);

    let res = app
        .put(
            "/api/v1/auth/pin",
            Some(&old),
            json!({"current_pin": ADMIN_PIN, "new_pin": "2222"}),
        )
        .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.json);
    let fresh = res.json["token"].as_str().unwrap();
    assert_eq!(app.get(ME, Some(fresh)).await.status, StatusCode::OK);
    assert_eq!(
        app.get(ME, Some(&old)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.get(ME, Some(&other_device)).await.status,
        StatusCode::UNAUTHORIZED
    );
    app.login(ADMIN, "2222").await;
}
