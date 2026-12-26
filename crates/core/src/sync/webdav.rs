use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::{env, fs};

use serde::{Deserialize, Serialize};

use super::file::owner;
use super::place::{Entry, FOLDER, MAX_FILE, Place, README, README_TEXT};
use crate::lists::is_forbidden_ip;
use crate::model::random_text;

/// How often, in seconds, a server is asked for news.
const ASK_EVERY: f64 = 30.0;
const PROPERTIES: &str = "<?xml version='1.0'?><propfind xmlns='DAV:'><prop><getetag/>\
     <getlastmodified/><getcontentlength/></prop></propfind>";

/// A folder on a server that speaks WebDAV, such as Nextcloud or a NAS.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebDav {
    /// Ends with a slash.
    url: String,
    user: String,
    password: String,
}

/// Doesn't end up in a log.
impl std::fmt::Debug for WebDav {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WebDav({})", self.url)
    }
}

/// What a server answers.
struct Answer {
    status: u16,
    body: Vec<u8>,
}

fn problem(status: u16) -> String {
    match status {
        301..=308 => "The server wants another address than this one".into(),
        401 => "The server doesn't accept this name and password".into(),
        403 => "The server doesn't allow this".into(),
        404 | 409 => "The folder isn't on the server".into(),
        405 | 501 => "The server doesn't offer WebDAV at this address".into(),
        507 => "There is no space left on the server".into(),
        _ => format!("The server answered with error {status}"),
    }
}

/// Without `https`, others in the same network can read the password. That's only
/// all right at home.
fn is_at_home(host: &str) -> bool {
    let name = host.trim_end_matches('.').to_ascii_lowercase();
    let is_local = [
        ".local",
        ".lan",
        ".home",
        ".home.arpa",
        ".internal",
        ".localhost",
    ]
    .iter()
    .any(|end| name.ends_with(end));
    let ip = name.trim_start_matches('[').trim_end_matches(']');
    match ip.parse::<IpAddr>() {
        Ok(ip) => is_forbidden_ip(ip),
        Err(_) => is_local || !name.contains('.'),
    }
}

/// The address of a folder as people type it, with a slash at the end.
fn folder_url(typed: &str) -> Result<String, String> {
    let typed = typed.trim();
    let lower = typed.to_ascii_lowercase();
    let (scheme, rest) = if lower.starts_with("https://") {
        ("https://", &typed[8..])
    } else if lower.starts_with("http://") {
        ("http://", &typed[7..])
    } else if lower.contains("://") {
        return Err("The address must start with https://".into());
    } else {
        ("https://", typed)
    };
    let end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let is_bad = |c: char| c.is_whitespace() || c.is_control() || "\"\\<>?#".contains(c);
    if authority.is_empty() || authority.contains('@') || typed.contains(is_bad) {
        return Err("That isn't the address of a server".into());
    }
    let has_port = |port: &str| port.bytes().all(|b| b.is_ascii_digit());
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if has_port(port) => host,
        _ => authority,
    };
    if scheme == "http://" && !is_at_home(host) {
        return Err("Use an address with https://, or others can read your password".into());
    }
    let path = path.trim_end_matches('/');
    Ok(format!("{scheme}{authority}{path}/"))
}

fn encoded(text: &str) -> String {
    let encode = |b: u8| match b {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'@' => {
            char::from(b).to_string()
        }
        _ => format!("%{b:02X}"),
    };
    text.bytes().map(encode).collect()
}

impl WebDav {
    /// Finds the folder that belongs to what the user typed, and makes one for the
    /// files of DeepWork in it. The address of a Nextcloud is enough.
    pub fn find(address: &str, user: &str, password: &str) -> Result<Self, String> {
        let base = folder_url(address)?;
        if [user, password]
            .iter()
            .any(|text| text.contains(char::is_control))
        {
            return Err("The name and the password can't have line breaks".into());
        }
        let at = |url: String| Self {
            url,
            user: user.trim().into(),
            password: password.into(),
        };
        let user = encoded(user.trim());
        let nextcloud = format!("{base}remote.php/dav/files/{user}/");
        let mut first_problem = None;
        for url in [base.clone(), nextcloud, format!("{base}remote.php/webdav/")] {
            let place = at(url);
            match place
                .ask("PROPFIND", "", &["header = \"Depth: 0\""])?
                .status
            {
                207 => return place.with_own_folder(),
                401 => return Err(problem(401)),
                status => first_problem.get_or_insert(status),
            };
        }
        Err(problem(first_problem.unwrap_or(404)))
    }

    /// Where the files are, for people.
    pub fn address(&self) -> &str {
        &self.url
    }

    fn with_own_folder(mut self) -> Result<Self, String> {
        let name = encoded(FOLDER);
        let is_it = self.url.ends_with(&format!("/{name}/"));
        if is_it || !self.list()?.is_empty() {
            return Ok(self);
        }
        self.url = format!("{}{name}/", self.url);
        let made = self.ask("MKCOL", "", &[])?;
        match made.status {
            201 => {
                // It's nice to have, no more.
                let _ = self.upload(README, README_TEXT.as_bytes());
                Ok(self)
            }
            // It's there already.
            405 => self.list().map(|_| self),
            status => Err(problem(status)),
        }
    }

