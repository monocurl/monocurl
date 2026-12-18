//! `monocurl live ...`: a command-line client for the desktop app's live bridge

use std::{ffi::OsString, path::PathBuf};

use anyhow::{Context, Result, bail};
use live_protocol::{
    client::Client,
    discovery,
    rpc::RpcError,
    types::{CaptureResult, DocumentSnapshot, DocumentSummary, DocumentsResult, Severity, methods},
};
use serde_json::{Value, json};

use crate::help::LIVE_HELP;

const CLIENT_NAME: &str = "monocurl-cli";

struct Args {
    rest: Vec<String>,
    pid: Option<u32>,
}

impl Args {
    fn parse(raw: Vec<OsString>) -> Result<Self> {
        let mut rest = Vec::new();
        let mut pid = None;
        let mut iter = raw
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned());
        while let Some(arg) = iter.next() {
            if arg == "--pid" {
                let value = iter.next().context("--pid needs a value")?;
                pid = Some(
                    value
                        .parse()
                        .with_context(|| format!("invalid pid `{value}`"))?,
                );
            } else {
                rest.push(arg);
            }
        }
        Ok(Self { rest, pid })
    }

    fn take_flag(&mut self, flag: &str) -> bool {
        let before = self.rest.len();
        self.rest.retain(|arg| arg != flag);
        self.rest.len() != before
    }

    fn take_values(&mut self, flags: &[&str]) -> Result<Vec<String>> {
        let mut values = Vec::new();
        let mut i = 0;
        while i < self.rest.len() {
            if flags.contains(&self.rest[i].as_str()) {
                if i + 1 >= self.rest.len() {
                    bail!("{} needs a value", self.rest[i]);
                }
                values.push(self.rest.remove(i + 1));
                self.rest.remove(i);
            } else {
                i += 1;
            }
        }
        Ok(values)
    }

    fn take_value(&mut self, flags: &[&str]) -> Result<Option<String>> {
        Ok(self.take_values(flags)?.pop())
    }

    fn positional(&self, index: usize, name: &str) -> Result<&str> {
        self.rest
            .get(index)
            .map(String::as_str)
            .with_context(|| format!("missing <{name}>"))
    }
}

fn absolute(path: &str) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path))
}

pub(crate) fn run(raw: Vec<OsString>) -> Result<i32> {
    let mut args = Args::parse(raw)?;
    if args.rest.is_empty() || args.take_flag("-h") || args.take_flag("--help") {
        println!("{LIVE_HELP}");
        return Ok(0);
    }
    let command = args.rest.remove(0);

    match command.as_str() {
        "status" => status(),
        "diagnostics" => {
            let wait = args.take_flag("--wait");
            let at_end = args.take_flag("--end");
            let as_json = args.take_flag("--json");
            let path = absolute(args.positional(0, "path")?);
            let mut client = Client::connect(args.pid, CLIENT_NAME)?;
            diagnostics(&mut client, path, wait || at_end, at_end, as_json)
        }
        "watch" => {
            let paths = args.take_values(&["--path"])?;
            let topics = args.take_values(&["--topic"])?;
            let mut client = Client::connect(args.pid, CLIENT_NAME)?;
            let mut params = json!({});
            if !paths.is_empty() {
                params["paths"] = json!(paths.iter().map(|p| absolute(p)).collect::<Vec<_>>());
            }
            if !topics.is_empty() {
                params["topics"] = json!(topics);
            }
            client.call(methods::SUBSCRIBE, params)?;
            loop {
                let message = client.next_notification()?;
                println!("{}", serde_json::to_string(&message)?);
            }
        }
        "open" => {
            let background = args.take_flag("--background");
            let path = absolute(args.positional(0, "path")?);
            let mut client = Client::connect(args.pid, CLIENT_NAME)?;
            let summary: DocumentSummary = client.request(
                methods::DOCUMENT_OPEN,
                json!({ "path": path, "focus": !background }),
            )?;
            println!("opened {}", summary.path.display());
            Ok(0)
        }
        "seek" => {
            let path = absolute(args.positional(0, "path")?);
            let slide: usize = args
                .positional(1, "slide")?
                .parse()
                .context("<slide> must be a whole number")?;
            let time = match args.rest.get(2) {
                Some(raw) => Some(raw.parse::<f64>().context("<seconds> must be a number")?),
                None => None,
            };
            let mut client = Client::connect(args.pid, CLIENT_NAME)?;
            client.call(
                methods::PLAYBACK_SEEK,
                json!({ "path": path, "slide": slide, "time": time }),
            )?;
            Ok(0)
        }
        "capture" => {
            let output = args.take_value(&["-o", "--output"])?.map(|o| absolute(&o));
            let slide = args
                .take_value(&["--slide"])?
                .map(|s| s.parse::<usize>())
                .transpose()
                .context("--slide must be a whole number")?;
            let time = args
                .take_value(&["--time"])?
                .map(|s| s.parse::<f64>())
                .transpose()
                .context("--time must be a number")?;
            let path = absolute(args.positional(0, "path")?);
            let mut client = Client::connect(args.pid, CLIENT_NAME)?;
            ensure_open(&mut client, &path)?;
            let result: CaptureResult = client.request(
                methods::VIEWPORT_CAPTURE,
                json!({ "path": path, "slide": slide, "time": time, "output": output }),
            )?;
            println!("{}", result.output.display());
            Ok(0)
        }
        "call" => {
            let method = args.positional(0, "method")?.to_string();
            let params: Value = match args.rest.get(1) {
                Some(raw) => serde_json::from_str(raw).context("params must be JSON")?,
                None => json!({}),
            };
            let mut client = Client::connect(args.pid, CLIENT_NAME)?;
            let result = client.call(&method, params)?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            Ok(0)
        }
        other => bail!("unknown live command `{other}`; see `monocurl help live`"),
    }
}

