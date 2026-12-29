//! Description of the API, generated from the handlers. It is kept in `docs/openapi.json` and the
//! server doesn't publish it.

use std::{borrow::Cow, collections::BTreeSet};

use serde_json::{Value, json};
use utoipa::{
    Modify, OpenApi, PartialSchema, ToSchema,
    openapi::{
        ObjectBuilder, RefOr, Schema, Type,
        security::{ApiKey, ApiKeyValue, SecurityScheme},
    },
};
use utoipa_axum::router::OpenApiRouter;

use super::{SESSION_COOKIE, routes};
use crate::{assistant::classify::UNKNOWN, bill::LINE_KINDS, error::ErrorBody, meters::APPLIANCES};

/// Its version is the API's, not the application's: it only changes if clients have to.
#[derive(OpenApi)]
#[openapi(
    info(title = "Wattmarea", version = "1", description = "Prices, usage and bill of a home.", license(name = "MIT Non-Commercial")),
    components(schemas(ErrorBody)),
    modifiers(&Session),
    security(("session" = []))
)]
struct Api;

struct Session;

impl Modify for Session {
    fn modify(&self, api: &mut utoipa::openapi::OpenApi) {
        let cookie = ApiKey::Cookie(ApiKeyValue::new(SESSION_COOKIE));
        api.components.get_or_insert_default().add_security_scheme("session", SecurityScheme::ApiKey(cookie));
    }
}

/// Texts with a fixed list of values. Only for the description: the code handles them as text.
macro_rules! texts {
    ($($name:ident: $values:expr;)*) => { $(
        pub struct $name;

        impl PartialSchema for $name {
            fn schema() -> RefOr<Schema> {
                ObjectBuilder::new().schema_type(Type::String).enum_values(Some($values)).into()
            }
        }

        impl ToSchema for $name {
            fn name() -> Cow<'static, str> {
                stringify!($name).into()
            }
        }
    )* };
}

texts! {
    Appliance: APPLIANCES.iter().copied();
    Guess: APPLIANCES.iter().copied().chain([UNKNOWN]);
    LineKind: LINE_KINDS.iter().copied();
    RecipientKind: ["email", "telegram"];
}

/// Fields that a response may leave out. The others always come, even if they are empty.
/// The integration tests compare every response with the description.
const MAY_BE_MISSING: &[(&str, &[&str])] = &[
    ("CurrentTariff", &["starts_at", "price_kwh", "peak_kwh", "flat_kwh", "valley_kwh"]),
    ("Heat", &["motor"]),
    ("NewChannel", &["url"]),
];

pub fn describe() -> Value {
    let api = OpenApiRouter::with_openapi(Api::openapi()).nest("/api", routes()).into_openapi();
    let mut api = serde_json::to_value(api).expect("the description is valid JSON");
    for path in api["paths"].as_object_mut().expect("there are paths").values_mut() {
        path.as_object_mut().expect("there are methods").values_mut().for_each(complete);
    }
    require_fields(&mut api);
    api
}

/// An empty field isn't a missing one: `utoipa` describes both the same.
fn require_fields(api: &mut Value) {
    let (mut sent, mut returned) = (BTreeSet::new(), BTreeSet::new());
    let operations = api["paths"].as_object().into_iter().flat_map(|p| p.values());
    for operation in operations.filter_map(Value::as_object).flat_map(|m| m.values()) {
        reach(api, &operation["requestBody"], &mut sent);
        reach(api, &operation["responses"], &mut returned);
    }
    for name in returned.difference(&sent) {
        let missing = MAY_BE_MISSING.iter().find(|m| m.0 == name).map_or(&[][..], |m| m.1);
        require(&mut api["components"]["schemas"][name], missing);
    }
}

fn require(schema: &mut Value, missing: &[&str]) {
    for part in ["allOf", "oneOf"] {
        schema
            .get_mut(part)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
            .for_each(|s| require(s, missing));
    }
    if let Some(fields) = schema.get("properties").and_then(Value::as_object) {
        let names: Vec<&String> = fields.keys().filter(|f| !missing.contains(&f.as_str())).collect();
        schema["required"] = json!(names);
    }
}

/// Names of the schemas that `v` uses, also through others.
fn reach(api: &Value, v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(o) => {
            if let Some(name) = o.get("$ref").and_then(Value::as_str).and_then(|r| r.rsplit('/').next())
                && out.insert(name.to_owned())
            {
                reach(api, &api["components"]["schemas"][name], out);
            }
            o.values().for_each(|v| reach(api, v, out));
        }
        Value::Array(a) => a.iter().for_each(|v| reach(api, v, out)),
        _ => {}
    }
}

/// Adds the errors that come from what the operation takes, not from its code.
fn complete(operation: &mut Value) {
    let mut errors = vec![500];
    // Only public operations have their own security.
    if operation.get("security").is_none() {
        errors.push(401);
    }
    if operation.get("requestBody").is_some() {
        errors.extend([400, 413, 415, 422]);
    }
    if operation.get("parameters").is_some() {
        errors.push(400);
    }
    let responses = operation["responses"].as_object_mut().expect("there are responses");
    for status in errors {
        responses.entry(status.to_string()).or_insert_with(|| json!({}));
    }
    for (status, response) in responses {
        let status: axum::http::StatusCode = status.parse().expect("the status is a number");
        response["description"] = json!(status.canonical_reason().unwrap_or_default());
        if status.is_client_error() || status.is_server_error() {
            response["content"] =
                json!({ "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/docs/openapi.json");

    #[test]
    fn references_exist() {
        let api = describe();
        let mut found = BTreeSet::new();
        reach(&api, &api["paths"], &mut found);
        assert!(!found.is_empty());
        for name in found {
            assert!(api["components"]["schemas"].get(&name).is_some(), "{name}");
        }
    }

    #[test]
    fn the_assistant_only_knows_described_appliances() {
        assert!(crate::assistant::classify::kinds().all(|k| APPLIANCES.contains(&k)));
    }

    #[test]
    fn file_is_up_to_date() {
        let now = format!("{:#}\n", describe());
        if std::env::var_os("UPDATE_OPENAPI").is_some() {
            std::fs::write(FILE, &now).unwrap();
        }
        let stored = std::fs::read_to_string(FILE).unwrap_or_default();
        assert!(stored == now, "run: UPDATE_OPENAPI=1 cargo test --lib openapi");
    }
}
