use crate::{
    arg, device, events,
    identity::{Member, Receipt},
    input_json, segment,
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

fn setting(db: &Connection, key: &str) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT value FROM member_settings WHERE name=?",
            [key],
            |r| r.get(0),
        )
        .optional()?)
}

fn executor(db: &Connection) -> Result<&'static str> {
    let value = setting(db, "executor")?;
    Ok(match value.as_deref() {
        Some("blocked" | "unreadable") => "inactive",
        Some(timestamp)
            if DateTime::parse_from_rfc3339(timestamp).is_ok_and(|at| {
                (0..=300_000).contains(&(Utc::now().timestamp_millis() - at.timestamp_millis()))
            }) =>
        {
            "running"
        }
        _ => "unknown",
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Health {
    capability: String,
    observed_at: DateTime<Utc>,
    outcome: String,
    needs_help: bool,
}

fn health(db: &Connection, args: &[String]) -> Result<Value> {
    match arg(args, 0, "health action")? {
        "clear" => {
            db.execute("DELETE FROM member_settings WHERE name='health'", [])?;
            Ok(json!({"environment_health":null}))
        }
        "set" => {
            let h: Health = serde_json::from_value(input_json()?)
                .context("invalid public environment health summary")?;
            let capability = h.capability.trim();
            ensure!(
                (1..=80).contains(&capability.encode_utf16().count())
                    && matches!(
                        h.outcome.as_str(),
                        "ok" | "degraded" | "blocked" | "unknown"
                    ),
                "invalid public environment health summary"
            );
            let value = json!({"capability":capability,"observed_at":h.observed_at.to_rfc3339_opts(SecondsFormat::Millis,true),
                "outcome":h.outcome,"needs_help":h.needs_help});
            db.execute(
                "INSERT OR REPLACE INTO member_settings VALUES ('health',?)",
                [value.to_string()],
            )?;
            Ok(json!({"environment_health":value}))
        }
        _ => bail!("expected health set or clear"),
    }
}

pub(crate) async fn heartbeat(m: &mut Member, scope: &str) -> Result<Value> {
    let mut detail = json!({"environment_scope":scope,"executor":executor(&m.db)?});
    if let Some(s) = setting(&m.db, "health")? {
        detail["environment_health"] = serde_json::from_str(&s)?;
    }
    if scope == "device" {
        detail["device"] = device::metrics()?;
    }
    let body = json!({"status":"ok","detail":detail,"runtime":{"agent":m.agent()}});
    let reply = m.api("heartbeat", Some(body)).await?;
    detail["bot_id"] = json!(m.bot_id());
    detail["control"] = reply["effective_control"].clone();
    detail["received_at"] = reply["received_at"].clone();
    Ok(detail)
}

async fn matters(m: &mut Member, view: &str) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    loop {
        let page = m
            .api(
                &format!("matters?view={view}&limit=200&offset={}", items.len()),
                None,
            )
            .await?;
        let batch = page["matters"].as_array().context("invalid matter page")?;
        items.extend(batch.iter().cloned());
        if batch.is_empty()
            || page["total"]
                .as_u64()
                .is_none_or(|n| items.len() as u64 >= n)
        {
            return Ok(items);
        }
    }
}

async fn check_in(m: &mut Member, scope: &str) -> Result<Value> {
    let work: Result<Value> = async {
        let me = m.api("me", None).await?;
        if me["effective_control"] != "running" {
            return Ok(json!({"control":me["effective_control"]}));
        }
        let conversations = m.api("conversations", None).await?;
        let unread: Vec<_> = conversations["conversations"]
            .as_array()
            .context("invalid conversations")?
            .iter()
            .filter(|c| c["unread_count"].as_u64().unwrap_or(0) > 0)
            .collect();
        let mine = matters(m, "mine").await?;
        let open = matters(m, "open").await?;
        m.db.execute(
            "DELETE FROM member_settings WHERE name='executor' AND value='unreadable'",
            [],
        )?;
        Ok(json!({"responsibility":me["description"],"unread":unread,"mine":mine,"open":open}))
    }
    .await;
    if let Err(e) = &work {
        if e.is::<Receipt>() {
            return work;
        }
        m.db.execute(
            "INSERT INTO member_settings VALUES ('executor','unreadable') ON CONFLICT(name)
            DO UPDATE SET value='unreadable' WHERE value <> 'blocked'",
            [],
        )?;
    }
    let mut beat = heartbeat(m, scope).await?;
    if beat["control"] != "running" {
        return Ok(json!({"control":beat["control"]}));
    }
    let work = work?;
    if work.get("control").is_some() {
        return Ok(work);
    }
    beat.as_object_mut()
        .unwrap()
        .extend(work.as_object().unwrap().clone());
    Ok(beat)
}

fn previous(m: &Member) -> Result<Value> {
    let exists = |name| {
        m.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
            [name],
            |r| r.get::<_, bool>(0),
        )
    };
    let mut pending = Vec::new();
    if exists("wakes")? {
        let mut stmt =
            m.db.prepare("SELECT id,payload FROM wakes WHERE state='pending'")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let payload: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
            let mut wake = json!({"wake_id":row.get::<_,String>(0)?});
            wake.as_object_mut().unwrap().extend(
                payload
                    .as_object()
                    .context("invalid saved wake payload")?
                    .clone(),
            );
            pending.push(wake);
        }
    }
    let mut maintenance = Vec::new();
    if exists("maintenance")? {
        let mut stmt =
            m.db.prepare("SELECT id,due_at FROM maintenance WHERE handled_at IS NULL")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            maintenance.push(
                json!({"id":row.get::<_,String>(0)?,"due_at":row.get::<_,Option<String>>(1)?}),
            );
        }
    }
    let workspace = m.home.join("workspace");
    Ok(
        json!({"workspace":workspace.exists().then_some(workspace),"pending":pending,"maintenance":maintenance}),
    )
}

