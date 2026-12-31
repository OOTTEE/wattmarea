//! Tests against a real PostgreSQL, with Shelly and Telegram simulated.
//! They need DATABASE_URL; sqlx creates a temporary database per test.

use std::sync::LazyLock;

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use chrono::{DateTime, NaiveDate, TimeDelta, TimeZone, Utc};
use http_body_util::BodyExt;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;
use wattmarea::{
    AppState, api, assistant,
    bill::{self, Contract},
    bot,
    config::Config,
    crypto, energy, jobs,
    lang::Lang,
    meters::Reading,
    notify,
    prices::{
        PricePoint, PriceProvider, PriceService, ZONES, Zone, day_bounds, final_kwh,
        pvpc::{Esios, parse_esios},
        tax_factor,
    },
};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, method, path, query_param},
};

const TARIFF: &str = "https://shelly-21-eu.shelly.cloud/v2/users/pp-ltu/secreto";

fn state(db: PgPool, shelly: Option<&str>, telegram: Option<&str>) -> AppState {
    AppState::new(db, config(shelly, telegram)).unwrap()
}

fn config(shelly: Option<&str>, telegram: Option<&str>) -> Config {
    Config {
        role: jobs::Role::All,
        database_url: String::new(),
        bind: "127.0.0.1:0".parse().unwrap(),
        public_url: "https://luz.example".parse().unwrap(),
        app_secret: [1; 32],
        web_dir: "web/dist".into(),
        registration_open: true,
        trust_proxy: false,
        // Closed port: account emails fail in the background without affecting the test.
        smtp_url: "smtp://127.0.0.1:1".into(),
        mail_from: "a@luz.example".into(),
        telegram_token: telegram.map(|_| "TOKEN".into()),
        telegram_base_url: telegram.unwrap_or_default().into(),
        shelly_base_url: shelly.map(|u| u.parse().unwrap()),
        local_network: None,
    }
}

async fn user(db: &PgPool, email: &str) -> Uuid {
    let hash = crypto::hash_password("contraseña-larga".into()).await.unwrap();
    let id = sqlx::query_scalar("INSERT INTO users (email, password_hash) VALUES ($1, $2) RETURNING id")
        .bind(email)
        .bind(hash)
        .fetch_one(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO notification_channels (user_id, kind, name, address, verified_at) VALUES ($1, 'email', 'Yo', $2, now())")
        .bind(id)
        .bind(email)
        .execute(db)
        .await
        .unwrap();
    // Without a key: it is only there for the meters that the tests add by hand.
    sqlx::query("INSERT INTO sources (user_id, kind) VALUES ($1, 'shelly_cloud')")
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    id
}

struct Reply {
    status: StatusCode,
    cookie: Option<String>,
    body: Value,
}

static API: LazyLock<Value> = LazyLock::new(api::openapi::describe);

/// What the description says that a route returns.
fn described((method, uri): &(String, String), status: StatusCode) -> Option<&'static Value> {
    let path = uri.split('?').next()?;
    let same = |described: &str| {
        let (a, b) = (described.split('/'), path.split('/'));
        a.clone().count() == b.clone().count() && a.zip(b).all(|(a, b)| a == b || a == "{id}")
    };
    let paths = API["paths"].as_object()?;
    // An exact one comes before one with an identifier.
    let (_, operations) =
        paths.get_key_value(path).or_else(|| paths.iter().find(|(described, _)| same(described)))?;
    operations.get(method)?["responses"].get(status.as_str())?.pointer("/content/application~1json/schema")
}

/// The part of JSON Schema that the description uses. A field that isn't described is also an error.
fn assert_fits(schema: &Value, v: &Value) -> Result<(), String> {
    let mut known = Vec::new();
    fits(schema, v, &mut known)?;
    match v.as_object().and_then(|o| o.keys().find(|k| !known.contains(&k.as_str()))) {
        Some(k) if !known.contains(&"*") => Err(format!("{k} isn't described")),
        _ => Ok(()),
    }
}

/// `known`: fields of `v` described so far, as several schemas can describe one object.
fn fits<'a>(schema: &'a Value, v: &Value, known: &mut Vec<&'a str>) -> Result<(), String> {
    if let Some(name) = schema["$ref"].as_str() {
        return fits(described_schema(name), v, known);
    }
    for part in schema["allOf"].as_array().into_iter().flatten() {
        fits(part, v, known)?;
    }
    if let Some(options) = schema["oneOf"].as_array() {
        let mut errors = Vec::new();
        let fitting = options.iter().find_map(|s| {
            let mut found = Vec::new();
            fits(s, v, &mut found).map_err(|e| errors.push(e)).ok().map(|()| found)
        });
        known.extend(fitting.ok_or_else(|| errors.join(" / "))?);
    }
    if let Some(types) = schema.get("type") {
        let ok = |t: &Value| match t.as_str().unwrap() {
            "null" => v.is_null(),
            "string" => v.is_string(),
            "boolean" => v.is_boolean(),
            "integer" => v.is_i64() || v.is_u64(),
            "number" => v.is_number(),
            "array" => v.is_array(),
            "object" => v.is_object(),
            t => panic!("type {t}"),
        };
        if !types.as_array().map_or_else(|| ok(types), |t| t.iter().any(ok)) {
            return Err(format!("{v} isn't {types}"));
        }
    }
    if schema["enum"].as_array().is_some_and(|e| !e.contains(v)) {
        return Err(format!("{v} isn't in {}", schema["enum"]));
    }
    for (i, item) in v.as_array().into_iter().flatten().enumerate() {
        let schema = schema["prefixItems"].get(i).unwrap_or(&schema["items"]);
        assert_fits(schema, item).map_err(|e| format!("[{i}] {e}"))?;
    }
    let Some(fields) = v.as_object() else { return Ok(()) };
    if let Some(name) = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| !fields.contains_key(r.as_str().unwrap()))
    {
        return Err(format!("{name} is missing"));
    }
    for (name, schema) in schema["properties"].as_object().into_iter().flatten() {
        known.push(name);
        if let Some(v) = fields.get(name) {
            assert_fits(schema, v).map_err(|e| format!("{name}: {e}"))?;
        }
    }
    if let Some(schema) = schema.get("additionalProperties") {
        known.push("*");
        fields.iter().try_for_each(|(k, v)| assert_fits(schema, v).map_err(|e| format!("{k}: {e}")))?;
    }
    Ok(())
}

fn described_schema(name: &str) -> &'static Value {
    API.pointer(name.trim_start_matches('#')).unwrap()
}

async fn call(app: &Router, m: Method, uri: &str, cookie: &str, body: Value) -> Reply {
    let operation = (m.as_str().to_lowercase(), uri.to_owned());
    let req = Request::builder()
        .method(m)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let described = described(&operation, status);
    let cookie = res.headers().get(header::SET_COOKIE).map(|c| c.to_str().unwrap().to_owned());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if let Some(schema) = described {
        assert_fits(schema, &body).unwrap_or_else(|e| panic!("{} {}: {e}", operation.0, operation.1));
    }
    Reply { status, cookie, body }
}

async fn login(app: &Router, email: &str) -> String {
    let r = call(
        app,
        Method::POST,
        "/api/auth/login",
        "",
        json!({"email": email, "password": "contraseña-larga"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let c = r.cookie.unwrap();
    assert!(c.contains("HttpOnly") && c.contains("Secure") && c.contains("SameSite=Lax"), "{c}");
    c.split(';').next().unwrap().to_owned()
}

/// 100 €/MWh at 0 h, 101 at 1 h...
async fn seed_prices(s: &AppState, date: NaiveDate) {
    for zone in ZONES {
        let (from, to) = day_bounds(date, zone.tz);
        let points: Vec<_> = (0..(to - from).num_hours())
            .map(|h| PricePoint {
                zone: zone.id.into(),
                starts_at: from + TimeDelta::hours(h),
                duration_secs: 3600,
                price_mwh: Decimal::from(100 + h),
                toll_mwh: None,
                currency: "EUR".into(),
                source: "test".into(),
            })
            .collect();
        s.prices.store(&points).await.unwrap();
    }
}

fn at(d: u32, h: u32, m: u32, sec: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, d, h, m, sec).unwrap()
}
fn day(d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, d).unwrap()
}

#[sqlx::test]
async fn account_lifecycle(db: PgPool) {
    let app = api::router(state(db.clone(), None, None));
    let creds = json!({"email": " Ana@Example.com ", "password": "contraseña-larga"});
    let r = call(&app, Method::POST, "/api/auth/register", "", creds.clone()).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    // Without verifying there is no account.
    let r = call(&app, Method::POST, "/api/auth/login", "", creds).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // The real token only goes in the email: it is replaced by a known one.
    sqlx::query("UPDATE email_tokens SET token_hash = $1")
        .bind(crypto::hash_token("t1"))
        .execute(&db)
        .await
        .unwrap();
    let verify = json!({"token": "t1"});
    assert_eq!(call(&app, Method::POST, "/api/auth/verify", "", verify.clone()).await.status, 204);
    assert_eq!(call(&app, Method::POST, "/api/auth/verify", "", verify).await.status, 400);

    let cookie = login(&app, "ana@example.com").await;
    let me = call(&app, Method::GET, "/api/me", &cookie, Value::Null).await;
    assert_eq!(me.body["email"], "ana@example.com");
    assert_eq!(me.body["version"], wattmarea::VERSION);

    // Recovering the password closes the sessions.
    let r = call(&app, Method::POST, "/api/auth/forgot", "", json!({"email": "ana@example.com"})).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let r = call(&app, Method::POST, "/api/auth/forgot", "", json!({"email": "nadie@example.com"})).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    sqlx::query("UPDATE email_tokens SET token_hash = $1")
        .bind(crypto::hash_token("t2"))
        .execute(&db)
        .await
        .unwrap();
    let r = call(
        &app,
        Method::POST,
        "/api/auth/reset",
        "",
        json!({"token": "t2", "password": "otra-contraseña"}),
    )
    .await;
    assert_eq!(r.status, 204);
    assert_eq!(call(&app, Method::GET, "/api/me", &cookie, Value::Null).await.status, 401);
}

#[sqlx::test]
async fn changing_the_password_closes_the_other_sessions(db: PgPool) {
    let app = api::router(state(db.clone(), None, None));
    user(&db, "ana@example.com").await;
    user(&db, "eva@example.com").await;
    let (here, there) = (login(&app, "ana@example.com").await, login(&app, "ana@example.com").await);
    let other = login(&app, "eva@example.com").await;
    sqlx::query("INSERT INTO email_tokens (token_hash, kind, email, expires_at) VALUES ('a', 'reset', 'ana@example.com', now() + interval '1 hour'), ('b', 'reset', 'eva@example.com', now() + interval '1 hour')")
        .execute(&db)
        .await
        .unwrap();
    let change = async |cookie: &str, current: &str, new: &str| {
        let body = json!({"current": current, "password": new});
        call(&app, Method::PUT, "/api/me/password", cookie, body).await
    };
    let enter = async |email: &str, password: &str| {
        let body = json!({"email": email, "password": password});
        call(&app, Method::POST, "/api/auth/login", "", body).await.status
    };
    let open =
        async |cookie: &str| call(&app, Method::GET, "/api/me", cookie, Value::Null).await.status == 200;

    assert_eq!(change("", "contraseña-larga", "otra-contraseña").await.status, 401);
    let r = change(&here, "no-es-esta", "otra-contraseña").await;
    assert_eq!((r.status.as_u16(), &r.body["error"]), (400, &json!("La contraseña actual no es correcta.")));
    assert_eq!(change(&here, "contraseña-larga", "corta").await.status, 400);
    assert!(open(&there).await, "nothing changed");

    assert_eq!(change(&here, "contraseña-larga", "otra-contraseña").await.status, 204);
    assert!(open(&here).await && !open(&there).await && open(&other).await);
    assert_eq!(enter("ana@example.com", "contraseña-larga").await, 400);
    assert_eq!(enter("ana@example.com", "otra-contraseña").await, 204);
    assert_eq!(enter("eva@example.com", "contraseña-larga").await, 204);
    let links: Vec<String> =
        sqlx::query_scalar("SELECT email FROM email_tokens").fetch_all(&db).await.unwrap();
    assert_eq!(links, ["eva@example.com"], "old recovery links are void");

    // Six attempts, and then not even the right one.
    for _ in 0..6 {
        assert_eq!(change(&here, "no-es-esta", "tercera-contraseña").await.status, 400);
    }
    assert_eq!(change(&here, "otra-contraseña", "tercera-contraseña").await.status, 429);
    assert_eq!(
        change(&other, "contraseña-larga", "tercera-contraseña").await.status,
        204,
        "each account has its own"
    );
}

#[sqlx::test]
async fn the_other_sessions_can_be_closed(db: PgPool) {
    let app = api::router(state(db.clone(), None, None));
    user(&db, "ana@example.com").await;
    user(&db, "eva@example.com").await;
    let (here, there) = (login(&app, "ana@example.com").await, login(&app, "ana@example.com").await);
    let other = login(&app, "eva@example.com").await;
    sqlx::query("INSERT INTO sessions (token_hash, user_id, expires_at) SELECT 'old', id, now() - interval '1 day' FROM users WHERE email = 'ana@example.com'")
        .execute(&db)
        .await
        .unwrap();
    let close =
        async |cookie: &str| call(&app, Method::DELETE, "/api/me/sessions", cookie, Value::Null).await;
    assert_eq!(close("").await.status, 401);
    assert_eq!(close(&here).await.body["closed"], 1, "the expired one doesn't count");
    assert_eq!(close(&here).await.body["closed"], 0);
    for (cookie, status) in [(&here, 200), (&there, 401), (&other, 200)] {
        assert_eq!(call(&app, Method::GET, "/api/me", cookie, Value::Null).await.status, status);
    }
}

#[sqlx::test]
async fn accounts_need_https_except_at_home(db: PgPool) {
    let body = json!({"email": "ana@example.com", "password": "una contraseña larga"});
    for (address, open, status) in [
        ("https://luz.example", true, 202),
        ("http://luz.example", true, 403),
        ("http://192.168.1.10", true, 202),
        ("http://localhost:8090", true, 202),
        ("https://luz.example", false, 403),
        ("http://192.168.1.10", false, 403),
    ] {
        let public_url: url::Url = address.parse().unwrap();
        let config = Config { public_url, registration_open: open, ..config(None, None) };
        let app = api::router(AppState::new(db.clone(), config).unwrap());
        let r = call(&app, Method::POST, "/api/auth/register", "", body.clone()).await;
        assert_eq!(r.status, status, "{address} {open}");
        let req = Request::get("/health").body(Body::empty()).unwrap();
        let res = app.oneshot(req).await.unwrap();
        assert_eq!(res.status(), 200);
        let https = address.starts_with("https");
        assert_eq!(res.headers().contains_key(header::STRICT_TRANSPORT_SECURITY), https, "{address}");
    }
}

/// Closing registration by itself doesn't open the home network: strangers may have an account.
#[sqlx::test]
async fn an_unsafe_address_does_not_open_the_home_network(db: PgPool) {
    user(&db, "ana@example.com").await;
    let config = Config {
        public_url: "http://luz.example".parse().unwrap(),
        local_network: Some("192.168.1.5/32".parse().unwrap()),
        ..config(None, None)
    };
    let c = login(&api::router(state(db.clone(), None, None)), "ana@example.com").await;
    let app = api::router(AppState::new(db, config).unwrap());
    let r = call(&app, Method::POST, "/api/shelly/local/discover", &c, Value::Null).await;
    assert_eq!(r.status, 400);
}

#[sqlx::test]
async fn login_is_rate_limited_and_logout_ends_the_session(db: PgPool) {
    let app = api::router(state(db.clone(), None, None));
    user(&db, "a@example.com").await;
    let cookie = login(&app, "a@example.com").await;
    assert_eq!(call(&app, Method::POST, "/api/auth/logout", &cookie, Value::Null).await.status, 204);
    assert_eq!(call(&app, Method::GET, "/api/me", &cookie, Value::Null).await.status, 401);

    let bad = json!({"email": "a@example.com", "password": "mala"});
    for _ in 0..6 {
        assert_eq!(call(&app, Method::POST, "/api/auth/login", "", bad.clone()).await.status, 400);
    }
    assert_eq!(call(&app, Method::POST, "/api/auth/login", "", bad).await.status, 429);
}

#[sqlx::test]
async fn the_api_answers_in_the_language_asked_for(db: PgPool) {
    let app = api::router(state(db.clone(), None, None));
    let ana = user(&db, "ana@example.com").await;
    let c = login(&app, "ana@example.com").await;
    let get = async |uri: &str, lang: Option<&str>| {
        let mut req = Request::builder().uri(uri).header(header::COOKIE, &c);
        if let Some(lang) = lang {
            req = req.header(header::ACCEPT_LANGUAGE, lang);
        }
        let res = app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    // Ours and the framework's.
    for (uri, es, en) in [
        ("/api/bill?date=1999-01-01", "No hay factura de esa fecha.", "There is no bill for that date."),
        (
            "/api/bill?date=ayer",
            "Los datos enviados no son válidos. Revísalos.",
            "The data sent isn't valid. Check it.",
        ),
    ] {
        assert_eq!(get(uri, None).await["error"], es);
        assert_eq!(get(uri, Some("es-ES,en;q=0.5")).await["error"], es);
        assert_eq!(get(uri, Some("en-GB")).await["error"], en);
    }
    assert_eq!(get("/api/me", Some("en")).await["zones"][1]["name"], "Spain: Ceuta and Melilla");
    // The jobs store their errors in Spanish.
    sqlx::query(
        "INSERT INTO shelly_accounts (user_id, last_tariff_error) VALUES ($1, 'Shelly respondió 500')",
    )
    .bind(ana)
    .execute(&db)
    .await
    .unwrap();
    assert_eq!(get("/api/shelly", None).await["last_tariff_error"], "Shelly respondió 500");
    assert_eq!(get("/api/shelly", Some("en")).await["last_tariff_error"], "Shelly answered 500");
}

#[sqlx::test]
async fn every_error_has_the_same_format(db: PgPool) {
    let app = api::router(state(db.clone(), None, None));
    user(&db, "ana@example.com").await;
    let c = login(&app, "ana@example.com").await;
    let id = Uuid::nil();
    let settings = json!({"name": "Casa", "receives_prices": true, "receives_spending": true}).to_string();
    let json_type = Some("application/json");
    for (m, uri, kind, body, status) in [
        (Method::PUT, "/api/me".to_owned(), json_type, "{no".to_owned(), 400),
        (Method::PUT, "/api/me".into(), json_type, "{}".into(), 422),
        (Method::PUT, "/api/me".into(), None, "{}".into(), 415),
        (Method::PUT, "/api/me".into(), json_type, "x".repeat(40_000), 413),
        (Method::PUT, "/api/channels/uno".into(), json_type, settings.clone(), 400),
        (Method::GET, "/api/bill?date=ayer".into(), None, String::new(), 400),
        (Method::GET, "/api/prices/history?view=siglo".into(), None, String::new(), 400),
        (Method::PATCH, "/api/me".into(), None, String::new(), 405),
        // Ours keep their own text.
        (Method::GET, "/api/nada".into(), None, String::new(), 404),
        (Method::GET, "/api/bill?date=1999-01-01".into(), None, String::new(), 400),
        (Method::DELETE, format!("/api/channels/{id}"), None, String::new(), 404),
    ] {
        let mut req = Request::builder().method(&m).uri(&uri).header(header::COOKIE, &c);
        if let Some(kind) = kind {
            req = req.header(header::CONTENT_TYPE, kind);
        }
        // Real servers know the length; without it the limit is noticed while reading.
        req = req.header(header::CONTENT_LENGTH, body.len());
        let res = app.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        assert_eq!(res.status(), status, "{m} {uri}");
        assert_eq!(res.headers()[header::CONTENT_TYPE], "application/json", "{m} {uri}");
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store", "{m} {uri}");
        assert_eq!(res.headers().contains_key(header::ALLOW), status == 405, "{m} {uri}");
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let text = body["error"].as_str().unwrap();
        assert!(text.ends_with('.') && !text.contains("deserialize"), "{m} {uri}: {text}");
        assert_eq!(body.as_object().unwrap().len(), 1);
        match uri.as_str() {
            "/api/nada" => assert_eq!(text, "No existe."),
            "/api/bill?date=1999-01-01" => assert_eq!(text, "No hay factura de esa fecha."),
            "/api/bill?date=ayer" => assert!(text.contains("no son válidos")),
            _ => {}
        }
    }
}

/// What the description says about each route is what the server does.
#[sqlx::test]
async fn described_routes_exist_and_ask_for_login(db: PgPool) {
    let app = api::router(state(db, None, None));
    let description = api::openapi::describe();
    let mut public = Vec::new();
    for (path, methods) in description["paths"].as_object().unwrap() {
        let uri = path.replace("{id}", &Uuid::nil().to_string());
        for (name, operation) in methods.as_object().unwrap() {
            let method: Method = name.to_uppercase().parse().unwrap();
            let status = call(&app, method, &uri, "", Value::Null).await.status;
            let described = operation["responses"].get(status.as_str());
            assert!(described.is_some(), "{name} {path}: {status}");
            // `[{}]`: nothing is asked for. The gateway's route asks for its token.
            if operation.get("security") == Some(&json!([{}])) {
                assert_ne!(status, 401, "{name} {path}");
                public.push(path.as_str());
            } else {
                assert_eq!(status, 401, "{name} {path}");
            }
        }
    }
    // Opening another one to everybody has to be on purpose.
    let expected = [
        "/api/auth/forgot",
        "/api/auth/login",
        "/api/auth/logout",
        "/api/auth/register",
        "/api/auth/reset",
        "/api/auth/verify",
        "/api/recipients/confirm",
        "/api/recipients/leave",
    ];
    assert_eq!(public, expected);
}

#[sqlx::test]
async fn tariff_is_pushed_once_per_hour_and_never_twice_in_a_minute(db: PgPool) {
    let shelly = MockServer::start().await;
    // 10 h UTC = 11 h in Madrid: 111 €/MWh with taxes.
    let price = 0.14118;
    Mock::given(method("POST"))
        .and(path("/v2/users/pp-ltu/secreto"))
        .and(body_json(json!({ "price": price })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "price": price })))
        .mount(&shelly)
        .await;
    let s = state(db.clone(), Some(&shelly.uri()), None);
    let app = api::router(s.clone());
    user(&db, "a@example.com").await;
    let cookie = login(&app, "a@example.com").await;
    seed_prices(&s, day(24)).await;
    let count = async || shelly.received_requests().await.unwrap().len();

    let put = || call(&app, Method::PUT, "/api/shelly/tariff", &cookie, json!({ "url": TARIFF }));
    assert_eq!(put().await.status, 204);
    jobs::push_tariffs(&s, at(24, 10, 0, 0)).await.unwrap();
    assert_eq!(count().await, 1);
    jobs::push_tariffs(&s, at(24, 10, 30, 0)).await.unwrap();
    assert_eq!(count().await, 1, "un envío por hora");

    // Changing the configuration asks for another push, but respects the minute.
    let app2 = api::router(state(db.clone(), Some(&shelly.uri()), None));
    let r = call(&app2, Method::PUT, "/api/shelly/tariff", &cookie, json!({ "url": TARIFF })).await;
    assert_eq!(r.status, 204);
    jobs::push_tariffs(&s, at(24, 10, 0, 50)).await.unwrap();
    assert_eq!(count().await, 1, "máximo uno por minuto");
    jobs::push_tariffs(&s, at(24, 10, 1, 10)).await.unwrap();
    assert_eq!(count().await, 2);

    // Neither the API nor the database expose the URL.
    let r = call(&app, Method::GET, "/api/shelly", &cookie, Value::Null).await;
    assert_eq!(r.body["tariff_configured"], true);
    assert_eq!(r.body["last_tariff_price"], price);
    assert!(!r.body.to_string().contains("secreto"));
    let raw: Vec<u8> =
        sqlx::query_scalar("SELECT tariff_url_enc FROM shelly_accounts").fetch_one(&db).await.unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("secreto"));
}

