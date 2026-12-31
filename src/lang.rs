//! Languages of what someone reads. The API writes its messages in Spanish and this translates them on
//! the way out, so that what is stored doesn't depend on who caused it. Emails and Telegram are written
//! with `say!`, with both languages together.

use std::{borrow::Cow, convert::Infallible};

use axum::http::{HeaderMap, header, request::Parts};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
#[schema(as = Language)]
pub enum Lang {
    Es,
    En,
}

/// `format!` with a text for each language: without one of them it doesn't compile.
macro_rules! say {
    ($lang:expr, $es:literal, $en:literal $(, $($value:tt)*)?) => {
        match $lang {
            $crate::lang::Lang::Es => format!($es $(, $($value)*)?),
            $crate::lang::Lang::En => format!($en $(, $($value)*)?),
        }
    };
}
pub(crate) use say;

/// Spanish and English. `{}` is a piece that changes: a number, an address...
const ENGLISH: &[(&str, &str)] = &[
    // For everything
    ("Error interno. Inténtalo de nuevo.", "Internal error. Try again."),
    ("Esa acción no existe.", "That action doesn't exist."),
    ("Has enviado demasiados datos.", "You have sent too much data."),
    ("Los datos enviados no son válidos. Revísalos.", "The data sent isn't valid. Check it."),
    ("No existe.", "It doesn't exist."),
    ("Inicia sesión.", "Sign in."),
    // Account
    ("El mail no es válido.", "The email isn't valid."),
    ("La contraseña debe tener al menos 10 caracteres.", "The password must have at least 10 characters."),
    ("La contraseña es demasiado larga.", "The password is too long."),
    ("Demasiados intentos. Espera un poco.", "Too many attempts. Wait a little."),
    ("El registro está cerrado.", "Registration is closed."),
    ("El enlace no es válido o ha caducado.", "The link isn't valid or has expired."),
    ("El enlace no es válido.", "The link isn't valid."),
    ("Mail o contraseña incorrectos.", "Wrong email or password."),
    ("La contraseña actual no es correcta.", "The current password isn't right."),
    ("La zona no existe.", "The zone doesn't exist."),
    ("Los impuestos deben estar entre 0 y 100 %.", "Taxes must be between 0 and 100%."),
    ("España: Península y Baleares", "Spain: mainland and Balearic Islands"),
    ("España: Ceuta y Melilla", "Spain: Ceuta and Melilla"),
    // Prices, tariff and bill
    ("No hay precios de esa fecha.", "There are no prices for that date."),
    ("No hay factura de esa fecha.", "There is no bill for that date."),
    ("Esa fecha no está en el histórico.", "That date isn't in the history."),
    (
        "Pon los precios en €/kWh, entre 0 y 2. Por ejemplo, 0,12.",
        "Enter the prices in €/kWh, between 0 and 2. For example, 0.12.",
    ),
    (
        "La fecha no puede ser futura ni anterior al 1 de junio de 2021.",
        "The date can't be in the future or before 1 June 2021.",
    ),
    (
        "Las fechas no pueden ser futuras ni anteriores al 1 de junio de 2021.",
        "The dates can't be in the future or before 1 June 2021.",
    ),
    (
        "Elige una oferta de precio fijo o de tres periodos.",
        "Choose an offer with a fixed price or three periods.",
    ),
    (
        "Antes, pon la potencia contratada en los datos de tu contrato.",
        "First, enter the contracted power in your contract details.",
    ),
    (
        "Revisa los precios: alguno es negativo o demasiado alto.",
        "Check the prices: one of them is negative or too high.",
    ),
    ("La potencia debe estar entre 0,1 y 15 kW.", "The power must be between 0.1 and 15 kW."),
    // Meters and gateways
    ("El nombre debe tener entre 1 y 60 caracteres.", "The name must have between 1 and 60 characters."),
    ("Ese aparato no existe.", "That appliance doesn't exist."),
    ("Ese medidor no existe.", "That meter doesn't exist."),
    ("El canal no existe.", "The channel doesn't exist."),
    ("El canal {} no existe", "Channel {} doesn't exist"),
    ("Ese canal ya está añadido.", "That channel has already been added."),
    ("El máximo de medidores de tu cuenta es {}.", "Your account can have at most {} meters."),
    (
        "La lectura por la red local está desactivada en este servidor.",
        "Reading over the home network is turned off on this server.",
    ),
    ("La lectura por la red local está desactivada", "Reading over the home network is turned off"),
    (
        "Ese gateway no ha enviado lecturas de ese dispositivo.",
        "That gateway hasn't sent readings from that device.",
    ),
    (
        "Ese gateway no envía todos los canales de este dispositivo.",
        "That gateway doesn't send every channel of this device.",
    ),
    ("Ese gateway ya no existe.", "That gateway no longer exists."),
    ("Ese gateway no existe.", "That gateway doesn't exist."),
    ("Hay un máximo de {} gateways.", "There can be at most {} gateways."),
    ("El token no es válido.", "The token isn't valid."),
    ("Demasiados envíos. Espera un poco.", "Too many requests. Wait a little."),
    (
        "Hay lecturas no válidas o más de {}. No se ha guardado ninguna.",
        "There are invalid readings or more than {}. None were saved.",
    ),
    ("Faltan el servidor y la clave de Shelly.", "The Shelly server and key are missing."),
    ("Falta el identificador del dispositivo.", "The device ID is missing."),
    (
        "En esa dirección hay otro Shelly, no el de este medidor.",
        "There is another Shelly at that address, not this meter's.",
    ),
    // Shelly on the home network
    ("La dirección debe ser como 192.168.1.50", "The address must look like 192.168.1.50"),
    (
        "Esa dirección no está en la red local de este servidor",
        "That address isn't on this server's home network",
    ),
    ("El usuario o la contraseña no son válidos", "The user or the password isn't valid"),
    ("La respuesta es demasiado grande", "The response is too large"),
    ("La respuesta no es de un Shelly", "The response isn't from a Shelly"),
    (
        "El Shelly no responde en {}. Comprueba que no ha cambiado de dirección",
        "The Shelly doesn't answer at {}. Check that its address hasn't changed",
    ),
    ("El Shelly pide usuario y contraseña", "The Shelly asks for a user and a password"),
    ("El Shelly no acepta ese usuario y contraseña", "The Shelly doesn't accept that user and password"),
    (
        "En {} no hay un Shelly de primera generación. Los demás se leen por la nube",
        "There is no first generation Shelly at {}. The others are read through the cloud",
    ),
    ("El Shelly respondió {}", "The Shelly answered {}"),
    ("En {} ahora hay otro Shelly", "There is now another Shelly at {}"),
    // Shelly cloud
    ("La dirección debe ser https y de shelly.cloud", "The address must be https and from shelly.cloud"),
    ("La URL de tarifa no es válida", "The tariff URL isn't valid"),
    (
        "La URL debe tener la forma https://<servidor>.shelly.cloud/v2/users/pp-ltu/<token>",
        "The URL must look like https://<server>.shelly.cloud/v2/users/pp-ltu/<token>",
    ),
    ("El servidor no es válido", "The server isn't valid"),
    (
        "Eso es la dirección de la tarifa en vivo. Aquí va la clave de autorización en la nube",
        "That is the address of the live tariff. The authorization cloud key goes here",
    ),
    ("Falta la clave de autorización o no es válida", "The authorization key is missing or isn't valid"),
    (
        "Shelly no reconoce la clave en ese servidor. Copia de nuevo los dos datos de la misma pantalla de la app",
        "Shelly doesn't recognize the key on that server. Copy both again from the same screen of the app",
    ),
    (
        "Shelly: demasiadas peticiones. Espera un minuto y repite",
        "Shelly: too many requests. Wait a minute and try again",
    ),
    ("Shelly denegó el acceso ({} {})", "Shelly denied access ({} {})"),
    ("El dispositivo está desconectado", "The device is offline"),
    ("El dispositivo no tiene un medidor compatible", "The device has no compatible meter"),
    ("El dispositivo no aparece en la cuenta", "The device isn't in the account"),
    ("Shelly respondió {}", "Shelly answered {}"),
    ("Shelly guardó {} en lugar de {}", "Shelly saved {} instead of {}"),
    ("Shelly no confirmó el precio", "Shelly didn't confirm the price"),
    ("Shelly envió una respuesta que no se entiende", "Shelly sent a response that can't be understood"),
    ("No hay precio para la hora actual", "There is no price for the current hour"),
    // Notifications
    ("Ese destinatario no existe.", "That person doesn't exist."),
    ("Telegram no está configurado en este servidor.", "Telegram isn't set up on this server."),
    ("Ese tipo de aviso no existe.", "That kind of notification doesn't exist."),
    ("El máximo es {} destinatarios.", "There can be at most {} people."),
    ("Ese mail ya está en la lista.", "That email is already on the list."),
    ("Demasiadas invitaciones. Prueba dentro de una hora.", "Too many invitations. Try again in an hour."),
    ("No se pudo enviar la invitación. Reinténtalo.", "The invitation could not be sent. Try again."),
    ("Ya está confirmado.", "It is already confirmed."),
    ("Todavía no ha confirmado.", "Not confirmed yet."),
    ("Demasiadas pruebas. Espera un poco.", "Too many tests. Wait a little."),
    ("No se pudo enviar. Revisa la configuración.", "It could not be sent. Check the settings."),
    // Assistant
    ("Elige un Telegram ya vinculado.", "Choose a Telegram that is already linked."),
    ("Ese uso ya no existe.", "That use no longer exists."),
    ("Lavadora", "Washing machine"),
    ("Secadora", "Tumble dryer"),
    ("Lavavajillas", "Dishwasher"),
    ("Horno", "Oven"),
    ("Vitro o inducción", "Hob"),
    ("Microondas", "Microwave"),
    ("Secador de pelo", "Hair dryer"),
    ("Nevera", "Fridge"),
    ("Termo", "Water heater"),
    ("Ordenador", "Computer"),
    ("Aire o calefacción", "Air conditioning or heating"),
    ("Otro", "Other"),
];

