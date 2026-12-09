use crate::heartbeat;
use crate::identity::{Member, Receipt};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::env;
use std::ffi::OsStr;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep};

#[path = "dsh.rs"]
mod adapter;
pub use adapter::dsh;

fn receipt(row: &Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "event_id": row.get::<_, String>(0)?,
        "kind": row.get::<_, String>(1)?,
        "object_id": row.get::<_, String>(2)?,
        "state": row.get::<_, String>(3)?,
    }))
}

pub fn delivery(db: &Connection, args: &[String]) -> Result<Value> {
    let action = args.first().map(String::as_str);
    if action == Some("pending") {
        let mut query = db.prepare("SELECT event_id,kind,object_id,state FROM work_deliveries WHERE state='pending' ORDER BY rowid")?;
        let rows = query
            .query_map([], receipt)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        return Ok(Value::Array(rows));
    }
    let sql = match action {
        Some("show") => {
            "SELECT event_id,kind,object_id,state FROM work_deliveries WHERE event_id=?"
        }
        Some("ack") => {
            "UPDATE work_deliveries SET state='handled' WHERE event_id=? RETURNING event_id,kind,object_id,state"
        }
        Some("release") => {
            "DELETE FROM work_deliveries WHERE event_id=? AND state='pending' RETURNING event_id,kind,object_id,'released'"
        }
        _ => bail!("expected delivery pending, show, ack, or release"),
    };
    let id = args.get(1).context("missing event id")?;
    db.query_row(sql, [id], receipt)
        .optional()?
        .context("unknown delivery or delivery cannot be released")
}

#[derive(Deserialize)]
struct WorkItem {
    id: String,
    seq: i64,
    matter_id: Option<String>,
}

#[derive(Deserialize)]
struct WorkPage {
    control: String,
    messages: Vec<WorkItem>,
    matters: Vec<WorkItem>,
}

fn local_command(path: &Path, home: &OsStr, cli: &Path) -> Command {
    let mut command = Command::new(path);
    command.env_clear().envs(env::vars_os().filter(|(key, _)| {
        !key.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("XUEZI_")
    }));
    command
        .env("XUEZI_MEMBER_HOME", home)
        .env("XUEZI_MEMBER_CLI", cli);
    command
}

struct Listener<'a> {
    handler: &'a [String],
    cli: PathBuf,
    open_query: &'static str,
}