#[sqlx::test]
async fn failed_tariff_waits_and_does_not_leak_the_token(db: PgPool) {
    let shelly = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(500)).mount(&shelly).await;
    let s = state(db.clone(), Some(&shelly.uri()), None);
    let app = api::router(s.clone());
    user(&db, "a@example.com").await;
    let cookie = login(&app, "a@example.com").await;
    seed_prices(&s, day(24)).await;
    call(&app, Method::PUT, "/api/shelly/tariff", &cookie, json!({ "url": TARIFF })).await;
    for (m, expected) in [(0, 1), (2, 1), (5, 2)] {
        jobs::push_tariffs(&s, at(24, 10, m, 0)).await.unwrap();
        assert_eq!(shelly.received_requests().await.unwrap().len(), expected, "minuto {m}");
    }
    let err: String =
        sqlx::query_scalar("SELECT last_tariff_error FROM shelly_accounts").fetch_one(&db).await.unwrap();
    assert!(err.contains("500") && !err.contains("secreto"));

    // Server down: the network error doesn't include the URL either.
    let down = state(db.clone(), Some("http://127.0.0.1:1"), None);
    jobs::push_tariffs(&down, at(24, 10, 10, 0)).await.unwrap();
    let err: String =
        sqlx::query_scalar("SELECT last_tariff_error FROM shelly_accounts").fetch_one(&db).await.unwrap();
    assert!(!err.contains("secreto") && !err.contains("500"), "{err}");
}

#[sqlx::test]
async fn meter_setup_and_consumption_stay_private(db: PgPool) {
    let shelly = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/devices/api/get"))
        .and(query_param("auth_key", "clave"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "id": "abc", "online": 1, "status": {
                "em1:0": {"act_power": 500.0}, "em1data:0": {"total_act_energy": 1000.0},
                "em1:1": {"act_power": 20.0}, "em1data:1": {"total_act_energy": 10.0}
            }
        }])))
        .mount(&shelly)
        .await;
    let s = state(db.clone(), Some(&shelly.uri()), None);
    let app = api::router(s.clone());
    let ana = user(&db, "ana@example.com").await;
    let luis = user(&db, "luis@example.com").await;
    let (ca, cl) = (login(&app, "ana@example.com").await, login(&app, "luis@example.com").await);

    let mut body = json!({"server": "shelly-21-eu.shelly.cloud", "auth_key": "clave", "device_id": "abc", "name": "General"});
    let r = call(&app, Method::POST, "/api/shelly/meters/test", &ca, body.clone()).await;
    assert_eq!(r.body.as_array().unwrap().len(), 2);
    body["channel"] = json!(3);
    assert_eq!(call(&app, Method::POST, "/api/shelly/meters", &ca, body.clone()).await.status, 400);
    body["channel"] = json!(0);
    assert_eq!(call(&app, Method::POST, "/api/shelly/meters", &ca, body.clone()).await.status, 200);
    body["server"] = json!("evil.com");
    assert_eq!(call(&app, Method::POST, "/api/shelly/meters", &ca, body).await.status, 400);

    jobs::poll_meters(&s).await.unwrap();
    let mine = call(&app, Method::GET, "/api/energy", &ca, Value::Null).await;
    assert_eq!(mine.body["power"]["watts"], 500.0);
    let other = call(&app, Method::GET, "/api/energy", &cl, Value::Null).await;
    assert_eq!(other.body["power"], Value::Null);
    let status = call(&app, Method::GET, "/api/shelly", &ca, Value::Null).await;
    let meter = &status.body["meters"][0];
    assert_eq!((&meter["last_poll_error"], &meter["name"]), (&Value::Null, &json!("General")));
    assert!(!status.body.to_string().contains("clave"));
    let other = call(&app, Method::GET, "/api/shelly", &cl, Value::Null).await;
    assert_eq!(other.body["meters"], json!([]));
    let uri = format!("/api/shelly/meters/{}", meter["id"].as_str().unwrap());
    assert_eq!(call(&app, Method::DELETE, &uri, &cl, Value::Null).await.status, 404);
    assert_eq!(call(&app, Method::PUT, &uri, &cl, json!({"name": "x"})).await.status, 404);
    assert_eq!(call(&app, Method::PUT, &uri, &ca, json!({"name": "Casa"})).await.status, 204);

    // Ana's key works for her without typing it again, and for nobody else.
    let saved = json!({"device_id": "abc"});
    let test = async |c: &str| call(&app, Method::POST, "/api/shelly/meters/test", c, saved.clone()).await;
    assert_eq!(test(&ca).await.status, 200);
    let r = test(&cl).await;
    assert_eq!(
        (r.status.as_u16(), &r.body["error"]),
        (400, &json!("Faltan el servidor y la clave de Shelly."))
    );
    assert_eq!(status.body["server"], "shelly-21-eu.shelly.cloud");
    assert_eq!(other.body["server"], Value::Null);
    // Not even by mistake can a meter of Luis's use Ana's source: the database refuses it.
    let crossed = sqlx::query(
        "INSERT INTO devices (user_id, source_id, external_id, channel)
         SELECT u.id, s.id, 'abc', 0 FROM users u, sources s WHERE u.id = $1 AND s.user_id = $2",
    );
    assert!(crossed.bind(luis).bind(ana).execute(&db).await.is_err());

    // Without meters the key is deleted, but the source and the readings stay.
    assert_eq!(call(&app, Method::DELETE, &uri, &ca, Value::Null).await.status, 204);
    assert_eq!(test(&ca).await.status, 400);
    let left: (bool, i64) = sqlx::query_as(
        "SELECT s.auth_key_enc IS NULL AND s.server IS NULL,
                (SELECT count(*) FROM energy_samples e JOIN devices d ON d.id = e.device_id WHERE d.source_id = s.id)
         FROM sources s WHERE s.user_id = $1",
    )
    .bind(ana)
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(left.0 && left.1 > 0, "{left:?}");
    // An account can still be deleted whole.
    sqlx::query("DELETE FROM users WHERE id = $1").bind(ana).execute(&db).await.unwrap();
}

#[sqlx::test]
async fn meter_falls_back_to_v1_when_v2_rejects_the_key(db: PgPool) {
    let shelly = MockServer::start().await;
    let rejected = json!({"isok": false, "errors": {"invalid_token": "x"}});
    Mock::given(path("/v2/devices/api/get"))
        .respond_with(ResponseTemplate::new(401).set_body_json(rejected.clone()))
        .mount(&shelly)
        .await;
    Mock::given(path("/device/status"))
        .and(wiremock::matchers::body_string("id=abc&auth_key=clave"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"isok": true, "data": {
            "online": true, "device_status": {"emeters": [{"power": 300.0, "total": 9.0}]}
        }})))
        .mount(&shelly)
        .await;
    Mock::given(path("/device/status"))
        .respond_with(ResponseTemplate::new(401).set_body_json(rejected))
        .with_priority(9)
        .mount(&shelly)
        .await;
    let s = state(db, Some(&shelly.uri()), None);
    let read = async |key| s.shelly.read("a.shelly.cloud", key, "abc").await;
    assert_eq!(read("clave").await.unwrap()[0].power_w, 300.0);
    assert!(read("mala").await.unwrap_err().to_string().contains("no reconoce la clave"));
}

/// A state where the home network can be searched: it only has one address.
fn at_home(db: PgPool, shelly: &str) -> AppState {
    let network = Some("192.168.1.5/32".parse().unwrap());
    let config = Config { local_network: network, registration_open: false, ..config(Some(shelly), None) };
    AppState::new(db, config).unwrap()
}

/// Both ways of reading the same Shelly EM. The one on the network asks for a password.
async fn same_meter_twice(shelly: &MockServer, cloud_wh: f64, local_wh: f64) {
    shelly.reset().await;
    let status = |wh: f64| {
        json!({"mac": "AABBCCDDEEFF",
               "emeters": [{"power": 500.0, "total": wh}, {"power": 20.0, "total": 10.0}]})
    };
    Mock::given(path("/v2/devices/api/get"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([{"id": "aabbccddeeff", "online": 1, "status": status(cloud_wh)}])),
        )
        .mount(shelly)
        .await;
    Mock::given(path("/status"))
        .and(wiremock::matchers::basic_auth("admin", "secreta"))
        .respond_with(ResponseTemplate::new(200).set_body_json(status(local_wh)))
        .mount(shelly)
        .await;
    Mock::given(path("/status"))
        .respond_with(ResponseTemplate::new(401))
        .with_priority(9)
        .mount(shelly)
        .await;
    Mock::given(path("/shelly"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"type": "SHEM", "mac": "AABBCCDDEEFF", "auth": true})),
        )
        .mount(shelly)
        .await;
}

#[sqlx::test]
async fn a_meter_moves_to_the_home_network_with_its_history(db: PgPool) {
    let shelly = MockServer::start().await;
    same_meter_twice(&shelly, 1000.0, 1300.0).await;
    let s = at_home(db.clone(), &shelly.uri());
    let app = api::router(s.clone());
    let ana = user(&db, "ana@example.com").await;
    user(&db, "luis@example.com").await;
    let (ca, cl) = (login(&app, "ana@example.com").await, login(&app, "luis@example.com").await);
    let put = async |c: &str, uri: &str, body: &Value| call(&app, Method::PUT, uri, c, body.clone()).await;
    let shown = async || call(&app, Method::GET, "/api/shelly", &ca, Value::Null).await.body;
    let used = async || -> f64 {
        sqlx::query_scalar("SELECT coalesce(sum(wh), 0)::float8 FROM energy_hourly WHERE user_id = $1")
            .bind(ana)
            .fetch_one(&db)
            .await
            .unwrap()
    };

    let cloud = json!({"server": "a.shelly.cloud", "auth_key": "clave", "device_id": "aabbccddeeff"});
    let mut ids = Vec::new();
    for channel in [0, 1] {
        let mut body = cloud.clone();
        body["name"] = json!(format!("Pinza {channel}"));
        body["channel"] = json!(channel);
        let r = call(&app, Method::POST, "/api/shelly/meters", &ca, body).await;
        ids.push(r.body["id"].as_str().unwrap().to_owned());
    }
    let found = call(&app, Method::POST, "/api/shelly/local/discover", &ca, json!({})).await;
    assert_eq!(
        found.body,
        json!([{"address": "192.168.1.5", "model": "Shelly EM", "needs_password": true, "supported": true}])
    );

    let local =
        |password: &str| json!({"local": {"address": "192.168.1.5", "user": "admin", "password": password}});
    let uri = format!("/api/shelly/meters/{}/source", ids[0]);
    assert_eq!(put(&cl, &uri, &local("secreta")).await.status, 404);
    let wrong = put(&ca, &uri, &local("equivocada")).await;
    assert_eq!(wrong.status, 400);
    assert!(!wrong.body.to_string().contains("equivocada"));
    assert_eq!(
        shown().await["meters"][0]["address"],
        Value::Null,
        "a failed change leaves everything as it was"
    );

    // What was used between both readings is counted once, and the device's two clamps move together.
    assert_eq!(put(&ca, &uri, &local("secreta")).await.status, 204);
    assert_eq!(used().await.round(), 300.0);
    let status = shown().await;
    assert_eq!(status["meters"].as_array().unwrap().len(), 2);
    assert!(status["meters"].as_array().unwrap().iter().all(|m| m["address"] == "192.168.1.5"));
    assert_eq!(status["server"], Value::Null, "the cloud key is no longer needed");
    assert!(!status.to_string().contains("secreta"));

    // From here on the cloud isn't asked.
    same_meter_twice(&shelly, 9999.0, 1400.0).await;
    jobs::poll_meters(&s).await.unwrap();
    assert_eq!(used().await.round(), 400.0);
    let asked = shelly.received_requests().await.unwrap();
    assert_eq!(asked.iter().map(|r| r.url.path()).collect::<Vec<_>>(), ["/status"]);

    // The same clamp can't be added again through the other way.
    let mut again = cloud.clone();
    again["name"] = json!("Otra vez");
    again["channel"] = json!(0);
    let r = call(&app, Method::POST, "/api/shelly/meters", &ca, again).await;
    assert_eq!((r.status.as_u16(), &r.body["error"]), (400, &json!("Ese canal ya está añadido.")));

    // And back.
    same_meter_twice(&shelly, 1450.0, 0.0).await;
    assert_eq!(put(&ca, &uri, &cloud).await.status, 204);
    assert_eq!(used().await.round(), 450.0);
    let sources: Vec<String> = sqlx::query_scalar("SELECT kind FROM sources WHERE user_id = $1")
        .bind(ana)
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(sources, ["shelly_cloud"], "nothing is left of the network password");
}

#[sqlx::test]
async fn another_shelly_at_the_same_address_is_not_counted(db: PgPool) {
    let shelly = MockServer::start().await;
    same_meter_twice(&shelly, 0.0, 1000.0).await;
    let s = at_home(db.clone(), &shelly.uri());
    let app = api::router(s.clone());
    let ana = user(&db, "ana@example.com").await;
    let c = login(&app, "ana@example.com").await;
    let body = json!({"name": "General", "channel": 0,
                      "local": {"address": "192.168.1.5", "user": "admin", "password": "secreta"}});
    let r = call(&app, Method::POST, "/api/shelly/meters", &c, body.clone()).await;
    assert_eq!(r.status, 200);

    shelly.reset().await;
    let other = json!({"mac": "001122334455", "emeters": [{"power": 9.0, "total": 5000.0}]});
    Mock::given(path("/status"))
        .respond_with(ResponseTemplate::new(200).set_body_json(other))
        .mount(&shelly)
        .await;
    jobs::poll_meters(&s).await.unwrap();
    let meter = call(&app, Method::GET, "/api/shelly", &c, Value::Null).await.body["meters"][0].take();
    assert_eq!(meter["last_poll_error"], "En 192.168.1.5 ahora hay otro Shelly");
    let used: i64 = sqlx::query_scalar("SELECT count(*) FROM energy_hourly WHERE user_id = $1")
        .bind(ana)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(used, 0);
    let uri = format!("/api/shelly/meters/{}/source", r.body["id"].as_str().unwrap());
    assert_eq!(call(&app, Method::PUT, &uri, &c, body).await.status, 400);
}

#[sqlx::test]
async fn expensive_actions_have_a_limit_per_account(db: PgPool) {
    let shelly = MockServer::start().await;
    same_meter_twice(&shelly, 1000.0, 1300.0).await;
    let app = api::router(at_home(db.clone(), &shelly.uri()));
    user(&db, "ana@example.com").await;
    user(&db, "luis@example.com").await;
    let (ca, cl) = (login(&app, "ana@example.com").await, login(&app, "luis@example.com").await);
    let post = async |c: &str, uri: &str, body: &Value| {
        call(&app, Method::POST, &format!("/api/{uri}"), c, body.clone()).await.status.as_u16()
    };
    let requests = async || shelly.received_requests().await.unwrap().len();

    let access = json!({"local": {"address": "192.168.1.5", "user": "admin", "password": "secreta"}});
    let mut new = access.clone();
    new["name"] = json!("Casa");
    new["channel"] = json!(0);
    for _ in 0..19 {
        assert_eq!(post(&ca, "shelly/meters/test", &access).await, 200);
    }
    assert_eq!(post(&ca, "shelly/meters", &new).await, 200, "adding counts too");
    let before = requests().await;
    assert_eq!(post(&ca, "shelly/meters/test", &access).await, 429);
    assert_eq!(post(&ca, "shelly/meters", &new).await, 429);
    assert_eq!(requests().await, before, "the device isn't asked");
    assert_eq!(post(&cl, "shelly/meters/test", &access).await, 200, "each account has its own");

    for _ in 0..5 {
        assert_eq!(post(&ca, "shelly/local/discover", &json!({})).await, 200);
    }
    assert_eq!(post(&ca, "shelly/local/discover", &json!({})).await, 429);

    let terms = json!({"valid_from": "2026-01-01", "power_peak_kw": 4, "power_valley_kw": 4});
    let offer = json!({"kind": "fixed", "price_kwh": 0.2});
    for c in [&ca, &cl] {
        assert_eq!(call(&app, Method::PUT, "/api/bill", c, terms.clone()).await.status, 204);
    }
    for _ in 0..30 {
        assert_eq!(post(&ca, "bill/compare", &offer).await, 200);
    }
    assert_eq!(post(&ca, "bill/compare", &offer).await, 429);
    assert_eq!(post(&cl, "bill/compare", &offer).await, 200);
}

#[sqlx::test]
async fn the_home_network_is_closed_unless_the_server_allows_it(db: PgPool) {
    let shelly = MockServer::start().await;
    user(&db, "ana@example.com").await;
    let body = json!({"local": {"address": "192.168.1.5"}});
    // Without the setting, and with it but with open registration.
    for network in [None, Some("192.168.1.5/32".parse().unwrap())] {
        let config = Config { local_network: network, ..config(Some(&shelly.uri()), None) };
        let app = api::router(AppState::new(db.clone(), config).unwrap());
        let c = login(&app, "ana@example.com").await;
        for uri in ["/api/shelly/local/discover", "/api/shelly/meters/test"] {
            assert_eq!(call(&app, Method::POST, uri, &c, body.clone()).await.status, 400);
        }
        let status = call(&app, Method::GET, "/api/shelly", &c, Value::Null).await;
        assert_eq!(status.body["local_network"], false);
    }
    assert!(shelly.received_requests().await.unwrap().is_empty());
}

/// Creates a gateway and returns its id and token.
async fn gateway(app: &Router, cookie: &str) -> (String, String) {
    let r = call(app, Method::POST, "/api/gateways", cookie, json!({"name": "Casa"})).await;
    assert_eq!(r.status, 200);
    let text = |k: &str| r.body[k].as_str().unwrap().to_owned();
    (text("id"), text("token"))
}