async fn session(m: &mut Member, args: &[String]) -> Result<Value> {
    let id = arg(args, 1, "matter id")?;
    match arg(args, 0, "session action")? {
        "link" => {
            m.db.execute(
                "INSERT INTO sessions(matter_id,agent_session) VALUES (?,?) ON CONFLICT(matter_id)
                DO UPDATE SET agent_session=excluded.agent_session,archived=0",
                params![id, arg(args, 2, "native session id")?],
            )?;
        }
        "archive" => {
            let receipt = m.api(&format!("matters/{}", segment(id)), None).await?;
            ensure!(
                matches!(
                    receipt["matter"]["status"].as_str(),
                    Some("completed" | "cancelled")
                ),
                "matter is still open"
            );
            ensure!(
                m.db.execute("UPDATE sessions SET archived=1 WHERE matter_id=?", [id])? > 0,
                "unknown session"
            );
        }
        "show" => {}
        _ => bail!("invalid session action"),
    }
    Ok(m.db.query_row("SELECT agent_session,archived FROM sessions WHERE matter_id=?",[id],|r|
        Ok(json!({"matter_id":id,"agent_session":r.get::<_,String>(0)?,"archived":r.get::<_,i64>(1)?}))).optional()?.unwrap_or(Value::Null))
}

pub(crate) async fn command(m: &mut Member, cmd: &str, args: &[String]) -> Result<Value> {
    match cmd {
        "health" => health(&m.db, args),
        "previous" => previous(m),
        "delivery" => events::delivery(&m.db, args),
        "readiness" => {
            match arg(args, 0, "readiness action")? {
                "blocked" => m.db.execute(
                    "INSERT OR REPLACE INTO member_settings VALUES ('executor','blocked')",
                    [],
                )?,
                "clear" => {
                    m.db.execute("DELETE FROM member_settings WHERE name='executor'", [])?
                }
                _ => bail!("expected readiness blocked or clear"),
            };
            Ok(json!({"executor":executor(&m.db)?}))
        }
        "heartbeat" | "cycle" | "check-in" | "listen" => {
            let scope = arg(args, 0, "scope")?;
            ensure!(
                matches!(scope, "device" | "software"),
                "scope must be device or software"
            );
            match cmd {
                "heartbeat" => heartbeat(m, scope).await,
                "listen" => events::listen(m, scope, &args[1..]).await,
                _ => check_in(m, scope).await,
            }
        }
        "control" | "inbox" => m.api(cmd, None).await,
        "read" => {
            m.api(
                &format!("messages/{}/read", segment(arg(args, 0, "message id")?)),
                Some(json!({})),
            )
            .await
        }
        "message" => m.api("messages", Some(input_json()?)).await,
        "history" => {
            let kind = arg(args, 0, "room, bot or user")?;
            let id = segment(arg(args, 1, "room or peer id")?);
            let mut path = match kind {
                "room" => format!("messages?room_id={id}"),
                "bot" | "user" => format!("messages?peer_type={kind}&peer_id={id}"),
                _ => bail!("invalid conversation kind"),
            };
            if let Some(after) = args.get(2).filter(|v| !v.is_empty()) {
                path.push_str(&format!("&after={}", segment(after)));
            }
            m.api(&path, None).await
        }
        "matter" => {
            let action = arg(args, 0, "matter action")?;
            let path = format!("matters/{}", segment(arg(args, 1, "matter id")?));
            let operation = match action {
                "show" => return m.api(&path, None).await,
                "progress" => "checkpoint",
                "claim" | "complete" | "release" | "request-decision" => action,
                _ => bail!("invalid matter action"),
            };
            let body = if action == "release" {
                json!({})
            } else {
                input_json()?
            };
            let receipt = m.api(&format!("{path}/{operation}"), Some(body)).await?;
            if matches!(action, "claim" | "progress" | "complete") {
                m.db.execute(
                    "INSERT OR REPLACE INTO member_settings VALUES ('executor',?)",
                    [Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)],
                )?;
            }
            Ok(receipt)
        }
        "session" => session(m, args).await,
        _ => bail!("unknown member command"),
    }
}