impl Lang {
    /// The first one the client asks for. Without the header, Spanish: it is what the API always answered.
    pub fn of(headers: &HeaderMap) -> Self {
        let first = headers.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()).unwrap_or_default();
        Self::of_tag(first.trim_start())
    }

    /// From a tag such as «en-GB».
    pub fn of_tag(tag: &str) -> Self {
        match tag.get(..2) {
            Some(l) if l.eq_ignore_ascii_case("en") => Self::En,
            _ => Self::Es,
        }
    }

    /// A number written with a point, with the decimal mark of this language.
    pub fn decimal(self, number: String) -> String {
        match self {
            Self::Es => number.replace('.', ","),
            Self::En => number,
        }
    }

    /// A text of the server in this language. An error can bring its cause behind, as in «A: B».
    /// Without a translation, it stays as it is.
    pub fn text(self, es: &str) -> Cow<'_, str> {
        if self == Self::Es {
            return Cow::Borrowed(es);
        }
        if let Some(whole) = translate(es) {
            return Cow::Owned(whole);
        }
        match es.split_once(": ") {
            Some((head, cause)) => match translate(head) {
                Some(head) => Cow::Owned(format!("{head}: {}", self.text(cause))),
                None => Cow::Borrowed(es),
            },
            None => Cow::Borrowed(es),
        }
    }

    /// Name of an appliance recognized by the assistant, as in «Horno (en Cocina)». The name of the
    /// meter was chosen by the user and doesn't change.
    pub fn detected(self, name: &str) -> String {
        match name.split_once(" (en ") {
            Some((appliance, meter)) if self == Self::En => format!("{} (in {meter}", self.text(appliance)),
            _ => self.text(name).into_owned(),
        }
    }
}