async fn push(app: &Router, token: &str, readings: &[Value]) -> (u16, Value) {
    let req = Request::post("/api/ingest")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(json!({"readings": readings}).to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status().as_u16();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn sent_reading(channel: i16, at: DateTime<Utc>, wh: f64) -> Value {
    json!({"device": "AABBCCDDEEFF", "channel": channel, "taken_at": at, "power_w": 120.0, "total_wh": wh})
}

async fn used_wh(db: &PgPool, user: Uuid) -> i64 {
    let wh: f64 =
        sqlx::query_scalar("SELECT coalesce(sum(wh), 0)::float8 FROM energy_hourly WHERE user_id = $1")
            .bind(user)
            .fetch_one(db)
            .await
            .unwrap();
    wh.round() as i64
}

/// A meter read through a gateway, added `age` ago.
async fn pushed_meter(db: &PgPool, app: &Router, cookie: &str, token: &str, gateway: &str, age: TimeDelta) {
    let now = Utc::now();
    assert_eq!(push(app, token, &[sent_reading(0, now, 1.0)]).await.0, 200);
    let body = json!({"gateway": gateway, "device_id": "aabbccddeeff", "channel": 0, "name": "General"});
    let r = call(app, Method::POST, "/api/shelly/meters", cookie, body).await;
    assert_eq!(r.status, 200, "{}", r.body);
    sqlx::query("UPDATE devices SET created_at = $1").bind(now - age).execute(db).await.unwrap();
}

#[sqlx::test]
async fn a_gateway_token_only_sends_and_only_for_its_account(db: PgPool) {
    let app = api::router(state(db.clone(), None, None));
    let ana = user(&db, "ana@example.com").await;
    let luis = user(&db, "luis@example.com").await;
    let (ca, cl) = (login(&app, "ana@example.com").await, login(&app, "luis@example.com").await);
    let (id, token) = gateway(&app, &ca).await;
    let (_, other) = gateway(&app, &cl).await;

    // Luis can't see it, revoke it or add its devices.
    let now = Utc::now();
    let r = push(&app, &token, &[sent_reading(0, now, 5.0), sent_reading(1, now, 7.0)]).await;
    assert_eq!(r, (200, json!({"accepted": 2, "rejected": 0})));
    let list = async |c: &str| call(&app, Method::GET, "/api/gateways", c, Value::Null).await.body;
    let mine = list(&ca).await;
    assert_eq!(mine[0]["seen"].as_array().unwrap().len(), 2);
    assert_eq!(mine[0]["seen"][0]["device_id"], "aabbccddeeff");
    assert!(!mine.to_string().contains(&token), "the token is only shown once");
    assert_eq!(list(&cl).await[0]["seen"], json!([]));
    let uri = format!("/api/gateways/{id}");
    assert_eq!(call(&app, Method::DELETE, &uri, &cl, Value::Null).await.status, 404);
    let body = json!({"gateway": id, "device_id": "aabbccddeeff", "channel": 0, "name": "General"});
    for uri in ["/api/shelly/meters/test", "/api/shelly/meters"] {
        assert_eq!(call(&app, Method::POST, uri, &cl, body.clone()).await.status, 400);
    }
    let stored: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM sources WHERE token_hash = $1)")
        .bind(token.as_bytes())
        .fetch_one(&db)
        .await
        .unwrap();
    assert!(!stored);

    // Ana adds it. The same readings with Luis's token are his, not Ana's.
    assert_eq!(call(&app, Method::POST, "/api/shelly/meters", &ca, body.clone()).await.status, 200);
    let again = call(&app, Method::POST, "/api/shelly/meters", &ca, body).await;
    assert_eq!(again.status, 400);
    let later = |s: i64| Utc::now() + TimeDelta::seconds(s);
    assert_eq!(push(&app, &token, &[sent_reading(0, later(1), 100.0)]).await.0, 200);
    assert_eq!(push(&app, &other, &[sent_reading(0, later(60), 9000.0)]).await.0, 200);
    assert_eq!((used_wh(&db, ana).await, used_wh(&db, luis).await), (0, 0));
    let shown = call(&app, Method::GET, "/api/shelly", &ca, Value::Null).await.body;
    assert_eq!(
        (&shown["meters"][0]["gateway"], &shown["meters"][0]["power_w"]),
        (&json!("Casa"), &json!(120.0))
    );
    assert_eq!(list(&ca).await[0]["seen"].as_array().unwrap().len(), 1, "only the other channel is left");

    // The token doesn't open anything else, in either place where a session could go.
    for (name, value) in [
        (header::AUTHORIZATION, format!("Bearer {token}")),
        (header::COOKIE, format!("wattmarea_session={token}")),
    ] {
        for uri in ["/api/me", "/api/energy", "/api/shelly", "/api/gateways"] {
            let req = Request::get(uri).header(&name, &value).body(Body::empty()).unwrap();
            assert_eq!(app.clone().oneshot(req).await.unwrap().status(), 401, "{uri}");
        }
    }
    let session = ca.split_once('=').unwrap().1;
    assert_eq!(push(&app, session, &[]).await.0, 401, "nor does a session send readings");

    // Revoked at once. The meter and its readings stay.
    assert_eq!(call(&app, Method::DELETE, &uri, &ca, Value::Null).await.status, 204);
    assert_eq!(push(&app, &token, &[sent_reading(0, later(2), 200.0)]).await.0, 401);
    assert_eq!(list(&ca).await, json!([]));
    assert_eq!(call(&app, Method::DELETE, &uri, &ca, Value::Null).await.status, 404);
    let shown = call(&app, Method::GET, "/api/shelly", &ca, Value::Null).await.body;
    assert_eq!(shown["meters"].as_array().unwrap().len(), 1);
    sqlx::query("DELETE FROM users WHERE id = $1").bind(ana).execute(&db).await.unwrap();
}

#[sqlx::test]
async fn repeated_or_unordered_batches_count_once(db: PgPool) {
    let app = api::router(state(db.clone(), None, None));
    let ana = user(&db, "ana@example.com").await;
    sqlx::query("UPDATE users SET assistant_enabled = true").execute(&db).await.unwrap();
    let c = login(&app, "ana@example.com").await;
    let (id, token) = gateway(&app, &c).await;
    pushed_meter(&db, &app, &c, &token, &id, TimeDelta::days(2)).await;

    // An hour, every 10 seconds: 1 Wh each. It arrives in pieces.
    let start = Utc::now() - TimeDelta::hours(3);
    let all: Vec<Value> =
        (0..=360).map(|i| sent_reading(0, start + TimeDelta::seconds(10 * i), 1000.0 + i as f64)).collect();
    let parts: Vec<&[Value]> = all.chunks(100).collect();
    assert_eq!(push(&app, &token, parts[0]).await, (200, json!({"accepted": 100, "rejected": 0})));
    let first = used_wh(&db, ana).await;
    assert!((60..=99).contains(&first), "{first}");
    assert_eq!(push(&app, &token, parts[0]).await.0, 200);
    assert_eq!(used_wh(&db, ana).await, first, "a repeated batch");
    let mut last = parts[2].to_vec();
    last.reverse();
    push(&app, &token, &last).await;
    let done = used_wh(&db, ana).await;
    assert!((260..=299).contains(&done), "the counter recovers the piece that is missing: {done}");
    push(&app, &token, parts[1]).await;
    assert_eq!(used_wh(&db, ana).await, done, "a late batch");
    push(&app, &token, parts[3]).await;
    let done = used_wh(&db, ana).await;
    assert!((330..=360).contains(&done), "{done}");

    // Every power is kept, and one counter per slot, except in the piece that came late.
    let count = async |sql: &'static str| -> i64 { sqlx::query_scalar(sql).fetch_one(&db).await.unwrap() };
    assert_eq!(count("SELECT count(*) FROM power_fine").await, 361);
    let samples = count("SELECT count(*) FROM energy_samples").await;
    assert!((9..=11).contains(&samples), "{samples}");
    let close: Vec<Value> = (0..5).map(|i| sent_reading(0, start + TimeDelta::seconds(i), 1.0)).collect();
    push(&app, &token, &close).await;
    assert_eq!(count("SELECT count(*) FROM power_fine").await, 361, "too close to add anything");

    // An outage of an hour and a half: what was used is recovered.
    push(&app, &token, &[sent_reading(0, start + TimeDelta::minutes(150), 2000.0)]).await;
    assert_eq!(used_wh(&db, ana).await, 1000);

    // The oldest meters were added at minus infinity.
    sqlx::query("UPDATE devices SET created_at = '-infinity'").execute(&db).await.unwrap();
    let r = push(&app, &token, &[sent_reading(0, Utc::now() + TimeDelta::days(1), 9e6)]).await;
    assert_eq!(r, (200, json!({"accepted": 0, "rejected": 1})));
    // A batch with something wrong stores nothing.
    let r = push(&app, &token, &[sent_reading(0, Utc::now(), 3000.0), sent_reading(-1, start, 0.0)]).await;
    assert_eq!(r.0, 400);
    assert_eq!(used_wh(&db, ana).await, 1000);
}

#[sqlx::test]
async fn a_gateway_has_limits(db: PgPool) {
    let app = api::router(state(db.clone(), None, None));
    user(&db, "ana@example.com").await;
    let c = login(&app, "ana@example.com").await;
    let (_, token) = gateway(&app, &c).await;
    let (_, second) = gateway(&app, &c).await;
    let now = Utc::now();
    // Many made-up devices: only the last ones are remembered.
    let made_up = |from: i32| -> Vec<Value> {
        (from..from + 40)
            .map(|i| {
                json!({"device": format!("aparato {i}"), "channel": 0, "taken_at": now + TimeDelta::seconds(i64::from(i)),
                       "power_w": 1.0, "total_wh": 1.0})
            })
            .collect()
    };
    assert_eq!(push(&app, &token, &made_up(0)).await.0, 200);
    assert_eq!(push(&app, &token, &made_up(40)).await.0, 200);
    let seen: (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE external_id = 'aparato 79') FROM gateway_seen",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(seen, (50, 1));
    let big = vec![sent_reading(0, now, 1.0); 400];
    assert_eq!(push(&app, &token, &big).await.0, 413);
    for _ in 0..57 {
        assert_eq!(push(&app, &token, &[]).await.0, 200);
    }
    assert_eq!(push(&app, &token, &[]).await.0, 429);
    assert_eq!(push(&app, &second, &[]).await.0, 200, "each one has its own limit");
    for _ in 0..3 {
        gateway(&app, &c).await;
    }
    let r = call(&app, Method::POST, "/api/gateways", &c, json!({"name": "Otro"})).await;
    assert_eq!(r.status, 400);
}

#[sqlx::test]
async fn a_cloud_meter_moves_to_a_gateway_with_its_history(db: PgPool) {
    let shelly = MockServer::start().await;
    same_meter_twice(&shelly, 1000.0, 0.0).await;
    let s = state(db.clone(), Some(&shelly.uri()), None);
    let app = api::router(s.clone());
    let ana = user(&db, "ana@example.com").await;
    let c = login(&app, "ana@example.com").await;
    let cloud = json!({"server": "a.shelly.cloud", "auth_key": "clave", "device_id": "aabbccddeeff"});
    let mut meter = String::new();
    for channel in [1, 0] {
        let mut body = cloud.clone();
        body["name"] = json!(format!("Pinza {channel}"));
        body["channel"] = json!(channel);
        let r = call(&app, Method::POST, "/api/shelly/meters", &c, body).await;
        meter = r.body["id"].as_str().unwrap().to_owned();
    }
    // The last cloud reading was 20 minutes ago.
    sqlx::query("UPDATE energy_samples SET taken_at = taken_at - interval '20 minutes'")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("UPDATE devices SET created_at = created_at - interval '1 day'").execute(&db).await.unwrap();

    let (id, token) = gateway(&app, &c).await;
    let uri = format!("/api/shelly/meters/{meter}/source");
    let to_gateway = json!({"gateway": id});
    let put = async |body: &Value| call(&app, Method::PUT, &uri, &c, body.clone()).await.status;
    assert_eq!(put(&to_gateway).await, 400, "it hasn't sent anything");
    let minutes = |m: i64| Utc::now() - TimeDelta::minutes(m);
    push(&app, &token, &[sent_reading(0, minutes(11), 1100.0)]).await;
    assert_eq!(put(&to_gateway).await, 400, "the other clamp would stop being read");
    push(&app, &token, &[sent_reading(1, minutes(11), 10.0)]).await;
    assert_eq!(used_wh(&db, ana).await, 0, "until it moves, the cloud's readings are the ones that count");
    assert_eq!(put(&to_gateway).await, 204);

    let used = minutes(1);
    push(&app, &token, &[sent_reading(0, used, 1300.0), sent_reading(1, used, 10.0)]).await;
    assert_eq!(used_wh(&db, ana).await, 300, "counted once since the last cloud reading");
    let shown = call(&app, Method::GET, "/api/shelly", &c, Value::Null).await.body;
    assert!(shown["meters"].as_array().unwrap().iter().all(|m| m["gateway"] == "Casa"));
    assert_eq!(shown["meters"].as_array().unwrap().len(), 2);
    assert_eq!(shown["server"], Value::Null, "the cloud key is no longer needed");

    // The cloud is no longer asked.
    same_meter_twice(&shelly, 9999.0, 0.0).await;
    jobs::poll_meters(&s).await.unwrap();
    jobs::poll_fine(&s, Utc::now()).await.unwrap();
    assert!(shelly.received_requests().await.unwrap().is_empty());
    assert_eq!(used_wh(&db, ana).await, 300);

    // And back: the gateway's readings no longer count.
    same_meter_twice(&shelly, 1350.0, 0.0).await;
    assert_eq!(put(&cloud).await, 204);
    assert_eq!(used_wh(&db, ana).await, 350);
    push(&app, &token, &[sent_reading(0, Utc::now() + TimeDelta::seconds(90), 8000.0)]).await;
    assert_eq!(used_wh(&db, ana).await, 350);
}

#[sqlx::test]
async fn cost_uses_the_price_of_each_hour(db: PgPool) {
    let s = state(db.clone(), None, None);
    let u = user(&db, "a@example.com").await;
    let dev: Uuid = sqlx::query_scalar(
        "INSERT INTO devices (user_id, source_id, external_id, channel) VALUES ($1, (SELECT id FROM sources WHERE user_id = $1), 'abc', 0) RETURNING id",
    )
    .bind(u)
    .fetch_one(&db)
    .await
    .unwrap();
    let read = |wh| Reading { power_w: 1.0, total_wh: wh, ..Default::default() };
    for (t, wh) in [
        (at(24, 9, 55, 0), 1000.0),
        (at(24, 10, 5, 0), 3000.0),
        (at(24, 10, 10, 0), 5.0), // Reset: neither adds nor subtracts.
        (at(24, 10, 15, 0), 1005.0),
        (at(24, 10, 15, 0), 9999.0), // Repeated reading: ignored.
    ] {
        energy::record(&db, u, dev, t, &read(wh)).await.unwrap();
    }
    let hours = async || energy::hours(&db, u, at(24, 0, 0, 0), at(25, 0, 0, 0)).await.unwrap();
    let before = hours().await;
    assert_eq!(before.iter().map(|h| h.wh.round()).collect::<Vec<_>>(), [1000.0, 2000.0]);
    assert!(before.iter().all(|h| h.cost.is_none()), "sin precio no se inventa el coste");

    seed_prices(&s, day(24)).await;
    let f = 1.0511269632 * 1.21;
    for (h, expected) in hours().await.iter().zip([0.110 * f, 2.0 * 0.111 * f]) {
        let cost = f64::try_from(h.cost.unwrap()).unwrap();
        assert!((cost - expected).abs() < 1e-4, "{cost} vs {expected}");
        let base = f64::try_from(h.cost_base.unwrap()).unwrap();
        assert!((base - expected / f).abs() < 1e-4, "{base}");
    }
}

#[sqlx::test]
async fn daily_notice_is_sent_once(db: PgPool) {
    let tg = MockServer::start().await;
    Mock::given(path("/botTOKEN/sendPhoto"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {}})))
        .mount(&tg)
        .await;
    let s = state(db.clone(), None, Some(&tg.uri()));
    let u = user(&db, "a@example.com").await;
    sqlx::query("UPDATE notification_channels SET kind = 'telegram', address = '42' WHERE user_id = $1")
        .bind(u)
        .execute(&db)
        .await
        .unwrap();

    let now = at(23, 19, 30, 0);
    jobs::enqueue_daily(&s, now).await.unwrap();
    assert_eq!(notify::deliver_due(&s, now).await.unwrap(), 0, "sin precios no hay aviso");
    seed_prices(&s, day(24)).await;
    for _ in 0..2 {
        jobs::enqueue_daily(&s, now).await.unwrap();
        notify::deliver_due(&s, now).await.unwrap();
    }
    let sent = tg.received_requests().await.unwrap();
    assert_eq!(sent.len(), 1);
    // A single request: chart and text together.
    let text = String::from_utf8_lossy(&sent[0].body);
    assert!(text.contains("name=\"chat_id\"\r\n\r\n42") && text.contains("PNG"));
    let image: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT image FROM notification_outbox").fetch_one(&db).await.unwrap();
    assert!(image.is_none(), "la imagen se borra al enviarla");
    assert!(text.contains("24/12/2026") && text.contains("Más baratas:\n  00:00  0,1272"), "{text}");
}

#[sqlx::test]
async fn failed_notice_is_retried_later(db: PgPool) {
    let s = state(db.clone(), None, None); // SMTP closed
    user(&db, "a@example.com").await;
    seed_prices(&s, day(24)).await;
    let now = at(23, 19, 30, 0);
    jobs::enqueue_daily(&s, now).await.unwrap();
    let deliver = async |t| notify::deliver_due(&s, t).await.unwrap();
    assert_eq!(deliver(now).await, 1);
    assert_eq!(deliver(now + TimeDelta::minutes(1)).await, 0);
    assert_eq!(deliver(now + TimeDelta::minutes(2)).await, 1);
    assert_eq!(deliver(at(25, 9, 0, 0)).await, 0, "un aviso pasado caduca");
}

async fn invite_code(db: &PgPool, user: Uuid, name: &str, code: &str) {
    sqlx::query(
        "WITH c AS (INSERT INTO notification_channels (user_id, kind, name) VALUES ($1, 'telegram', $2) RETURNING id)
         INSERT INTO recipient_invites SELECT $3, id, now() + interval '1 minute' FROM c",
    )
    .bind(user)
    .bind(name)
    .bind(crypto::hash_token(code))
    .execute(db)
    .await
    .unwrap();
}

#[sqlx::test]
async fn telegram_invites_work_once_and_support_several_people(db: PgPool) {
    let tg = MockServer::start().await;
    let msg = |id: i64, chat: i64, text: &str| json!({"update_id": id, "message": {"text": text, "chat": {"id": chat, "type": "private"}}});
    Mock::given(path("/botTOKEN/getUpdates"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": [
            msg(7, 42, "/start uno"), msg(8, 666, "/start uno"), msg(9, 42, "/start dos"), msg(10, 43, "/start dos")
        ]})))
        .mount(&tg)
        .await;
    Mock::given(path("/botTOKEN/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {}})))
        .mount(&tg)
        .await;
    let s = state(db.clone(), None, Some(&tg.uri()));
    let u = user(&db, "a@example.com").await;
    invite_code(&db, u, "Ana", "uno").await;
    invite_code(&db, u, "Luis", "dos").await;
    let mut offset = 0;
    bot::poll(&s, &mut offset).await.unwrap();
    assert_eq!(offset, 11);
    // Chat 42 also opened Luis's invitation, but didn't use it up.
    let chats: Vec<(String, String)> = sqlx::query_as(
        "SELECT name, address FROM notification_channels WHERE kind = 'telegram' AND verified_at IS NOT NULL ORDER BY name",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(chats, [("Ana".into(), "42".into()), ("Luis".into(), "43".into())]);
}

#[sqlx::test]
async fn recipients_are_private_and_limited(db: PgPool) {
    let app = api::router(state(db.clone(), None, None));
    let u = user(&db, "a@example.com").await;
    user(&db, "b@example.com").await;
    let (a, b) = (login(&app, "a@example.com").await, login(&app, "b@example.com").await);
    let mine = call(&app, Method::GET, "/api/channels", &a, Value::Null).await;
    let id = mine.body["recipients"][0]["id"].as_str().unwrap().to_owned();
    let uri = format!("/api/channels/{id}");
    let prefs = json!({"name": "X", "receives_prices": false, "receives_spending": true});
    assert_eq!(call(&app, Method::PUT, &uri, &b, prefs.clone()).await.status, 404);
    assert_eq!(call(&app, Method::DELETE, &uri, &b, Value::Null).await.status, 404);
    assert_eq!(call(&app, Method::POST, &format!("{uri}/test"), &b, Value::Null).await.status, 404);
    assert_eq!(call(&app, Method::PUT, &uri, &a, prefs).await.status, 204);
    let mine = call(&app, Method::GET, "/api/channels", &a, Value::Null).await;
    assert_eq!(mine.body["recipients"][0]["receives_spending"], true);

    let new = |email: &str| json!({"kind": "email", "name": "Y", "email": email, "receives_prices": true, "receives_spending": false});
    let r = call(&app, Method::POST, "/api/channels", &a, new("a@example.com")).await;
    assert_eq!(r.status, 400, "mail repetido");
    sqlx::query(
        "INSERT INTO notification_channels (user_id, kind, address) SELECT $1, 'email', i::text FROM generate_series(1, 19) i",
    )
    .bind(u)
    .execute(&db)
    .await
    .unwrap();
    let r = call(&app, Method::POST, "/api/channels", &a, new("c@example.com")).await;
    assert!(r.body["error"].as_str().unwrap().contains("máximo"));
}

#[sqlx::test]
async fn mail_recipient_gets_nothing_until_confirming_and_can_leave(db: PgPool) {
    let s = state(db.clone(), None, None);
    let app = api::router(s.clone());
    user(&db, "a@example.com").await;
    let cookie = login(&app, "a@example.com").await;
    seed_prices(&s, day(24)).await;
    let new = json!({"kind": "email", "name": "Ana", "email": "ana@example.com",
                     "receives_prices": true, "receives_spending": false});
    // SMTP closed: the invitation isn't sent, but stays pending so it can be resent.
    assert_eq!(call(&app, Method::POST, "/api/channels", &cookie, new).await.status, 502);
    let now = at(23, 19, 30, 0);
    let queued = async || {
        jobs::enqueue_daily(&s, now).await.unwrap();
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM notification_outbox o JOIN notification_channels c ON c.id = o.channel_id
             WHERE c.address = 'ana@example.com'",
        )
        .fetch_one(&db)
        .await
        .unwrap()
    };
    assert_eq!(queued().await, 0);

    sqlx::query("UPDATE recipient_invites SET token_hash = $1")
        .bind(crypto::hash_token("t"))
        .execute(&db)
        .await
        .unwrap();
    let confirm = || call(&app, Method::POST, "/api/recipients/confirm", "", json!({"token": "t"}));
    assert_eq!(confirm().await.status, 204);
    assert_eq!(confirm().await.status, 400, "un solo uso");
    assert_eq!(queued().await, 1);

    let id: Uuid =
        sqlx::query_scalar("SELECT id FROM notification_channels WHERE address = 'ana@example.com'")
            .fetch_one(&db)
            .await
            .unwrap();
    let leave =
        |token: String| call(&app, Method::POST, "/api/recipients/leave", "", json!({ "token": token }));
    assert_eq!(leave(format!("{}.00", id.simple())).await.status, 400);
    assert_eq!(leave(crypto::leave_token(&[1; 32], id)).await.status, 204);
    assert_eq!(queued().await, 0);
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM notification_channels").fetch_one(&db).await.unwrap();
    assert_eq!(left, 1, "solo se borra quien se da de baja");
}

async fn add_hours(db: &PgPool, user: Uuid, from: DateTime<Utc>, n: i32) {
    sqlx::query(
        "INSERT INTO energy_hourly SELECT $1, $2 + i * interval '1 hour', 1000, 'ES-PCB', 1.2, false
         FROM generate_series(0, $3 - 1) i",
    )
    .bind(user)
    .bind(from)
    .bind(n)
    .execute(db)
    .await
    .unwrap();
}

async fn add_meter(db: &PgPool, user: Uuid, sample: DateTime<Utc>) {
    sqlx::query(
        "WITH d AS (INSERT INTO devices (user_id, source_id, external_id, channel) VALUES ($1, (SELECT id FROM sources WHERE user_id = $1), 'abc', 0) RETURNING id)
         INSERT INTO energy_samples SELECT id, $2, 1, 250 FROM d",
    )
    .bind(user)
    .bind(sample)
    .execute(db)
    .await
    .unwrap();
}

#[sqlx::test]
async fn summary_is_opt_in_and_sent_once_after_eight(db: PgPool) {
    let s = state(db.clone(), None, None);
    let u = user(&db, "a@example.com").await;
    seed_prices(&s, day(23)).await;
    add_hours(&db, u, at(22, 23, 0, 0), 24).await;
    let queued = async |t| {
        jobs::enqueue_summaries(&s, t).await.unwrap();
        sqlx::query_as::<_, (String, String)>("SELECT subject, body FROM notification_outbox")
            .fetch_all(&db)
            .await
            .unwrap()
    };
    let nine = at(24, 8, 0, 0);
    add_meter(&db, u, at(23, 22, 58, 0)).await;
    assert!(queued(nine).await.is_empty(), "desactivado por defecto");

    sqlx::query("UPDATE notification_channels SET receives_spending = true").execute(&db).await.unwrap();
    assert!(queued(nine).await.is_empty(), "sin lecturas de hoy, ayer puede estar incompleto");
    sqlx::query("UPDATE energy_samples SET taken_at = $1").bind(at(24, 0, 5, 0)).execute(&db).await.unwrap();
    assert!(queued(at(24, 6, 59, 0)).await.is_empty(), "antes de las 8:00 no");
    queued(nine).await;
    let q = queued(nine).await;
    assert_eq!(q.len(), 1);
    // 24 kWh at an average of 0.1115 €/kWh, times 1.2 of taxes.
    assert_eq!(q[0].0, "Tu gasto del 23/12/2026: 3,21 €");
    assert!(q[0].1.contains("24,00 kWh") && !q[0].1.contains("Solo hay datos"), "{}", q[0].1);
}

#[sqlx::test]
async fn summary_waits_for_prices_until_noon(db: PgPool) {
    let s = state(db.clone(), None, None);
    let u = user(&db, "a@example.com").await;
    sqlx::query("UPDATE notification_channels SET receives_spending = true").execute(&db).await.unwrap();
    add_meter(&db, u, at(24, 0, 5, 0)).await;
    add_hours(&db, u, at(22, 23, 0, 0), 24).await;
    let subjects = async |t| {
        jobs::enqueue_summaries(&s, t).await.unwrap();
        sqlx::query_scalar::<_, String>("SELECT subject FROM notification_outbox")
            .fetch_all(&db)
            .await
            .unwrap()
    };
    assert!(subjects(at(24, 8, 0, 0)).await.is_empty());
    assert_eq!(subjects(at(24, 11, 0, 0)).await, ["Tu gasto del 23/12/2026: 24,00 kWh"]);
}

#[sqlx::test]
async fn bot_answers_only_linked_chats(db: PgPool) {
    let s = state(db.clone(), None, None);
    let u = user(&db, "a@example.com").await;
    sqlx::query("INSERT INTO notification_channels (user_id, kind, address, verified_at) VALUES ($1, 'telegram', '42', now())")
        .bind(u)
        .execute(&db)
        .await
        .unwrap();
    seed_prices(&s, day(24)).await;
    let now = at(24, 10, 30, 0);
    let ask = async |chat, text| bot::answer(&s, chat, text, Lang::Es, now).await.unwrap();

    assert!(ask("666", "/gasto").await.body.contains("no está vinculado"));
    let r = ask("42", "/ahora").await;
    assert!(
        r.body.contains("Ahora: 0,1412 €/kWh") && r.body.contains("lo más barato que queda"),
        "{}",
        r.body
    );
    let r = ask("42", "/HOY@wattmarea_bot").await;
    assert!(r.image.is_some() && r.body.contains("24/12/2026"));
    assert!(ask("42", "/manana").await.body.contains("20:15"));
    assert!(ask("42", "hola").await.body.contains("/ahora"));
    assert!(ask("42", "/gasto").await.body.contains("No tienes activado"));
    sqlx::query("UPDATE notification_channels SET receives_spending = true").execute(&db).await.unwrap();
    assert!(ask("42", "/gasto").await.body.contains("Conecta en Ajustes"));

    add_meter(&db, u, now).await;
    add_hours(&db, u, at(23, 23, 0, 0), 2).await;
    let r = ask("42", "/gasto").await;
    assert!(r.body.contains("250 W") && r.body.contains("Hoy: 0,24 € · 2,00 kWh"), "{}", r.body);
    assert!(ask("42", "/baja").await.body.contains("No recibirás"));
    assert!(ask("42", "/ahora").await.body.contains("no está vinculado"));
}

#[sqlx::test]
async fn closed_days_keep_their_cost_and_reopen_with_late_consumption(db: PgPool) {
    let s = state(db.clone(), None, None);
    let u = user(&db, "a@example.com").await;
    let zone = &ZONES[0];
    add_hours(&db, u, at(22, 23, 0, 0), 24).await;
    add_meter(&db, u, at(23, 22, 30, 0)).await;
    let closed = async || {
        jobs::close_days(&s, at(24, 9, 0, 0)).await.unwrap();
        sqlx::query_as::<_, (NaiveDate, f64, i64)>("SELECT day, kwh, hours FROM energy_daily")
            .fetch_all(&db)
            .await
            .unwrap()
    };
    let cost = async || {
        let d = energy::days(&db, u, zone, day(1), day(25)).await.unwrap();
        (d[&day(23)].cost, d[&day(23)].kwh)
    };
    assert!(closed().await.is_empty(), "faltan los precios");
    seed_prices(&s, day(23)).await;
    assert!(closed().await.is_empty(), "el medidor no ha leído después del día");
    let open_cost = cost().await;

    // 00:30 reading: half of the lost hour belongs to yesterday.
    let dev: Uuid = sqlx::query_scalar("SELECT id FROM devices").fetch_one(&db).await.unwrap();
    energy::record(
        &db,
        u,
        dev,
        at(23, 23, 0, 0),
        &Reading { power_w: 1.0, total_wh: 1.0, ..Default::default() },
    )
    .await
    .unwrap();
    assert_eq!(closed().await, [(day(23), 24.0, 24)]);
    assert_eq!(cost().await, open_cost, "cerrar no cambia el resultado");

    // Changing the prices later doesn't alter a closed day.
    sqlx::query("UPDATE prices SET price_mwh = 0").execute(&db).await.unwrap();
    assert_eq!(cost().await, open_cost);
    // Late usage: the day is reopened and recalculated.
    sqlx::query("UPDATE energy_samples SET taken_at = taken_at - interval '2 hours'")
        .execute(&db)
        .await
        .unwrap();
    energy::record(
        &db,
        u,
        dev,
        at(23, 23, 30, 0),
        &Reading { power_w: 1.0, total_wh: 5001.0, ..Default::default() },
    )
    .await
    .unwrap();
    let c = closed().await;
    assert!(c.len() == 1 && c[0].1 > 24.0, "{c:?}");
}

#[sqlx::test]
async fn changing_or_removing_the_meter_keeps_history(db: PgPool) {
    let shelly = MockServer::start().await;
    Mock::given(path("/v2/devices/api/get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "id": "abc", "online": 1, "status": {
                "em1:0": {"act_power": 500.0}, "em1data:0": {"total_act_energy": 1000.0},
                "em1:1": {"act_power": 20.0}, "em1data:1": {"total_act_energy": 10.0}
            }
        }])))
        .mount(&shelly)
        .await;
    let s = state(db.clone(), Some(&shelly.uri()), None);
    let app = api::router(s.clone());
    user(&db, "a@example.com").await;
    user(&db, "b@example.com").await;
    let (a, b) = (login(&app, "a@example.com").await, login(&app, "b@example.com").await);
    let connect = async |channel: i16| {
        let body = json!({"server": "x.shelly.cloud", "auth_key": "k", "device_id": "abc",
                          "channel": channel, "name": "General"});
        let r = call(&app, Method::POST, "/api/shelly/meters", &a, body).await;
        assert_eq!(r.status, 200);
        format!("/api/shelly/meters/{}", r.body["id"].as_str().unwrap())
    };
    let remove = async |uri: String| {
        assert_eq!(call(&app, Method::DELETE, &uri, &a, Value::Null).await.status, 204);
    };
    let samples = async |cookie| {
        let r = call(&app, Method::GET, "/api/energy/history?view=day", cookie, Value::Null).await;
        r.body["samples"].as_array().unwrap().len()
    };
    remove(connect(0).await).await;
    let second = connect(1).await;
    assert_eq!(samples(&a).await, 2);
    remove(second).await;
    assert_eq!(samples(&a).await, 2);
    assert_eq!(samples(&b).await, 0);
    let r = call(&app, Method::GET, "/api/shelly", &a, Value::Null).await;
    assert_eq!((&r.body["meters"], &r.body["server"]), (&json!([]), &Value::Null), "la clave se borra");
    jobs::poll_meters(&s).await.unwrap();
    assert_eq!(samples(&a).await, 2, "un medidor retirado no se lee");
    connect(1).await;
    assert_eq!(samples(&a).await, 3);
    jobs::cleanup(&s).await.unwrap();
}

