mod device;
mod events;
mod identity;
mod work;

use anyhow::{Context, Result, bail};
use identity::{Member, Receipt};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;
use work::heartbeat;

pub(crate) fn arg<'a>(args: &'a [String], i: usize, label: &str) -> Result<&'a str> {
    args.get(i)
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("missing {label}"))
}

pub(crate) fn input_json() -> Result<Value> {
    Ok(serde_json::from_reader(std::io::stdin().lock())?)
}

pub(crate) fn segment(s: &str) -> String {
    const ESCAPED: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    utf8_percent_encode(s, ESCAPED).to_string()
}

async fn run() -> Result<Option<Value>> {
    let argv: Vec<_> = std::env::args().skip(1).collect();
    let Some((command, args)) = argv.split_first() else {
        bail!(
            "expected apply, proof, status, previous, health, readiness, heartbeat, listen, delivery, cycle, check-in, control, inbox, history, read, message, matter, session, manage or dsh-receive"
        );
    };
    if command == "dsh-receive" {
        events::dsh(args).await?;
        return Ok(None);
    }
    if command == "manage" {
        return Ok(Some(identity::manage(args).await?));
    }
    let mut member = Member::open()?;
    if let Some(receipt) = member.prepare(command, args).await? {
        return Ok(Some(receipt));
    }
    Ok(Some(work::command(&mut member, command, args).await?))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    match run().await {
        Ok(Some(value)) => println!("{value}"),
        Ok(None) => {}
        Err(e) => {
            if let Some(Receipt(value)) = e.downcast_ref::<Receipt>() {
                println!("{value}");
            } else {
                eprintln!("{e}");
                return std::process::ExitCode::FAILURE;
            }
        }
    }
    std::process::ExitCode::SUCCESS
}