fn translate(es: &str) -> Option<String> {
    ENGLISH.iter().find_map(|(from, to)| {
        let values = fill(from, es)?;
        let mut parts = to.split("{}");
        let mut out = parts.next().unwrap_or_default().to_owned();
        for (value, part) in values.iter().zip(parts) {
            out.push_str(value);
            out.push_str(part);
        }
        Some(out)
    })
}

/// What fills each `{}` of a template to give this text, if it can.
fn fill<'a>(template: &str, text: &'a str) -> Option<Vec<&'a str>> {
    let mut parts = template.split("{}");
    let mut rest = text.strip_prefix(parts.next()?)?;
    let mut values = Vec::new();
    let mut parts = parts.peekable();
    while let Some(part) = parts.next() {
        let at = if parts.peek().is_none() {
            // The last piece reaches the end.
            rest.len().checked_sub(part.len()).filter(|_| rest.ends_with(part))?
        } else {
            rest.find(part)?
        };
        values.push(&rest[..at]);
        rest = &rest[at + part.len()..];
    }
    rest.is_empty().then_some(values)
}

impl<S: Sync> axum::extract::FromRequestParts<S> for Lang {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        Ok(Self::of(&parts.headers))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn the_client_chooses_the_language() {
        let of = |v: &str| Lang::of(&HeaderMap::from_iter([(header::ACCEPT_LANGUAGE, v.parse().unwrap())]));
        assert_eq!(of("en"), Lang::En);
        assert_eq!(of("en-GB,en;q=0.9"), Lang::En);
        assert_eq!(of("es-ES,en;q=0.5"), Lang::Es);
        assert_eq!(of("*"), Lang::Es);
        assert_eq!(Lang::of(&HeaderMap::new()), Lang::Es);
    }