impl Listener<'_> {
    async fn dispatch(&self, member: &Member, kind: &str, item: &WorkItem) -> Result<()> {
        let object_id = item.matter_id.as_deref().unwrap_or(&item.id);
        let reserved = member.db.execute(
            "INSERT INTO work_deliveries(event_id,kind,object_id,state) VALUES (?,?,?,'pending') ON CONFLICT(event_id) DO NOTHING",
            params![item.id, kind, object_id],
        )?;
        if reserved == 0 {
            return Ok(());
        }
        let notice = json!({"kind":kind, "id":object_id, "event_id":item.id});
        let Some((program, args)) = self.handler.split_first() else {
            writeln!(io::stdout().lock(), "{notice}")?;
            return Ok(());
        };
        // Only the locally configured executable and fixed arguments may enter argv.
        let child = local_command(Path::new(program), member.home.as_os_str(), &self.cli)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let succeeded = if let Ok(mut child) = child {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(format!("{notice}\n").as_bytes()).await;
            }
            child.wait().await?.success()
        } else {
            false
        };
        let state: String = member.db.query_row(
            "SELECT state FROM work_deliveries WHERE event_id=?",
            [&item.id],
            |row| row.get(0),
        )?;
        writeln!(
            io::stdout().lock(),
            "{}",
            json!({"event_id":item.id,"state":state})
        )?;
        if !succeeded {
            eprintln!("Local handler failed; reconcile delivery {}", item.id);
        }
        Ok(())
    }

    async fn replay(&self, member: &mut Member, cursors: &mut [i64; 2]) -> Result<()> {
        loop {
            let work = format!(
                "work?after_message={}&after_matter={}&limit=50{}",
                cursors[0], cursors[1], self.open_query
            );
            let page: WorkPage = serde_json::from_value(member.api(&work, None).await?)?;
            if page.control != "running" {
                return Ok(());
            }
            let batches = [("message", &page.messages), ("matter", &page.matters)];
            for ((kind, items), cursor) in batches.into_iter().zip(cursors.iter_mut()) {
                for item in items {
                    // A handler can spend a full Agent turn between consecutive deliveries.
                    if member.api("control", None).await?["effective"] != "running" {
                        return Ok(());
                    }
                    self.dispatch(member, kind, item).await?;
                    *cursor = item.seq;
                }
            }
            if page.messages.len() < 50 && page.matters.len() < 50 {
                return Ok(());
            }
        }
    }

    async fn notice(&self, member: &mut Member, cursors: &mut [i64; 2], line: &[u8]) -> Result<()> {
        let notice: Value = serde_json::from_slice(line).context("invalid Core notification")?;
        self.replay(member, cursors).await?;
        if notice["type"] == "ready" {
            writeln!(io::stdout().lock(), "{}", json!({"listener":"ready"}))?;
        }
        Ok(())
    }

    async fn subscribe(&self, member: &mut Member) -> Result<()> {
        member.api("me", None).await?;
        let url = format!(
            "{}/bot/notifications?work=1{}",
            member.origin(),
            self.open_query
        );
        let mut stream = member
            .client
            .get(url)
            .bearer_auth(member.token()?)
            .timeout(Duration::from_secs(240))
            .send()
            .await?;
        ensure!(
            stream.status().is_success(),
            "notifications returned HTTP {}",
            stream.status()
        );
        // The first notification arrives after Core registers the subscription.
        let mut cursors = [0, 0];
        let mut line = Vec::new();
        while let Some(chunk) = stream.chunk().await? {
            for fragment in chunk.split_inclusive(|byte| *byte == b'\n') {
                line.extend_from_slice(fragment);
                if fragment.last() == Some(&b'\n') {
                    self.notice(member, &mut cursors, &line).await?;
                    line.clear();
                }
            }
        }
        if !line.is_empty() {
            self.notice(member, &mut cursors, &line).await?;
        }
        Ok(())
    }
}

pub async fn listen(member: &mut Member, scope: &str, args: &[String]) -> Result<Value> {
    ensure!(
        matches!(scope, "device" | "software"),
        "scope must be device or software"
    );
    let include_open = args.first().is_some_and(|arg| arg == "--include-open");
    let handler = &args[usize::from(include_open)..];
    if let Some(program) = handler.first() {
        ensure!(
            Path::new(program).is_absolute(),
            "use an absolute executable path"
        );
    }
    let listener = Listener {
        handler,
        cli: env::current_exe()?,
        open_query: if include_open { "&include_open=1" } else { "" },
    };
    // The old listener uses this same independent SQLite lock. Receipt writers use the member DB.
    let lock = Connection::open(member.home.join("listener-lock.sqlite3"))?;
    lock.busy_timeout(Duration::ZERO)?;
    lock.execute_batch("BEGIN EXCLUSIVE")
        .context("cannot acquire member listener lock")?;
    let first = heartbeat(member, scope).await?;
    if first.get("status").is_some() {
        return Ok(first);
    }
    let subscriptions = async {
        loop {
            if let Err(error) = listener.subscribe(member).await {
                if let Some(receipt) = error.downcast_ref::<Receipt>() {
                    return Ok(receipt.0.clone());
                }
                eprintln!("Member subscription interrupted: {error}");
            }
            sleep(Duration::from_millis(1500)).await;
        }
    };
    let beats = async {
        let period = Duration::from_secs(120);
        let mut timer = interval_at(Instant::now() + period, period);
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let args = [scope.to_owned()];
        loop {
            timer.tick().await;
            let result: Result<()> = async {
                let mut reporter = Member::open()?;
                if reporter.prepare("heartbeat", &args).await?.is_none() {
                    heartbeat(&mut reporter, scope).await?;
                }
                Ok(())
            }
            .await;
            if let Err(error) = result {
                eprintln!("Member heartbeat failed: {error}");
            }
        }
    };
    tokio::select! { value = subscriptions => value, value = beats => value }
}
