//! User management, self-profile/password changes, and server bootstrap for `/sonus/v1`.
//!
//! Writes to Navidrome's `user` and `user_library` tables match Navidrome's own repository
//! (`persistence/user_repository.go`) column for column—including AES-256-GCM password sealing, local-timezone
//! timestamps (`gotime::now_local`), case-insensitive username uniqueness, atomic `token_epoch` bumps on password
//! updates, and library grants—so Go's `/api` and legacy UI read back identical records.
//!
//! Ported in part from Navidrome (GPL-3.0), © the Navidrome authors (`persistence/user_repository.go`,
//! `model/user.go`).

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use super::query::{Order, Page, like_contains};
use crate::auth::store::{self, NewEnrolmentCode};
use crate::config::TwoFactor;
use crate::db::{Db, DbError};
use crate::secrets::{self, Keys};
use crate::{gotime, id};

/// Navidrome's `consts.PasswordAutogenPrefix`: passwords auto-generated for external-auth users.
const PASSWORD_AUTOGEN_PREFIX: &[u8] = b"__NAVIDROME_AUTOGEN__";

const MAX_TEXT_CHARS: usize = 255;
const MAX_PASSWORD_BYTES: usize = 1024;

pub const USER_SORTS: &[(&str, &str)] = &[
    ("userName", "u.user_name COLLATE NOCASE"),
    ("name", "u.name COLLATE NOCASE"),
    ("isAdmin", "u.is_admin"),
    ("lastLoginAt", "u.last_login_at"),
    ("lastAccessAt", "u.last_access_at"),
    ("createdAt", "u.created_at"),
];

pub const DEFAULT_USER_SORT: &str = "u.user_name COLLATE NOCASE";

#[derive(Debug)]
pub enum UserError {
    Validation(&'static str, String),
    UsernameTaken,
    NotFound,
    EditingDisabled,
    InvalidPassword,
    CannotDeleteSelf,
    CannotDemoteSelf,
    LastAdmin,
    /// The acting admin is no longer an admin (demoted or deleted while the request ran).
    NotAdmin,
    /// The write would make someone an admin, which takes the acting admin's code, and none was checked: the target
    /// was an admin when the request was checked and was demoted before the write.
    CodeRequired,
    UnreadableSecret,
    Random,
    Db(DbError),
}

impl From<DbError> for UserError {
    fn from(e: DbError) -> Self {
        UserError::Db(e)
    }
}

impl From<rusqlite::Error> for UserError {
    fn from(e: rusqlite::Error) -> Self {
        UserError::Db(DbError::Sqlite(e))
    }
}

impl From<getrandom::Error> for UserError {
    fn from(_: getrandom::Error) -> Self {
        UserError::Random
    }
}

impl From<store::StoreError> for UserError {
    fn from(e: store::StoreError) -> Self {
        match e {
            store::StoreError::Db(e) => UserError::Db(e),
            store::StoreError::Unreadable => UserError::UnreadableSecret,
            store::StoreError::Random => UserError::Random,
        }
    }
}

impl From<secrets::SecretError> for UserError {
    fn from(e: secrets::SecretError) -> Self {
        match e {
            secrets::SecretError::Unreadable => UserError::UnreadableSecret,
            secrets::SecretError::Random => UserError::Random,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BootstrapInfo {
    pub first_time: bool,
    pub version: String,
    pub two_factor_mode: &'static str,
    pub allow_user_editing: bool,
    pub legacy_retired: bool,
}

impl BootstrapInfo {
    pub fn to_json(&self) -> Value {
        json!({
            "firstTime": self.first_time,
            "version": self.version,
            "twoFactorMode": self.two_factor_mode,
            "allowUserEditing": self.allow_user_editing,
            "legacyRetired": self.legacy_retired,
        })
    }
}

#[derive(Debug, Clone)]
pub struct MeInfo {
    pub id: String,
    pub user_name: String,
    pub name: String,
    pub email: String,
    pub is_admin: bool,
    pub last_login_at: Option<String>,
    pub last_access_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub two_factor_enabled: bool,
    pub can_edit_profile: bool,
}

impl MeInfo {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "userName": self.user_name,
            "name": self.name,
            "email": self.email,
            "isAdmin": self.is_admin,
            "lastLoginAt": self.last_login_at,
            "lastAccessAt": self.last_access_at,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
            "twoFactorEnabled": self.two_factor_enabled,
            "canEditProfile": self.can_edit_profile,
        })
    }
}

#[derive(Debug, Clone)]
pub struct UserSummary {
    pub id: String,
    pub user_name: String,
    pub name: String,
    pub email: String,
    pub is_admin: bool,
    pub last_login_at: Option<String>,
    pub last_access_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub two_factor_enabled: bool,
    pub has_pending_enrolment: bool,
    pub app_password_count: i64,
    pub player_count: i64,
}

impl UserSummary {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "userName": self.user_name,
            "name": self.name,
            "email": self.email,
            "isAdmin": self.is_admin,
            "lastLoginAt": self.last_login_at,
            "lastAccessAt": self.last_access_at,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
            "twoFactorEnabled": self.two_factor_enabled,
            "hasPendingEnrolment": self.has_pending_enrolment,
            "appPasswordCount": self.app_password_count,
            "playerCount": self.player_count,
        })
    }
}