#[sqlx::test]
async fn history_views_add_up(db: PgPool) {
    let s = state(db.clone(), None, None);
    let app = api::router(s.clone());
    let u = user(&db, "a@example.com").await;
    let cookie = login(&app, "a@example.com").await;
    // From 24 to 26 October: the 25th has 25 hours.
    let from = Utc.with_ymd_and_hms(2026, 10, 23, 22, 0, 0).unwrap();
    add_hours(&db, u, from, 24 + 25 + 24).await;
    seed_prices(&s, NaiveDate::from_ymd_opt(2026, 10, 25).unwrap()).await;
    jobs::close_days(&s, at(24, 9, 0, 0)).await.unwrap();
    let get = async |q: &str| {
        let uri = format!("/api/energy/history?{q}");
        call(&app, Method::GET, &uri, &cookie, Value::Null).await
    };
    let d = get("view=day&date=2026-10-25").await.body;
    assert_eq!(d["hours"].as_array().unwrap().len(), 25);
    let m = get("view=month&date=2026-10-25").await.body;
    let kwh: Vec<_> =
        m["days"].as_array().unwrap().iter().map(|d| d["total"]["kwh"].as_f64().unwrap()).collect();
    assert_eq!(kwh, [24.0, 25.0, 24.0]);
    assert_eq!(m["days"][1]["total"]["cost"], d["total"]["cost"]);
    let y = get("view=year&date=2026-10-25").await.body;
    assert_eq!(y["months"].as_array().unwrap().len(), 1);
    assert_eq!((&y["total"]["kwh"], &y["first"]), (&json!(73.0), &json!("2026-10-24")));
    assert_eq!(get("view=day&date=2999-01-01").await.status, 400);
}

struct Backup;

#[async_trait::async_trait]
impl PriceProvider for Backup {
    fn name(&self) -> &'static str {
        "backup"
    }
    fn splits_tolls(&self) -> bool {
        false
    }
    async fn fetch_day(&self, date: NaiveDate) -> anyhow::Result<Option<Vec<PricePoint>>> {
        let (from, _) = day_bounds(date, ZONES[0].tz);
        Ok(Some(
            ZONES
                .iter()
                .flat_map(|z| (0..24).map(move |h| (z, h)))
                .map(|(z, h)| PricePoint {
                    zone: z.id.into(),
                    starts_at: from + TimeDelta::hours(h),
                    duration_secs: 3600,
                    price_mwh: Decimal::ONE,
                    toll_mwh: None,
                    currency: "EUR".into(),
                    source: "backup".into(),
                })
                .collect(),
        ))
    }
}

#[sqlx::test]
async fn falls_back_when_esios_is_down(db: PgPool) {
    let esios = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(503)).mount(&esios).await;
    let primary = Esios::new(reqwest::Client::new(), &esios.uri());
    let service = PriceService::new(db, vec![Box::new(primary), Box::new(Backup)]);
    assert!(service.ensure_day(day(24)).await.unwrap());
    assert_eq!(service.day(&ZONES[0], day(24)).await.unwrap()[0].source, "backup");
    // It keeps asking ESIOS, the one that splits the tolls.
    assert!(service.ensure_day(day(24)).await.unwrap());
    assert_eq!(esios.received_requests().await.unwrap().len(), 2);
}

/// Account with a 1000 W main meter and a 400 W plug. Each reading raises the counters by 100 and 40 Wh.
async fn two_sources(db: &PgPool) -> (MockServer, AppState, Router, Uuid, String) {
    let shelly = MockServer::start().await;
    let n = std::sync::atomic::AtomicU32::new(0);
    Mock::given(path("/v2/devices/api/get"))
        .respond_with(move |_: &wiremock::Request| {
            let i = f64::from(n.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
            ResponseTemplate::new(200).set_body_json(json!([
                {"id": "abc", "online": 1, "status": {
                    "em1:0": {"act_power": 1000.0 + i, "aprt_power": 1100.0, "voltage": 230.0},
                    "em1data:0": {"total_act_energy": 100.0 * i}}},
                {"id": "enchufe", "online": 1, "status": {
                    "switch:0": {"apower": 400.0, "aenergy": {"total": 40.0 * i}}}}
            ]))
        })
        .mount(&shelly)
        .await;
    let s = state(db.clone(), Some(&shelly.uri()), None);
    let app = api::router(s.clone());
    let u = user(db, "a@example.com").await;
    let cookie = login(&app, "a@example.com").await;
    (shelly, s, app, u, cookie)
}

#[sqlx::test]
async fn the_plan_sets_the_pace_the_history_and_the_meters(db: PgPool) {
    let (shelly, s, app, u, cookie) = two_sources(&db).await;
    let add = async |device: &str| {
        let body = json!({"server": "x.shelly.cloud", "auth_key": "k", "device_id": device,
                          "channel": 0, "name": device});
        call(&app, Method::POST, "/api/shelly/meters", &cookie, body).await
    };
    let run = async |sql: &'static str| sqlx::query(sql).execute(&db).await.unwrap();
    let requests = async || shelly.received_requests().await.unwrap().len();
    let fine = async || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM power_fine").fetch_one(&db).await.unwrap()
    };
    assert_eq!(add("abc").await.status, 200);
    run("UPDATE users SET assistant_enabled = true").await;

    // The default plan keeps the fast readings for 14 days.
    run("INSERT INTO power_fine (device_id, taken_at, power_w)
         SELECT id, now() - d * interval '1 day', 1 FROM devices, unnest(ARRAY[3, 13, 15]) d")
    .await;
    jobs::cleanup(&s).await.unwrap();
    assert_eq!(fine().await, 2);

    run("INSERT INTO plans VALUES ('small', 10, 30, 2, 1)").await;
    run("UPDATE users SET plan = 'small'").await;
    jobs::cleanup(&s).await.unwrap();
    assert_eq!(fine().await, 0);

    let r = add("enchufe").await;
    assert_eq!(
        (r.status, &r.body["error"]),
        (StatusCode::BAD_REQUEST, &json!("El máximo de medidores de tu cuenta es 1."))
    );

    // Every 10 minutes: it isn't time after 5, and it is after 10, even if the last one ended a bit late.
    let n = requests().await;
    run("UPDATE devices SET last_poll_at = now() - interval '5 minutes'").await;
    jobs::poll_meters(&s).await.unwrap();
    assert_eq!(requests().await, n);
    run("UPDATE devices SET last_poll_at = now() - interval '9 minutes 40 seconds'").await;
    jobs::poll_meters(&s).await.unwrap();
    assert_eq!(requests().await, n + 1);

    // Fast ones, every 30 seconds.
    let now = Utc::now();
    jobs::poll_fine(&s, now).await.unwrap();
    assert_eq!((requests().await, fine().await), (n + 2, 1));
    jobs::poll_fine(&s, now + TimeDelta::seconds(20)).await.unwrap();
    assert_eq!(requests().await, n + 2);
    jobs::poll_fine(&s, now + TimeDelta::seconds(35)).await.unwrap();
    assert_eq!((requests().await, fine().await), (n + 3, 2));

    // Another account keeps the default plan.
    let b = user(&db, "b@example.com").await;
    let plans: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, plan FROM users ORDER BY created_at").fetch_all(&db).await.unwrap();
    assert_eq!(plans, [(u, "small".into()), (b, "default".into())]);
}

#[sqlx::test]
async fn sub_meters_never_add_to_the_house_total(db: PgPool) {
    let (shelly, s, app, u, cookie) = two_sources(&db).await;
    let add = async |device: &str, excluded: bool, key: &str| {
        let server = if key.is_empty() { "" } else { "x.shelly.cloud" };
        let body = json!({"server": server, "auth_key": key, "device_id": device,
                          "channel": 0, "name": device, "excluded": excluded});
        call(&app, Method::POST, "/api/shelly/meters", &cookie, body).await
    };
    assert_eq!(add("enchufe", true, "").await.status, 400, "la primera vez hace falta la clave");
    assert_eq!(add("abc", false, "k").await.status, 200);
    assert_eq!(add("enchufe", true, "").await.status, 200, "después usa la guardada");
    assert_eq!(add("ABC", true, "").await.status, 400, "canal repetido");

    let before = shelly.received_requests().await.unwrap().len();
    jobs::poll_meters(&s).await.unwrap();
    assert_eq!(shelly.received_requests().await.unwrap().len(), before + 1, "una petición para los dos");

    let sum = async |q: &'static str| sqlx::query_scalar::<_, f64>(q).fetch_one(&db).await.unwrap();
    // Since their first reading: the main meter rises 3 times and the plug 2.
    assert!((sum("SELECT sum(wh) FROM energy_hourly").await - 300.0).abs() < 1e-6);
    assert!((sum("SELECT sum(wh) FROM device_hourly").await - 80.0).abs() < 1e-6);
    let e = call(&app, Method::GET, "/api/energy", &cookie, Value::Null).await;
    assert_eq!(e.body["power"]["watts"], 1003.0, "el enchufe no se suma");
    assert!(energy::samples(&db, u, at(1, 0, 0, 0), Utc::now()).await.unwrap().iter().all(|x| x.1 >= 1000.0));

    // Two main meters do add up, and a moment with only one of them isn't drawn.
    sqlx::query("UPDATE devices SET role = 'main'").execute(&db).await.unwrap();
    let e = call(&app, Method::GET, "/api/energy", &cookie, Value::Null).await;
    assert_eq!(e.body["power"]["watts"], 1403.0);
    let last = energy::samples(&db, u, at(1, 0, 0, 0), Utc::now()).await.unwrap().pop().unwrap();
    assert_eq!(last.1, 1403.0);
}

#[sqlx::test]
async fn an_unplugged_sub_meter_breaks_nothing(db: PgPool) {
    let s = state(db.clone(), None, None);
    let u = user(&db, "a@example.com").await;
    seed_prices(&s, day(23)).await;
    add_hours(&db, u, at(22, 23, 0, 0), 24).await;
    add_meter(&db, u, at(24, 0, 5, 0)).await;
    sqlx::query("INSERT INTO devices (user_id, source_id, external_id, channel, role) VALUES ($1, (SELECT id FROM sources WHERE user_id = $1), 'enchufe', 0, 'sub')")
        .bind(u)
        .execute(&db)
        .await
        .unwrap();
    jobs::close_days(&s, at(24, 9, 0, 0)).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM energy_daily").fetch_one(&db).await.unwrap();
    assert_eq!(n, 1, "el día se cierra aunque el enchufe no responda");
}

#[sqlx::test]
async fn one_offline_device_does_not_hide_the_others(db: PgPool) {
    let shelly = MockServer::start().await;
    Mock::given(path("/v2/devices/api/get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "abc", "online": 1, "status": {"pm1:0": {"apower": 5.0, "aenergy": {"total": 1.0}}}},
            {"id": "roto", "online": 0, "status": {}}
        ])))
        .mount(&shelly)
        .await;
    let s = state(db, Some(&shelly.uri()), None);
    let r = s.shelly.read_many("a.shelly.cloud", "k", &["roto", "ABC", "otro"]).await.unwrap();
    assert!(r[0].as_ref().unwrap_err().to_string().contains("desconectado"));
    assert_eq!(r[1].as_ref().unwrap()[0].power_w, 5.0);
    assert!(r[2].as_ref().unwrap_err().to_string().contains("no aparece"));
}

#[sqlx::test]
async fn fine_readings_are_opt_in_and_back_off(db: PgPool) {
    let (shelly, s, app, u, cookie) = two_sources(&db).await;
    let body = json!({"server": "x.shelly.cloud", "auth_key": "k", "device_id": "abc",
                      "channel": 0, "name": "General"});
    assert_eq!(call(&app, Method::POST, "/api/shelly/meters", &cookie, body).await.status, 200);
    let count = async || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM power_fine").fetch_one(&db).await.unwrap()
    };
    let now = Utc::now();
    jobs::poll_fine(&s, now).await.unwrap();
    assert_eq!(count().await, 0, "desactivado por defecto");

    let on = json!({"enabled": true});
    assert_eq!(call(&app, Method::PUT, "/api/assistant", &cookie, on).await.status, 204);
    for _ in 0..3 {
        jobs::poll_fine(&s, now).await.unwrap();
    }
    let r = call(&app, Method::GET, "/api/assistant", &cookie, Value::Null).await.body;
    assert_eq!((&r["enabled"], &r["readings"]["count"]), (&json!(true), &json!(3)));
    assert_eq!(r["readings"]["has_apparent"], true);
    // The simulator changes on each reading, 1.1 s apart because of Shelly's limit.
    let median = r["readings"]["refresh_median"].as_f64().unwrap();
    assert!((1.0..5.0).contains(&median), "{median}");

    // Shelly rate-limits: it waits longer each time. Each reading is two requests, with its retry.
    shelly.reset().await;
    Mock::given(path("/v2/devices/api/get")).respond_with(ResponseTemplate::new(429)).mount(&shelly).await;
    let requests = async || shelly.received_requests().await.unwrap().len();
    jobs::poll_fine(&s, now).await.unwrap();
    jobs::poll_fine(&s, now + TimeDelta::seconds(19)).await.unwrap();
    assert_eq!(requests().await, 2);
    jobs::poll_fine(&s, now + TimeDelta::seconds(20)).await.unwrap();
    jobs::poll_fine(&s, now + TimeDelta::seconds(59)).await.unwrap();
    assert_eq!(requests().await, 4);

    // Another account can't delete my data.
    user(&db, "b@example.com").await;
    let other = login(&app, "b@example.com").await;
    call(&app, Method::DELETE, "/api/assistant", &other, Value::Null).await;
    assert_eq!(count().await, 3);
    call(&app, Method::DELETE, "/api/assistant", &cookie, Value::Null).await;
    assert_eq!(count().await, 0);
    assert!(!energy::samples(&db, u, at(1, 0, 0, 0), Utc::now()).await.unwrap().is_empty());
}

#[sqlx::test]
async fn excluded_meters_show_up_by_device(db: PgPool) {
    let (_shelly, s, app, u, cookie) = two_sources(&db).await;
    let add = async |body: Value| {
        let r = call(&app, Method::POST, "/api/shelly/meters", &cookie, body).await;
        assert_eq!(r.status, 200);
        r.body["id"].as_str().unwrap().to_owned()
    };
    add(json!({"server": "x.shelly.cloud", "auth_key": "k", "device_id": "abc", "channel": 0, "name": "Casa"}))
        .await;
    let plug = add(json!({"device_id": "Enchufe", "channel": 0, "name": "Línea", "excluded": true,
                          "appliances": ["oven", "dryer", "oven"]}))
    .await;
    seed_prices(&s, ZONES[0].today(Utc::now())).await;
    jobs::poll_meters(&s).await.unwrap();

    let get = async |view: &str, cookie: &str| {
        let uri = format!("/api/energy/devices?view={view}");
        call(&app, Method::GET, &uri, cookie, Value::Null).await.body
    };
    let kwh = |v: &Value| v["kwh"].as_f64().unwrap();
    let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-6, "{a} != {b}");
    for view in ["day", "month", "year"] {
        let r = get(view, &cookie).await;
        let d = &r["devices"][0];
        assert_eq!((&d["name"], &d["appliances"]), (&json!("Línea"), &json!(["dryer", "oven"])));
        near(kwh(&d["total"]), 0.04);
        for field in ["kwh", "cost", "cost_base"] {
            let v = |t: &Value| t[field].as_f64().unwrap();
            near(v(&d["total"]) + v(&r["rest"]), v(&r["total"]));
            assert!(v(&r["total"]) > 0.0);
        }
        let series: f64 = d["series"].as_object().unwrap().values().map(kwh).sum();
        near(series, 0.04);
        let slots = r["slots"].as_array().unwrap();
        assert!(d["series"].as_object().unwrap().keys().all(|k| slots.contains(&json!(k))));
        assert!(d["since"].is_string());
    }
    assert_eq!(get("day&date=2026-12-01", &cookie).await["devices"], json!([]), "aún no existía");
    user(&db, "b@example.com").await;
    let other = login(&app, "b@example.com").await;
    assert_eq!(get("day", &other).await["devices"], json!([]));

    // No longer excluded: it adds up from now on and the past doesn't change.
    let before = get("day", &cookie).await;
    let settings = |excluded: bool| json!({"name": "Línea", "excluded": excluded, "appliances": ["oven"]});
    let uri = format!("/api/shelly/meters/{plug}");
    assert_eq!(call(&app, Method::PUT, &uri, &other, settings(false)).await.status, 404);
    assert_eq!(
        call(&app, Method::PUT, &uri, &cookie, json!({"name": "a", "appliances": ["x"]})).await.status,
        400
    );
    assert_eq!(call(&app, Method::PUT, &uri, &cookie, settings(false)).await.status, 204);
    let after = get("day", &cookie).await;
    assert_eq!(after["total"], before["total"]);
    assert_eq!(after["devices"][0]["total"], before["devices"][0]["total"]);
    assert_eq!(after["devices"][0]["active"], false);
    jobs::poll_meters(&s).await.unwrap(); // First baseline of the new stage.
    let base = kwh(&get("day", &cookie).await["total"]);
    jobs::poll_meters(&s).await.unwrap();
    near(kwh(&get("day", &cookie).await["total"]), base + 0.14);

    // And it is excluded again, without duplicating the row.
    let meters = call(&app, Method::GET, "/api/shelly", &cookie, Value::Null).await.body["meters"].clone();
    let line = meters.as_array().unwrap().iter().find(|m| m["name"] == "Línea").unwrap().clone();
    assert_eq!((&line["excluded"], &line["power_w"]), (&json!(false), &json!(400.0)));
    let uri = format!("/api/shelly/meters/{}", line["id"].as_str().unwrap());
    assert_eq!(call(&app, Method::PUT, &uri, &cookie, settings(true)).await.status, 204);
    jobs::poll_meters(&s).await.unwrap();
    jobs::poll_meters(&s).await.unwrap();
    let r = get("day", &cookie).await;
    assert_eq!(r["devices"].as_array().unwrap().len(), 1);
    near(kwh(&r["devices"][0]["total"]), 0.08);
    let _ = u;
}

#[sqlx::test]
async fn device_costs_match_the_house_on_a_25_hour_day(db: PgPool) {
    let s = state(db.clone(), None, None);
    let app = api::router(s.clone());
    let u = user(&db, "a@example.com").await;
    let cookie = login(&app, "a@example.com").await;
    let date = NaiveDate::from_ymd_opt(2026, 10, 25).unwrap();
    add_hours(&db, u, day_bounds(date, ZONES[0].tz).0, 25).await;
    seed_prices(&s, date).await;
    // A clamp that counts the same as the home, and another that overcounts because of the time offset.
    sqlx::query(
        "WITH d AS (INSERT INTO devices (user_id, source_id, external_id, channel, role)
                    VALUES ($1, (SELECT id FROM sources WHERE user_id = $1), 'a', 0, 'sub'), ($1, (SELECT id FROM sources WHERE user_id = $1), 'b', 0, 'sub') RETURNING id, external_id)
         INSERT INTO device_hourly SELECT d.id, hour, CASE external_id WHEN 'a' THEN wh ELSE 1 END
         FROM d, energy_hourly",
    )
    .bind(u)
    .execute(&db)
    .await
    .unwrap();
    let uri = "/api/energy/devices?view=day&date=2026-10-25";
    let r = call(&app, Method::GET, uri, &cookie, Value::Null).await.body;
    assert_eq!(r["devices"][0]["series"].as_object().unwrap().len(), 25);
    assert_eq!(r["devices"][0]["total"]["cost"], r["total"]["cost"]);
    assert_eq!((&r["rest"]["kwh"], &r["rest"]["cost"]), (&json!(0.0), &json!(0.0)), "nunca negativo");
}

#[sqlx::test]
async fn standby_ignores_partial_days_and_warns_once(db: PgPool) {
    let s = state(db.clone(), None, None);
    let app = api::router(s.clone());
    let u = user(&db, "a@example.com").await;
    user(&db, "b@example.com").await;
    sqlx::query("UPDATE notification_channels SET receives_spending = true").execute(&db).await.unwrap();
    let zone = ZONES[0];
    // Two clamps that add up and one excluded. Finished days: 1 is yesterday.
    let now = Utc::now();
    let today = zone.today(now);
    let devices: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO devices (user_id, source_id, external_id, channel, role, created_at)
         SELECT $1, (SELECT id FROM sources WHERE user_id = $1), 'em', n, CASE WHEN n < 2 THEN 'main' ELSE 'sub' END, '-infinity'
         FROM generate_series(0, 2) n RETURNING id",
    )
    .bind(u)
    .fetch_all(&db)
    .await
    .unwrap();
    // 20% of the day idle and the rest with appliances running.
    let fill = async |ago: u64, floor: f64, hours: f64| {
        let (from, to) = day_bounds(today - chrono::Days::new(ago), zone.tz);
        for d in &devices {
            sqlx::query(
                "INSERT INTO energy_samples (device_id, taken_at, total_wh, power_w)
                 SELECT $1, t, 0, CASE WHEN extract(epoch from t)::bigint / 300 % 5 = 0 THEN $4 ELSE 900 END
                 FROM generate_series($2, $2 + $3 * interval '1 hour', interval '5 minutes') t WHERE t < $5",
            )
            .bind(d)
            .bind(from)
            .bind(hours)
            .bind(floor / 2.0)
            .bind(to)
            .execute(&db)
            .await
            .unwrap();
        }
    };
    for ago in 4..=10 {
        fill(ago, 60.0, 25.0).await;
    }
    fill(11, 5.0, 12.0).await; // Half a day: it doesn't count.
    seed_prices(&s, today - chrono::Days::new(1)).await;
    let a = login(&app, "a@example.com").await;
    let get = async |cookie: &str| {
        let r = call(&app, Method::GET, "/api/energy/standby", cookie, Value::Null).await;
        assert_eq!(r.status, 200);
        r.body
    };
    let r = get(&a).await;
    assert_eq!((&r["watts"], &r["days_used"]), (&json!(60.0), &json!(7)), "{r}");
    assert_eq!(r["days"].as_array().unwrap().len(), 7);
    // 60 W all year is 525.6 kWh. Average price of the test day, about 0.11 €/kWh.
    assert!((r["kwh_year"].as_f64().unwrap() - 525.6).abs() < 1e-6);
    let (base, cost) = (r["year"]["cost_base"].as_f64().unwrap(), r["year"]["cost"].as_f64().unwrap());
    assert!((55.0..62.0).contains(&base), "{base}");
    assert!((cost / base - 1.2718636).abs() < 1e-6);
    let noon = day_bounds(today, zone.tz).0 + TimeDelta::hours(12);
    let sent = async || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM notification_outbox WHERE kind = 'standby'")
            .fetch_one(&db)
            .await
            .unwrap()
    };
    jobs::enqueue_standby(&s, noon).await.unwrap();
    assert_eq!(sent().await, 0);

    // It rises for three days: a single notification, even if the rise continues the next day.
    for ago in 1..=3 {
        fill(ago, 100.0, 25.0).await;
    }
    assert_eq!(get(&a).await["rise"], json!({"before": 60.0, "now": 100.0}));
    jobs::enqueue_standby(&s, noon - TimeDelta::hours(6)).await.unwrap();
    assert_eq!(sent().await, 0, "de madrugada no se avisa");
    for h in [0, 1, 24] {
        jobs::enqueue_standby(&s, noon + TimeDelta::hours(h)).await.unwrap();
    }
    assert_eq!(sent().await, 1);

    // Another account sees nothing of mine.
    let r = get(&login(&app, "b@example.com").await).await;
    assert_eq!((&r["watts"], &r["days"]), (&Value::Null, &json!([])));
    // With solar panels, the clamp doesn't measure what the home uses.
    sqlx::query("UPDATE energy_samples SET power_w = -500 WHERE taken_at = (SELECT max(taken_at) FROM energy_samples)")
        .execute(&db)
        .await
        .unwrap();
    let r = get(&a).await;
    assert_eq!((&r["exports"], &r["watts"]), (&json!(true), &Value::Null));
}

