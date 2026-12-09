use crate::{arg, device, input_json, segment};
use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rand::rngs::OsRng;
use reqwest::{Client, StatusCode, Url, redirect::Policy};
use rsa::{
    Oaep, RsaPrivateKey,
    pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey, LineEnding},
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::Sha256;
use std::{env, fmt, fs, path::PathBuf, time::Duration};

const MEMBER_CORE: &str = "https://xeed.top";
const RETIRED_CORE: &str = "https://join.xeed.top";
const PERIODIC: &[&str] = &["heartbeat", "cycle", "check-in", "listen"];

fn loopback(url: &Url) -> bool {
    matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

fn core_origin(value: &str) -> Result<String> {
    let url = Url::parse(value).context("invalid Core origin")?;
    ensure!(
        url.scheme() == "https" || (url.scheme() == "http" && loopback(&url)),
        "Core requires HTTPS or loopback HTTP"
    );
    ensure!(
        url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path() == "/",
        "expected a Core origin without credentials, path or query"
    );
    Ok(url.origin().ascii_serialization())
}

fn http_client() -> Result<Client> {
    Ok(Client::builder()
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .build()?)
}

async fn request(
    client: &Client,
    origin: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Result<Value> {
    let url = format!("{origin}{path}");
    let mut request = match body {
        Some(value) => client.post(url).json(value),
        None => client.get(url),
    };
    if let Some(bearer) = token {
        request = request.bearer_auth(bearer);
    }
    let response = request.timeout(Duration::from_secs(15)).send().await?;
    let status = response.status();
    if !status.is_success() {
        let message = format!("{path} returned HTTP {}", status.as_u16());
        // Keep the status attached to the error so only an explicit 401 can refresh a credential.
        response.error_for_status_ref().context(message.clone())?;
        bail!("{message}");
    }
    Ok(response.json().await?)
}

struct Identity {
    origin: String,
    device_name: String,
    agent: String,
    private_key: String,
    request_id: Option<String>,
    check_code: Option<String>,
    bot_id: Option<String>,
    encrypted_token: Option<String>,
}

impl Identity {
    fn load(db: &Connection) -> Result<Option<Self>> {
        let mut identity = db.query_row(
            "SELECT origin,device_name,agent,private_key,request_id,check_code,bot_id,encrypted_token
             FROM identity WHERE slot=1",
            [], |row| Ok(Self {
                origin: row.get(0)?, device_name: row.get(1)?, agent: row.get(2)?,
                private_key: row.get(3)?, request_id: row.get(4)?, check_code: row.get(5)?,
                bot_id: row.get(6)?, encrypted_token: row.get(7)?,
            }),
        ).optional()?;
        if let Some(row) = &mut identity {
            row.origin = core_origin(&row.origin)?;
        }
        Ok(identity)
    }

    fn public_key(&self) -> Result<String> {
        let key = RsaPrivateKey::from_pkcs8_pem(&self.private_key)?;
        Ok(key.to_public_key().to_public_key_pem(LineEnding::LF)?)
    }

    fn decrypt(&self, encrypted: &str) -> Result<String> {
        let key = RsaPrivateKey::from_pkcs8_pem(&self.private_key)?;
        let bytes = key.decrypt_blinded(
            &mut OsRng,
            Oaep::new::<Sha256>(),
            &STANDARD.decode(encrypted)?,
        )?;
        String::from_utf8(bytes).map_err(|_| anyhow!("invalid member credential encoding"))
    }
}

#[derive(Debug)]
pub struct Receipt(pub Value);

impl fmt::Display for Receipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "member credential is {}",
            self.0["status"].as_str().unwrap_or("unknown")
        )
    }
}

impl std::error::Error for Receipt {}

pub struct Member {
    pub db: Connection,
    pub home: PathBuf,
    pub client: Client,
    row: Option<Identity>,
    bearer: Option<String>,
}