#[derive(Debug, Clone)]
pub struct UserDetail {
    pub summary: UserSummary,
    pub two_factor_enabled_at: Option<String>,
    pub recovery_codes_left: i64,
    pub enrolment_expires_at: Option<String>,
}

impl UserDetail {
    pub fn to_json(&self) -> Value {
        let mut obj = self.summary.to_json();
        if let Value::Object(map) = &mut obj {
            map.insert("twoFactorEnabledAt".into(), json!(self.two_factor_enabled_at));
            map.insert("recoveryCodesLeft".into(), json!(self.recovery_codes_left));
            map.insert("enrolmentExpiresAt".into(), json!(self.enrolment_expires_at));
        }
        obj
    }
}

pub struct CreateUserInput {
    pub user_name: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub password: String,
    pub is_admin: bool,
    pub issue_enrolment_code: bool,
}

pub struct CreatedUser {
    pub user: UserDetail,
    pub enrolment_code: Option<(String, String)>,
}

#[derive(Clone)]
pub struct UpdateUserInput {
    pub user_name: Option<String>,
    pub name: Option<String>,
    pub email: Option<String>,
    pub is_admin: Option<bool>,
}

/// Updated identity fields returned when a mutation may have altered the caller's own session claims.
#[derive(Debug)]
pub struct ActorUpdate {
    pub user_name: String,
    pub is_admin: bool,
    pub token_epoch: i64,
}

// ---------------------------------------------------------------- validation

fn has_control(text: &str) -> bool {
    text.chars().any(|c| c.is_control())
}

