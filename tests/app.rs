//! Pruebas contra PostgreSQL real, con Shelly y Telegram simulados.
//! Necesitan DATABASE_URL; sqlx crea una base de datos temporal por prueba.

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
    AppState, api, bot,
    config::Config,
    crypto, energy, jobs, notify,
    prices::{PricePoint, PriceProvider, PriceService, ZONES, day_bounds, pvpc::Esios},
    shelly::Reading,
};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, method, path, query_param},
};

const TARIFF: &str = "https://shelly-21-eu.shelly.cloud/v2/users/pp-ltu/secreto";

fn state(db: PgPool, shelly: Option<&str>, telegram: Option<&str>) -> AppState {
    AppState::new(
        db,
        Config {
            database_url: String::new(),
            bind: "127.0.0.1:0".parse().unwrap(),
            public_url: "https://luz.example".parse().unwrap(),
            app_secret: [1; 32],
            web_dir: "web/dist".into(),
            registration_open: true,
            trust_proxy: false,
            // Puerto cerrado: los mails de cuenta fallan en segundo plano sin afectar a la prueba.
            smtp_url: "smtp://127.0.0.1:1".into(),
            mail_from: "a@luz.example".into(),
            telegram_token: telegram.map(|_| "TOKEN".into()),
            telegram_base_url: telegram.unwrap_or_default().into(),
            shelly_base_url: shelly.map(|u| u.parse().unwrap()),
        },
    )
    .unwrap()
}

