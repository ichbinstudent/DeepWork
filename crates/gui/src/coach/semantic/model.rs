//! The language model on this computer: two files that the user downloads in the
//! settings, into their own data folder.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use deepwork_core::coach::semantic::{MODEL_FILE, TOKENIZER_FILE};
use sha2::{Digest, Sha256};

use deepwork_core::without_console;

/// One version of <https://huggingface.co/Mozilla/moz-embeddings-de-en> (MIT License).
/// The program that runs it was tested with exactly these files.
pub const SOURCE: &str = "https://huggingface.co/Mozilla/moz-embeddings-de-en/resolve/\
                          6fcc011271123ba4db6f3897821702145998799c";

struct ModelFile {
    name: &'static str,
    /// Where it is in the [`SOURCE`].
    path: &'static str,
    size: u64,
    sha256: &'static str,
}

impl ModelFile {
    fn part_in(&self, folder: &Path) -> PathBuf {
        folder.join(format!("{}.part", self.name))
    }
}

const FILES: [ModelFile; 2] = [
    ModelFile {
        name: TOKENIZER_FILE,
        path: "tokenizer.json",
        size: 1_848_688,
        sha256: "56367211e3fcd7c16c32cb869b37929a8f45e89f8437e1688b7f9aee0e2aeade",
    },
    ModelFile {
        name: MODEL_FILE,
        path: "onnx/model_quantized.onnx",
        size: 31_601_588,
        sha256: "84995538bc2fa6475a1ef88d686ed06b341dd2e1ab063b6d2c9021695c11c17e",
    },
];

pub const SIZE: u64 = FILES[0].size + FILES[1].size;

/// A running download, shared with the thread that does it.
#[derive(Default)]
pub struct Progress {
    bytes: AtomicU64,
    cancelled: AtomicBool,
}

impl Progress {
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// Whether all files are there. Their content was checked after the download.
pub fn is_installed(folder: &Path) -> bool {
    let is_there = |file: &ModelFile| {
        let found = folder.join(file.name).metadata();
        found.is_ok_and(|found| found.is_file() && found.len() == file.size)
    };
    FILES.iter().all(is_there)
}

/// Downloads what is missing.
pub fn download(folder: &Path, source: &str, progress: &Progress) -> Result<(), String> {
    std::fs::create_dir_all(folder)
        .map_err(|e| format!("Can't create {}: {e}", folder.display()))?;
    let mut done = 0;
    for file in &FILES {
        let part = file.part_in(folder);
        let fetched = fetch(&format!("{source}/{}", file.path), &part, file, |bytes| {
            progress.bytes.store(done + bytes, Ordering::Relaxed);
            progress.is_cancelled()
        });
        let installed = fetched.and_then(|()| install(file, &part, folder));
        if installed.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        installed?;
        done += file.size;
    }
    Ok(())
}

/// Removes what is left if the app was closed during a download.
pub fn remove_parts(folder: &Path) {
    for file in &FILES {
        let _ = std::fs::remove_file(file.part_in(folder));
    }
}

pub fn delete(folder: &Path) -> Result<(), String> {
    for file in &FILES {
        let path = folder.join(file.name);
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("Can't delete {}: {e}", path.display()));
        }
    }
    // Stays if there is anything else in it.
    let _ = std::fs::remove_dir(folder);
    Ok(())
}

/// Downloads one file with curl, like custom lists are, and tells how much is there.
fn fetch(
    url: &str,
    to: &Path,
    file: &ModelFile,
    is_cancelled: impl Fn(u64) -> bool,
) -> Result<(), String> {
    let program = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut curl = Command::new(program);
    #[rustfmt::skip]
    curl.args([
        "--proto", "=https", "--tlsv1.2", "--location", "--max-redirs", "5", "--globoff",
        "--fail", "--silent", "--show-error", "--connect-timeout", "15",
        // Give up when nothing has arrived for a while.
        "--speed-limit", "1", "--speed-time", "30",
    ]);
    curl.arg("--max-filesize").arg(file.size.to_string());
    curl.arg("--output").arg(to).arg("--").arg(url);
    curl.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut curl = without_console(&mut curl)
        .spawn()
        .map_err(|e| format!("Downloading needs curl, which didn't start: {e}"))?;
    let status = loop {
        let bytes = to.metadata().map_or(0, |found| found.len());
        if is_cancelled(bytes) {
            let _ = curl.kill();
            let _ = curl.wait();
            return Err("Cancelled".into());
        }
        match curl.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("The download failed: {e}")),
        }
    };
    if status.success() {
        return Ok(());
    }
    Err(format!("The download failed. {}", message_of(&mut curl)))
}

/// "curl: (6) Could not resolve host: huggingface.co"
fn message_of(curl: &mut Child) -> String {
    let mut message = String::new();
    if let Some(output) = curl.stderr.take() {
        let _ = output.take(500).read_to_string(&mut message);
    }
    message.trim().to_string()
}

/// Gives a downloaded file its name if it is the right one.
fn install(file: &ModelFile, part: &Path, folder: &Path) -> Result<(), String> {
    let content = std::fs::read(part).map_err(|e| format!("Can't read the download: {e}"))?;
    let digest = Sha256::digest(&content);
    let digest: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    if digest != file.sha256 {
        return Err("The download is damaged or isn't what it should be. Try again later.".into());
    }
    std::fs::rename(part, folder.join(file.name))
        .map_err(|e| format!("Can't save the language model: {e}"))
}

#[cfg(test)]
pub mod tests;
