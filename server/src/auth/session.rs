// src/auth/session.rs

use crate::auth::error::AuthError;
use actix_web::{FromRequest, HttpRequest, dev::Payload, web};
use argon2::Argon2;
use serde::Deserialize;
use std::future::Future;

/// Login form payload.
#[derive(Deserialize)]
pub struct Credentials {
    pub password: String,
}

impl Credentials {
    /// True when the password field is present and non-blank.
    pub fn is_valid(&self) -> bool {
        !self.password.trim().is_empty()
    }
}

/// Extracts login credentials from either a JSON body or an HTML form body,
/// so the same route serves a browser form post and a programmatic client.
impl FromRequest for Credentials {
    type Error = actix_web::Error;
    type Future = std::pin::Pin<Box<dyn Future<Output = Result<Self, Self::Error>>>>;

    fn from_request(req: &HttpRequest, payload: &mut Payload) -> Self::Future {
        let req = req.clone();
        let mut payload = payload.take();
        Box::pin(async move {
            match web::Json::<Credentials>::from_request(&req, &mut payload).await {
                Ok(body) => Ok(body.into_inner()),
                Err(_) => {
                    let form = web::Form::<Credentials>::from_request(&req, &mut payload)
                        .await
                        .map_err(|_| {
                            actix_web::error::ErrorBadRequest("Missing password field.")
                        })?;
                    Ok(form.into_inner())
                }
            }
        })
    }
}

/// Verifies a password against the configured hash. One method so the
/// Argon2 implementation is swappable in tests without touching routes.
pub trait PasswordVerifier: Send + Sync {
    fn verify(&self, password: &str) -> Result<bool, AuthError>;
}

/// Argon2id verifier backed by the PHC-format hash from settings.
pub struct Argon2Verifier {
    hash: String,
    argon2: Argon2<'static>,
}

impl Argon2Verifier {
    pub fn new(hash: String) -> Self {
        Self {
            hash,
            argon2: Argon2::default(),
        }
    }
}

impl PasswordVerifier for Argon2Verifier {
    fn verify(&self, password: &str) -> Result<bool, AuthError> {
        // `?` on a `phc::Error` yields AuthError::Phc via From.
        let parsed = argon2::PasswordHash::new(&self.hash)?;
        argon2::PasswordVerifier::verify_password(&self.argon2, password.as_bytes(), &parsed)
            .map(|()| true)
            .or_else(|e| match e {
                argon2::password_hash::Error::PasswordInvalid => Ok(false),
                other => Err(AuthError::Verify(other)),
            })
    }
}