#[sqlx::test]
async fn usage_shows_when_each_device_was_on(db: PgPool) {
    let s = state(db.clone(), None, None);
    let app = api::router(s.clone());
    let u = user(&db, "a@example.com").await;
    user(&db, "b@example.com").await;
    let cookie = login(&app, "a@example.com").await;
    let date = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
    seed_prices(&s, date).await; // They rise every hour: 8 cheap, 8 medium and 8 expensive.
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO devices (user_id, source_id, external_id, channel, role, name, created_at)
         VALUES ($1, (SELECT id FROM sources WHERE user_id = $1), 'Horno', 0, 'sub', 'Horno', '-infinity'), ($1, (SELECT id FROM sources WHERE user_id = $1), 'casa', 0, 'main', 'Casa', '-infinity')
         RETURNING id",
    )
    .bind(u)
    .fetch_all(&db)
    .await
    .unwrap();
    // From 6:00 to 12:00 Madrid time, 5 W idle and 1200 W from 7:30 to 8:30, straddling two bands.
    // The readings from 10:00 to 11:00 are missing.
    let start = day_bounds(date, ZONES[0].tz).0;
    let mut wh = 0.0;
    for i in 0..=72 {
        let minute = 360 + i * 5;
        wh += if (455..=510).contains(&minute) { 100.0 } else { 5.0 / 12.0 };
        if (605..660).contains(&minute) {
            continue;
        }
        for id in &ids {
            let r = Reading { power_w: 0.0, total_wh: wh, ..Default::default() };
            energy::record(&db, u, *id, start + TimeDelta::minutes(minute), &r).await.unwrap();
        }
    }
    let get = async |query: &str, cookie: &str| {
        call(&app, Method::GET, &format!("/api/energy/usage?{query}"), cookie, Value::Null).await
    };
    let time = |h: i64, m: i64| start + TimeDelta::minutes(h * 60 + m);
    let parse = |v: &Value| v.as_str().unwrap().parse::<DateTime<Utc>>().unwrap();

    let r = get("range=24h&to=2026-12-01T23:00:00Z", &cookie).await.body;
    let devices = r["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1, "solo las excluidas");
    let d = &devices[0];
    let segments = d["segments"].as_array().unwrap();
    let seen: Vec<_> =
        segments.iter().map(|x| (parse(&x["from"]), parse(&x["to"]), x["band"].as_str().unwrap())).collect();
    assert_eq!(seen, [(time(7, 30), time(8, 0), "low"), (time(8, 0), time(8, 30), "mid")]);
    assert_eq!(d["on_secs"], 3600);
    assert!((d["kwh"].as_f64().unwrap() - 1.2).abs() < 1e-6);
    // 0.6 kWh at 107 €/MWh and 0.6 at 108, before taxes.
    assert!((d["cost_base"].as_f64().unwrap() - 0.129).abs() < 1e-5, "{d}");
    let measured: Vec<_> =
        d["measured"].as_array().unwrap().iter().map(|m| (parse(&m[0]), parse(&m[1]))).collect();
    assert_eq!(measured, [(time(6, 0), time(10, 0)), (time(11, 0), time(12, 0))]);

    // Zooming out, one mark per hour, per 6 hours or per day, with the same total.
    for (range, marks) in [("1w", 2), ("1m", 2), ("3m", 1), ("6m", 1), ("1y", 1)] {
        let r = get(&format!("range={range}&to=2026-12-02T10:00:00Z"), &cookie).await.body;
        let d = &r["devices"][0];
        assert_eq!(d["segments"].as_array().unwrap().len(), marks, "{range}");
        assert_eq!(d["on_secs"], 3600, "{range}");
    }
    // The window trims the use that was already running.
    let r = get("range=24h&to=2026-12-02T07:00:00Z", &cookie).await.body;
    assert_eq!(r["devices"][0]["on_secs"], 1800);

    let other = login(&app, "b@example.com").await;
    assert_eq!(get("range=1m", &other).await.body["devices"], json!([]));
    assert_eq!(get("range=2h", &cookie).await.status, 400);
    assert_eq!(get("range=24h&to=1990-01-01T00:00:00Z", &cookie).await.status, 400);
}

/// Readings every 10 s: each (second, watts) lasts until the next.
async fn fine(db: &PgPool, device: Uuid, from: DateTime<Utc>, levels: &[(i64, f64)], until: i64) {
    let secs: Vec<i64> = levels.iter().map(|l| l.0).collect();
    let watts: Vec<f64> = levels.iter().map(|l| l.1).collect();
    sqlx::query(
        "INSERT INTO power_fine (device_id, taken_at, power_w)
         SELECT $1, $2 + s * interval '1 second',
                (SELECT w FROM unnest($3::bigint[], $4::float8[]) l(f, w) WHERE f <= s ORDER BY f DESC LIMIT 1)
         FROM generate_series(0, $5, 10) s",
    )
    .bind(device)
    .bind(from)
    .bind(secs)
    .bind(watts)
    .bind(until)
    .execute(db)
    .await
    .unwrap();
}

/// A home with the assistant on and a simulated Telegram, linked to chat 42.
async fn assistant_home(db: &PgPool) -> (MockServer, AppState, Router, Uuid, Uuid, String) {
    let tg = MockServer::start().await;
    let ok = ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {}}));
    Mock::given(method("POST")).respond_with(ok).mount(&tg).await;
    let s = state(db.clone(), None, Some(&tg.uri()));
    let app = api::router(s.clone());
    let u = user(db, "a@example.com").await;
    let cookie = login(&app, "a@example.com").await;
    let main: Uuid = sqlx::query_scalar(
        "INSERT INTO devices (user_id, source_id, external_id, channel, name) VALUES ($1, (SELECT id FROM sources WHERE user_id = $1), 'x', 0, 'General') RETURNING id",
    )
    .bind(u)
    .fetch_one(db)
    .await
    .unwrap();
    let channel: Uuid = sqlx::query_scalar(
        "INSERT INTO notification_channels (user_id, kind, name, address, verified_at)
         VALUES ($1, 'telegram', 'Ana', '42', now()) RETURNING id",
    )
    .bind(u)
    .fetch_one(db)
    .await
    .unwrap();
    let body = json!({"enabled": true, "channel": channel, "appliances": ["washer", "dishwasher", "hob"]});
    assert_eq!(call(&app, Method::PUT, "/api/assistant", &cookie, body).await.status, 204);
    (tg, s, app, u, main, cookie)
}

/// Two heating phases two hours apart: 02:10 and 04:20, Madrid time.
const DISHWASHER: &[(i64, f64)] = &[(0, 120.0), (600, 2150.0), (1140, 125.0), (8400, 2170.0), (8800, 120.0)];

async fn sent(tg: &MockServer) -> Vec<Value> {
    let r = tg.received_requests().await.unwrap();
    r.iter().map(|r| serde_json::from_slice(&r.body).unwrap()).collect()
}

#[sqlx::test]
async fn assistant_asks_once_by_day_and_learns_from_the_answer(db: PgPool) {
    let (tg, s, _app, u, main, _) = assistant_home(&db).await;
    fine(&db, main, at(20, 1, 0, 0), DISHWASHER, 14_400).await;
    let now = at(20, 5, 0, 0);
    assistant::detect(&s, now).await.unwrap();
    assistant::detect(&s, now + TimeDelta::minutes(5)).await.unwrap();
    let rows: Vec<assistant::Activation> = assistant::recent(&db, u, at(19, 0, 0, 0)).await.unwrap();
    assert_eq!(rows.len(), 1, "repetir no duplica: {rows:?}");
    let a = &rows[0];
    assert_eq!((a.started_at, a.ended_at, a.heats.len()), (at(20, 1, 10, 0), at(20, 3, 26, 40), 2));
    assert!((a.wh - 530.0).abs() < 15.0, "{}", a.wh);
    assert_eq!(a.best().unwrap().0, "dishwasher");

    // At night it doesn't ask. Afterwards, only once.
    assistant::ask(&s, now).await.unwrap();
    assert!(sent(&tg).await.is_empty());
    let morning = at(20, 8, 5, 0);
    assistant::ask(&s, morning).await.unwrap();
    assistant::ask(&s, morning + TimeDelta::minutes(5)).await.unwrap();
    let q = sent(&tg).await;
    assert_eq!(q.len(), 1);
    assert_eq!(q[0]["chat_id"], "42");
    let text = q[0]["text"].as_str().unwrap();
    assert!(text.starts_with("Hoy a las 02:10") && text.contains("2 veces, 16 min en total"), "{text}");
    let button = &q[0]["reply_markup"]["inline_keyboard"][0][0];
    assert_eq!(button["text"], "Lavavajillas");
    let data = button["callback_data"].as_str().unwrap();
    assert!(data.len() <= 64, "límite de Telegram");

    // Another chat can't answer, or make up an appliance.
    let press = async |chat: &str, data: &str, at| {
        assistant::press(&s, chat, data, Lang::Es, at).await.unwrap().map(|r| r.text)
    };
    assert_eq!(press("43", data, morning).await, None);
    assert_eq!(press("42", &format!("a:{}:cohete", a.id), morning).await, None);
    assert!(press("42", data, morning + TimeDelta::hours(25)).await.unwrap().contains("caducado"));
    // «Otro…» shows the whole list and the question stays open.
    let more =
        assistant::press(&s, "42", &format!("a:{}:more", a.id), Lang::Es, morning).await.unwrap().unwrap();
    assert!(more.text.contains("02:10"), "{}", more.text);
    let names: Vec<_> = more.buttons.iter().map(|b| b.0.as_str()).collect();
    assert!(names.contains(&"Secador de pelo") && names.contains(&"Ninguno de estos"), "{names:?}");
    assert!(more.buttons.iter().all(|b| b.1.len() <= 64));
    assert!(press("42", data, morning).await.unwrap().contains("lavavajillas"));
    assert!(press("42", &format!("a:{}:hob", a.id), morning).await.unwrap().contains("respondida"));
    assert_eq!(assistant::hits(&db, u).await.unwrap(), [("dishwasher".to_owned(), 1, 1)]);

    // The next day, more certain thanks to the example.
    fine(&db, main, at(21, 1, 0, 0), DISHWASHER, 14_400).await;
    assistant::detect(&s, at(21, 5, 0, 0)).await.unwrap();
    let rows = assistant::recent(&db, u, at(19, 0, 0, 0)).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].best().unwrap().1 > a.best().unwrap().1);
    assert_eq!(rows[1].label.as_deref(), Some("dishwasher"), "la respuesta no se pierde");
}

/// Runs the bot with these updates, each with its chat, the language of its app and its text.
async fn chat(s: &AppState, tg: &MockServer, messages: &[(i64, &str, &str)]) -> Vec<Value> {
    tg.reset().await;
    let updates: Vec<_> = (1..)
        .zip(messages)
        .map(|(id, (chat, app, text))| {
            json!({"update_id": id, "message": {"text": text, "from": {"language_code": app},
                                                "chat": {"id": chat, "type": "private"}}})
        })
        .collect();
    let result = |r: Value| ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": r}));
    Mock::given(path("/botTOKEN/getUpdates")).respond_with(result(json!(updates))).mount(tg).await;
    Mock::given(path("/botTOKEN/sendMessage")).respond_with(result(json!({}))).mount(tg).await;
    bot::poll(s, &mut 0).await.unwrap();
    sent(tg).await.split_off(1)
}

#[sqlx::test]
async fn each_person_gets_the_notices_in_their_language(db: PgPool) {
    let s = state(db.clone(), None, None);
    let app = api::router(s.clone());
    let u = user(&db, "a@example.com").await;
    let c = login(&app, "a@example.com").await;
    sqlx::query(
        "INSERT INTO notification_channels (user_id, kind, name, address, verified_at, language)
         VALUES ($1, 'telegram', 'Bo', '42', now(), 'en')",
    )
    .bind(u)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("UPDATE notification_channels SET receives_spending = true").execute(&db).await.unwrap();
    seed_prices(&s, day(23)).await;
    seed_prices(&s, day(24)).await;
    add_meter(&db, u, at(24, 0, 5, 0)).await;
    add_hours(&db, u, at(22, 23, 0, 0), 24).await;
    jobs::enqueue_daily(&s, at(23, 19, 30, 0)).await.unwrap();
    jobs::enqueue_summaries(&s, at(24, 8, 0, 0)).await.unwrap();
    let texts = async |lang: &str| -> Vec<(String, String, bool)> {
        sqlx::query_as(
            "SELECT o.subject, o.body, o.image IS NOT NULL FROM notification_outbox o
             JOIN notification_channels c ON c.id = o.channel_id WHERE c.language = $1 ORDER BY o.kind",
        )
        .bind(lang)
        .fetch_all(&db)
        .await
        .unwrap()
    };
    let (es, en) = (texts("es").await, texts("en").await);
    assert_eq!((es.len(), en.len()), (2, 2));
    assert!(es[0].0.starts_with("Luz del 24/12/2026: media 0,") && es[0].2, "{es:?}");
    assert!(en[0].0.starts_with("Electricity on 24/12/2026: average 0.") && en[0].2, "{en:?}");
    assert!(en[0].1.contains("\n\nCheapest:\n") && en[0].1.contains("\n\nEvery hour:\n  00:00  0."));
    assert!(es[1].0.starts_with("Tu gasto del 23/12/2026: ") && es[1].0.ends_with(" €"), "{es:?}");
    assert!(en[1].0.starts_with("Your spending on 23/12/2026: €"), "{en:?}");
    assert!(en[1].1.contains("\n\n24.00 kWh\n") && en[1].1.contains("meter rental"), "{en:?}");
    // Nothing is left halfway.
    for text in en.iter().flat_map(|m| [&m.0, &m.1]) {
        assert!(
            !text.contains(['á', 'é', 'í', 'ó', 'ú', 'ñ', '¿', ',']) || text.contains(", with"),
            "{text}"
        );
    }

    // The language is chosen for each person, and leaving it out doesn't change it.
    let list = call(&app, Method::GET, "/api/channels", &c, Value::Null).await.body;
    let bo = &list["recipients"][0];
    assert_eq!((&bo["name"], &bo["language"]), (&json!("Bo"), &json!("en")));
    let uri = format!("/api/channels/{}", bo["id"].as_str().unwrap());
    let set = async |language: Value| {
        let mut body = json!({"name": "Bo", "receives_prices": true, "receives_spending": true});
        if !language.is_null() {
            body["language"] = language;
        }
        let status = call(&app, Method::PUT, &uri, &c, body).await.status;
        let list = call(&app, Method::GET, "/api/channels", &c, Value::Null).await.body;
        (status.as_u16(), list["recipients"][0]["language"].as_str().unwrap().to_owned())
    };
    assert_eq!(set(Value::Null).await, (204, "en".into()));
    assert_eq!(set(json!("es")).await, (204, "es".into()));
    let (status, kept) = set(json!("fr")).await;
    assert!((400..500).contains(&status) && kept == "es", "{status}");
}

#[sqlx::test]
async fn the_bot_talks_in_the_language_of_each_chat(db: PgPool) {
    let (tg, s, _app, u, main, _) = assistant_home(&db).await;
    let ana = [(42, "en", "/tomorrow"), (42, "en", "/ayuda")];
    let r = chat(&s, &tg, &ana).await;
    assert!(r[0]["text"].as_str().unwrap().contains("20:15, hora de Madrid"), "{r:?}");
    assert!(r[1]["text"].as_str().unwrap().contains("/ahora: "), "the chosen one, not the app's: {r:?}");

    sqlx::query("UPDATE notification_channels SET language = 'en'").execute(&db).await.unwrap();
    invite_code(&db, u, "Bo", "code").await;
    sqlx::query("UPDATE notification_channels SET language = 'en' WHERE name = 'Bo'")
        .execute(&db)
        .await
        .unwrap();
    let messages = [
        (42, "es", "/mañana"),
        (42, "es", "/help"),
        (42, "es", "/teach"),
        (42, "es", "/spending"),
        (43, "es", "/start code"),
        (7, "en-GB", "/now"),
        (7, "es", "/now"),
        (7, "en", "/start code"),
    ];
    let r = chat(&s, &tg, &messages).await;
    let expected = [
        "Tomorrow's prices are published at about 20:15, Madrid time.",
        "/now: Price right now\n/today: ",
        "Which appliance are you going to turn on?",
        "The home's spending isn't turned on for you.",
        "Done. You will get the Wattmarea notifications here.\n\nYou can ask me:",
        "This chat isn't linked.",
        "Este chat no está vinculado.",
        "The link isn't valid or has expired.",
    ];
    assert_eq!(r.len(), expected.len());
    for (r, text) in r.iter().zip(expected) {
        assert!(r["text"].as_str().unwrap().contains(text), "{text}: {r}");
    }
    assert_eq!(r[2]["reply_markup"]["inline_keyboard"][0][0]["text"], "Washing machine");

    // The assistant's question and its answer.
    fine(&db, main, at(20, 1, 0, 0), DISHWASHER, 14_400).await;
    assistant::detect(&s, at(20, 5, 0, 0)).await.unwrap();
    tg.reset().await;
    let ok = ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {}}));
    Mock::given(method("POST")).respond_with(ok).mount(&tg).await;
    let now = at(20, 8, 5, 0);
    assistant::ask(&s, now).await.unwrap();
    let q = &sent(&tg).await[0];
    let text = q["text"].as_str().unwrap();
    assert!(
        text.starts_with("Today at 02:10 something turned on: 2 times, 16 min in total, at about "),
        "{text}"
    );
    assert!(text.contains("I think it was: Dishwasher (") && text.ends_with("What was it?"), "{text}");
    let button = &q["reply_markup"]["inline_keyboard"][0][0];
    assert_eq!(button["text"], "Dishwasher");
    let data = button["callback_data"].as_str().unwrap();
    let reply = assistant::press(&s, "42", data, Lang::En, now).await.unwrap().unwrap();
    assert_eq!(reply.text, "Noted: at 02:10 it was: dishwasher. I'll use it as an example.");
}

/// Accepts emails and keeps them as they arrive.
async fn mail_server() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("smtp://{}", listener.local_addr().unwrap());
    let inbox = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mails = inbox.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mails = mails.clone();
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                write.write_all(b"220 test\r\n").await.unwrap();
                let mut mail: Option<String> = None;
                while let Ok(Some(line)) = lines.next_line().await {
                    let answer: &[u8] = match &mut mail {
                        Some(text) if line == "." => {
                            mails.lock().unwrap().push(std::mem::take(text));
                            mail = None;
                            b"250 ok\r\n"
                        }
                        Some(text) => {
                            *text += &format!("{line}\n");
                            continue;
                        }
                        None if line == "DATA" => {
                            mail = Some(String::new());
                            b"354 go\r\n"
                        }
                        None => b"250 ok\r\n",
                    };
                    if write.write_all(answer).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (url, inbox)
}

