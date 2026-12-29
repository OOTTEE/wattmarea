use anyhow::{Context, anyhow};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, Generate, KeyInit, Payload},
};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use uuid::Uuid;

/// Cifra las credenciales de Shelly. El usuario y el campo van autenticados,
/// así que un valor copiado a otra fila no se puede descifrar.
pub struct Cipher(XChaCha20Poly1305);

const NONCE_LEN: usize = 24;

impl Cipher {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(XChaCha20Poly1305::new(&(*key).into()))
    }

    pub fn encrypt(&self, user: Uuid, field: &str, plain: &str) -> anyhow::Result<Vec<u8>> {
        let nonce = XNonce::generate();
        let aad = format!("{user}:{field}");
        let ct = self
            .0
            .encrypt(&nonce, Payload { msg: plain.as_bytes(), aad: aad.as_bytes() })
            .map_err(|_| anyhow!("no se pudo cifrar"))?;
        Ok([nonce.as_slice(), &ct].concat())
    }

    pub fn decrypt(&self, user: Uuid, field: &str, data: &[u8]) -> anyhow::Result<String> {
        let (nonce, ct) = data.split_at_checked(NONCE_LEN).context("dato cifrado truncado")?;
        let nonce = XNonce::try_from(nonce).context("nonce no válido")?;
        let aad = format!("{user}:{field}");
        let plain = self
            .0
            .decrypt(&nonce, Payload { msg: ct, aad: aad.as_bytes() })
            .map_err(|_| anyhow!("no se pudo descifrar; ¿ha cambiado APP_SECRET?"))?;
        Ok(String::from_utf8(plain)?)
    }
}

/// Token aleatorio de 256 bits. En la base de datos solo se guarda su hash.
pub fn new_token() -> (String, Vec<u8>) {
    let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
    let hash = hash_token(&token);
    (token, hash)
}

pub fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

fn leave_mac(secret: &[u8; 32], channel: Uuid) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC admite cualquier clave");
    mac.update(b"baja:");
    mac.update(channel.as_bytes());
    mac
}

/// Token del enlace de baja. Se calcula, no se guarda, y no caduca.
pub fn leave_token(secret: &[u8; 32], channel: Uuid) -> String {
    format!("{}.{}", channel.simple(), hex::encode(leave_mac(secret, channel).finalize().into_bytes()))
}

pub fn check_leave_token(secret: &[u8; 32], token: &str) -> Option<Uuid> {
    let (id, mac) = token.split_once('.')?;
    let id = Uuid::try_parse(id).ok()?;
    leave_mac(secret, id).verify_slice(&hex::decode(mac).ok()?).ok()?;
    Some(id)
}

const MAX_PASSWORD_JOBS: usize = 2;
static PASSWORD_JOBS: Semaphore = Semaphore::const_new(MAX_PASSWORD_JOBS);

/// Cada cálculo de argon2 ocupa 19 MiB: sin límite, unas decenas de logins a la vez agotan la memoria.
/// Los demás esperan su turno.
async fn password_job<T: Send + 'static>(
    job: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let permit = PASSWORD_JOBS.acquire().await?;
    tokio::task::spawn_blocking(move || {
        // Va dentro: si el cliente se desconecta, el cálculo sigue y debe seguir contando.
        let _permit = permit;
        job()
    })
    .await?
}

pub async fn hash_password(password: String) -> anyhow::Result<String> {
    password_job(move || {
        Argon2::default()
            .hash_password(password.as_bytes())
            .map(|h| h.to_string())
            .map_err(|e| anyhow!("argon2: {e}"))
    })
    .await
}