/// Unicode's format characters (general category `Cf`): invisible, so a name with one shows as another
/// (`root` followed by U+200B reads as `root`).
fn is_format(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// Characters outside `Cf` that show as nothing, or as a blank, on their own: the combining grapheme joiner, the
/// variation selectors, the Mongolian free variation selectors, the Khmer inherent vowels, the Hangul fillers, the
/// braille blank, and the line and paragraph separators.
fn is_invisible(c: char) -> bool {
    matches!(
        c as u32,
        0x034F
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180D
            | 0x180F
            | 0x2028..=0x2029
            | 0x2800
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFFA0
            | 0xE0100..=0xE01EF
    )
}

/// A user name as it is stored: refused, never quietly changed, when it has spaces at either end, control characters,
/// invisible characters, or a space other than the ordinary one (U+00A0, U+3000 and the like read as one)
/// (`docs/sonus-admin.md` 3.5); kept as sent otherwise (no NFC), as Go keeps it.
fn validate_username(raw: &str) -> Result<String, UserError> {
    if raw.trim().is_empty() {
        return Err(UserError::Validation("userName", "Username is required".into()));
    }
    if raw.trim() != raw {
        return Err(UserError::Validation("userName", "Username must not start or end with spaces".into()));
    }
    if raw.chars().count() > MAX_TEXT_CHARS {
        return Err(UserError::Validation("userName", format!("Username must be at most {MAX_TEXT_CHARS} characters")));
    }
    if has_control(raw) || raw.chars().any(|c| is_format(c) || is_invisible(c)) {
        return Err(UserError::Validation("userName", "Username must not contain control or invisible characters".into()));
    }
    if raw.chars().any(|c| c.is_whitespace() && c != ' ') {
        return Err(UserError::Validation("userName", "Username must not contain spaces other than the ordinary space".into()));
    }
    Ok(raw.to_string())
}

/// The acting admin, read again inside the write: one demoted or deleted while the request ran writes nothing.
fn actor_still_admin(tx: &Connection, actor_id: &str) -> rusqlite::Result<bool> {
    Ok(tx.query_row("SELECT is_admin FROM user WHERE id = ?1", [actor_id], |r| r.get::<_, bool>(0)).optional()?.unwrap_or(false))
}

fn validate_text(field: &'static str, raw: &str) -> Result<String, UserError> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_TEXT_CHARS {
        return Err(UserError::Validation(field, format!("{field} must be at most {MAX_TEXT_CHARS} characters")));
    }
    if has_control(trimmed) {
        return Err(UserError::Validation(field, format!("{field} must not contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_password(field: &'static str, raw: &str) -> Result<(), UserError> {
    if raw.is_empty() {
        return Err(UserError::Validation(field, "Password is required".into()));
    }
    if raw.len() > MAX_PASSWORD_BYTES {
        return Err(UserError::Validation(field, format!("Password must be at most {MAX_PASSWORD_BYTES} bytes")));
    }
    Ok(())
}

// ---------------------------------------------------------------- checks before the acting admin's code

// A two-step verification code is good once, so the operations that take one (decision 5) first run, read-only,
// every check the write would refuse them for apart from a race: the input, that the target exists, that the name is
// free. The write checks it all again in its transaction; only a change made in between can then spend a code on a
// refused request.

fn name_taken(conn: &Connection, user_name: &str, except_id: &str) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM user WHERE user_name = ?1 COLLATE NOCASE AND id != ?2)", params![user_name, except_id], |r| r.get(0))
}

/// What `create_user` would refuse.
pub fn check_create(db: &Db, input: &CreateUserInput) -> Result<(), UserError> {
    let user_name = validate_username(&input.user_name)?;
    validate_password("password", &input.password)?;
    for (field, raw) in [("name", &input.name), ("email", &input.email)] {
        if let Some(raw) = raw {
            validate_text(field, raw)?;
        }
    }
    if db.read_blocking(|conn| name_taken(conn, &user_name, ""))? {
        return Err(UserError::UsernameTaken);
    }
    Ok(())
}

/// What `update_user` would refuse, in its order. Ok: whether the target is an admin now.
/// Ok: whether the target is an admin now, and their user name now.
pub fn check_update(db: &Db, target_id: &str, actor_id: &str, input: &UpdateUserInput) -> Result<(bool, String), UserError> {
    let user_name = input.user_name.as_deref().map(validate_username).transpose()?;
    for (field, raw) in [("name", &input.name), ("email", &input.email)] {
        if let Some(raw) = raw {
            validate_text(field, raw)?;
        }
    }
    let found = db.read_blocking(|conn| {
        let current: Option<(String, bool)> =
            conn.query_row("SELECT user_name, is_admin FROM user WHERE id = ?1", [target_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((current_name, is_admin)) = current else { return Ok(None) };
        let other_admins: i64 = conn.query_row("SELECT count(*) FROM user WHERE is_admin = 1 AND id != ?1", [target_id], |r| r.get(0))?;
        // the name it will have, as the write checks it (an old database may hold two names that differ in case only)
        let taken = name_taken(conn, user_name.as_deref().unwrap_or(&current_name), target_id)?;
        Ok(Some((is_admin, other_admins, taken, current_name)))
    })?;
    let Some((is_admin, other_admins, taken, current_name)) = found else { return Err(UserError::NotFound) };
    if input.is_admin == Some(false) {
        if target_id == actor_id {
            return Err(UserError::CannotDemoteSelf);
        }
        if is_admin && other_admins == 0 {
            return Err(UserError::LastAdmin);
        }
    }
    if taken {
        return Err(UserError::UsernameTaken);
    }
    Ok((is_admin, current_name))
}

/// Whether an update takes the acting admin's code (decision 5, and since the /auth review of 2026-12-21 the last
/// two): making someone an admin, taking another admin's role away, renaming an admin (oneself included). A stolen
/// admin session could otherwise lock the real admin out, or rename them so that their sign-in and their apps'
/// user name fail. A field sent with the value it has is no change.
pub fn update_takes_code(input: &UpdateUserInput, target_is_admin: bool, target_name: &str) -> bool {
    let renamed = input.user_name.as_deref().is_some_and(|name| name.trim() != target_name);
    match input.is_admin {
        Some(true) if !target_is_admin => true,
        Some(false) if target_is_admin => true,
        _ => target_is_admin && renamed,
    }
}

/// What `reset_user_password` would refuse.
pub fn check_reset(db: &Db, target_id: &str, new_password: &str) -> Result<(), UserError> {
    validate_password("newPassword", new_password)?;
    user_exists(db, target_id)
}

/// What `delete_user` would refuse (the last admin cannot be the target: the acting admin is another one).
pub fn check_delete(db: &Db, target_id: &str, actor_id: &str) -> Result<(), UserError> {
    if target_id == actor_id {
        return Err(UserError::CannotDeleteSelf);
    }
    user_exists(db, target_id)
}

fn user_exists(db: &Db, user_id: &str) -> Result<(), UserError> {
    let found = db.read_blocking(|conn| conn.query_row("SELECT EXISTS(SELECT 1 FROM user WHERE id = ?1)", [user_id], |r| r.get::<_, bool>(0)))?;
    if found { Ok(()) } else { Err(UserError::NotFound) }
}

fn stored_opt(raw: Option<String>) -> Option<String> {
    raw.filter(|s| !s.is_empty()).map(|s| gotime::stored_to_json(&s).unwrap_or(s))
}

fn stored_req(raw: String) -> String {
    gotime::stored_to_json(&raw).unwrap_or(raw)
}

fn policy_str(policy: TwoFactor) -> &'static str {
    match policy {
        TwoFactor::Required => "required",
        TwoFactor::Optional => "optional",
        TwoFactor::Off => "off",
    }
}

// ---------------------------------------------------------------- bootstrap & me

pub fn bootstrap(db: &Db, policy: TwoFactor, enable_user_editing: bool, legacy_retired: bool) -> Result<BootstrapInfo, UserError> {
    let count: i64 = db.read_blocking(|conn| conn.query_row("SELECT count(*) FROM user", [], |r| r.get(0)))?;
    Ok(BootstrapInfo {
        first_time: count == 0,
        version: crate::version(),
        two_factor_mode: policy_str(policy),
        allow_user_editing: enable_user_editing,
        legacy_retired,
    })
}

pub fn get_me(db: &Db, user_id: &str, enable_user_editing: bool) -> Result<MeInfo, UserError> {
    db.read_blocking(|conn| query_me(conn, user_id, enable_user_editing))?.ok_or(UserError::NotFound)
}

fn query_me(conn: &Connection, user_id: &str, enable_user_editing: bool) -> rusqlite::Result<Option<MeInfo>> {
    conn.query_row(
        "SELECT u.id, u.user_name, u.name, u.email, u.is_admin, u.last_login_at, u.last_access_at, u.created_at, u.updated_at, \
                EXISTS(SELECT 1 FROM sonus_two_factor tf WHERE tf.user_id = u.id AND tf.confirmed_at IS NOT NULL) \
         FROM user u WHERE u.id = ?1",
        [user_id],
        |r| {
            let is_admin: bool = r.get(4)?;
            Ok(MeInfo {
                id: r.get(0)?,
                user_name: r.get(1)?,
                name: r.get(2)?,
                email: r.get(3)?,
                is_admin,
                last_login_at: stored_opt(r.get(5)?),
                last_access_at: stored_opt(r.get(6)?),
                created_at: stored_req(r.get(7)?),
                updated_at: stored_req(r.get(8)?),
                two_factor_enabled: r.get(9)?,
                can_edit_profile: is_admin || enable_user_editing,
            })
        },
    )
    .optional()
}

pub fn update_me(db: &Db, user_id: &str, is_admin: bool, enable_user_editing: bool, name: Option<String>, email: Option<String>) -> Result<MeInfo, UserError> {
    if !is_admin && !enable_user_editing {
        return Err(UserError::EditingDisabled);
    }
    let name = name.map(|n| validate_text("name", &n)).transpose()?;
    let email = email.map(|e| validate_text("email", &e)).transpose()?;
    let now = gotime::now_local();
    let uid = user_id.to_string();
    let updated = db.write_blocking(move |tx| {
        let existing: Option<(String, String)> =
            tx.query_row("SELECT name, email FROM user WHERE id = ?1", [&uid], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((cur_name, cur_email)) = existing else { return Ok(None) };
        let next_name = name.unwrap_or(cur_name);
        let next_email = email.unwrap_or(cur_email);
        tx.execute("UPDATE user SET name = ?1, email = ?2, updated_at = ?3 WHERE id = ?4", params![next_name, next_email, now, uid])?;
        query_me(tx, &uid, enable_user_editing)
    })?;
    updated.ok_or(UserError::NotFound)
}

/// Verifies `current_password` in constant time and updates the caller's own password, atomically incrementing
/// `token_epoch` so earlier sessions are revoked. Returns the new `token_epoch`.
pub fn change_own_password(
    db: &Db,
    keys: &Keys,
    user_id: &str,
    is_admin: bool,
    enable_user_editing: bool,
    current_password: &str,
    new_password: &str,
) -> Result<i64, UserError> {
    if !is_admin && !enable_user_editing {
        return Err(UserError::EditingDisabled);
    }
    validate_password("newPassword", new_password)?;
    let sealed_new = keys.seal(new_password.as_bytes())?;
    let now = gotime::now_local();
    let uid = user_id.to_string();
    let current = current_password.as_bytes().to_vec();
    let keys = keys.clone();

    enum Outcome {
        Ok(i64),
        NotFound,
        InvalidPassword,
        Unreadable,
    }

    let outcome = db.write_blocking_if(
        move |tx| {
            let stored: Option<String> = tx.query_row("SELECT password FROM user WHERE id = ?1", [&uid], |r| r.get(0)).optional()?;
            let Some(sealed_cur) = stored else { return Ok(Outcome::NotFound) };
            let Ok(plain_cur) = keys.open(&sealed_cur) else { return Ok(Outcome::Unreadable) };
            // Navidrome (`validatePasswordChange`): external-auth accounts hold an autogenerated placeholder password
            // and may set their first password without knowing it; every other account must match in constant time.
            if !plain_cur.starts_with(PASSWORD_AUTOGEN_PREFIX) && !bool::from(plain_cur.as_slice().ct_eq(&current)) {
                return Ok(Outcome::InvalidPassword);
            }
            let epoch: i64 = tx.query_row(
                "UPDATE user SET password = ?1, updated_at = ?2, token_epoch = token_epoch + 1 WHERE id = ?3 RETURNING token_epoch",
                params![sealed_new, now, uid],
                |r| r.get(0),
            )?;
            Ok(Outcome::Ok(epoch))
        },
        |o| matches!(o, Outcome::Ok(_)),
    )?;
    match outcome {
        Outcome::Ok(epoch) => Ok(epoch),
        Outcome::NotFound => Err(UserError::NotFound),
        Outcome::InvalidPassword => Err(UserError::InvalidPassword),
        Outcome::Unreadable => Err(UserError::UnreadableSecret),
    }
}

// ---------------------------------------------------------------- admin user CRUD

pub fn list_users(db: &Db, page: Page, sort_sql: &'static str, order: Order, q: Option<&str>) -> Result<(Vec<UserSummary>, i64), UserError> {
    let now_unix = Utc::now().timestamp();
    let pattern = q.map(like_contains);
    let order_sql = order.sql();
    db.read_blocking(|conn| {
        let total: i64 = match &pattern {
            Some(pat) => conn.query_row(
                "SELECT count(*) FROM user u WHERE u.user_name LIKE ?1 ESCAPE '\\' OR u.name LIKE ?1 ESCAPE '\\' OR u.email LIKE ?1 ESCAPE '\\'",
                [pat],
                |r| r.get(0),
            )?,
            None => conn.query_row("SELECT count(*) FROM user", [], |r| r.get(0))?,
        };
        // sort_sql and order_sql are strictly static constants from USER_SORTS / Order::sql
        let rows = match &pattern {
            Some(pat) => {
                let sql = format!(
                    "SELECT u.id, u.user_name, u.name, u.email, u.is_admin, u.last_login_at, u.last_access_at, u.created_at, u.updated_at, \
                            EXISTS(SELECT 1 FROM sonus_two_factor tf WHERE tf.user_id = u.id AND tf.confirmed_at IS NOT NULL), \
                            EXISTS(SELECT 1 FROM sonus_enrolment_code ec WHERE ec.user_id = u.id AND ec.expires_at > ?1), \
                            (SELECT count(*) FROM sonus_app_password ap WHERE ap.user_id = u.id), \
                            (SELECT count(*) FROM player p WHERE p.user_id = u.id) \
                     FROM user u \
                     WHERE u.user_name LIKE ?2 ESCAPE '\\' OR u.name LIKE ?2 ESCAPE '\\' OR u.email LIKE ?2 ESCAPE '\\' \
                     ORDER BY {sort_sql} {order_sql}, u.id ASC LIMIT ?3 OFFSET ?4"
                );
                let mut stmt = conn.prepare(&sql)?;
                stmt.query_map(params![now_unix, pat, page.limit, page.offset], map_summary)?.collect::<rusqlite::Result<Vec<_>>>()?
            }
            None => {
                let sql = format!(
                    "SELECT u.id, u.user_name, u.name, u.email, u.is_admin, u.last_login_at, u.last_access_at, u.created_at, u.updated_at, \
                            EXISTS(SELECT 1 FROM sonus_two_factor tf WHERE tf.user_id = u.id AND tf.confirmed_at IS NOT NULL), \
                            EXISTS(SELECT 1 FROM sonus_enrolment_code ec WHERE ec.user_id = u.id AND ec.expires_at > ?1), \
                            (SELECT count(*) FROM sonus_app_password ap WHERE ap.user_id = u.id), \
                            (SELECT count(*) FROM player p WHERE p.user_id = u.id) \
                     FROM user u ORDER BY {sort_sql} {order_sql}, u.id ASC LIMIT ?2 OFFSET ?3"
                );
                let mut stmt = conn.prepare(&sql)?;
                stmt.query_map(params![now_unix, page.limit, page.offset], map_summary)?.collect::<rusqlite::Result<Vec<_>>>()?
            }
        };
        Ok((rows, total))
    })
    .map_err(UserError::from)
}

fn map_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<UserSummary> {
    Ok(UserSummary {
        id: r.get(0)?,
        user_name: r.get(1)?,
        name: r.get(2)?,
        email: r.get(3)?,
        is_admin: r.get(4)?,
        last_login_at: stored_opt(r.get(5)?),
        last_access_at: stored_opt(r.get(6)?),
        created_at: stored_req(r.get(7)?),
        updated_at: stored_req(r.get(8)?),
        two_factor_enabled: r.get(9)?,
        has_pending_enrolment: r.get(10)?,
        app_password_count: r.get(11)?,
        player_count: r.get(12)?,
    })
}

pub fn get_user(db: &Db, user_id: &str) -> Result<UserDetail, UserError> {
    let now_unix = Utc::now().timestamp();
    db.read_blocking(|conn| query_detail(conn, user_id, now_unix))?.ok_or(UserError::NotFound)
}

fn query_detail(conn: &Connection, user_id: &str, now_unix: i64) -> rusqlite::Result<Option<UserDetail>> {
    conn.query_row(
        "SELECT u.id, u.user_name, u.name, u.email, u.is_admin, u.last_login_at, u.last_access_at, u.created_at, u.updated_at, \
                EXISTS(SELECT 1 FROM sonus_two_factor tf WHERE tf.user_id = u.id AND tf.confirmed_at IS NOT NULL), \
                EXISTS(SELECT 1 FROM sonus_enrolment_code ec WHERE ec.user_id = u.id AND ec.expires_at > ?2), \
                (SELECT count(*) FROM sonus_app_password ap WHERE ap.user_id = u.id), \
                (SELECT count(*) FROM player p WHERE p.user_id = u.id), \
                (SELECT tf.confirmed_at FROM sonus_two_factor tf WHERE tf.user_id = u.id AND tf.confirmed_at IS NOT NULL), \
                (SELECT count(*) FROM sonus_recovery_code rc WHERE rc.user_id = u.id AND rc.used_at IS NULL), \
                (SELECT ec.expires_at FROM sonus_enrolment_code ec WHERE ec.user_id = u.id AND ec.expires_at > ?2) \
         FROM user u WHERE u.id = ?1",
        params![user_id, now_unix],
        |r| {
            let summary = map_summary(r)?;
            let enabled_at = stored_opt(r.get(13)?);
            let recovery_codes_left: i64 = r.get(14)?;
            let enrolment_expires: Option<i64> = r.get(15)?;
            let enrolment_expires_at = enrolment_expires.and_then(|ts| chrono::DateTime::from_timestamp(ts, 0)).map(|dt| gotime::to_json(&dt));
            Ok(UserDetail { summary, two_factor_enabled_at: enabled_at, recovery_codes_left, enrolment_expires_at })
        },
    )
    .optional()
}

pub fn create_user(db: &Db, keys: &Keys, input: CreateUserInput, actor_id: &str, policy: TwoFactor) -> Result<CreatedUser, UserError> {
    let user_name = validate_username(&input.user_name)?;
    validate_password("password", &input.password)?;
    let name = match input.name {
        Some(raw) => {
            let clean = validate_text("name", &raw)?;
            if clean.is_empty() { store::title_case(&user_name) } else { clean }
        }
        None => store::title_case(&user_name),
    };
    let email = match input.email {
        Some(raw) => validate_text("email", &raw)?,
        None => String::new(),
    };
    let new_id = id::new_random()?;
    let sealed = keys.seal(input.password.as_bytes())?;
    let now = gotime::now_local();
    let is_admin = input.is_admin;
    // the enrolment code is stored with the user, in one transaction: both or neither
    let enrolment = if input.issue_enrolment_code && policy == TwoFactor::Required { Some(store::new_enrolment_code(Utc::now())?) } else { None };

    enum Outcome {
        Created,
        UsernameTaken,
        NotAdmin,
    }

    let id_for_tx = new_id.clone();
    let actor = actor_id.to_string();
    let to_store = enrolment.clone();
    let outcome = db.write_blocking_if(
        move |tx| {
            if !actor_still_admin(tx, &actor)? {
                return Ok(Outcome::NotAdmin);
            }
            let clash: Option<String> =
                tx.query_row("SELECT id FROM user WHERE user_name = ?1 COLLATE NOCASE LIMIT 1", [&user_name], |r| r.get(0)).optional()?;
            if clash.is_some() {
                return Ok(Outcome::UsernameTaken);
            }
            // Exact columns Navidrome's `userRepository.Put` writes for a new user.
            tx.execute(
                "INSERT INTO user (id, user_name, name, email, password, is_admin, last_login_at, last_access_at, created_at, updated_at, scrobble_filter, token_epoch) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, ?7, ?7, '', 0)",
                params![id_for_tx, user_name, name, email, sealed, is_admin, now],
            )?;
            if is_admin {
                tx.execute("INSERT OR IGNORE INTO user_library (user_id, library_id) SELECT ?1, id FROM library", [&id_for_tx])?;
            } else {
                tx.execute("INSERT OR IGNORE INTO user_library (user_id, library_id) SELECT ?1, id FROM library WHERE default_new_users = 1", [&id_for_tx])?;
            }
            if let Some(code) = &to_store {
                code.store(tx, &id_for_tx, &actor)?;
            }
            Ok(Outcome::Created)
        },
        |o| matches!(o, Outcome::Created),
    )?;
    match outcome {
        Outcome::Created => {}
        Outcome::UsernameTaken => return Err(UserError::UsernameTaken),
        Outcome::NotAdmin => return Err(UserError::NotAdmin),
    }
    let enrolment_code = enrolment.map(|made: NewEnrolmentCode| (made.code, gotime::to_json(&made.expires)));
    let detail = get_user(db, &new_id)?;
    Ok(CreatedUser { user: detail, enrolment_code })
}

/// `code_checked`: the acting admin's code was checked, which making someone an admin takes (decision 5); without it
/// a write that would promote someone is refused with `CodeRequired`.
pub fn update_user(
    db: &Db,
    target_id: &str,
    actor_id: &str,
    input: UpdateUserInput,
    code_checked: bool,
) -> Result<(UserDetail, Option<ActorUpdate>), UserError> {
    let user_name = input.user_name.map(|u| validate_username(&u)).transpose()?;
    let name = input.name.map(|n| validate_text("name", &n)).transpose()?;
    let email = input.email.map(|e| validate_text("email", &e)).transpose()?;
    let is_admin = input.is_admin;

    let tid = target_id.to_string();
    let aid = actor_id.to_string();
    let now = gotime::now_local();
    let now_unix = Utc::now().timestamp();

    enum Outcome {
        Updated(Box<UserDetail>, Option<ActorUpdate>),
        NotFound,
        UsernameTaken,
        CannotDemoteSelf,
        LastAdmin,
        NotAdmin,
        CodeRequired,
    }

    let outcome = db.write_blocking_if(
        move |tx| {
            if !actor_still_admin(tx, &aid)? {
                return Ok(Outcome::NotAdmin);
            }
            let current: Option<(String, String, String, bool, i64)> = tx
                .query_row("SELECT user_name, name, email, is_admin, token_epoch FROM user WHERE id = ?1", [&tid], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .optional()?;
            let Some((cur_user_name, cur_name, cur_email, cur_is_admin, cur_epoch)) = current else {
                return Ok(Outcome::NotFound);
            };
            if is_admin == Some(false) {
                if tid == aid {
                    return Ok(Outcome::CannotDemoteSelf);
                }
                if cur_is_admin {
                    let other_admins: i64 = tx.query_row("SELECT count(*) FROM user WHERE is_admin = 1 AND id != ?1", [&tid], |r| r.get(0))?;
                    if other_admins == 0 {
                        return Ok(Outcome::LastAdmin);
                    }
                }
            }
            let cur_user_name_then = cur_user_name.clone();
            let next_user_name = user_name.unwrap_or(cur_user_name);
            let clash: Option<String> = tx
                .query_row("SELECT id FROM user WHERE user_name = ?1 COLLATE NOCASE AND id != ?2 LIMIT 1", params![next_user_name, tid], |r| r.get(0))
                .optional()?;
            if clash.is_some() {
                return Ok(Outcome::UsernameTaken);
            }
            // last, as the handler checks the code last; the target may have changed since the handler looked
            let wanted = UpdateUserInput { user_name: Some(next_user_name.clone()), name: None, email: None, is_admin };
            if !code_checked && update_takes_code(&wanted, cur_is_admin, &cur_user_name_then) {
                return Ok(Outcome::CodeRequired);
            }
            let next_name = match name {
                Some(n) if !n.is_empty() => n,
                Some(_) => store::title_case(&next_user_name),
                None => cur_name,
            };
            let next_email = email.unwrap_or(cur_email);
            let next_is_admin = is_admin.unwrap_or(cur_is_admin);
            tx.execute(
                "UPDATE user SET user_name = ?1, name = ?2, email = ?3, is_admin = ?4, updated_at = ?5 WHERE id = ?6",
                params![next_user_name, next_name, next_email, next_is_admin, now, tid],
            )?;
            if next_is_admin {
                tx.execute("INSERT OR IGNORE INTO user_library (user_id, library_id) SELECT ?1, id FROM library", [&tid])?;
            }
            let actor = if tid == aid { Some(ActorUpdate { user_name: next_user_name, is_admin: next_is_admin, token_epoch: cur_epoch }) } else { None };
            let detail = query_detail(tx, &tid, now_unix)?.expect("updated user exists");
            Ok(Outcome::Updated(Box::new(detail), actor))
        },
        |o| matches!(o, Outcome::Updated(_, _)),
    )?;
    match outcome {
        Outcome::Updated(detail, actor) => Ok((*detail, actor)),
        Outcome::NotFound => Err(UserError::NotFound),
        Outcome::UsernameTaken => Err(UserError::UsernameTaken),
        Outcome::CannotDemoteSelf => Err(UserError::CannotDemoteSelf),
        Outcome::LastAdmin => Err(UserError::LastAdmin),
        Outcome::NotAdmin => Err(UserError::NotAdmin),
        Outcome::CodeRequired => Err(UserError::CodeRequired),
    }
}

/// Resets someone else's password (an admin's own goes through `change_own_password`, with the current one) and
/// atomically increments their `token_epoch`, revoking all their sessions.
pub fn reset_user_password(db: &Db, keys: &Keys, target_id: &str, actor_id: &str, new_password: &str) -> Result<(), UserError> {
    validate_password("newPassword", new_password)?;
    let sealed = keys.seal(new_password.as_bytes())?;
    let now = gotime::now_local();
    let tid = target_id.to_string();
    let aid = actor_id.to_string();

    enum Outcome {
        Reset,
        NotFound,
        NotAdmin,
    }

    let outcome = db.write_blocking_if(
        move |tx| {
            if !actor_still_admin(tx, &aid)? {
                return Ok(Outcome::NotAdmin);
            }
            let changed =
                tx.execute("UPDATE user SET password = ?1, updated_at = ?2, token_epoch = token_epoch + 1 WHERE id = ?3", params![sealed, now, tid])?;
            Ok(if changed == 0 { Outcome::NotFound } else { Outcome::Reset })
        },
        |o| matches!(o, Outcome::Reset),
    )?;
    match outcome {
        Outcome::Reset => Ok(()),
        Outcome::NotFound => Err(UserError::NotFound),
        Outcome::NotAdmin => Err(UserError::NotAdmin),
    }
}

pub fn delete_user(db: &Db, target_id: &str, actor_id: &str) -> Result<(), UserError> {
    if target_id == actor_id {
        return Err(UserError::CannotDeleteSelf);
    }
    let tid = target_id.to_string();
    let aid = actor_id.to_string();

    enum Outcome {
        Deleted,
        NotFound,
        LastAdmin,
        NotAdmin,
    }

    let outcome = db.write_blocking_if(
        move |tx| {
            if !actor_still_admin(tx, &aid)? {
                return Ok(Outcome::NotAdmin);
            }
            let is_admin: Option<bool> = tx.query_row("SELECT is_admin FROM user WHERE id = ?1", [&tid], |r| r.get(0)).optional()?;
            let Some(is_admin) = is_admin else { return Ok(Outcome::NotFound) };
            if is_admin {
                let other_admins: i64 = tx.query_row("SELECT count(*) FROM user WHERE is_admin = 1 AND id != ?1", [&tid], |r| r.get(0))?;
                if other_admins == 0 {
                    return Ok(Outcome::LastAdmin);
                }
            }
            // Explicit cleanup of user_library beside ON DELETE CASCADE, in case a minimal test schema omits the FK.
            tx.execute("DELETE FROM user_library WHERE user_id = ?1", [&tid])?;
            tx.execute("DELETE FROM user WHERE id = ?1", [&tid])?;
            cleanup_plugin_user_references(tx, &tid);
            Ok(Outcome::Deleted)
        },
        |o| matches!(o, Outcome::Deleted),
    )?;
    match outcome {
        Outcome::Deleted => Ok(()),
        Outcome::NotFound => Err(UserError::NotFound),
        Outcome::LastAdmin => Err(UserError::LastAdmin),
        Outcome::NotAdmin => Err(UserError::NotAdmin),
    }
}

/// Navidrome's `cleanupPluginUserReferences` (`persistence/plugin_cleanup.go`), which its user `Delete` runs after the
/// delete, outside the foreign keys: the user leaves every plugin's `users` list, and an enabled plugin that needs
/// users, is not for all users and is left with none is disabled. As in Go a failure is logged and the delete stands
/// (a statement that fails rolls back alone in SQLite; a test database may have no `plugin` table).
fn cleanup_plugin_user_references(tx: &Connection, user_id: &str) {
    let leave = tx.execute(
        "UPDATE plugin
         SET users = (SELECT json_group_array(value) FROM json_each(plugin.users) WHERE value != ?1),
             updated_at = CURRENT_TIMESTAMP
         WHERE users IS NOT NULL
           AND users != ''
           AND EXISTS (SELECT 1 FROM json_each(plugin.users) WHERE value = ?1)",
        [user_id],
    );
    let disable = tx.execute(
        "UPDATE plugin
         SET enabled = false,
             updated_at = CURRENT_TIMESTAMP
         WHERE enabled = true
           AND all_users = false
           AND json_extract(manifest, '$.permissions.users') IS NOT NULL
           AND (users IS NULL OR users = '' OR users = '[]' OR json_array_length(users) = 0)",
        [],
    );
    for done in [leave, disable] {
        if let Err(e) = done {
            tracing::error!(user_id, error = %e, "/sonus/v1 could not clean up plugin references to a deleted user");
        }
    }
}
