use desktop_core::{CancelToken, CommandSpec, ProcessError, ProcessExecutor};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use url::Url;

type SystemProxy = fn(&str) -> Result<Option<String>, String>;

pub struct Curl {
    pub executable: PathBuf,
    pub directory: PathBuf,
    pub process: Arc<dyn ProcessExecutor>,
    pub system_proxy: Option<SystemProxy>,
}

pub(crate) struct Response {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

pub(crate) struct Request<'a> {
    pub url: &'a Url,
    pub version: Option<&'static str>,
    pub token: Option<&'a str>,
    pub etag: Option<&'a str>,
    pub form: Option<&'a str>,
    pub json: Option<&'a str>,
}

impl Curl {
    pub(crate) fn send(
        &self,
        request: Request<'_>,
        cancel: &CancelToken,
    ) -> Result<Response, String> {
        self.send_with_accept(request, None, 8 * 1024 * 1024, cancel)
    }

    pub(crate) fn send_with_accept(
        &self,
        request: Request<'_>,
        accept: Option<&str>,
        output_limit: usize,
        cancel: &CancelToken,
    ) -> Result<Response, String> {
        let mut config = String::new();
        let mut option = |name: &str, value: &str| {
            config.push_str(name);
            config.push_str(" = \"");
            for c in value.chars().filter(|c| !c.is_control()) {
                if matches!(c, '"' | '\\') {
                    config.push('\\');
                }
                config.push(c);
            }
            config.push_str("\"\n");
        };
        option(
            "header",
            accept.unwrap_or(if request.form.is_some() {
                "Accept: application/json"
            } else {
                "Accept: application/vnd.github+json"
            }),
        );
        if let Some(version) = request.version {
            option("header", &format!("X-GitHub-Api-Version: {version}"));
        }
        if let Some(token) = request.token {
            option("header", &format!("Authorization: Bearer {token}"));
        }
        if let Some(etag) = request.etag {
            option("header", &format!("If-None-Match: {etag}"));
        }
        if let Some(form) = request.form {
            option("data-binary", form);
        }
        if let Some(json) = request.json {
            option("header", "Content-Type: application/json");
            option("data-binary", json);
        }
        let mut environment = Vec::new();
        if let Some(resolver) = self.system_proxy
            && ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
                .iter()
                .all(|key| std::env::var_os(key).is_none())
            && let Some(proxy) = resolver(request.url.as_str())?
        {
            environment.push(("https_proxy".into(), proxy.into()));
        }
        let mut spec = CommandSpec {
            program: self.executable.clone(),
            directory: self.directory.clone(),
            arguments: [
                "--disable",
                "--config",
                "-",
                "--silent",
                "--suppress-connect-headers",
                "--dump-header",
                "-",
                "--proto",
                "=https",
                "--globoff",
                "--connect-timeout",
                "8",
                "--max-time",
                "22",
                "--user-agent",
                "Desktop-Native/0.1",
                "--url",
                request.url.as_str(),
            ]
            .into_iter()
            .map(Into::into)
            .collect(),
            stdin: Some(config.into_bytes()),
            environment,
            strip_environment_prefix: "SSLKEYLOGFILE",
            timeout: Duration::from_secs(25),
            output_limit,
            diagnostic_limit: 4096,
            nul_output: false,
        };
        let result = self.process.run(&spec, cancel);
        if let Some(body) = spec.stdin.as_mut() {
            body.fill(0);
            std::hint::black_box(body);
        }
        let response = result.map_err(|error| match error {
            ProcessError::Cancelled => "GitHub request cancelled.",
            ProcessError::Timeout => "GitHub request timed out.",
            ProcessError::OutputLimit => "GitHub response exceeded the read limit.",
            _ => "Could not start or read the GitHub HTTPS request.",
        })?;
        if !response.status.success() {
            let message = match response.status.code() {
                Some(28) => "GitHub request timed out.",
                Some(35 | 51 | 60) => {
                    "Could not verify the GitHub connection. Check system trust and proxy settings."
                }
                _ => "Could not reach GitHub. Check your connection or proxy and retry.",
            };
            return Err(message.into());
        }
        parse_response(response.stdout)
    }
}

fn parse_response(mut bytes: Vec<u8>) -> Result<Response, String> {
    let malformed = || "GitHub returned a malformed HTTP response.".to_owned();
    let mut start = 0;
    loop {
        let header_end = bytes[start..]
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .filter(|size| *size < 64 * 1024)
            .ok_or_else(malformed)?
            + start;
        let block = std::str::from_utf8(&bytes[start..header_end]).map_err(|_| malformed())?;
        let mut lines = block.split("\r\n");
        let status = lines
            .next()
            .and_then(|line| line.strip_prefix("HTTP/"))
            .and_then(|line| line.split_ascii_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or_else(malformed)?;
        start = header_end + 4;
        if (100..200).contains(&status) {
            continue;
        }
        let mut headers = HashMap::<String, String>::new();
        for (key, value) in lines.filter_map(|line| line.split_once(':')) {
            let value = value.trim();
            headers
                .entry(key.to_ascii_lowercase())
                .and_modify(|old| {
                    old.push(',');
                    old.push_str(value);
                })
                .or_insert_with(|| value.to_owned());
        }
        return Ok(Response {
            status,
            headers,
            body: bytes.split_off(start),
        });
    }
}