/// Con `hash = None` hace el mismo trabajo, para no revelar si la cuenta existe.
pub async fn verify_password(password: String, hash: Option<String>) -> anyhow::Result<bool> {
    password_job(move || match hash {
        Some(h) => {
            let parsed = PasswordHash::new(&h).map_err(|e| anyhow!("hash guardado: {e}"))?;
            Ok(Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
        }
        None => {
            let _ = Argon2::default().hash_password(password.as_bytes());
            Ok(false)
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering::SeqCst},
        time::Duration,
    };

    use tokio::time::timeout;

    use super::*;

    #[test]
    fn cipher_is_bound_to_user_and_field() {
        let c = Cipher::new(&[7; 32]);
        let u = Uuid::new_v4();
        let ct = c.encrypt(u, "auth_key", "secreto").unwrap();
        assert_eq!(c.decrypt(u, "auth_key", &ct).unwrap(), "secreto");
        assert!(c.decrypt(Uuid::new_v4(), "auth_key", &ct).is_err());
        assert!(c.decrypt(u, "tariff_url", &ct).is_err());
        assert!(c.decrypt(u, "auth_key", &ct[..10]).is_err());
    }

    #[test]
    fn leave_token_cannot_be_forged() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let t = leave_token(&[1; 32], a);
        assert_eq!(check_leave_token(&[1; 32], &t), Some(a));
        assert_eq!(check_leave_token(&[2; 32], &t), None);
        let mac = t.split_once('.').unwrap().1;
        assert_eq!(check_leave_token(&[1; 32], &format!("{b}.{mac}")), None);
        assert_eq!(check_leave_token(&[1; 32], "x"), None);
    }

    #[tokio::test]
    async fn password_roundtrip() {
        let h = hash_password("correcta".into()).await.unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password("correcta".into(), Some(h.clone())).await.unwrap());
        assert!(!verify_password("otra".into(), Some(h)).await.unwrap());
        assert!(!verify_password("otra".into(), None).await.unwrap());
    }

    #[tokio::test]
    async fn password_jobs_are_limited() {
        static RUNNING: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        let jobs: Vec<_> = (0..50)
            .map(|_| {
                tokio::spawn(password_job(|| {
                    MOST.fetch_max(RUNNING.fetch_add(1, SeqCst) + 1, SeqCst);
                    std::thread::sleep(Duration::from_millis(5));
                    RUNNING.fetch_sub(1, SeqCst);
                    Ok(())
                }))
            })
            .collect();
        for job in jobs {
            job.await.unwrap().unwrap();
        }
        assert!((1..=MAX_PASSWORD_JOBS).contains(&MOST.load(SeqCst)));
    }

    #[tokio::test]
    async fn passwords_wait_their_turn() {
        let hash = hash_password("correcta".into()).await.unwrap();
        let all = PASSWORD_JOBS.acquire_many(MAX_PASSWORD_JOBS as u32).await.unwrap();
        let wait = Duration::from_millis(500);
        assert!(timeout(wait, hash_password("x".into())).await.is_err());
        assert!(timeout(wait, verify_password("x".into(), Some(hash.clone()))).await.is_err());
        assert!(timeout(wait, verify_password("x".into(), None)).await.is_err());
        drop(all);
        assert!(verify_password("correcta".into(), Some(hash)).await.unwrap());
    }

    #[tokio::test]
    async fn abandoned_password_job_keeps_its_turn() {
        let (started, wait_start) = std::sync::mpsc::channel();
        let (finish, wait_finish) = std::sync::mpsc::channel::<()>();
        let job = tokio::spawn(password_job(move || {
            started.send(())?;
            Ok(wait_finish.recv()?)
        }));
        tokio::task::spawn_blocking(move || wait_start.recv()).await.unwrap().unwrap();
        job.abort();
        assert!(job.await.unwrap_err().is_cancelled());
        let all = PASSWORD_JOBS.acquire_many(MAX_PASSWORD_JOBS as u32);
        tokio::pin!(all);
        assert!(timeout(Duration::from_millis(300), &mut all).await.is_err());
        finish.send(()).unwrap();
        drop(all.await.unwrap());
    }
}

#[cfg(test)]
mod prueba_temporal {
    #[test]
    fn falla_a_proposito() {
        assert_eq!(1, 2);
    }
}
