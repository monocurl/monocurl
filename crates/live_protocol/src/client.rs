//! a small blocking client, used by `monocurl live` and the tests

use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{
    discovery::{self, Instance},
    rpc::Message,
    types::{ClientInfo, InitializeParams, InitializeResult, methods},
};

pub struct Client {
    instance: Instance,
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    next_id: u64,
    /// notifications that arrived while waiting for a response
    pending: VecDeque<Message>,
    pub server: InitializeResult,
}

impl Client {
    /// connects to the newest running app, or the one with `pid`
    pub fn connect(pid: Option<u32>, client_name: &str) -> Result<Self> {
        let instances = discovery::running_instances();
        let instance = match pid {
            Some(pid) => instances
                .into_iter()
                .find(|instance| instance.pid == pid)
                .ok_or_else(|| anyhow!("no running Monocurl app with pid {pid}"))?,
            None => instances.into_iter().next().ok_or_else(|| {
                anyhow!(
                    "no running Monocurl app found (looked in {}); start the desktop app first",
                    discovery::live_dir()
                        .map(|dir| dir.display().to_string())
                        .unwrap_or_else(|| "<no data dir>".into())
                )
            })?,
        };
        Self::connect_to(instance, client_name)
    }

    pub fn connect_to(instance: Instance, client_name: &str) -> Result<Self> {
        let stream = TcpStream::connect_timeout(&instance.addr(), Duration::from_secs(2))
            .with_context(|| format!("connecting to Monocurl on port {}", instance.port))?;
        stream.set_nodelay(true).ok();
        let writer = stream.try_clone()?;
        let mut client = Self {
            reader: BufReader::new(stream),
            writer,
            next_id: 1,
            pending: VecDeque::new(),
            server: InitializeResult {
                protocol_version: 0,
                app_version: String::new(),
                pid: instance.pid,
            },
            instance,
        };
        client.server = client.request(
            methods::INITIALIZE,
            InitializeParams {
                token: client.instance.token.clone(),
                client: ClientInfo {
                    name: client_name.into(),
                    version: None,
                },
            },
        )?;
        Ok(client)
    }

    pub fn instance(&self) -> &Instance {
        &self.instance
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.writer
            .write_all(Message::request(id, method, params).to_line().as_bytes())?;

        loop {
            let message = self.read_message()?;
            if message.is_response() && message.id == Some(id.into()) {
                if let Some(error) = message.error {
                    return Err(error.into());
                }
                return Ok(message.result.unwrap_or(Value::Null));
            }
            self.pending.push_back(message);
        }
    }

    pub fn request<R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: impl Serialize,
    ) -> Result<R> {
        let value = self.call(method, serde_json::to_value(params)?)?;
        serde_json::from_value(value).with_context(|| format!("decoding the {method} result"))
    }

    /// the next notification, blocking until one arrives
    pub fn next_notification(&mut self) -> Result<Message> {
        if let Some(message) = self.pending.pop_front() {
            return Ok(message);
        }
        loop {
            let message = self.read_message()?;
            if !message.is_response() {
                return Ok(message);
            }
        }
    }

    fn read_message(&mut self) -> Result<Message> {
        let mut line = String::new();
        loop {
            line.clear();
            if self.reader.read_line(&mut line)? == 0 {
                bail!("Monocurl closed the connection");
            }
            if !line.trim().is_empty() {
                break;
            }
        }
        serde_json::from_str(&line).with_context(|| format!("malformed message: {line}"))
    }
}
