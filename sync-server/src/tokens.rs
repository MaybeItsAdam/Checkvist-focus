//! Agent tokens: personal access tokens for developer agents.
//!
//! The hosted MCP server (`takt-mcp`) signs assistants in through the
//! Supabase project's OAuth 2.1 server, with dynamic client registration
//! off, so each client has to be registered by hand. Developer agents
//! (OpenClaw, Claude Code, Cursor, scripts) mostly can't use a hand-made
//! client ID, but they can all send a fixed `Authorization` header. An agent
//! token is that header: `takt_pat_` and 64 hex characters, made by the
//! signed-in user, shown once, kept here only as a SHA-256, and revocable.
//! `docs/agent-auth.md` has the reasoning.
//!
//! What a token may do is deliberately narrow ([`agent_may`]): what
//! `takt-mcp` needs to work on the account as its device (say who the
//! account is, register the device, push, pull) and nothing else. In
//! particular a token can't make, list or revoke tokens, share lists, or
//! delete the account. Those need a real Supabase sign-in.

use crate::AppState;
use crate::auth::Caller;
use crate::error::{AppError, Result};
use axum::extract::{Path, State};
use axum::http::{HeaderValue, Method, header};
use axum::{Extension, Json};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tower_http::cors::CorsLayer;
use uuid::Uuid;

/// Every agent token starts with this, so a server can tell one from a JWT
/// at a glance and secret scanners can find a leaked one.
pub const PREFIX: &str = "takt_pat_";
/// How many hex characters follow the prefix.
const SECRET_LEN: usize = 64;
/// How many characters of a token its list entry shows.
const SHOWN: usize = PREFIX.len() + 6;
/// A token lasts this long unless asked otherwise...
pub const DEFAULT_DAYS: i64 = 90;
/// ...and never longer than this.
pub const MAX_DAYS: i64 = 365;
/// The most live tokens an account may hold at once.
pub const MAX_LIVE: i64 = 20;
/// The page that makes tokens, the only origin allowed to call these routes
/// from a browser.
pub const SITE_ORIGIN: &str = "https://takt.maybeitssoftware.co.uk";