#[sqlx::test]
async fn account_emails_follow_the_language_of_the_web(db: PgPool) {
    let (smtp_url, inbox) = mail_server().await;
    let s = AppState::new(db.clone(), Config { smtp_url, ..config(None, None) }).unwrap();
    let app = api::router(s);
    let post = async |uri: &str, lang: &str, cookie: &str, body: Value| {
        let req = Request::post(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT_LANGUAGE, lang)
            .header(header::COOKIE, cookie)
            .body(Body::from(body.to_string()))
            .unwrap();
        app.clone().oneshot(req).await.unwrap().status().as_u16()
    };
    let mail = async || {
        for _ in 0..500 {
            if let Some(m) = inbox.lock().unwrap().pop() {
                return m.replace("=\n", "").replace("=3D", "=");
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("no email arrived");
    };
    let token = |mail: &str| {
        let rest = mail.split("token=").nth(1).expect("the email has a link");
        rest.split_whitespace().next().unwrap().to_owned()
    };
    let new = json!({"email": "bo@example.com", "password": "contraseña-larga"});
    assert_eq!(post("/api/auth/register", "en", "", new.clone()).await, 202);
    let m = mail().await;
    assert!(
        m.contains("Subject: Confirm your Wattmarea account") && m.contains("expires in 24 hours"),
        "{m}"
    );
    assert_eq!(post("/api/auth/verify", "en", "", json!({"token": token(&m)})).await, 204);
    let mine: (String, String) =
        sqlx::query_as("SELECT name, language FROM notification_channels").fetch_one(&db).await.unwrap();
    assert_eq!(mine, ("My email".into(), "en".into()));

    assert_eq!(post("/api/auth/register", "en", "", new).await, 202);
    assert!(mail().await.contains("Subject: You already have a Wattmarea account"));
    let me = json!({"email": "bo@example.com"});
    assert_eq!(post("/api/auth/forgot", "en", "", me.clone()).await, 202);
    assert!(mail().await.contains("Subject: Change your Wattmarea password"));
    assert_eq!(post("/api/auth/forgot", "es", "", me).await, 202);
    assert!(mail().await.contains("Abre este enlace para elegir otra"));

    // An invitation goes in the language of the invited person, whatever the web's.
    let cookie = login(&app, "bo@example.com").await;
    let invite = |email: &str, language: Value| {
        json!({"kind": "email", "name": "X", "email": email, "receives_prices": true,
               "receives_spending": false, "language": language})
    };
    assert_eq!(post("/api/channels", "es", &cookie, invite("x@example.com", json!("en"))).await, 200);
    assert!(mail().await.contains("Subject: Invitation to the Wattmarea notifications"));
    assert_eq!(post("/api/channels", "en", &cookie, invite("y@example.com", json!("es"))).await, 200);
    assert!(mail().await.contains("quiere que recibas avisos"));
    assert_eq!(post("/api/channels", "en", &cookie, invite("z@example.com", Value::Null)).await, 200);
    assert!(mail().await.contains("wants you to get Wattmarea notifications"));

    // The test message and the link to leave.
    let id: Uuid =
        sqlx::query_scalar("SELECT id FROM notification_channels WHERE address = 'bo@example.com'")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(post(&format!("/api/channels/{id}/test"), "es", &cookie, Value::Null).await, 204);
    let m = mail().await;
    assert!(m.contains("Wattmarea notifications work.") && m.contains("Stop these notifications: "), "{m}");
}

#[sqlx::test]
async fn announced_cycle_becomes_an_example(db: PgPool) {
    let (_tg, s, _app, u, main, _) = assistant_home(&db).await;
    let start = at(20, 1, 0, 0);
    assert_eq!(assistant::press(&s, "43", "p:washer", Lang::Es, start).await.unwrap(), None);
    assert!(
        assistant::press(&s, "42", "p:washer", Lang::Es, start)
            .await
            .unwrap()
            .unwrap()
            .text
            .contains("lavadora")
    );
    // A two-minute kettle before the washing machine doesn't count.
    let levels = [(0, 100.0), (300, 2100.0), (420, 100.0), (1200, 2100.0), (2100, 400.0), (3000, 100.0)];
    fine(&db, main, start, &levels, 7200).await;
    assistant::detect(&s, at(20, 3, 0, 0)).await.unwrap();
    let rows = assistant::recent(&db, u, start).await.unwrap();
    let labels: Vec<_> = rows.iter().map(|a| (a.started_at, a.label.as_deref())).collect();
    assert_eq!(labels, [(at(20, 1, 20, 0), Some("washer")), (at(20, 1, 5, 0), None)]);
    let pending: Option<String> = sqlx::query_scalar("SELECT profile_kind FROM users WHERE id = $1")
        .bind(u)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(pending, None, "solo vale para un ciclo");
}

#[sqlx::test]
async fn grouped_appliances_are_not_looked_for_in_the_house(db: PgPool) {
    let (_tg, s, _app, u, main, _) = assistant_home(&db).await;
    let group: Uuid = sqlx::query_scalar(
        "INSERT INTO devices (user_id, source_id, external_id, channel, name, role, appliances)
         VALUES ($1, (SELECT id FROM sources WHERE user_id = $1), 'x', 1, 'Cocina', 'sub', '{oven,microwave}') RETURNING id",
    )
    .bind(u)
    .fetch_one(&db)
    .await
    .unwrap();
    let start = at(20, 1, 0, 0);
    fine(&db, main, start, &[(0, 100.0), (600, 1300.0), (760, 100.0)], 3600).await;
    fine(&db, group, start, &[(0, 2.0), (600, 1202.0), (760, 2.0)], 3600).await;
    assistant::detect(&s, at(20, 2, 0, 0)).await.unwrap();
    let rows = assistant::recent(&db, u, start).await.unwrap();
    assert_eq!(rows.len(), 1, "una vez, no también en la casa: {rows:?}");
    assert_eq!(rows[0].meter.as_deref(), Some("Cocina"));
    assert_eq!(rows[0].best().unwrap().0, "microwave");
    assert!(rows[0].guesses.iter().all(|g| ["oven", "microwave", "unknown"].contains(&g.0.as_str())));
}

#[sqlx::test]
async fn assistant_answers_are_private(db: PgPool) {
    let (tg, s, app, u, main, cookie) = assistant_home(&db).await;
    // Real dates: the web app only shows the last 14 days.
    let start = Utc::now() - TimeDelta::hours(5);
    fine(&db, main, start, DISHWASHER, 14_400).await;
    assistant::detect(&s, Utc::now()).await.unwrap();
    let get =
        async |c: &str| call(&app, Method::GET, "/api/assistant/activations", c, Value::Null).await.body;
    let r = get(&cookie).await;
    let uri = format!("/api/assistant/activations/{}", r["activations"][0]["id"].as_str().unwrap());
    user(&db, "b@example.com").await;
    let other = login(&app, "b@example.com").await;
    assert_eq!(get(&other).await["activations"], json!([]));
    let put =
        async |c: &str, kind: Value| call(&app, Method::PUT, &uri, c, json!({"kind": kind})).await.status;
    assert_eq!(put(&other, json!("hob")).await, 404);
    assert_eq!(put(&cookie, json!("cohete")).await, 400);
    assert_eq!(put(&cookie, json!("hob")).await, 204);
    let r = get(&cookie).await;
    assert_eq!(r["activations"][0]["label"], "hob");
    assert_eq!(r["hits"], json!([{"kind": "hob", "right": 0, "total": 1}]), "se había equivocado");
    assert_eq!(put(&cookie, Value::Null).await, 204);
    assert_eq!(get(&cookie).await["hits"], json!([]));

    // Only one of your own Telegram chats can be chosen, and when turned off it doesn't ask.
    let mine: Uuid = sqlx::query_scalar("SELECT id FROM notification_channels WHERE address = '42'")
        .fetch_one(&db)
        .await
        .unwrap();
    let set = async |c: &str, body: Value| call(&app, Method::PUT, "/api/assistant", c, body).await.status;
    assert_eq!(set(&other, json!({"enabled": true, "channel": mine})).await, 400);
    assert_eq!(set(&cookie, json!({"enabled": true, "appliances": ["cohete"]})).await, 400);
    assert_eq!(set(&cookie, json!({"enabled": false})).await, 204);
    assistant::ask(&s, Utc::now()).await.unwrap();
    assert!(sent(&tg).await.is_empty());
    let r = call(&app, Method::GET, "/api/assistant", &cookie, Value::Null).await.body;
    assert_eq!((&r["channel"], r["appliances"].as_array().unwrap().len()), (&json!(mine), 3), "se conservan");

    call(&app, Method::DELETE, "/api/assistant", &cookie, Value::Null).await;
    assert!(assistant::recent(&db, u, start - TimeDelta::days(1)).await.unwrap().is_empty());
}

#[sqlx::test]
async fn bot_handles_the_profile_menu_and_buttons(db: PgPool) {
    let (tg, s, _app, u, _main, _) = assistant_home(&db).await;
    tg.reset().await;
    let updates = json!({"ok": true, "result": [
        {"update_id": 1, "message": {"chat": {"id": 42, "type": "private"}, "text": "/perfilar"}},
        {"update_id": 2, "message": {"chat": {"id": 7, "type": "private"}, "text": "/perfilar"}},
        {"update_id": 3, "callback_query": {"id": "q", "data": "p:hob",
            "message": {"message_id": 9, "chat": {"id": 42, "type": "private"}}}},
    ]});
    Mock::given(path("/botTOKEN/getUpdates"))
        .respond_with(ResponseTemplate::new(200).set_body_json(updates))
        .mount(&tg)
        .await;
    let ok = ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": true}));
    Mock::given(method("POST")).respond_with(ok).mount(&tg).await;
    let mut offset = 0;
    bot::poll(&s, &mut offset).await.unwrap();
    assert_eq!(offset, 4);
    let r = sent(&tg).await;
    let menu = r[1]["reply_markup"]["inline_keyboard"].to_string();
    assert!(menu.contains("p:washer") && menu.contains("p:hob") && !menu.contains("p:oven"), "{menu}");
    assert!(r[2]["text"].as_str().unwrap().contains("persona elegida"));
    assert_eq!((&r[3]["callback_query_id"], &r[4]["message_id"]), (&json!("q"), &json!(9)));
    let kind: String = sqlx::query_scalar("SELECT profile_kind FROM users WHERE id = $1")
        .bind(u)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(kind, "hob");
}

#[sqlx::test]
async fn detected_appliances_come_out_of_the_rest_of_the_house(db: PgPool) {
    let (_tg, s, app, u, main, cookie) = assistant_home(&db).await;
    let group: Uuid = sqlx::query_scalar(
        "INSERT INTO devices (user_id, source_id, external_id, channel, name, role, appliances)
         VALUES ($1, (SELECT id FROM sources WHERE user_id = $1), 'X', 1, 'Cocina', 'sub', '{oven,microwave}') RETURNING id",
    )
    .bind(u)
    .fetch_one(&db)
    .await
    .unwrap();
    seed_prices(&s, day(20)).await;
    // From 2:00 to 6:00 in Madrid: dishwasher in the home and oven on the kitchen clamp.
    let start = at(20, 1, 0, 0);
    let oven = [(0, 0.0), (3600, 2000.0), (5400, 0.0)];
    let house = [
        (0, 120.0),
        (600, 2150.0),
        (1140, 125.0),
        (3600, 2125.0),
        (5400, 125.0),
        (8400, 2170.0),
        (8800, 120.0),
    ];
    fine(&db, main, start, &house, 14_400).await;
    fine(&db, group, start, &oven, 14_400).await;
    sqlx::query(
        "INSERT INTO energy_hourly (user_id, hour, wh, zone, tax_factor, estimated)
         SELECT $1, $2 + i * interval '1 hour', w, 'ES-PCB', 1.21, false
         FROM unnest(ARRAY[420, 1120, 350, 120]) WITH ORDINALITY t(w, n), LATERAL (SELECT n - 1 AS i) x",
    )
    .bind(u)
    .bind(start)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO device_hourly VALUES ($1, $2, 1000)")
        .bind(group)
        .bind(at(20, 2, 0, 0))
        .execute(&db)
        .await
        .unwrap();
    assistant::detect(&s, at(20, 5, 0, 0)).await.unwrap();
    let get = async |uri: &str| call(&app, Method::GET, uri, &cookie, Value::Null).await.body;
    let day_view = "/api/energy/devices?view=day&date=2026-12-20";
    let line = "/api/energy/usage?range=24h&to=2026-12-20T12:00:00Z";
    let kwh = |v: &Value| v["kwh"].as_f64().unwrap();

    // Unconfirmed, it doesn't count.
    let before = get(day_view).await;
    assert_eq!(before["devices"].as_array().unwrap().len(), 1);
    assert_eq!(get(line).await["devices"].as_array().unwrap().len(), 1);

    for a in assistant::recent(&db, u, start).await.unwrap() {
        let kind = if a.meter.is_some() { "oven" } else { "dishwasher" };
        assert!(assistant::set_label(&db, u, a.id, Some(kind)).await.unwrap());
    }
    let r = get(day_view).await;
    let list = r["devices"].as_array().unwrap();
    let find = |name: &str| list.iter().find(|d| d["name"] == name).unwrap();
    let dish = find("Lavavajillas");
    // 540 s at 2027 W and 400 s at 2047 W.
    assert!((kwh(&dish["total"]) - 0.532).abs() < 0.005, "{dish}");
    assert_eq!((&dish["uses"], &dish["total"]["estimated"]), (&json!(1), &json!(true)));
    let kitchen = find("Cocina");
    assert_eq!((kwh(&kitchen["total"]), &kitchen["uses"]), (1.0, &Value::Null));
    assert_eq!(kitchen["parts"][0]["kind"], "oven");
    assert!((kwh(&kitchen["parts"][0]["total"]) - 1.0).abs() < 0.01);
    assert_eq!(list.len(), 2, "el horno no se suma otra vez");
    for f in ["kwh", "cost", "cost_base"] {
        let v = |t: &Value| t[f].as_f64().unwrap();
        let sum = v(&dish["total"]) + v(&kitchen["total"]) + v(&r["rest"]);
        assert!((sum - v(&r["total"])).abs() < 1e-5, "{f}");
        assert_eq!(v(&r["total"]), v(&before["total"]), "el total de la casa no cambia");
    }
    let known = get("/api/assistant/activations").await["identified"].clone();
    // Dishwasher and oven; from the clamp with several appliances only what is recognized counts.
    assert!((kwh(&known) - 1.532).abs() < 0.015, "{known}");
    assert!((known["total_kwh"].as_f64().unwrap() - 2.01).abs() < 1e-6);
    let slots = r["slots"].as_array().unwrap();
    assert!(dish["series"].as_object().unwrap().keys().all(|k| slots.contains(&json!(k))));

    let r = get(line).await;
    let rows: Vec<_> = r["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (d["name"].as_str().unwrap(), d["detected"].as_bool().unwrap(), d["on_secs"].as_i64().unwrap())
        })
        .collect();
    assert_eq!(rows, [("Cocina", false, 0), ("Horno (en Cocina)", true, 1800), ("Lavavajillas", true, 940)]);
    // In English the appliance changes and the name the user gave to the meter doesn't.
    for (uri, name) in [(line, "Oven (in Cocina)"), (day_view, "Dishwasher")] {
        let req =
            Request::builder().uri(uri).header(header::COOKIE, &cookie).header(header::ACCEPT_LANGUAGE, "en");
        let res = app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let r: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(r["devices"].as_array().unwrap().iter().any(|d| d["name"] == name), "{name}");
    }

    // With less usage measured in that hour, the estimate is trimmed.
    sqlx::query("UPDATE energy_hourly SET wh = 100 WHERE hour = $1").bind(start).execute(&db).await.unwrap();
    let r = get(day_view).await;
    let dish = r["devices"].as_array().unwrap().iter().find(|d| d["name"] == "Lavavajillas").unwrap().clone();
    assert!((kwh(&dish["total"]) - (0.1 + 0.2275)).abs() < 0.005, "{dish}");
}

#[sqlx::test]
async fn the_power_of_a_day_says_what_was_on_and_its_price(db: PgPool) {
    let (_tg, s, app, u, main, cookie) = assistant_home(&db).await;
    let plug: Uuid = sqlx::query_scalar(
        "INSERT INTO devices (user_id, source_id, external_id, channel, name, role, appliances, created_at)
         VALUES ($1, (SELECT id FROM sources WHERE user_id = $1), 'x', 1, 'Termo', 'sub', '{water_heater}', '-infinity')
         RETURNING id",
    )
    .bind(u)
    .fetch_one(&db)
    .await
    .unwrap();
    seed_prices(&s, day(20)).await;
    let start = at(20, 1, 0, 0);
    fine(&db, main, start, DISHWASHER, 14_400).await;
    fine(&db, plug, start, &[(0, 0.0), (600, 50.0), (1200, 0.0)], 14_400).await;
    assistant::detect(&s, at(20, 5, 0, 0)).await.unwrap();
    // Later there are only the counter's readings: 25 Wh in five minutes, 300 W.
    for (m, wh) in [(0, 1000.0), (5, 1025.0)] {
        sqlx::query(
            "INSERT INTO energy_samples (device_id, taken_at, total_wh, power_w) VALUES ($1, $2, $3, 9)",
        )
        .bind(main)
        .bind(at(20, 12, m, 0))
        .bind(wh)
        .execute(&db)
        .await
        .unwrap();
    }
    let get = async |c: &str, uri: &str| call(&app, Method::GET, uri, c, Value::Null).await;
    let uri = "/api/energy/power?date=2026-12-20";
    let r = get(&cookie, uri).await.body;
    let watts = r["watts"].as_array().unwrap();
    // The day starts at 23:00 UTC of the 19th.
    let minute = |t: DateTime<Utc>| (t - at(19, 23, 0, 0)).num_minutes() as usize;
    assert_eq!(watts.len(), 1440);
    assert_eq!(
        (&watts[minute(at(20, 12, 2, 0))], &watts[minute(at(20, 12, 5, 0))]),
        (&json!(300.0), &Value::Null)
    );

    let uses = r["uses"].as_array().unwrap();
    let find = |state: &str| uses.iter().find(|x| x["state"] == state);
    let heater = find("measured").unwrap();
    assert_eq!((&heater["meter"], &heater["activation"]), (&json!("Termo"), &Value::Null));
    assert!((heater["kwh"].as_f64().unwrap() - 50.0 / 6000.0).abs() < 1e-6, "{heater}");
    let found = uses.iter().find(|x| !x["activation"].is_null()).unwrap();
    // Everything that is on fits in the home's power.
    for (i, total) in watts.iter().enumerate().filter(|(_, w)| !w.is_null()) {
        let sum: f64 = uses
            .iter()
            .map(|x| {
                i.checked_sub(x["first"].as_u64().unwrap() as usize)
                    .and_then(|k| x["watts"][k].as_f64())
                    .unwrap_or_default()
            })
            .sum();
        assert!(sum <= total.as_f64().unwrap() + 0.2, "minute {i}: {sum} of {total}");
    }
    let prices = r["prices"].as_array().unwrap();
    assert_eq!(
        (prices.len(), &prices[2]["at"], &prices[2]["price_base"]),
        (24, &json!("2026-12-20T01:00:00Z"), &json!(0.102))
    );
    assert!(prices[2]["price"].as_f64() > prices[2]["price_base"].as_f64() && !prices[2]["band"].is_null());

    // What a person answers gives it its name.
    let id = found["activation"].as_str().unwrap();
    let put = format!("/api/assistant/activations/{id}");
    assert_eq!(call(&app, Method::PUT, &put, &cookie, json!({"kind": "dishwasher"})).await.status, 204);
    let r = get(&cookie, uri).await.body;
    let named = r["uses"].as_array().unwrap().iter().find(|x| x["activation"] == id).unwrap().clone();
    assert_eq!((&named["kind"], &named["state"]), (&json!("dishwasher"), &json!("confirmed")));

    user(&db, "b@example.com").await;
    let other = login(&app, "b@example.com").await;
    let r = get(&other, uri).await.body;
    assert_eq!(r["uses"], json!([]));
    assert!(r["watts"].as_array().unwrap().iter().all(Value::is_null));
    assert_eq!(get(&cookie, "/api/energy/power?date=1999-01-01").await.status, 400);
}

/// It has every day except the 10th, and counts the requests.
struct Archive(std::sync::Arc<std::sync::Mutex<Vec<NaiveDate>>>);
#[async_trait::async_trait]
impl PriceProvider for Archive {
    fn name(&self) -> &'static str {
        "archive"
    }
    async fn fetch_day(&self, date: NaiveDate) -> anyhow::Result<Option<Vec<PricePoint>>> {
        self.0.lock().unwrap().push(date);
        if date.format("%d").to_string() == "10" {
            anyhow::bail!("caído");
        }
        let mut out = Vec::new();
        for zone in ZONES {
            let (from, to) = day_bounds(date, zone.tz);
            out.extend((0..(to - from).num_hours()).map(|h| PricePoint {
                zone: zone.id.into(),
                starts_at: from + TimeDelta::hours(h),
                duration_secs: 3600,
                price_mwh: Decimal::from(100 + h),
                toll_mwh: None,
                currency: "EUR".into(),
                source: "archive".into(),
            }));
        }
        Ok(Some(out))
    }
}

#[sqlx::test]
async fn past_prices_are_downloaded_once_when_opened(db: PgPool) {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut s = state(db.clone(), None, None);
    s.prices = std::sync::Arc::new(PriceService::new(db.clone(), vec![Box::new(Archive(asked.clone()))]));
    let app = api::router(s);
    user(&db, "a@example.com").await;
    let cookie = login(&app, "a@example.com").await;
    let get = async |query: &str| {
        call(&app, Method::GET, &format!("/api/prices/history?{query}"), &cookie, Value::Null).await
    };
    let count = || asked.lock().unwrap().len();

    // A Sunday with a clock change, its Monday-to-Sunday week and its month.
    let r = get("view=day&date=2025-10-26").await.body;
    assert_eq!((r["days"][0]["prices"].as_array().unwrap().len(), &r["missing"]), (25, &json!(0)));
    assert_eq!(r["days"][0]["prices"][0]["band"], "low");
    assert_eq!(count(), 1);
    let r = get("view=week&date=2025-10-26").await.body;
    assert_eq!((&r["from"], &r["to"]), (&json!("2025-10-20"), &json!("2025-10-26")));
    assert_eq!(r["days"].as_array().unwrap().len(), 7);
    assert_eq!(count(), 7, "solo los que faltaban");
    let r = get("view=month&date=2025-10-26").await.body;
    assert_eq!((r["days"].as_array().unwrap().len(), &r["missing"]), (30, &json!(1)), "el 10 falla");
    assert_eq!(r["days"][0]["prices"], json!([]));
    // Average of 100 to 123 €/MWh.
    assert_eq!(r["days"][0]["mean"]["base_kwh"], 0.1115);
    assert_eq!(
        (&r["days"][0]["min"]["base_kwh"], &r["days"][0]["max"]["base_kwh"]),
        (&json!(0.1), &json!(0.123))
    );
    assert_eq!(count(), 31);
    // Next to the price, what this home used in each hour or day. Another account's doesn't appear.
    let me: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'a@example.com'")
        .fetch_one(&db)
        .await
        .unwrap();
    let other = user(&db, "b@example.com").await;
    let morning: chrono::DateTime<Utc> = "2025-10-26T08:00:00Z".parse().unwrap();
    for (who, wh) in [(me, 750.0), (other, 9000.0)] {
        sqlx::query(
            "INSERT INTO energy_hourly (user_id, hour, wh, zone, tax_factor, estimated)
             VALUES ($1, $2, $3, 'ES-PCB', 1.2, false)",
        )
        .bind(who)
        .bind(morning)
        .bind(wh)
        .execute(&db)
        .await
        .unwrap();
    }
    let r = get("view=day&date=2025-10-26").await.body;
    let used: Vec<&Value> =
        r["days"][0]["prices"].as_array().unwrap().iter().filter(|p| !p["kwh"].is_null()).collect();
    assert_eq!(used.len(), 1);
    assert_eq!((&used[0]["kwh"], &used[0]["starts_at"]), (&json!(0.75), &json!("2025-10-26T08:00:00Z")));
    let r = get("view=week&date=2025-10-26").await.body;
    assert_eq!(r["days"][6]["prices"][10]["kwh"], 0.75);
    // The one that fails is retried, but not endlessly.
    for _ in 0..5 {
        get("view=day&date=2025-10-10").await;
    }
    assert_eq!(count(), 33);

    assert_eq!(get("view=day&date=2021-05-31").await.status, 400, "otra tarifa");
    assert_eq!(get("view=day&date=2999-01-01").await.status, 400);
    assert_eq!(get("view=year").await.status, 400);
    assert_eq!(get("view=month&date=2021-06-15").await.body["from"], "2021-06-01");
    // Tomorrow isn't requested from here.
    let before = count();
    let tomorrow = ZONES[0].today(Utc::now()) + chrono::Days::new(1);
    let r = get(&format!("view=day&date={tomorrow}")).await.body;
    assert_eq!((&r["days"], &r["missing"], count()), (&json!([]), &json!(0), before));
}

/// It is only looked for once it is marked, and then also in the stored days.
#[sqlx::test]
async fn a_computer_is_looked_for_when_it_is_marked(db: PgPool) {
    let (tg, s, app, u, main, cookie) = assistant_home(&db).await;
    // On from 14:00 to 19:00, Madrid time.
    let levels = [(0, 150.0), (14_400, 330.0), (15_600, 450.0), (32_400, 200.0)];
    fine(&db, main, at(20, 9, 0, 0), &levels, 39_600).await;
    let now = at(22, 9, 0, 0);
    assistant::detect(&s, now).await.unwrap();
    assert!(assistant::recent(&db, u, at(19, 0, 0, 0)).await.unwrap().is_empty());

    let mark = async |list: Value| {
        let body = json!({"enabled": true, "appliances": list});
        assert_eq!(call(&app, Method::PUT, "/api/assistant", &cookie, body).await.status, 204);
        assistant::detect(&s, now).await.unwrap();
        assistant::recent(&db, u, at(19, 0, 0, 0)).await.unwrap()
    };
    assert!(mark(json!([])).await.is_empty(), "with none marked it isn't looked for either");
    let rows = mark(json!(["washer", "hob", "computer"])).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let a = &rows[0];
    assert_eq!(a.started_at, at(20, 13, 0, 0));
    assert_eq!(a.best().map(|b| b.0), Some("computer"));
    assert!((1200.0..1450.0).contains(&a.wh), "{}", a.wh);

    // It doesn't count until someone confirms it, and it can't be announced.
    let count = async || assistant::recognized(&db, u, at(20, 0, 0, 0), now).await.unwrap().len();
    assert_eq!(count().await, 0);
    assistant::ask(&s, at(20, 19, 30, 0)).await.unwrap();
    assert_eq!(sent(&tg).await[0]["reply_markup"]["inline_keyboard"][0][0]["text"], "Ordenador");
    let menu = assistant::profile_menu(&db, "42", Lang::Es).await.unwrap().unwrap();
    assert!(menu.iter().all(|m| m.0 != "Ordenador"), "{menu:?}");
    assert!(assistant::set_label(&db, u, a.id, Some("computer")).await.unwrap());
    assert_eq!(count().await, 1);
}

/// A washing machine with a hair dryer on top, and a heat pump dryer on its own clamp.
#[sqlx::test]
async fn a_wash_is_followed_until_the_drum_stops(db: PgPool) {
    let (tg, s, _app, u, main, _) = assistant_home(&db).await;
    sqlx::query("UPDATE users SET assistant_appliances = '{washer,dishwasher,hob,hair_dryer}' WHERE id = $1")
        .bind(u)
        .execute(&db)
        .await
        .unwrap();
    let clamp: Uuid = sqlx::query_scalar(
        "INSERT INTO devices (user_id, source_id, external_id, channel, name, role, appliances)
         VALUES ($1, (SELECT id FROM sources WHERE user_id = $1), 'x', 1, 'Lavadero', 'sub', '{dryer,microwave,oven}') RETURNING id",
    )
    .bind(u)
    .fetch_one(&db)
    .await
    .unwrap();
    let start = at(20, 9, 0, 0);
    // It heats from 10:10 to 10:23, moves the drum until 10:47, spins and stops at 10:53.
    let mut house = vec![(0, 260.0), (600, 3120.0), (770, 2260.0)];
    house.extend((0..72).map(|i| (1380 + i * 20, if i % 2 == 0 { 300.0 } else { 430.0 })));
    house.extend([(2820, 440.0), (3000, 550.0), (3180, 260.0)]);
    // The main clamp also measures the dryer.
    let dryer = |t: i64| if (1200..6000).contains(&t) { 400.0 } else { 0.0 };
    let level = |t: i64| house.iter().rev().find(|l| l.0 <= t).unwrap().1;
    let total: Vec<(i64, f64)> = (0..900).map(|i| (i * 10, level(i * 10) + dryer(i * 10))).collect();
    let step = async |from: i64, to: i64| {
        let cut = |l: &[(i64, f64)]| -> Vec<(i64, f64)> {
            l.iter().filter(|x| (from..to).contains(&x.0)).map(|x| (x.0 - from, x.1)).collect()
        };
        let base = start + TimeDelta::seconds(from);
        fine(&db, main, base, &cut(&total), to - from - 10).await;
        let low: Vec<_> = (0..900).map(|i| (i * 10, dryer(i * 10))).collect();
        fine(&db, clamp, base, &cut(&low), to - from - 10).await;
        let now = start + TimeDelta::seconds(to);
        assistant::detect(&s, now).await.unwrap();
        assistant::ask(&s, now).await.unwrap();
        assistant::recent(&db, u, start).await.unwrap()
    };
    let get = |rows: &[assistant::Activation], kind: &str| {
        rows.iter().find(|a| a.best().is_some_and(|b| b.0 == kind)).cloned()
    };

    // 25 minutes after heating, with the drum running, it doesn't ask.
    let rows = step(0, 2900).await;
    let washer = get(&rows, "washer").expect("washing machine");
    assert!(washer.running, "{washer:?}");
    assert!(sent(&tg).await.is_empty());

    let rows = step(2900, 9000).await;
    let washer = get(&rows, "washer").unwrap();
    assert_eq!((washer.started_at, washer.ended_at), (at(20, 9, 10, 0), at(20, 9, 53, 0)));
    assert!(!washer.running && washer.heats.iter().any(|h| h.motor));
    let hair = get(&rows, "hair_dryer").expect("hair dryer");
    assert_eq!((hair.ended_at, hair.meter), (at(20, 9, 12, 50), None));
    let dryer = get(&rows, "dryer").expect("dryer");
    assert_eq!((dryer.meter.as_deref(), dryer.running), (Some("Lavadero"), false));
    assert!((dryer.wh - 530.0).abs() < 20.0, "{}", dryer.wh);
    assert_eq!(rows.len(), 3, "{rows:?}");
    let q = sent(&tg).await;
    assert_eq!(q.len(), 1);
}