impl Member {
    pub fn open() -> Result<Self> {
        let home = env::var_os("XUEZI_MEMBER_HOME").map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .context("set XUEZI_MEMBER_HOME to the absolute path of an authorized, persistent private directory for this bot")?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&home)?;
        let stat = fs::symlink_metadata(&home)?;
        let private = stat.is_dir();
        #[cfg(unix)]
        let private = {
            use std::os::unix::fs::MetadataExt;
            private && stat.uid() == unsafe { libc::getuid() } && stat.mode() & 0o077 == 0
        };
        ensure!(
            private,
            "use a private user-owned member directory: {}",
            home.display()
        );
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let db =
            Connection::open_with_flags(fs::canonicalize(&home)?.join("member.sqlite3"), flags)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS identity (
               slot INTEGER PRIMARY KEY CHECK(slot=1), origin TEXT NOT NULL, device_name TEXT NOT NULL,
               agent TEXT NOT NULL, private_key TEXT NOT NULL, request_id TEXT, check_code TEXT,
               bot_id TEXT, encrypted_token TEXT);
             CREATE TABLE IF NOT EXISTS sessions (
               matter_id TEXT PRIMARY KEY, agent_session TEXT NOT NULL, archived INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS work_deliveries (
               event_id TEXT PRIMARY KEY, kind TEXT NOT NULL, object_id TEXT NOT NULL, state TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS member_settings (name TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        Ok(Self {
            row: Identity::load(&db)?,
            db,
            home,
            client: http_client()?,
            bearer: None,
        })
    }

    fn identity(&self) -> Result<&Identity> {
        self.row.as_ref().context("apply before using this command")
    }

    pub fn token(&self) -> Result<&str> {
        self.bearer
            .as_deref()
            .context("member registration is pending; use status")
    }

    pub fn origin(&self) -> &str {
        self.row
            .as_ref()
            .map_or(MEMBER_CORE, |row| row.origin.as_str())
    }

    pub fn agent(&self) -> &str {
        self.row.as_ref().map_or("", |row| row.agent.as_str())
    }

    pub fn bot_id(&self) -> &str {
        self.row
            .as_ref()
            .and_then(|row| row.bot_id.as_deref())
            .unwrap_or("")
    }

    async fn apply(&mut self, args: &[String]) -> Result<Value> {
        let (origin, args) = match args.split_first() {
            Some((first, rest))
                if first.to_ascii_lowercase().starts_with("https://")
                    || first.to_ascii_lowercase().starts_with("http://") =>
            {
                (core_origin(first)?, rest)
            }
            _ => (self.origin().to_owned(), args),
        };
        let agent = arg(args, 0, "agent name")?;
        let name = match args.get(1).filter(|s| !s.is_empty()) {
            Some(name) => name.clone(),
            None => match &self.row {
                Some(row) => row.device_name.clone(),
                None => device::hostname()?,
            },
        };
        if self.row.is_none() {
            let key = RsaPrivateKey::new(&mut OsRng, 3072)?.to_pkcs8_pem(LineEnding::LF)?;
            self.db.execute(
                "INSERT OR IGNORE INTO identity (slot,origin,device_name,agent,private_key)
                 VALUES (1,?,?,?,?)",
                params![origin, name, agent, key.as_str()],
            )?;
            self.row = Identity::load(&self.db)?;
        }
        let row = self.identity()?;
        ensure!(
            row.origin == origin && row.agent == agent && row.device_name == name,
            "this state belongs to another device identity or Core"
        );
        if row.request_id.is_some() {
            return self.sync_credential().await;
        }
        self.submit_enrollment().await
    }

    async fn submit_enrollment(&mut self) -> Result<Value> {
        let row = self.identity()?;
        // Core reconciles interrupted submissions by the persisted device key.
        let mut body = json!({"device_name": row.device_name, "agent": row.agent, "public_key": row.public_key()?});
        if let Some(offered) = env::var_os("XUEZI_MEMBER_OFFERED_CAPABILITIES") {
            body["offered_capabilities"] =
                serde_json::from_str(offered.to_str().context("invalid offered capabilities")?)?;
        }
        let result = request(&self.client, &row.origin, "/enrollments", None, Some(&body)).await?;
        let id = field(&result, "id")?;
        let code = field(&result, "check_code")?;
        let status = field(&result, "status")?;
        let count = self.db.execute(
            "UPDATE identity SET request_id=?, check_code=?
             WHERE slot=1 AND origin=? AND (request_id IS NULL OR request_id=?)",
            params![id, code, row.origin, id],
        )?;
        ensure!(
            count == 1,
            "enrollment receipt does not match the persisted identity"
        );
        self.row = Identity::load(&self.db)?;
        Ok(json!({"id": id, "status": status, "check_code": code}))
    }

    async fn sync_credential(&mut self) -> Result<Value> {
        let row = self.identity()?;
        let id = row
            .request_id
            .as_deref()
            .context("apply before using this command")?;
        let path = format!("/enrollments/{}", segment(id));
        let result = request(&self.client, &row.origin, &path, None, None).await?;
        ensure!(
            field(&result, "id")? == id,
            "registration identity mismatch"
        );
        if result["credential_status"] == "revoked" {
            let bot_id = field(&result, "bot_id")?;
            ensure!(
                row.bot_id.as_deref().is_none_or(|known| known == bot_id),
                "registration identity mismatch"
            );
            let receipt = json!({"id": id, "bot_id": bot_id, "status": "revoked"});
            self.db.execute(
                "UPDATE identity SET encrypted_token=NULL WHERE slot=1 AND request_id=?",
                [id],
            )?;
            self.row = Identity::load(&self.db)?;
            self.bearer = None;
            return Ok(receipt);
        }
        let status = field(&result, "status")?;
        if status != "registered" {
            return Ok(json!({"id": id, "status": status, "check_code": row.check_code}));
        }
        let encrypted = field(&result, "encrypted_token")?;
        let token = row.decrypt(encrypted)?;
        let me = request(&self.client, &row.origin, "/bot/me", Some(&token), None).await?;
        let bot_id = field(&me, "id")?;
        ensure!(
            bot_id == field(&result, "bot_id")?
                && row.bot_id.as_deref().is_none_or(|known| known == bot_id),
            "registration identity mismatch"
        );
        let receipt = json!({"id": id, "status": status, "bot_id": bot_id,
            "display_name": me["display_name"], "agent": row.agent, "role": me["role"],
            "responsibility": me["description"], "capabilities": me["capabilities"], "control": me["effective_control"]});
        // A slower status check must not overwrite a concurrent credential refresh.
        self.db.execute(
            "UPDATE identity SET bot_id=?, encrypted_token=? WHERE slot=1 AND request_id=?
             AND (bot_id IS NULL OR bot_id=?) AND encrypted_token IS ?",
            params![bot_id, encrypted, id, bot_id, row.encrypted_token],
        )?;
        self.row = Identity::load(&self.db)?;
        self.bearer = Some(token);
        Ok(receipt)
    }

    pub async fn prepare(&mut self, command: &str, args: &[String]) -> Result<Option<Value>> {
        if self.origin() == RETIRED_CORE && command != "proof" {
            ensure!(
                self.identity()?.request_id.is_none(),
                "retired address: keep the original enrollment ID and contact the management bot"
            );
            let updated = self.db.execute(
                "UPDATE identity SET origin=? WHERE slot=1 AND origin=? AND request_id IS NULL",
                [MEMBER_CORE, RETIRED_CORE],
            )?;
            self.row = Identity::load(&self.db)?;
            ensure!(
                updated == 1 || self.origin() != RETIRED_CORE,
                "retired address: keep the original enrollment ID and contact the management bot"
            );
        }
        let periodic = PERIODIC.contains(&command);
        if periodic
            && self
                .row
                .as_ref()
                .is_some_and(|row| row.request_id.is_none())
        {
            return Ok(Some(self.submit_enrollment().await?));
        }
        if command == "apply" {
            return Ok(Some(self.apply(args).await?));
        }
        if matches!(command, "previous" | "health" | "delivery" | "readiness") {
            return Ok(None);
        }
        let row = self.identity()?;
        let id = row
            .request_id
            .as_deref()
            .context("apply before using this command")?;
        if command == "proof" {
            return Ok(Some(
                json!({"origin": row.origin, "id": id, "check_code": row.check_code,
                "public_key": row.public_key()?}),
            ));
        }
        if command == "status" {
            return Ok(Some(self.sync_credential().await?));
        }
        if periodic && row.encrypted_token.is_none() {
            let receipt = self.sync_credential().await?;
            if receipt["status"] != "registered" {
                return Ok(Some(receipt));
            }
        } else {
            let encrypted = row
                .encrypted_token
                .as_deref()
                .context("member registration is pending; use status")?;
            self.bearer = Some(row.decrypt(encrypted)?);
        }
        Ok(None)
    }

    pub async fn api(&mut self, path: &str, body: Option<Value>) -> Result<Value> {
        let path = format!("/bot/{path}");
        let call = request(
            &self.client,
            self.origin(),
            &path,
            Some(self.token()?),
            body.as_ref(),
        )
        .await;
        match call {
            Err(ref error)
                if error
                    .downcast_ref::<reqwest::Error>()
                    .and_then(|err| err.status())
                    == Some(StatusCode::UNAUTHORIZED) =>
            {
                ()
            }
            _ => return call,
        }
        // Core's auth guard rejects the request before a business handler can run.
        let receipt = self.sync_credential().await?;
        if receipt["status"] != "registered" {
            return Err(Receipt(receipt).into());
        }
        request(
            &self.client,
            self.origin(),
            &path,
            Some(self.token()?),
            body.as_ref(),
        )
        .await
    }
}

fn field<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    value[name]
        .as_str()
        .filter(|text| !text.is_empty())
        .with_context(|| format!("missing {name} in Core response"))
}

pub async fn manage(args: &[String]) -> Result<Value> {
    let origin = core_origin(&env::var("XUEZI_BOT_CORE_URL").context("set XUEZI_BOT_CORE_URL")?)?;
    let token_file = env::var_os("XUEZI_BOT_TOKEN_FILE").context("set XUEZI_BOT_TOKEN_FILE")?;
    let contents = fs::read_to_string(token_file)?;
    let token = Some(contents.trim());
    let client = http_client()?;
    let action = arg(args, 0, "manager action")?;
    let prefix = "/bot/enrollments";
    if action == "health" {
        return request(&client, &origin, "/bot/member-health", token, None).await;
    }
    if action == "list" {
        let path = match args.get(1).filter(|s| !s.is_empty()) {
            Some(after) => format!("{prefix}?after={}", segment(after)),
            None => prefix.to_owned(),
        };
        return request(&client, &origin, &path, token, None).await;
    }
    let id = arg(args, 1, "request id")?;
    let path = format!("{prefix}/{}", segment(id));
    match action {
        "verify" => {
            let proof = input_json()?;
            let local_manager = loopback(&Url::parse(&origin)?);
            ensure!(
                proof["id"] == id
                    && (proof["origin"] == origin
                        || (local_manager && proof["origin"] == MEMBER_CORE)),
                "proof is for a different request or Core"
            );
            let body =
                json!({"check_code": proof["check_code"], "public_key": proof["public_key"]});
            request(
                &client,
                &origin,
                &format!("{path}/verify"),
                token,
                Some(&body),
            )
            .await
        }
        "request-hmos" | "welcome" => {
            request(
                &client,
                &origin,
                &format!("{path}/{action}"),
                token,
                Some(&json!({})),
            )
            .await
        }
        "register" => {
            let body = input_json()?;
            let registered = request(
                &client,
                &origin,
                &format!("{path}/register"),
                token,
                Some(&body),
            )
            .await?;
            let welcome = request(
                &client,
                &origin,
                &format!("{path}/welcome"),
                token,
                Some(&json!({})),
            )
            .await?;
            Ok(
                json!({"id": id, "status": registered["status"], "bot_id": registered["bot_id"],
                "welcome_message_id": welcome["id"]}),
            )
        }
        _ => bail!("unknown manager action"),
    }
}

#[cfg(test)]
mod tests {
    use super::core_origin;

    #[test]
    fn accepts_only_https_or_exact_loopback_http_origins() {
        for (input, expected) in [
            ("https://XEED.top:443/", "https://xeed.top"),
            ("http://localhost:80", "http://localhost"),
            ("http://127.0.0.1:3080/", "http://127.0.0.1:3080"),
            ("http://[::1]:3080/", "http://[::1]:3080"),
        ] {
            assert_eq!(core_origin(input).unwrap(), expected);
        }
        for invalid in [
            "https://user:pass@xeed.top",
            "https://xeed.top/api",
            "https://xeed.top/?page=2",
            "https://xeed.top/#fragment",
            "http://xeed.top",
            "http://localhost.example",
            "http://[::2]",
            "ftp://127.0.0.1",
        ] {
            assert!(core_origin(invalid).is_err(), "{invalid}");
        }
    }
}
