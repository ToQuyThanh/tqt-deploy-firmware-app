#[cfg(target_os = "linux")]
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use tauri::{AppHandle, Emitter, Manager};

#[cfg(target_os = "linux")]
const ARCHIVE_URL: &str = "https://github.com/arduino/arduino-cli/releases/download/v1.5.1/arduino-cli_1.5.1_Linux_64bit.tar.gz";
#[cfg(target_os = "linux")]
const ARCHIVE_SHA256: &str = "28a8e119c498a25607821c36cb2dc49e8463941b261a0d99091baa7bc692dd2b";
#[cfg(target_os = "linux")]
const ARCHIVE_NAME: &str = "arduino-cli.tar.gz";
#[cfg(target_os = "linux")]
const CLI_FILE: &str = "arduino-cli";

#[cfg(target_os = "windows")]
const ARCHIVE_URL: &str = "https://github.com/arduino/arduino-cli/releases/download/v1.5.1/arduino-cli_1.5.1_Windows_64bit.zip";
#[cfg(target_os = "windows")]
const ARCHIVE_SHA256: &str = "fabe42e0eb04d00e776a66178299ff95a46c623dbc260f997e58fd514853dd40";
#[cfg(target_os = "windows")]
const ARCHIVE_NAME: &str = "arduino-cli.zip";
#[cfg(target_os = "windows")]
const CLI_FILE: &str = "arduino-cli.exe";

pub fn bundled_cli(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_data_dir().ok()?;
    let path = dir.join("bin").join(cli_file());
    path.is_file().then_some(path)
}

fn cli_file() -> &'static str {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    {
        CLI_FILE
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        "arduino-cli"
    }
}

pub fn ensure_cli(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(path) = bundled_cli(app) {
        if cli_runs(&path) {
            return Ok(path);
        }
        let _ = fs::remove_file(&path);
    }
    download_cli(app)
}

fn cli_runs(path: &Path) -> bool {
    Command::new(path)
        .arg("version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn download_cli(_app: &AppHandle) -> Result<PathBuf, String> {
    Err("Chỉ tự tải arduino-cli trên Linux và Windows".into())
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn download_cli(app: &AppHandle) -> Result<PathBuf, String> {
    let root = app.path().app_data_dir().map_err(|err| err.to_string())?;
    let bin_dir = root.join("bin");
    fs::create_dir_all(&bin_dir).map_err(|err| err.to_string())?;
    let archive = root.join(ARCHIVE_NAME);
    emit(app, &format!("Tải arduino-cli 1.5.1 từ {ARCHIVE_URL}"));
    download(app, ARCHIVE_URL, &archive)?;
    let sum = sha256_file(&archive)?;
    if sum != ARCHIVE_SHA256 {
        let _ = fs::remove_file(&archive);
        return Err(format!("Sai checksum arduino-cli: {sum}"));
    }
    let dest = bin_dir.join(CLI_FILE);
    extract_cli(&archive, &dest)?;
    let _ = fs::remove_file(&archive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o755)).map_err(|err| err.to_string())?;
    }
    emit(app, &format!("Đã có {}", dest.display()));
    Ok(dest)
}

fn emit(app: &AppHandle, line: &str) {
    let _ = app.emit("log", line.to_string());
}

fn download(app: &AppHandle, url: &str, dest: &Path) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(30))
        .timeout_read(std::time::Duration::from_secs(600))
        .build();
    let response = agent.get(url).call().map_err(|err| err.to_string())?;
    let total = response.header("content-length").and_then(|value| value.parse::<u64>().ok());
    let mut reader = response.into_reader();
    let mut file = File::create(dest).map_err(|err| err.to_string())?;
    let mut buf = [0u8; 64 * 1024];
    let mut got = 0u64;
    let mut reported = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|err| err.to_string())?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|err| err.to_string())?;
        got += n as u64;
        if got - reported >= 5 * 1024 * 1024 {
            reported = got;
            match total {
                Some(total) => emit(app, &format!("Đã tải {} / {} MB", got / 1_000_000, total / 1_000_000)),
                None => emit(app, &format!("Đã tải {} MB", got / 1_000_000)),
            }
        }
    }
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|err| err.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|err| err.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(target_os = "linux")]
fn extract_cli(archive: &Path, dest: &Path) -> Result<(), String> {
    let file = File::open(archive).map_err(|err| err.to_string())?;
    let mut tar = tar::Archive::new(GzDecoder::new(file));
    for entry in tar.entries().map_err(|err| err.to_string())? {
        let mut entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path().map_err(|err| err.to_string())?;
        if path.file_name().and_then(|name| name.to_str()) == Some(CLI_FILE) {
            let mut out = File::create(dest).map_err(|err| err.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|err| err.to_string())?;
            return Ok(());
        }
    }
    Err("Gói arduino-cli không chứa file binary".into())
}

#[cfg(target_os = "windows")]
fn extract_cli(archive: &Path, dest: &Path) -> Result<(), String> {
    let file = File::open(archive).map_err(|err| err.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|err| err.to_string())?;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(|err| err.to_string())?;
        let name = entry.name().to_string();
        if name.ends_with(CLI_FILE) {
            let mut out = File::create(dest).map_err(|err| err.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|err| err.to_string())?;
            return Ok(());
        }
    }
    Err("Gói arduino-cli không chứa file binary".into())
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn extract_cli(_archive: &Path, _dest: &Path) -> Result<(), String> {
    Err("Chỉ tự tải arduino-cli trên Linux và Windows".into())
}