async fn user(db: &PgPool, email: &str) -> Uuid {
    let hash = crypto::hash_password("contraseña-larga".into()).await.unwrap();
    let id = sqlx::query_scalar("INSERT INTO users (email, password_hash) VALUES ($1, $2) RETURNING id")
        .bind(email)
        .bind(hash)
        .fetch_one(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO notification_channels (user_id, kind, address) VALUES ($1, 'email', $2)")
        .bind(id)
        .bind(email)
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

async fn call(app: &Router, m: Method, uri: &str, cookie: &str, body: Value) -> Reply {
    let req = Request::builder()
        .method(m)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let cookie = res.headers().get(header::SET_COOKIE).map(|c| c.to_str().unwrap().to_owned());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Reply { status, cookie, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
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

/// 100 €/MWh a las 0 h, 101 a la 1 h...
async fn seed_prices(s: &AppState, date: NaiveDate) {
    for zone in ZONES {
        let (from, to) = day_bounds(date, zone.tz);
        let points: Vec<_> = (0..(to - from).num_hours())
            .map(|h| PricePoint {
                zone: zone.id.into(),
                starts_at: from + TimeDelta::hours(h),
                duration_secs: 3600,
                price_mwh: Decimal::from(100 + h),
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
    // Sin verificar no hay cuenta.
    let r = call(&app, Method::POST, "/api/auth/login", "", creds).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // El token real solo va en el mail: se sustituye por uno conocido.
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

    // Recuperar la contraseña cierra las sesiones.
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
async fn private_routes_need_login(db: PgPool) {
    let app = api::router(state(db, None, None));
    for uri in ["/api/me", "/api/prices", "/api/energy", "/api/shelly", "/api/channels"] {
        assert_eq!(call(&app, Method::GET, uri, "", Value::Null).await.status, 401, "{uri}");
    }
}

#[sqlx::test]
async fn tariff_is_pushed_once_per_hour_and_never_twice_in_a_minute(db: PgPool) {
    let shelly = MockServer::start().await;
    // 10 h UTC = 11 h en Madrid: 111 €/MWh con impuestos.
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

    // Cambiar la configuración pide otro envío, pero respeta el minuto.
    let app2 = api::router(state(db.clone(), Some(&shelly.uri()), None));
    let r = call(&app2, Method::PUT, "/api/shelly/tariff", &cookie, json!({ "url": TARIFF })).await;
    assert_eq!(r.status, 204);
    jobs::push_tariffs(&s, at(24, 10, 0, 50)).await.unwrap();
    assert_eq!(count().await, 1, "máximo uno por minuto");
    jobs::push_tariffs(&s, at(24, 10, 1, 10)).await.unwrap();
    assert_eq!(count().await, 2);

    // Ni la API ni la base de datos exponen la URL.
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

    // Servidor caído: el error de red tampoco incluye la URL.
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
    user(&db, "luis@example.com").await;
    let (ca, cl) = (login(&app, "ana@example.com").await, login(&app, "luis@example.com").await);

    let mut body = json!({"server": "shelly-21-eu.shelly.cloud", "auth_key": "clave", "device_id": "abc"});
    let r = call(&app, Method::POST, "/api/shelly/meter/test", &ca, body.clone()).await;
    assert_eq!(r.body.as_array().unwrap().len(), 2);
    body["channel"] = json!(3);
    assert_eq!(call(&app, Method::PUT, "/api/shelly/meter", &ca, body.clone()).await.status, 400);
    body["channel"] = json!(0);
    assert_eq!(call(&app, Method::PUT, "/api/shelly/meter", &ca, body.clone()).await.status, 204);
    body["server"] = json!("evil.com");
    assert_eq!(call(&app, Method::PUT, "/api/shelly/meter", &ca, body).await.status, 400);

    jobs::poll_meters(&s).await.unwrap();
    let mine = call(&app, Method::GET, "/api/energy", &ca, Value::Null).await;
    assert_eq!(mine.body["power"]["watts"], 500.0);
    let other = call(&app, Method::GET, "/api/energy", &cl, Value::Null).await;
    assert_eq!(other.body["power"], Value::Null);
    let status = call(&app, Method::GET, "/api/shelly", &ca, Value::Null).await;
    assert_eq!(status.body["last_poll_error"], Value::Null);
    assert!(!status.body.to_string().contains("clave"));
    let other = call(&app, Method::GET, "/api/shelly", &cl, Value::Null).await;
    assert_eq!(other.body["device_id"], Value::Null);
    let _ = ana;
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

#[sqlx::test]
async fn cost_uses_the_price_of_each_hour(db: PgPool) {
    let s = state(db.clone(), None, None);
    let u = user(&db, "a@example.com").await;
    let dev: Uuid = sqlx::query_scalar(
        "INSERT INTO devices (user_id, shelly_id, channel) VALUES ($1, 'abc', 0) RETURNING id",
    )
    .bind(u)
    .fetch_one(&db)
    .await
    .unwrap();
    let read = |wh| Reading { channel: 0, power_w: 1.0, total_wh: wh };
    for (t, wh) in [
        (at(24, 9, 55, 0), 1000.0),
        (at(24, 10, 5, 0), 3000.0),
        (at(24, 10, 10, 0), 5.0), // Reinicio: no suma ni resta.
        (at(24, 10, 15, 0), 1005.0),
        (at(24, 10, 15, 0), 9999.0), // Lectura repetida: se ignora.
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
    assert_eq!(notify::deliver_due(&db, &s.notifiers, now).await.unwrap(), 0, "sin precios no hay aviso");
    seed_prices(&s, day(24)).await;
    for _ in 0..2 {
        jobs::enqueue_daily(&s, now).await.unwrap();
        notify::deliver_due(&db, &s.notifiers, now).await.unwrap();
    }
    let sent = tg.received_requests().await.unwrap();
    assert_eq!(sent.len(), 1);
    // Una sola petición: gráfica y texto juntos.
    let text = String::from_utf8_lossy(&sent[0].body);
    assert!(text.contains("name=\"chat_id\"\r\n\r\n42") && text.contains("PNG"));
    let image: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT image FROM notification_outbox").fetch_one(&db).await.unwrap();
    assert!(image.is_none(), "la imagen se borra al enviarla");
    assert!(text.contains("24/12/2026") && text.contains("Más baratas:\n  00:00  0,1272"), "{text}");
}

#[sqlx::test]
async fn failed_notice_is_retried_later(db: PgPool) {
    let s = state(db.clone(), None, None); // SMTP cerrado
    user(&db, "a@example.com").await;
    seed_prices(&s, day(24)).await;
    let now = at(23, 19, 30, 0);
    jobs::enqueue_daily(&s, now).await.unwrap();
    let deliver = async |t| notify::deliver_due(&db, &s.notifiers, t).await.unwrap();
    assert_eq!(deliver(now).await, 1);
    assert_eq!(deliver(now + TimeDelta::minutes(1)).await, 0);
    assert_eq!(deliver(now + TimeDelta::minutes(2)).await, 1);
    assert_eq!(deliver(at(25, 9, 0, 0)).await, 0, "un aviso pasado caduca");
}

#[sqlx::test]
async fn telegram_link_works_once(db: PgPool) {
    let tg = MockServer::start().await;
    let msg = |id: i64, chat: i64| json!({"update_id": id, "message": {"text": "/start codigo", "chat": {"id": chat, "type": "private"}}});
    Mock::given(path("/botTOKEN/getUpdates"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"ok": true, "result": [msg(7, 42), msg(8, 666)]})),
        )
        .mount(&tg)
        .await;
    Mock::given(path("/botTOKEN/sendMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {}})))
        .mount(&tg)
        .await;
    let s = state(db.clone(), None, Some(&tg.uri()));
    let u = user(&db, "a@example.com").await;
    sqlx::query("INSERT INTO telegram_link_codes VALUES ($1, $2, now() + interval '1 minute')")
        .bind(crypto::hash_token("codigo"))
        .bind(u)
        .execute(&db)
        .await
        .unwrap();
    let mut offset = 0;
    bot::poll(&s, &mut offset).await.unwrap();
    assert_eq!(offset, 9);
    let chats: Vec<String> =
        sqlx::query_scalar("SELECT address FROM notification_channels WHERE kind = 'telegram'")
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(chats, ["42"]);
}

#[sqlx::test]
async fn prices_come_with_and_without_taxes(db: PgPool) {
    let s = state(db.clone(), None, None);
    let app = api::router(s.clone());
    user(&db, "a@example.com").await;
    let cookie = login(&app, "a@example.com").await;
    seed_prices(&s, ZONES[0].today(Utc::now())).await;
    let r = call(&app, Method::GET, "/api/prices", &cookie, Value::Null).await;
    let first = &r.body["today"]["prices"][0];
    assert_eq!((&first["base_kwh"], &first["price_kwh"]), (&json!(0.1), &json!(0.12719)));
    assert_eq!(r.body["vat_pct"], 21.0);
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
        "WITH d AS (INSERT INTO devices (user_id, shelly_id, channel) VALUES ($1, 'abc', 0) RETURNING id)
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
    let app = api::router(s.clone());
    let u = user(&db, "a@example.com").await;
    let cookie = login(&app, "a@example.com").await;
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

    let r = call(&app, Method::PUT, "/api/me/summary", &cookie, json!({"enabled": true})).await;
    assert_eq!(r.status, 204);
    let r = call(&app, Method::GET, "/api/channels", &cookie, Value::Null).await;
    assert_eq!(r.body["daily_summary"], true);
    assert!(queued(nine).await.is_empty(), "sin lecturas de hoy, ayer puede estar incompleto");
    sqlx::query("UPDATE energy_samples SET taken_at = $1").bind(at(24, 0, 5, 0)).execute(&db).await.unwrap();
    assert!(queued(at(24, 6, 59, 0)).await.is_empty(), "antes de las 8:00 no");
    queued(nine).await;
    let q = queued(nine).await;
    assert_eq!(q.len(), 1);
    // 24 kWh a una media de 0,1115 €/kWh, por 1,2 de impuestos.
    assert_eq!(q[0].0, "Tu gasto del 23/12/2026: 3,21 €");
    assert!(q[0].1.contains("24,00 kWh") && !q[0].1.contains("Solo hay datos"), "{}", q[0].1);
}

#[sqlx::test]
async fn summary_waits_for_prices_until_noon(db: PgPool) {
    let s = state(db.clone(), None, None);
    let u = user(&db, "a@example.com").await;
    sqlx::query("UPDATE users SET daily_summary = true").execute(&db).await.unwrap();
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
    sqlx::query("INSERT INTO notification_channels (user_id, kind, address) VALUES ($1, 'telegram', '42')")
        .bind(u)
        .execute(&db)
        .await
        .unwrap();
    seed_prices(&s, day(24)).await;
    let now = at(24, 10, 30, 0);
    let ask = async |chat, text| bot::answer(&s, chat, text, now).await.unwrap();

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
    assert!(ask("42", "/gasto").await.body.contains("Conecta tu Shelly"));

    add_meter(&db, u, now).await;
    add_hours(&db, u, at(23, 23, 0, 0), 2).await;
    let r = ask("42", "/gasto").await;
    assert!(r.body.contains("250 W") && r.body.contains("Hoy: 0,24 € · 2,00 kWh"), "{}", r.body);
}

struct Backup;

#[async_trait::async_trait]
impl PriceProvider for Backup {
    fn name(&self) -> &'static str {
        "backup"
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
}