/// A meal: one long ring and two others that go on and off in the meantime.
const MEAL: &[(i64, f64)] = &[
    (0, 120.0),
    (600, 1720.0),
    (900, 1220.0),
    (1080, 1820.0),
    (1500, 1220.0),
    (1620, 2620.0),
    (1800, 1220.0),
    (1920, 120.0),
    (2160, 1520.0),
    (2520, 120.0),
];

#[sqlx::test]
async fn a_meal_is_one_use_and_keeps_the_answers(db: PgPool) {
    let (_tg, s, _app, u, main, _) = assistant_home(&db).await;
    let start = at(20, 11, 0, 0);
    fine(&db, main, start, MEAL, 9000).await;
    let seen = async |now| {
        assistant::detect(&s, now).await.unwrap();
        assistant::recent(&db, u, at(19, 0, 0, 0)).await.unwrap()
    };
    let rows = seen(at(20, 13, 0, 0)).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let meal = &rows[0];
    assert_eq!((meal.started_at, meal.ended_at), (at(20, 11, 10, 0), at(20, 11, 42, 0)));
    assert_eq!((meal.best().unwrap().0, meal.heats.len(), meal.running), ("hob", 2, false));

    // As if it had been answered earlier for two loose pieces, and not for the first one.
    for (label, from) in [("hob", at(20, 11, 18, 0)), ("hob", at(20, 11, 36, 0))] {
        sqlx::query(
            "INSERT INTO activations
                 (user_id, started_at, ended_at, running, cut, wh, heats, features, guesses, label)
             SELECT user_id, $2, ended_at, false, false, 50, heats, features, guesses, $3
             FROM activations WHERE id = $1",
        )
        .bind(meal.id)
        .bind(from)
        .bind(label)
        .execute(&db)
        .await
        .unwrap();
    }
    let rows = seen(at(20, 13, 5, 0)).await;
    assert_eq!(rows.len(), 1, "los trozos no cuentan dos veces: {rows:?}");
    assert_eq!((rows[0].id, rows[0].label.as_deref()), (meal.id, Some("hob")));

    // When it leaves the window, the meal doesn't reappear half done.
    for minute in [5, 20, 30, 40, 50] {
        assert_eq!(seen(at(21, 8, minute, 0)).await.len(), 1, "minuto {minute}");
    }
}

#[sqlx::test]
async fn bill_adds_the_fixed_part_and_keeps_past_terms(db: PgPool) {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut s = state(db.clone(), None, None);
    s.prices = std::sync::Arc::new(PriceService::new(db.clone(), vec![Box::new(Archive(asked))]));
    let app = api::router(s);
    let ana = user(&db, "ana@example.com").await;
    user(&db, "luis@example.com").await;
    let (ca, cl) = (login(&app, "ana@example.com").await, login(&app, "luis@example.com").await);
    let get = async |c: &str, uri: &str| call(&app, Method::GET, uri, c, Value::Null).await.body;
    let put = async |body: Value| call(&app, Method::PUT, "/api/bill", &ca, body).await.status;
    // All of March 2026, 1 kWh every hour. The 29th has 23 hours.
    let (from, to) =
        (day_bounds(date(2026, 3, 1), ZONES[0].tz).0, day_bounds(date(2026, 4, 1), ZONES[0].tz).0);
    add_hours(&db, ana, from, (to - from).num_hours() as i32).await;

    // Downloads the month's prices.
    get(&ca, "/api/prices/history?view=month&date=2026-03-15").await;
    let march = "/api/bill?date=2026-03-15";
    let r = get(&ca, march).await;
    assert_eq!((&r["terms"], &r["bill"]), (&Value::Null, &Value::Null), "sin contrato no se inventa");
    let before = get(&ca, "/api/energy/history?view=month&date=2026-03-15").await;
    assert_eq!(before["total"]["fixed"], 0.0);

    let terms = json!({"valid_from": "2026-01-01", "power_peak_kw": 4.6, "power_valley_kw": 4.6});
    let with = |k: &str, v: Value| {
        let mut t = terms.clone();
        t[k] = v;
        t
    };
    for bad in [
        with("power_peak_kw", json!(0)),
        with("power_valley_kw", json!(100)),
        with("meter_day", json!(-1)),
        with("valid_from", json!("2999-01-01")),
        with("last_cut", json!("2999-01-01")),
    ] {
        assert_eq!(put(bad.clone()).await, 400, "{bad}");
    }
    assert_eq!(put(terms.clone()).await, 204);
    let r = get(&ca, march).await;
    let bill = &r["bill"];
    assert_eq!((&bill["from"], &bill["to"]), (&json!("2026-03-01"), &json!("2026-03-31")));
    assert_eq!((&bill["closed"], &bill["forecast"]), (&json!(true), &Value::Null));
    let now = &bill["now"];
    assert_eq!((&now["days"], &now["kwh"], &now["estimated_kwh"]), (&json!(31), &json!(743.0), &json!(0.0)));
    // The 10th has no price and the source doesn't split the tolls.
    assert_eq!((&now["kwh_without_price"], &now["kwh_without_toll"]), (&json!(24.0), &json!(719.0)));
    let sum = |keys: &[&str]| keys.iter().map(|k| now[*k].as_f64().unwrap()).sum::<f64>();
    let base = sum(&["power", "energy", "social"]);
    assert!((now["electricity_tax"]["base"].as_f64().unwrap() - base).abs() < 0.001);
    let (vat, total) = (&now["vat"], now["total"].as_f64().unwrap());
    assert!((vat["base"].as_f64().unwrap() + vat["amount"].as_f64().unwrap() - total).abs() < 0.001);

    // In the history the fixed part goes separately: the energy costs don't change.
    let after = get(&ca, "/api/energy/history?view=month&date=2026-03-15").await;
    assert_eq!(after["total"]["cost"], before["total"]["cost"]);
    let one = after["days"][0]["total"]["fixed"].as_f64().unwrap();
    assert!((after["total"]["fixed"].as_f64().unwrap() - one * 31.0).abs() < 0.001 && one > 0.4);
    let day = get(&ca, "/api/energy/history?view=day&date=2026-03-01").await;
    assert_eq!((&day["total"]["fixed"], &day["hours"][0]["total"]["fixed"]), (&json!(one), &json!(0.0)));
    let empty = get(&ca, "/api/energy/history?view=day&date=2026-02-01").await;
    assert_eq!(empty["total"]["fixed"], 0.0, "sin lecturas no se suma");

    // Changing the contract or the taxes doesn't touch the past.
    let mut new = with("valid_from", json!("2026-06-01"));
    new["power_peak_kw"] = json!(5.75);
    new["last_cut"] = json!("2026-06-10");
    assert_eq!(put(new).await, 204);
    let me = json!({"zone": "ES-PCB", "electricity_tax_pct": 0.5, "vat_pct": 10});
    assert_eq!(call(&app, Method::PUT, "/api/me", &ca, me).await.status, 204);
    let r = get(&ca, march).await;
    assert_eq!((&r["terms"]["power_peak_kw"], &r["last_cut"]), (&json!(5.75), &json!("2026-06-10")));
    let bill = &r["bill"];
    assert_eq!((&bill["from"], &bill["to"]), (&json!("2026-03-11"), &json!("2026-04-10")));
    assert_eq!(bill["now"]["power_lines"][0]["quantity"], 4.6);
    assert_eq!(bill["now"]["vat"]["pct"], 21.0);
    let after = get(&ca, "/api/energy/history?view=day&date=2026-03-01").await;
    assert_eq!(after["total"]["fixed"], one);

    // A fixed price from the 21st: its usage goes on its own line and the PVPC's margin stops there.
    assert_eq!(r["tariff"], "pvpc");
    let fixed = json!({"kind": "fixed", "price_kwh": 0.2, "valid_from": "2026-03-21"});
    assert_eq!(put_tariff(&app, &ca, fixed).await, 204);
    let r = get(&ca, march).await;
    assert_eq!((&r["tariff"], &r["bill"]["now"]["guessed_power"]), (&json!("fixed"), &json!(true)));
    let line = &r["bill"]["now"]["energy_lines"][4];
    // Eleven days in March, one of them with 23 hours, and ten in April without readings, estimated.
    assert_eq!(
        (&line["kind"], &line["quantity"], &line["amount"]),
        (&json!("fixed"), &json!(503.0), &json!(100.6))
    );
    let margins: Vec<_> = r["bill"]["now"]["power_lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["kind"] == "margin")
        .map(|l| l["days"].clone())
        .collect();
    assert_eq!(margins, [json!(10)]);
    // At closing, the hours to come cost the same.
    let contract = bill::Contract::load(&db, ana).await.unwrap();
    let now = Utc.with_ymd_and_hms(2026, 3, 25, 12, 0, 0).unwrap();
    let sim = bill::simulate(&db, ana, &ZONES[0], &contract, date(2026, 3, 15), now).await.unwrap().unwrap();
    let line = &sim.forecast.unwrap().energy_lines[4];
    assert_eq!((line.kind, line.amount), ("fixed", Decimal::new(10060, 2)));
    // A nearby cut-off corrects the previous one; without a cut-off, calendar months.
    assert_eq!(put(with("last_cut", json!("2026-06-12"))).await, 204);
    let cuts = async || -> Vec<NaiveDate> {
        sqlx::query_scalar("SELECT day FROM bill_cuts").fetch_all(&db).await.unwrap()
    };
    assert_eq!(cuts().await, [date(2026, 6, 12)]);
    assert_eq!(put(terms).await, 204);
    assert!(cuts().await.is_empty());

    let other = get(&cl, march).await;
    assert_eq!((&other["terms"], &other["first"]), (&Value::Null, &Value::Null));
}

#[sqlx::test]
async fn an_offer_is_compared_with_the_same_usage(db: PgPool) {
    let mut s = state(db.clone(), None, None);
    s.prices =
        std::sync::Arc::new(PriceService::new(db.clone(), vec![Box::new(Archive(Default::default()))]));
    let app = api::router(s);
    let ana = user(&db, "ana@example.com").await;
    user(&db, "luis@example.com").await;
    let (ca, cl) = (login(&app, "ana@example.com").await, login(&app, "luis@example.com").await);
    // All of March 2026, 1 kWh every hour. The 10th has no price.
    let (from, to) =
        (day_bounds(date(2026, 3, 1), ZONES[0].tz).0, day_bounds(date(2026, 4, 1), ZONES[0].tz).0);
    add_hours(&db, ana, from, (to - from).num_hours() as i32).await;
    let march = async || call(&app, Method::GET, "/api/bill?date=2026-03-15", &ca, Value::Null).await.body;
    let compare =
        async |c: &str, body: &Value| call(&app, Method::POST, "/api/bill/compare", c, body.clone()).await;
    let offer = json!({"date": "2026-03-15", "kind": "fixed", "price_kwh": 0.2, "peak_kw_year": 36.5, "valley_kw_year": 0});
    let with = |k: &str, v: Value| {
        let mut o = offer.clone();
        o[k] = v;
        o
    };
    assert_eq!(compare(&ca, &offer).await.status, 400, "it needs the contracted power");
    let terms =
        json!({"valid_from": "2026-01-01", "power_peak_kw": 4, "power_valley_kw": 4, "margin_kw_year": 5});
    assert_eq!(call(&app, Method::PUT, "/api/bill", &ca, terms).await.status, 204);
    for bad in [
        with("kind", json!("pvpc")),
        with("price_kwh", json!(20)),
        with("kind", json!("periods")),
        with("peak_kw_year", json!(-1)),
        with("date", json!("2999-01-01")),
    ] {
        assert_eq!(compare(&ca, &bad).await.status, 400, "{bad}");
    }

    // On the PVPC: the current one is the simulated bill, and the PVPC isn't repeated.
    let r = compare(&ca, &offer).await.body;
    let pvpc = march().await["bill"]["now"].clone();
    assert_eq!((&r["current"], &r["pvpc"]), (&pvpc, &Value::Null));
    assert_eq!(
        (&r["from"], &r["to"], &r["missing_hours"]),
        (&json!("2026-03-01"), &json!("2026-03-31"), &json!(0))
    );
    // 743 kWh × 0.2 € and 4 kW × 36.5 € × 31 ÷ 365 days, without the PVPC's margin.
    let o = &r["offer"];
    assert_eq!((&o["kwh"], &o["energy"], &o["power"]), (&pvpc["kwh"], &json!(148.6), &json!(12.4)));
    assert_eq!((&o["social"], &o["meter"]), (&pvpc["social"], &pvpc["meter"]));
    assert_eq!((&o["kwh_without_price"], &pvpc["kwh_without_price"]), (&json!(0.0), &json!(24.0)));
    assert_eq!((&o["guessed_power"], o["total"].as_f64() > o["energy"].as_f64()), (&json!(false), true));
    let guessed = compare(&ca, &with("peak_kw_year", Value::Null)).await.body;
    assert_eq!(guessed["offer"]["guessed_power"], true);

    // Three periods depend on each hour's toll. Without it there is no price.
    let mut periods = with("kind", json!("periods"));
    for (k, v) in [("peak_kwh", 0.3), ("flat_kwh", 0.2), ("valley_kwh", 0.1)] {
        periods[k] = json!(v);
    }
    assert_eq!(compare(&ca, &periods).await.body["offer"]["kwh_without_price"], 743.0);
    sqlx::query("UPDATE prices SET toll_mwh = 3").execute(&db).await.unwrap();
    assert_eq!(compare(&ca, &periods).await.body["offer"]["energy"], 71.9);
    let pvpc = march().await["bill"]["now"].clone();

    // Contracting the offer gives what it said, and then the PVPC is the other one.
    let said = compare(&ca, &offer).await.body["offer"].clone();
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tariffs").fetch_one(&db).await.unwrap(), 0);
    let fixed = json!({"kind": "fixed", "price_kwh": 0.2, "valid_from": "2026-01-01"});
    assert_eq!(put_tariff(&app, &ca, fixed).await, 204);
    let own = json!({"valid_from": "2026-01-01", "power_peak_kw": 4, "power_valley_kw": 4, "peak_kw_year": 36.5, "valley_kw_year": 0});
    assert_eq!(call(&app, Method::PUT, "/api/bill", &ca, own).await.status, 204);
    let r = compare(&ca, &periods).await.body;
    assert_eq!((&r["current"], &march().await["bill"]["now"]), (&said, &said));
    // With the regulated prices for power and margin, not the ones of its contract.
    assert_eq!((&r["pvpc"]["energy"], &r["pvpc"]["social"]), (&pvpc["energy"], &pvpc["social"]));
    let prices: Vec<_> = r["pvpc"]["power_lines"].as_array().unwrap().iter().map(|l| &l["price"]).collect();
    assert_eq!(prices, [&json!(27.704413), &json!(0.725423), &json!(3.113)]);

    // A month without readings is estimated, and it says so.
    let r = compare(&ca, &with("date", json!("2026-04-15"))).await.body;
    assert_eq!((&r["missing_hours"], &r["filled"]), (&json!(720), &json!(true)));
    assert_eq!(r["offer"]["kwh"], r["current"]["kwh"]);

    assert_eq!(compare(&cl, &offer).await.status, 400, "Luis has no contract: he doesn't see Ana's");
}

#[sqlx::test]
async fn regulated_prices_come_from_the_database(db: PgPool) {
    let ana = user(&db, "ana@example.com").await;
    sqlx::query("INSERT INTO bill_terms (user_id, valid_from, power_peak_kw, power_valley_kw) VALUES ($1, '2026-01-01', 4.6, 4.6)")
        .bind(ana)
        .execute(&db)
        .await
        .unwrap();
    // Without usage: only the fixed part. In cents, to compare the exact amounts.
    let bill = async |from, to| {
        let c = Contract::load(&db, ana).await.unwrap();
        let b = bill::bill(&c, from, to, &[]).unwrap();
        let cents = |d: Decimal| (d * Decimal::ONE_HUNDRED).normalize().to_string();
        let lines: Vec<_> = b.power_lines.iter().map(|l| cents(l.amount)).collect();
        (lines.join(" "), cents(b.social), cents(b.meter))
    };
    let add = async |country: &str, from: NaiveDate, peak: i64| {
        sqlx::query("INSERT INTO regulated_prices VALUES ($1, $2, $3, 1, 4, 0.03, 0.03, 'test')")
            .bind(country)
            .bind(from)
            .bind(Decimal::from(peak))
            .execute(&db)
            .await
            .unwrap();
    };
    let expected = |lines: &str, social: &str, meter: &str| (lines.into(), social.into(), meter.into());
    let october = (date(2026, 10, 1), date(2026, 10, 31));
    // A year without its own prices.
    let january = (date(2090, 1, 1), date(2090, 1, 31));

    // The amounts from when the prices were in the code. March has another social discount.
    let old = expected("1082 28 122", "77", "83");
    assert_eq!(bill(date(2026, 3, 1), date(2026, 3, 31)).await, expected("1082 28 122", "59", "83"));
    assert_eq!(bill(october.0, october.1).await, old);
    let last = expected("1065 27 122", "77", "83");
    assert_eq!(bill(date(2027, 1, 1), date(2027, 1, 31)).await, last);
    assert!(!Contract::load(&db, ana).await.unwrap().outdated(date(2027, 12, 31)));
    assert_eq!(bill(january.0, january.1).await, last, "without that year's prices, the last ones apply");
    assert!(Contract::load(&db, ana).await.unwrap().outdated(january.1));

    // Another country's prices don't count.
    add("PT", january.0, 99).await;
    assert_eq!(bill(january.0, january.1).await, last);

    // A new row applies from its day, without restarting, and leaves the past alone.
    add("ES", january.0, 36).await;
    assert_eq!(bill(january.0, january.1).await, expected("1406 39 156", "93", "93"));
    assert_eq!(bill(october.0, october.1).await, old);
    let c = Contract::load(&db, ana).await.unwrap();
    assert!(!c.outdated(january.1));
    assert_eq!(c.reference_rates(january.0).peak_kw_year, Decimal::from(36));
}

/// Stores a real day from ESIOS, with its tolls.
async fn seed_esios(s: &AppState, date: NaiveDate) {
    let path = format!("{}/tests/fixtures/esios-{date}.json", env!("CARGO_MANIFEST_DIR"));
    let body = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    s.prices.store(&parse_esios(date, &body).unwrap().unwrap()).await.unwrap();
}

async fn put_tariff(app: &Router, cookie: &str, body: Value) -> StatusCode {
    call(app, Method::PUT, "/api/tariff", cookie, body).await.status
}

#[sqlx::test]
async fn a_tariff_counts_from_its_day_and_only_for_its_account(db: PgPool) {
    let s = state(db.clone(), None, None);
    let app = api::router(s.clone());
    let (ana, luis) = (user(&db, "ana@example.com").await, user(&db, "luis@example.com").await);
    let (ca, cl) = (login(&app, "ana@example.com").await, login(&app, "luis@example.com").await);
    let zone = &ZONES[0];
    for d in [21, 22, 23] {
        seed_prices(&s, day(d)).await;
    }
    for u in [ana, luis] {
        add_hours(&db, u, at(20, 23, 0, 0), 72).await;
    }
    let costs = async |u| -> Vec<Decimal> {
        let days = energy::days(&db, u, zone, day(21), day(24)).await.unwrap();
        days.values().map(|t| t.cost).collect()
    };
    let closed = async || -> i64 {
        jobs::close_days(&s, at(24, 9, 0, 0)).await.unwrap();
        sqlx::query_scalar("SELECT count(*) FROM energy_daily").fetch_one(&db).await.unwrap()
    };
    // 24 hours from 100 to 123 €/MWh, with taxes.
    let pvpc = Decimal::new(32112, 4);
    assert_eq!(costs(ana).await, [pvpc; 3]);
    assert_eq!(closed().await, 6);
    let get = async |c: &str| call(&app, Method::GET, "/api/tariff", c, Value::Null).await.body;
    assert_eq!((&get(&ca).await["kind"], &get(&ca).await["valid_from"]), (&json!("pvpc"), &Value::Null));

    let fixed = |price: f64, from: &str| json!({"kind": "fixed", "price_kwh": price, "valid_from": from});
    for bad in [
        fixed(12.0, "2026-12-22"),
        fixed(-0.1, "2026-12-22"),
        fixed(0.12, "2999-01-01"),
        fixed(0.12, "2020-01-01"),
        json!({"kind": "fixed", "valid_from": "2026-12-22"}),
        json!({"kind": "periods", "price_kwh": 0.1, "peak_kwh": 0.2, "valid_from": "2026-12-22"}),
    ] {
        assert_eq!(put_tariff(&app, &ca, bad.clone()).await, 400, "{bad}");
    }
    assert_eq!(put_tariff(&app, "", fixed(0.12, "2026-12-22")).await, 401);
    assert_eq!(put_tariff(&app, &ca, fixed(0.12, "2026-12-22")).await, 204);
    // 24 kWh × 0.12 € × 1.2 in taxes. The day before stays closed as it was.
    let flat = Decimal::new(3456, 3);
    assert_eq!(costs(ana).await, [pvpc, flat, flat]);
    assert_eq!(closed().await, 6);
    assert_eq!(costs(ana).await, [pvpc, flat, flat], "closing gives the same");
    assert_eq!(costs(luis).await, [pvpc; 3]);
    assert_eq!(get(&cl).await["kind"], "pvpc");
    let mine = get(&ca).await;
    assert_eq!((&mine["price_kwh"], &mine["valid_from"]), (&json!(0.12), &json!("2026-12-22")));

    // Back to the PVPC: the days in between keep the fixed price.
    assert_eq!(put_tariff(&app, &ca, json!({"kind": "pvpc", "valid_from": "2026-12-23"})).await, 204);
    assert_eq!(costs(ana).await, [pvpc, flat, pvpc]);

    // A fixed price doesn't need the market's, and has no cheap hours.
    sqlx::query("DELETE FROM prices").execute(&db).await.unwrap();
    let past = async |c: &str| {
        let uri = "/api/prices/history?view=day&date=2026-12-22";
        call(&app, Method::GET, uri, c, Value::Null).await.body
    };
    let r = past(&ca).await;
    let hours = r["days"][0]["prices"].as_array().unwrap();
    assert_eq!((hours.len(), &r["missing"], &r["days"][0]["band"]), (24, &json!(0), &Value::Null));
    assert!(hours.iter().all(|h| h["base_kwh"] == 0.12 && h["band"].is_null()));
}

#[sqlx::test]
async fn periods_follow_the_official_calendar(db: PgPool) {
    let s = state(db.clone(), None, None);
    let app = api::router(s.clone());
    let ana = user(&db, "ana@example.com").await;
    let ca = login(&app, "ana@example.com").await;
    let periods = json!({"kind": "periods", "valid_from": "2026-01-01",
                         "peak_kwh": 0.2, "flat_kwh": 0.15, "valley_kwh": 0.1});
    assert_eq!(put_tariff(&app, &ca, periods).await, 204);
    // A working Thursday, a Sunday with 25 hours, one with 23 and a national holiday on a Monday.
    let dates = [day(24), date(2026, 10, 25), date(2026, 3, 29), date(2026, 10, 12)];
    for d in dates {
        seed_esios(&s, d).await;
    }
    let prices = async |zone: &'static Zone, d: NaiveDate| -> String {
        let (from, to) = day_bounds(d, zone.tz);
        let rows: Vec<Decimal> = sqlx::query_scalar(
            "SELECT p.price FROM generate_series($3::timestamptz, $4 - interval '1 hour', interval '1 hour') h
             CROSS JOIN LATERAL hour_price($1, $2, h) p ORDER BY h",
        )
        .bind(ana)
        .bind(zone.id)
        .bind(from)
        .bind(to)
        .fetch_all(&db)
        .await
        .unwrap();
        let name = |p: &Decimal| match p.normalize().to_string().as_str() {
            "200" => 'P',
            "150" => 'F',
            "100" => 'V',
            other => panic!("{other}"),
        };
        rows.iter().map(name).collect()
    };
    assert_eq!(prices(&ZONES[0], dates[0]).await, "VVVVVVVVFFPPPPFFFFPPPPFF");
    assert_eq!(prices(&ZONES[1], dates[0]).await, "VVVVVVVVFFFPPPPFFFFPPPPF", "Ceuta and Melilla");
    for (d, n) in [(dates[1], 25), (dates[2], 23), (dates[3], 24)] {
        assert_eq!(prices(&ZONES[0], d).await, "V".repeat(n), "{d}");
    }

    // The database and the bill draw the lines at the same tolls.
    for toll in ["97.55", "60", "59.99", "12", "11.99", "3.29", "0"] {
        let toll: Decimal = toll.parse().unwrap();
        sqlx::query("UPDATE prices SET toll_mwh = $1").bind(toll).execute(&db).await.unwrap();
        let name = ['P', 'F', 'V'][bill::toll_period(toll)];
        assert_eq!(prices(&ZONES[0], dates[0]).await, name.to_string().repeat(24), "{toll}");
    }

    // Without tolls the period isn't known: the usage is left without a price and the day open.
    let zone = &ZONES[0];
    add_hours(&db, ana, day_bounds(day(24), zone.tz).0, 24).await;
    sqlx::query("UPDATE prices SET toll_mwh = NULL").execute(&db).await.unwrap();
    let total = async || energy::days(&db, ana, zone, day(24), day(25)).await.unwrap()[&day(24)].clone();
    let t = total().await;
    assert_eq!((t.cost, t.kwh_without_price), (Decimal::ZERO, 24.0));
    assert_eq!(energy::close_days(&db, zone, at(26, 9, 0, 0)).await.unwrap(), 0);
    // 8 peak, 8 mid-peak and 8 off-peak hours of 1 kWh, with taxes.
    seed_esios(&s, day(24)).await;
    assert_eq!(total().await.cost, Decimal::new(432, 2));
    assert_eq!(energy::close_days(&db, zone, at(26, 9, 0, 0)).await.unwrap(), 1);
}