    #[test]
    fn values_and_causes_survive_the_translation() {
        let en = |s: &str| Lang::En.text(s).into_owned();
        assert_eq!(en("El canal 3 no existe"), "Channel 3 doesn't exist");
        assert_eq!(en("Shelly guardó 0.1 en lugar de 0.2"), "Shelly saved 0.1 instead of 0.2");
        assert_eq!(en("Shelly denegó el acceso (401 a, b)"), "Shelly denied access (401 a, b)");
        assert_eq!(en("La URL de tarifa no es válida: empty host"), "The tariff URL isn't valid: empty host");
        assert_eq!(en("operation timed out"), "operation timed out");
        assert_eq!(Lang::Es.text("El canal no existe."), "El canal no existe.");
    }

    #[test]
    fn a_meter_keeps_the_name_the_user_gave_it() {
        assert_eq!(Lang::En.detected("Horno (en Nevera)"), "Oven (in Nevera)");
        assert_eq!(Lang::En.detected("Lavavajillas"), "Dishwasher");
        assert_eq!(Lang::Es.detected("Horno (en Cocina)"), "Horno (en Cocina)");
    }

    #[test]
    fn appliances_and_zones_have_a_translation() {
        for kind in crate::meters::APPLIANCES.iter().chain(&["other"]) {
            assert!(translate(crate::assistant::name(kind)).is_some(), "{kind}");
        }
        for zone in crate::prices::ZONES {
            assert!(translate(zone.name).is_some(), "{}", zone.name);
        }
    }

    /// Every message for the user that the code writes. The ones for whoever runs the server are
    /// in English and start with a small letter.
    #[test]
    fn no_message_is_left_without_translation() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![src.join("error.rs")];
        for dir in ["api", "shelly", "sources"] {
            files.extend(src.join(dir).read_dir().unwrap().map(|f| f.unwrap().path()));
        }
        let mut seen = 0;
        for file in files {
            // Only there is a message chosen without one of the calls that create errors.
            let loose: &[&str] = if file.ends_with("error.rs") { &["=> \"", "&str = \""] } else { &[] };
            let code = std::fs::read_to_string(&file).unwrap();
            let code = code.split("#[cfg(test)]").next().unwrap();
            for start in ["AppError::bad(", "AppError::User(", "bail!(", "anyhow!(", "context(", "#[error("]
                .iter()
                .chain(loose)
            {
                for (at, _) in code.match_indices(start) {
                    let Some(text) = first_text(&code[at..]) else { continue };
                    if !text.starts_with(char::is_uppercase) || !text.contains(' ') {
                        continue;
                    }
                    seen += 1;
                    assert!(translate(&text).is_some(), "{}: «{text}» is missing in ENGLISH", file.display());
                }
            }
        }
        assert!(seen > 80, "only {seen} messages were found");
    }

    /// First text in quotes before the statement ends, with its values as `{}`.
    fn first_text(code: &str) -> Option<String> {
        let open = code.find('"')?;
        if code[..open].contains(';') || code[..open].contains("=> {") {
            return None;
        }
        let text = &code[open + 1..];
        let mut out = String::new();
        let mut inside = false;
        for c in text[..text.find('"')?].chars() {
            match c {
                '{' => out.push_str("{}"),
                '}' => {}
                _ if inside => {}
                _ => out.push(c),
            }
            inside = c == '{' || inside && c != '}';
        }
        Some(out)
    }
}