    fn upload(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        // The input of curl has the password, so this needs a file. It's encrypted.
        let file = TempFile::with(bytes)?;
        let path = quoted(&file.0.to_string_lossy());
        let answer = self.ask("PUT", name, &[&format!("upload-file = {path}")])?;
        match answer.status {
            200..300 => Ok(()),
            status => Err(problem(status)),
        }
    }

    /// Sends a request with these other settings for curl.
    fn ask(&self, method: &str, name: &str, settings: &[&str]) -> Result<Answer, String> {
        let url = quoted(&format!("{}{name}", self.url));
        let account = quoted(&format!("{}:{}", self.user, self.password));
        let method = quoted(method);
        let mut config = format!(
            "url = {url}\nuser = {account}\nrequest = {method}\nproto = \"=http,https\"\n\
             user-agent = \"DeepWork\"\nwrite-out = \"\\n%{{http_code}}\"\nconnect-timeout = 15\n\
             max-time = 60\nmax-filesize = {MAX_FILE}\nsilent\nshow-error\ngloboff\n"
        );
        for setting in settings {
            config += setting;
            config += "\n";
        }
        let program = if cfg!(windows) { "curl.exe" } else { "curl" };
        let mut command = Command::new(program);
        command
            .args(["--disable", "--config", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let failed = |e: std::io::Error| format!("Couldn't run {program}: {e}");
        let mut curl = crate::without_console(&mut command)
            .spawn()
            .map_err(failed)?;
        // Closes the input, too.
        let sent = curl
            .stdin
            .take()
            .map(|mut input| input.write_all(config.as_bytes()));
        let mut body = Vec::new();
        if let Some(output) = curl.stdout.take() {
            let mut output = output.take(MAX_FILE + 1000);
            output.read_to_end(&mut body).map_err(failed)?;
        }
        let output = curl.wait_with_output().map_err(failed)?;
        if !output.status.success() {
            sent.transpose().map_err(failed)?;
            return Err(trouble(output.status.code(), &output.stderr));
        }
        let end = body.len().saturating_sub(4);
        let status = std::str::from_utf8(&body[end..]).unwrap_or_default().trim();
        let status = status.parse().map_err(|_| "The server didn't answer")?;
        body.truncate(end);
        Ok(Answer { status, body })
    }
}

/// Why curl couldn't reach the server.
fn trouble(code: Option<i32>, error: &[u8]) -> String {
    match code {
        Some(5 | 6) => "The server wasn't found. Are you online?".into(),
        Some(7) => "The server can't be reached".into(),
        Some(28) => "The server took too long to answer".into(),
        Some(35 | 51 | 58 | 60 | 77) => "The certificate of the server isn't valid".into(),
        _ => {
            let error = String::from_utf8_lossy(error);
            format!("The server can't be reached: {}", error.trim())
        }
    }
}

/// A text in a config file of curl.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', r"\\").replace('"', "\\\""))
}

/// A file that goes away with this.
struct TempFile(PathBuf);

impl TempFile {
    fn with(bytes: &[u8]) -> Result<Self, String> {
        let path = env::temp_dir().join(format!("deepwork-{}.tmp", random_text(16)));
        let mut file = fs::OpenOptions::new();
        let file = file.write(true).create_new(true).open(&path);
        let made = file.and_then(|mut file| file.write_all(bytes));
        let temp = Self(path);
        made.map_err(|e| format!("Couldn't write {}: {e}", temp.0.display()))?;
        Ok(temp)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// The files in the answer to a `PROPFIND`. The server chooses the namespace of the
/// tags.
pub(super) fn files_in(xml: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    let (mut name, mut tag) = (String::new(), String::new());
    for part in xml.split('<').skip(1) {
        let Some((element, text)) = part.split_once('>') else {
            continue;
        };
        let element = element
            .split([' ', '\t', '\r', '\n'])
            .next()
            .unwrap_or_default();
        let is_end = element.starts_with('/');
        let element = element.trim_start_matches('/');
        let element = element.rsplit(':').next().unwrap_or_default();
        match element {
            "response" if is_end => {
                if owner(&name).is_some() {
                    entries.push(Entry {
                        name: name.clone(),
                        tag: tag.clone(),
                    });
                }
                name.clear();
                tag.clear();
            }
            "href" if !is_end => {
                name = text.trim().rsplit('/').next().unwrap_or_default().into();
            }
            "getetag" | "getlastmodified" | "getcontentlength" if !is_end => {
                tag += text.trim();
                tag.push('|');
            }
            _ => {}
        }
    }
    entries
}

impl Place for WebDav {
    fn list(&self) -> Result<Vec<Entry>, String> {
        let data = format!("data = {}", quoted(PROPERTIES));
        let headers = [
            "header = \"Depth: 1\"",
            "header = \"Content-Type: application/xml\"",
            &data,
        ];
        let answer = self.ask("PROPFIND", "", &headers)?;
        match answer.status {
            207 => Ok(files_in(&String::from_utf8_lossy(&answer.body))),
            status => Err(problem(status)),
        }
    }

    fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let answer = self.ask("GET", name, &[])?;
        match answer.status {
            200 => Ok(answer.body),
            status => Err(problem(status)),
        }
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        self.upload(name, bytes)
    }

    fn remove(&self, name: &str) -> Result<(), String> {
        match self.ask("DELETE", name, &[])?.status {
            200..300 | 404 => Ok(()),
            status => Err(problem(status)),
        }
    }

    fn look_every(&self) -> f64 {
        ASK_EVERY
    }
}