fn status() -> Result<i32> {
    let instances = discovery::running_instances();
    if instances.is_empty() {
        println!("no running Monocurl app");
        return Ok(1);
    }
    for instance in instances {
        println!(
            "Monocurl {} (pid {}, port {})",
            instance.app_version, instance.pid, instance.port
        );
        match Client::connect_to(instance, CLIENT_NAME).and_then(|mut client| {
            client.request::<DocumentsResult>(methods::DOCUMENTS_LIST, json!({}))
        }) {
            Ok(result) if result.documents.is_empty() => println!("  no open documents"),
            Ok(result) => {
                for doc in result.documents {
                    let mut flags = Vec::new();
                    if doc.active {
                        flags.push("active");
                    }
                    if doc.dirty {
                        flags.push("unsaved");
                    }
                    let flags = if flags.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", flags.join(", "))
                    };
                    println!("  {}{flags}", doc.path.display());
                }
            }
            Err(error) => println!("  unreachable: {error:#}"),
        }
    }
    Ok(0)
}

/// opens the document in a background tab when it is not open yet
fn ensure_open(client: &mut Client, path: &PathBuf) -> Result<()> {
    let documents: DocumentsResult = client.request(methods::DOCUMENTS_LIST, json!({}))?;
    let wanted = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
    let open = documents
        .documents
        .iter()
        .any(|doc| std::fs::canonicalize(&doc.path).unwrap_or_else(|_| doc.path.clone()) == wanted);
    if !open {
        client.call(
            methods::DOCUMENT_OPEN,
            json!({ "path": path, "focus": false }),
        )?;
    }
    Ok(())
}

fn diagnostics(
    client: &mut Client,
    path: PathBuf,
    wait: bool,
    at_end: bool,
    as_json: bool,
) -> Result<i32> {
    ensure_open(client, &path)?;
    let get = |client: &mut Client| {
        client.request::<DocumentSnapshot>(
            methods::DOCUMENT_GET,
            json!({ "path": path, "wait": true, "matchDisk": wait, "timeoutMs": if wait { 60_000 } else { 5_000 } }),
        )
    };
    let mut result = get(client);
    if at_end && let Ok(snapshot) = &result {
        // the slide count is only known once the current text has compiled
        client.call(
            methods::PLAYBACK_SEEK,
            json!({ "path": path, "slide": snapshot.playback.slide_count }),
        )?;
        result = get(client);
    }
    let snapshot = match result {
        Ok(snapshot) => snapshot,
        Err(error) => match error.downcast_ref::<RpcError>() {
            Some(rpc) if rpc.code == RpcError::TIMEOUT => {
                // report what is there rather than nothing
                client.request(methods::DOCUMENT_GET, json!({ "path": path }))?
            }
            _ => return Err(error),
        },
    };

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "sync": snapshot.sync,
                "diagnostics": snapshot.diagnostics,
                "transcript": snapshot.transcript,
            }))?
        );
    } else {
        for diagnostic in &snapshot.diagnostics {
            let severity = match diagnostic.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
            };
            let mut message = diagnostic.message.replace('\n', "\n    ");
            if let Some(hint) = &diagnostic.hint {
                message.push_str(&format!("\n    hint: {hint}"));
            }
            println!(
                "{}:{}:{}: {severity}: {message}",
                snapshot.document.path.display(),
                diagnostic.range.start.line + 1,
                diagnostic.range.start.character + 1,
            );
        }
        if !snapshot.sync.settled {
            eprintln!("note: the app is still working on this file; results may be incomplete");
        }
    }

    let has_errors = snapshot
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error);
    Ok(if has_errors { 1 } else { 0 })
}