/// Whether `token` looks like an agent token rather than a Supabase JWT.
pub fn is_agent_token(token: &str) -> bool {
    token.strip_prefix(PREFIX).is_some_and(|secret| {
        secret.len() == SECRET_LEN && secret.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

/// A fresh token: 256 bits drawn from the OS's random source (two v4 uuids,
/// whose bits come from `getrandom`; 244 of them random).
pub fn generate() -> String {
    format!(
        "{PREFIX}{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    )
}

/// What is kept of a token: the lowercase hex SHA-256 of all of it.
pub fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The requests an agent token may make: those `takt-mcp` makes as the
/// account's device (`cli/src/remote/accounts.rs`), and no others.
pub fn agent_may(method: &Method, path: &str) -> bool {
    matches!(
        (method.as_str(), path),
        ("GET", "/v1/account")
            | ("POST", "/v1/devices")
            | ("POST", "/v1/push")
            | ("GET", "/v1/changes")
    )
}

/// The token's id and account, if it is live: known, unrevoked, unexpired.
/// Marks it used, at most every five minutes, as devices are.
pub async fn resolve(pool: &PgPool, token: &str) -> Result<(Uuid, Uuid)> {
    let found = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT id, account_id FROM agent_tokens \
         WHERE token_hash = $1 AND revoked_at IS NULL AND expires_at > now()",
    )
    .bind(hash(token))
    .fetch_optional(pool)
    .await?
    .ok_or(AppError::Unauthorized)?;
    sqlx::query(
        "UPDATE agent_tokens SET last_used_at = now() WHERE id = $1 \
         AND (last_used_at IS NULL OR last_used_at < now() - interval '5 minutes')",
    )
    .bind(found.0)
    .execute(pool)
    .await?;
    Ok(found)
}

/// Browsers may call the token routes from the site's token page only.
pub fn cors() -> CorsLayer {
    CorsLayer::new()
        .allow_origin(HeaderValue::from_static(SITE_ORIGIN))
        .allow_methods([Method::GET, Method::POST, Method::DELETE])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
        .max_age(std::time::Duration::from_secs(600))
}

fn session_only(caller: &Caller) -> Result<()> {
    if caller.agent_token.is_some() {
        return Err(AppError::Forbidden(
            "an agent token can't manage agent tokens; sign in to Takt".into(),
        ));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct NewToken {
    pub name: String,
    #[serde(default)]
    pub expires_in_days: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct TokenInfo {
    pub id: Uuid,
    pub name: String,
    pub prefix: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

/// A name and lifetime, checked: 1–80 characters, 1–[`MAX_DAYS`] days.
pub fn checked(request: &NewToken) -> Result<(String, i64)> {
    let name = request.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AppError::BadRequest(
            "a token needs a name of 1 to 80 characters".into(),
        ));
    }
    let days = request.expires_in_days.unwrap_or(DEFAULT_DAYS);
    if !(1..=MAX_DAYS).contains(&days) {
        return Err(AppError::BadRequest(format!(
            "expires_in_days must be 1 to {MAX_DAYS}"
        )));
    }
    Ok((name.to_owned(), days))
}

/// `POST /v1/tokens`: makes a token. The answer is the only time the token
/// itself is ever sent.
pub async fn create(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(request): Json<NewToken>,
) -> Result<Json<Value>> {
    session_only(&caller)?;
    let (name, days) = checked(&request)?;
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_tokens \
         WHERE account_id = $1 AND revoked_at IS NULL AND expires_at > now()",
    )
    .bind(caller.account)
    .fetch_one(&state.pool)
    .await?;
    if live >= MAX_LIVE {
        return Err(AppError::TooMany(format!(
            "an account may have {MAX_LIVE} agent tokens at once; revoke one first"
        )));
    }
    let token = generate();
    let id = Uuid::new_v4();
    let prefix: String = token.chars().take(SHOWN).collect();
    let expires_at = Utc::now() + Duration::days(days);
    let created_at: DateTime<Utc> = sqlx::query_scalar(
        "INSERT INTO agent_tokens (id, account_id, name, token_hash, prefix, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING created_at",
    )
    .bind(id)
    .bind(caller.account)
    .bind(&name)
    .bind(hash(&token))
    .bind(&prefix)
    .bind(expires_at)
    .fetch_one(&state.pool)
    .await?;
    tracing::info!(account = %caller.account, token = %id, "made an agent token");
    Ok(Json(json!({
        "id": id, "name": name, "prefix": prefix, "token": token,
        "created_at": created_at, "expires_at": expires_at,
    })))
}

/// `GET /v1/tokens`: the account's live tokens, never the tokens themselves.
pub async fn list(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>> {
    session_only(&caller)?;
    type Row = (
        Uuid,
        String,
        String,
        DateTime<Utc>,
        DateTime<Utc>,
        Option<DateTime<Utc>>,
    );
    let tokens: Vec<TokenInfo> = sqlx::query_as::<_, Row>(
        "SELECT id, name, prefix, created_at, expires_at, last_used_at FROM agent_tokens \
         WHERE account_id = $1 AND revoked_at IS NULL AND expires_at > now() \
         ORDER BY created_at",
    )
    .bind(caller.account)
    .fetch_all(&state.pool)
    .await?
    .into_iter()
    .map(
        |(id, name, prefix, created_at, expires_at, last_used_at)| TokenInfo {
            id,
            name,
            prefix,
            created_at,
            expires_at,
            last_used_at,
        },
    )
    .collect();
    Ok(Json(json!({ "tokens": tokens })))
}

/// `DELETE /v1/tokens/{id}`: revokes a token at once. The next request
/// with it, here or through `takt-mcp`, is refused.
pub async fn revoke(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>> {
    session_only(&caller)?;
    let done = sqlx::query(
        "UPDATE agent_tokens SET revoked_at = now() \
         WHERE id = $1 AND account_id = $2 AND revoked_at IS NULL",
    )
    .bind(id)
    .bind(caller.account)
    .execute(&state.pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound("no such token".into()));
    }
    tracing::info!(account = %caller.account, token = %id, "revoked an agent token");
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_made_token_is_recognised_and_hashes_stably() {
        let token = generate();
        assert!(is_agent_token(&token));
        assert_eq!(token.len(), PREFIX.len() + SECRET_LEN);
        assert_ne!(token, generate());
        assert_eq!(hash(&token), hash(&token));
        assert_eq!(hash(&token).len(), 64);
        // A known vector, so the hash can't silently change and orphan
        // every stored token.
        assert_eq!(
            hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_jwt_or_a_malformed_token_is_not_an_agent_token() {
        assert!(!is_agent_token("eyJhbGciOiJFUzI1NiJ9.e30.sig"));
        assert!(!is_agent_token("takt_pat_short"));
        assert!(!is_agent_token(&format!("takt_pat_{}", "z".repeat(64))));
        assert!(!is_agent_token(&format!("takt_pat_{}", "a".repeat(65))));
    }

    #[test]
    fn an_agent_token_may_only_work_as_a_device() {
        for (method, path) in [
            (Method::GET, "/v1/account"),
            (Method::POST, "/v1/devices"),
            (Method::POST, "/v1/push"),
            (Method::GET, "/v1/changes"),
        ] {
            assert!(agent_may(&method, path), "{method} {path}");
        }
        for (method, path) in [
            (Method::POST, "/v1/tokens"),
            (Method::GET, "/v1/tokens"),
            (Method::DELETE, "/v1/tokens/x"),
            (Method::POST, "/v1/account/delete"),
            (Method::POST, "/v1/spaces"),
            (Method::GET, "/v1/spaces"),
            (Method::POST, "/v1/invites/abc/accept"),
            (Method::POST, "/v1/account"),
            (Method::POST, "/v1/sign-out"),
        ] {
            assert!(!agent_may(&method, path), "{method} {path}");
        }
    }

    #[test]
    fn a_name_and_lifetime_are_checked() {
        let ask = |name: &str, days: Option<i64>| {
            checked(&NewToken {
                name: name.into(),
                expires_in_days: days,
            })
        };
        assert_eq!(ask(" OpenClaw ", None).ok(), Some(("OpenClaw".into(), 90)));
        assert!(ask("", None).is_err());
        assert!(ask(&"x".repeat(81), None).is_err());
        assert!(ask("x", Some(0)).is_err());
        assert!(ask("x", Some(366)).is_err());
        assert!(ask("x", Some(365)).is_ok());
    }
}