#[sqlx::test]
async fn shelly_gets_the_price_of_each_account(db: PgPool) {
    let shelly = MockServer::start().await;
    // Shelly answers with the price it has stored.
    let echo = |r: &wiremock::Request| ResponseTemplate::new(200).set_body_bytes(r.body.clone());
    Mock::given(method("POST")).respond_with(echo).mount(&shelly).await;
    let s = state(db.clone(), Some(&shelly.uri()), None);
    let app = api::router(s.clone());
    seed_esios(&s, day(24)).await;
    let sent = async || -> Vec<f64> {
        let all = shelly.received_requests().await.unwrap();
        let mut prices: Vec<f64> = all
            .iter()
            .map(|r| serde_json::from_slice::<Value>(&r.body).unwrap()["price"].as_f64().unwrap())
            .collect();
        prices.sort_by(f64::total_cmp);
        prices
    };
    let mut cookies = Vec::new();
    for (mail, tariff) in [
        ("pvpc@example.com", json!({"kind": "pvpc", "valid_from": "2026-01-01"})),
        ("fixed@example.com", json!({"kind": "fixed", "price_kwh": 1.0, "valid_from": "2026-01-01"})),
        (
            "periods@example.com",
            json!({"kind": "periods", "valid_from": "2026-01-01",
                   "peak_kwh": 2.0, "flat_kwh": 1.5, "valley_kwh": 0.01}),
        ),
    ] {
        user(&db, mail).await;
        let c = login(&app, mail).await;
        assert_eq!(put_tariff(&app, &c, tariff).await, 204);
        let r = call(&app, Method::PUT, "/api/shelly/tariff", &c, json!({ "url": TARIFF })).await;
        assert_eq!(r.status, 204);
        cookies.push(c);
    }
    // 11 h in Madrid on a working day: peak. With taxes.
    let market = s.prices.at(ZONES[0].id, at(24, 10, 0, 0)).await.unwrap().unwrap().price_mwh;
    let market =
        f64::try_from(final_kwh(market, tax_factor(Decimal::new(511269632, 8), Decimal::from(21)))).unwrap();
    jobs::push_tariffs(&s, at(24, 10, 0, 0)).await.unwrap();
    let first = sent().await;
    assert_eq!(first, [market, 1.27186, 2.54373]);
    jobs::push_tariffs(&s, at(24, 10, 30, 0)).await.unwrap();
    assert_eq!(sent().await.len(), 3, "once per hour");

    // A new tariff is sent within the hour, but not within the minute.
    let new = json!({"kind": "fixed", "price_kwh": 0.5, "valid_from": "2026-01-01"});
    assert_eq!(put_tariff(&app, &cookies[1], new).await, 204);
    jobs::push_tariffs(&s, at(24, 10, 0, 50)).await.unwrap();
    assert_eq!(sent().await.len(), 3, "one per minute at most");
    jobs::push_tariffs(&s, at(24, 10, 31, 0)).await.unwrap();
    let after = sent().await;
    assert_eq!((after.len(), after.contains(&0.63593)), (4, true));

    // Without the market's price, only the fixed one is known.
    sqlx::query("DELETE FROM prices").execute(&db).await.unwrap();
    jobs::push_tariffs(&s, at(24, 11, 0, 0)).await.unwrap();
    assert_eq!(sent().await.len(), 5);
    let errors: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM shelly_accounts WHERE last_tariff_error = 'No hay precio para la hora actual'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(errors, 2);
}

#[sqlx::test]
async fn price_notices_and_the_bot_follow_the_tariff(db: PgPool) {
    let s = state(db.clone(), None, None);
    let app = api::router(s.clone());
    let u = user(&db, "a@example.com").await;
    let c = login(&app, "a@example.com").await;
    sqlx::query("UPDATE notification_channels SET kind = 'telegram', address = '42' WHERE user_id = $1")
        .bind(u)
        .execute(&db)
        .await
        .unwrap();
    // A working day, and a Sunday, all of it off-peak.
    let sunday = date(2026, 10, 25);
    seed_esios(&s, day(24)).await;
    seed_esios(&s, sunday).await;
    let notices = async |now| -> Vec<String> {
        sqlx::query("DELETE FROM notification_outbox").execute(&db).await.unwrap();
        jobs::enqueue_daily(&s, now).await.unwrap();
        sqlx::query_scalar("SELECT body FROM notification_outbox").fetch_all(&db).await.unwrap()
    };
    let (eve, saturday) = (at(23, 19, 30, 0), day_bounds(sunday, ZONES[0].tz).0 - TimeDelta::hours(2));
    let now = at(24, 10, 30, 0);
    let ask = async |text| bot::answer(&s, "42", text, Lang::Es, now).await.unwrap();

    let periods = json!({"kind": "periods", "valid_from": "2026-01-01",
                         "peak_kwh": 0.2, "flat_kwh": 0.15, "valley_kwh": 0.1});
    assert_eq!(put_tariff(&app, &c, periods).await, 204);
    let sent = notices(eve).await;
    assert_eq!(sent.len(), 1);
    assert!(!sent[0].contains("PVPC"), "{}", sent[0]);
    assert!(
        sent[0].ends_with(
            "  00:00-08:00  0,1272 €/kWh\n  08:00-10:00  0,1908 €/kWh\n  10:00-14:00  0,2544 €/kWh\n  \
             14:00-18:00  0,1908 €/kWh\n  18:00-22:00  0,2544 €/kWh\n  22:00-00:00  0,1908 €/kWh"
        ),
        "{}",
        sent[0]
    );
    assert!(notices(saturday).await.is_empty(), "the same price all day");
    let r = ask("/ahora").await.body;
    assert!(r.contains("Ahora: 0,2544") && r.contains("0,1908 €/kWh a las 14:00"), "{r}");

    // Without tolls the notice waits, instead of giving half a day.
    sqlx::query("UPDATE prices SET toll_mwh = NULL WHERE starts_at = $1")
        .bind(at(24, 12, 0, 0))
        .execute(&db)
        .await
        .unwrap();
    assert!(notices(eve).await.is_empty());

    let fixed = json!({"kind": "fixed", "price_kwh": 0.1, "valid_from": "2026-01-01"});
    assert_eq!(put_tariff(&app, &c, fixed).await, 204);
    assert!(notices(eve).await.is_empty(), "a fixed price has nothing to tell");
    let r = ask("/ahora").await.body;
    assert!(r.contains("Ahora: 0,1272") && r.contains("lo mismo a cualquier hora"), "{r}");
    assert!(!r.contains("Franja") && !r.contains("barato"), "{r}");
    let r = ask("/hoy").await;
    assert!(r.image.is_none() && r.body.contains("0,1272 €/kWh a cualquier hora"), "{}", r.body);

    let pvpc = json!({"kind": "pvpc", "valid_from": "2026-01-01"});
    assert_eq!(put_tariff(&app, &c, pvpc).await, 204);
    assert!(notices(eve).await[0].contains("(PVPC)"));
}

#[sqlx::test]
async fn days_with_a_clock_change_cost_each_hour_once(db: PgPool) {
    let s = state(db.clone(), None, None);
    let app = api::router(s.clone());
    let ana = user(&db, "ana@example.com").await;
    let ca = login(&app, "ana@example.com").await;
    let zone = &ZONES[0];
    let days = [(date(2026, 3, 29), 23), (date(2026, 10, 25), 25)];
    let mut expected = Vec::new();
    for (d, n) in days {
        seed_esios(&s, d).await;
        add_hours(&db, ana, day_bounds(d, zone.tz).0, n).await;
        let sum: Decimal = s.prices.day(zone, d).await.unwrap().iter().map(|p| p.price_mwh).sum();
        expected.push(sum / Decimal::ONE_THOUSAND);
    }
    let base = async |d: NaiveDate| {
        let t = energy::days(&db, ana, zone, d, d + chrono::Days::new(1)).await.unwrap()[&d].clone();
        (t.hours, t.cost_base)
    };
    for ((d, n), sum) in days.into_iter().zip(expected) {
        assert_eq!(base(d).await, (n.into(), sum), "{d}");
    }
    let fixed = json!({"kind": "fixed", "price_kwh": 0.1, "valid_from": "2026-01-01"});
    assert_eq!(put_tariff(&app, &ca, fixed).await, 204);
    for (d, n) in days {
        assert_eq!(base(d).await, (n.into(), Decimal::new(n.into(), 1)), "{d}");
    }
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

#[sqlx::test]
async fn old_prices_get_their_tolls_when_needed(db: PgPool) {
    let esios = MockServer::start().await;
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/esios-2026-12-24.json");
    let body: Value = serde_json::from_str(&std::fs::read_to_string(fixture).unwrap()).unwrap();
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&esios)
        .await;
    let prices =
        PriceService::new(db.clone(), vec![Box::new(Esios::new(reqwest::Client::new(), &esios.uri()))]);
    assert!(prices.ensure_day(day(24)).await.unwrap());
    sqlx::query("UPDATE prices SET toll_mwh = NULL").execute(&db).await.unwrap();
    assert_eq!(prices.incomplete(&ZONES[0], &[day(24)]).await.unwrap(), [day(24)]);
    prices.ensure_days(&[day(24)]).await;
    assert!(prices.incomplete(&ZONES[0], &[day(24)]).await.unwrap().is_empty());
    prices.ensure_days(&[day(24)]).await;
    assert_eq!(esios.received_requests().await.unwrap().len(), 2, "completo, no se pide más");
}

/// An oven with two elements: they start together and then each thermostat goes at its own pace.
const OVEN: &[(i64, f64)] = &[
    (0, 5.0),
    (600, 3400.0),
    (860, 2300.0),
    (870, 3400.0),
    (1180, 5.0),
    (1320, 3400.0),
    (1340, 1200.0),
    (1350, 2250.0),
    (1500, 1150.0),
    (1590, 5.0),
    (1620, 2200.0),
    (1640, 1100.0),
    (1700, 2250.0),
    (1740, 5.0),
    (1860, 2200.0),
    (1960, 5.0),
];

async fn kitchen(db: &PgPool, user: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO devices (user_id, source_id, external_id, channel, name, role, appliances)
         VALUES ($1, (SELECT id FROM sources WHERE user_id = $1), 'x', 1, 'Cocina', 'sub', '{dryer,oven,microwave}') RETURNING id",
    )
    .bind(user)
    .fetch_one(db)
    .await
    .unwrap()
}

#[sqlx::test]
async fn an_oven_with_several_elements_is_one_use(db: PgPool) {
    let (_tg, s, _app, u, main, _) = assistant_home(&db).await;
    let group = kitchen(&db, u).await;
    let start = at(20, 11, 0, 0);
    fine(&db, main, start, &[(0, 100.0)], 5400).await;
    fine(&db, group, start, OVEN, 5400).await;
    for minutes in [0, 5] {
        assistant::detect(&s, at(20, 12, 30, 0) + TimeDelta::minutes(minutes)).await.unwrap();
        let rows = assistant::recent(&db, u, start).await.unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!((rows[0].started_at, rows[0].best().unwrap().0), (at(20, 11, 10, 0), "oven"));
        assert_eq!(rows[0].ended_at, at(20, 11, 32, 40));
    }

    // The microwave at the same time as the oven is still another use.
    let mut both = vec![(0, 5.0), (600, 3400.0)];
    both.extend([(700, 4550.0), (800, 3400.0), (1100, 5.0), (1300, 3400.0), (1400, 5.0)]);
    let start = at(20, 15, 0, 0);
    fine(&db, main, start, &[(0, 100.0)], 5400).await;
    fine(&db, group, start, &both, 5400).await;
    assistant::detect(&s, at(20, 16, 30, 0)).await.unwrap();
    let rows = assistant::recent(&db, u, start).await.unwrap();
    let found: Vec<_> = rows.iter().map(|a| (a.started_at, a.best().unwrap().0)).collect();
    assert_eq!(found, [(at(20, 15, 11, 40), "microwave"), (at(20, 15, 10, 0), "oven")]);
}

#[sqlx::test]
async fn a_new_detector_reviews_everything_once(db: PgPool) {
    let (_tg, s, _app, u, main, _) = assistant_home(&db).await;
    // Three days ago: outside what is looked at on each pass.
    fine(&db, main, at(17, 11, 0, 0), MEAL, 9000).await;
    fine(&db, main, at(20, 11, 0, 0), &[(0, 100.0)], 600).await;
    let now = at(20, 11, 10, 0);
    assistant::detect(&s, now).await.unwrap();
    let recent = async || assistant::recent(&db, u, at(16, 0, 0, 0)).await.unwrap();
    let meal = recent().await.remove(0);
    // As an earlier version left it: split in two, answered and with another idea of what it was.
    let old = async || {
        sqlx::query("UPDATE activations SET label = 'hob', guesses = '[[\"unknown\", 1.0]]'")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO activations (user_id, started_at, ended_at, running, cut, wh, heats, features, guesses, label)
             SELECT user_id, $1, ended_at, false, false, 50, heats, features, guesses, 'hob' FROM activations",
        )
        .bind(at(17, 11, 18, 0))
        .execute(&db)
        .await
        .unwrap();
    };
    old().await;
    assistant::detect(&s, now).await.unwrap();
    assert_eq!(recent().await.len(), 2, "sin versión nueva, lo antiguo no se toca");
    sqlx::query("UPDATE users SET assistant_version = 0").execute(&db).await.unwrap();
    assistant::detect(&s, now).await.unwrap();
    let rows = recent().await;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].id, rows[0].label.as_deref()), (meal.id, Some("hob")));
    // What it would have said then, without counting its own answer.
    assert_eq!((rows[0].best().unwrap().0, rows[0].best().unwrap().1), ("hob", meal.best().unwrap().1));
    let version: i32 =
        sqlx::query_scalar("SELECT assistant_version FROM users").fetch_one(&db).await.unwrap();
    assert!(version > 0);
}

#[sqlx::test]
async fn testing_ends_with_enough_right_answers(db: PgPool) {
    let (_tg, _s, app, u, _main, cookie) = assistant_home(&db).await;
    let add = async |n: i32, first: i32, guess: &str, p: f64| {
        sqlx::query(
            "INSERT INTO activations (user_id, started_at, ended_at, running, cut, wh, heats, features, guesses, label)
             SELECT $1, now() - i * interval '1 hour', now(), false, false, 50, '[]', '{}',
                    jsonb_build_array(jsonb_build_array($4::text, $5::float8)), 'hob'
             FROM generate_series($3, $3 + $2 - 1) i",
        )
        .bind(u)
        .bind(n)
        .bind(first)
        .bind(guess)
        .bind(p)
        .execute(&db)
        .await
        .unwrap();
        call(&app, Method::GET, "/api/assistant/activations", &cookie, Value::Null).await.body["progress"]
            .clone()
    };
    let p = add(16, 1, "hob", 0.6).await;
    assert_eq!((&p["answered"], &p["sure"], &p["ready"]), (&json!(16), &json!(0), &json!(false)));
    let p = add(4, 20, "hob", 0.9).await;
    assert_eq!((&p["sure"], &p["ready"]), (&json!(4), &json!(false)), "pocos para fiarse");
    let p = add(1, 30, "washer", 0.9).await;
    assert_eq!((&p["sure"], &p["sure_right"], &p["ready"]), (&json!(5), &json!(4), &json!(false)));
    let p = add(5, 40, "hob", 0.9).await;
    assert_eq!((&p["sure_right"], &p["ready"]), (&json!(9), &json!(true)));
}

#[sqlx::test]
async fn fridge_is_estimated_from_its_night_rhythm(db: PgPool) {
    let (_tg, s, app, u, main, cookie) = assistant_home(&db).await;
    let zone = ZONES[0];
    let midnight = |d| day_bounds(day(d), zone.tz).0;
    seed_prices(&s, day(20)).await;
    seed_prices(&s, day(21)).await;
    // Added before the readings; every hour of the 20th and 21st the home uses 100 Wh, and 10 Wh at 12:00.
    sqlx::query("UPDATE devices SET created_at = '-infinity'").execute(&db).await.unwrap();
    sqlx::query(
        "INSERT INTO energy_hourly (user_id, hour, wh, zone, tax_factor, estimated)
         SELECT $1, $2 + h * interval '1 hour', CASE WHEN h % 24 = 12 THEN 10 ELSE 100 END, $3, 1.2, false
         FROM generate_series(0, 47) h",
    )
    .bind(u)
    .bind(midnight(20))
    .bind(zone.id)
    .execute(&db)
    .await
    .unwrap();
    // All night on the 20th: 30 minutes with 60 W more and 15 stopped. That is 40 W on average.
    let levels: Vec<(i64, f64)> =
        (0..11).flat_map(|i| [(i * 2700, 100.0), (i * 2700 + 900, 160.0)]).collect();
    fine(&db, main, midnight(20), &levels, 8 * 3600).await;

    let nights = async || -> Vec<(NaiveDate, Option<f64>)> {
        sqlx::query_as("SELECT day, watts FROM fridge_days WHERE day >= '2026-12-20' ORDER BY day")
            .fetch_all(&db)
            .await
            .unwrap()
    };
    assistant::estimate_fridge(&s, midnight(20) + TimeDelta::hours(8)).await.unwrap();
    assert!(nights().await.is_empty(), "la noche acaba de terminar");
    for _ in 0..2 {
        assistant::estimate_fridge(&s, midnight(21) + TimeDelta::hours(9)).await.unwrap();
    }
    let n = nights().await;
    assert_eq!(n.len(), 2, "una fila por día: {n:?}");
    assert!((n[0].1.unwrap() - 40.0).abs() < 0.5, "{n:?}");
    assert_eq!(n[1].1, None, "sin lecturas no se reconoce");

    let get = async |cookie: &str, date: &str| {
        let url = format!("/api/energy/devices?view=day&date={date}");
        call(&app, Method::GET, &url, cookie, Value::Null).await.body
    };
    let r = get(&cookie, "2026-12-20").await;
    let f = &r["devices"][0];
    assert_eq!(
        (&f["id"], &f["name"], &f["uses"]),
        (&json!("auto:fridge"), &json!("Nevera"), &json!(0)),
        "{r}"
    );
    let kwh = f["total"]["kwh"].as_f64().unwrap();
    // 23 hours at 40 W and one limited to the 10 Wh the home measured.
    assert!((kwh - 0.93).abs() < 0.012, "{kwh}");
    assert!((kwh + r["rest"]["kwh"].as_f64().unwrap() - r["total"]["kwh"].as_f64().unwrap()).abs() < 1e-9);
    assert!(f["total"]["cost"].as_f64().unwrap() > f["total"]["cost_base"].as_f64().unwrap());
    // There was no night on the 21st: it uses the 20th's. The 19th is before the first.
    assert_eq!(get(&cookie, "2026-12-21").await["devices"][0]["total"]["kwh"], f["total"]["kwh"].clone());

    // Another account doesn't see it.
    user(&db, "b@example.com").await;
    let other = login(&app, "b@example.com").await;
    assert_eq!(get(&other, "2026-12-20").await["devices"], json!([]));

    // A clamp of its own replaces it from the day it is added.
    sqlx::query(
        "INSERT INTO devices (user_id, source_id, external_id, channel, role, name, appliances, created_at)
         VALUES ($1, (SELECT id FROM sources WHERE user_id = $1), 'n', 0, 'sub', 'Pinza', '{fridge}', $2)",
    )
    .bind(u)
    .bind(midnight(21))
    .execute(&db)
    .await
    .unwrap();
    let ids = |r: Value| -> Vec<String> {
        r["devices"].as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(ids(get(&cookie, "2026-12-20").await), ["auto:fridge"]);
    assert_eq!(ids(get(&cookie, "2026-12-21").await), ["n:0"]);

    // Without the assistant it isn't shown, and deleting its data also deletes the fridge.
    sqlx::query("UPDATE users SET assistant_enabled = false WHERE id = $1")
        .bind(u)
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(get(&cookie, "2026-12-20").await["devices"], json!([]));
    assert_eq!(nights().await.len(), 2);
    assert_eq!(call(&app, Method::DELETE, "/api/assistant", &cookie, Value::Null).await.status, 204);
    assert!(nights().await.is_empty());
}

/// Waits for a condition that depends on the servers' jobs.
async fn eventually(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    for _ in 0..200 {
        if ok().await {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("it didn't happen: {what}");
}

/// Connections that hold a lock, by group of jobs.
async fn job_locks(db: &PgPool) -> Vec<(i32, i32)> {
    sqlx::query_as(
        "SELECT objid::int, pid FROM pg_locks WHERE locktype = 'advisory' AND objsubid = 2 AND granted
           AND database = (SELECT oid FROM pg_database WHERE datname = current_database()) ORDER BY 1",
    )
    .fetch_all(db)
    .await
    .unwrap()
}

/// Each server has its own simulated Telegram: whoever asks it for messages is running the notices.
#[sqlx::test]
async fn one_server_runs_each_group_of_jobs(db: PgPool) {
    let server = async |role: &str| {
        let tg = MockServer::start().await;
        Mock::given(path("/botTOKEN/getUpdates"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"ok": true, "result": []}))
                    .set_delay(std::time::Duration::from_millis(100)),
            )
            .mount(&tg)
            .await;
        let mut config = config(None, Some(&tg.uri()));
        config.role = role.parse().unwrap();
        (AppState::new(db.clone(), config).unwrap(), tg)
    };
    let asked = async |tg: &MockServer| tg.received_requests().await.unwrap().len();
    let (a, tg_a) = server("notify").await;
    let (b, tg_b) = server("notify").await;

    let jobs_a = jobs::spawn_all(&a);
    eventually("the first server runs the jobs", async || asked(&tg_a).await > 1).await;
    let mut jobs_b = jobs::spawn_all(&b);
    // Another group has its own lock, and the web server needs none.
    let (c, _tg_c) = server("nilm").await;
    let mut jobs_c = jobs::spawn_all(&c);
    let (web, _tg_web) = server("api").await;
    assert!(jobs::spawn_all(&web).is_empty());
    eventually("both groups are running", async || job_locks(&db).await.len() == 2).await;
    // More than a check, so that the second server has tried.
    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    assert_eq!(asked(&tg_b).await, 0);

    // The first server loses the connection that holds its lock: the second takes over and it stops.
    let notify = job_locks(&db).await.into_iter().find(|(group, _)| *group == 3).unwrap();
    sqlx::query("SELECT pg_terminate_backend($1)").bind(notify.1).execute(&db).await.unwrap();
    eventually("the second server takes over", async || asked(&tg_b).await > 1).await;
    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    let before = asked(&tg_a).await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(asked(&tg_a).await, before);

    // The second server closes: the first is still waiting and comes back.
    jobs_b.shutdown().await;
    let before_b = asked(&tg_b).await;
    eventually("the first server comes back", async || asked(&tg_a).await > before).await;
    assert_eq!(asked(&tg_b).await, before_b);

    // The database can't be dropped while someone is connected.
    let mut jobs_a = jobs_a;
    jobs_a.shutdown().await;
    jobs_c.shutdown().await;
    eventually("the locks are free", async || job_locks(&db).await.is_empty()).await;
}
