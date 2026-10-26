use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

pub fn ensure(app: &AppHandle, dir: &Path, port: Option<&str>) -> Result<(), String> {
    let port = port.filter(|value| !value.is_empty());
    let file_ok = dir_writable(dir);
    let port_ok = port.map(port_usable).unwrap_or(true);
    if file_ok && port_ok {
        return Ok(());
    }
    emit(app, "Thiếu quyền cổng hoặc file. Đang xin quyền.");
    request(dir, port)?;
    thread::sleep(Duration::from_millis(400));
    if !dir_writable(dir) {
        return Err("Vẫn không ghi được thư mục dữ liệu sau khi xin quyền.".into());
    }
    if let Some(port) = port {
        if !port_usable(port) {
            return Err(format!("Vẫn không mở được {port} sau khi xin quyền."));
        }
    }
    emit(app, "Đã có quyền cổng và file.");
    Ok(())
}

fn emit(app: &AppHandle, line: &str) {
    let _ = app.emit("log", line.to_string());
}

fn dir_writable(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write-probe");
    let Ok(mut file) = File::create(&probe) else {
        return false;
    };
    let wrote = file.write_all(b"ok").is_ok();
    drop(file);
    let _ = fs::remove_file(&probe);
    wrote
}

pub fn needs_grant(port: &str) -> bool {
    known_port(port) && !port_usable(port)
}

fn port_usable(port: &str) -> bool {
    if !known_port(port) {
        return false;
    }
    #[cfg(unix)]
    {
        Command::new("test")
            .args(["-r", port, "-a", "-w", port])
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        serialport::new(port, 115200)
            .timeout(Duration::from_millis(50))
            .open()
            .is_ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = port;
        false
    }
}

fn known_port(port: &str) -> bool {
    #[cfg(unix)]
    {
        let rest = port
            .strip_prefix("/dev/ttyUSB")
            .or_else(|| port.strip_prefix("/dev/ttyACM"));
        rest.is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    }
    #[cfg(windows)]
    {
        let rest = port.strip_prefix("COM").or_else(|| port.strip_prefix("com"));
        rest.is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = port;
        false
    }
}

fn request(dir: &Path, port: Option<&str>) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        request_linux(dir, port)
    }
    #[cfg(target_os = "windows")]
    {
        request_windows(dir, port)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (dir, port);
        Err("Chỉ xin quyền cổng và file trên Linux và Windows.".into())
    }
}

#[cfg(target_os = "linux")]
fn request_linux(dir: &Path, port: Option<&str>) -> Result<(), String> {
    let user = std::env::var("USER").map_err(|_| "Không biết user hiện tại")?;
    if !safe_user(&user) {
        return Err("Tên user không hợp lệ, không xin quyền.".into());
    }
    let port = match port {
        Some(port) if known_port(port) => port.to_string(),
        Some(_) => return Err("Cổng không phải ttyUSB hoặc ttyACM.".into()),
        None => String::new(),
    };
    let dir = dir.to_string_lossy().into_owned();
    if dir.contains('\n') || !dir.starts_with('/') {
        return Err("Thư mục dữ liệu không hợp lệ.".into());
    }
    let pkexec = ["/usr/bin/pkexec", "/usr/sbin/pkexec"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .ok_or("Không có pkexec để hiện hộp thoại quyền.")?;
    let script = r#"
set -eu
user="$1"
port="$2"
dir="$3"
group=uucp
if ! getent group uucp >/dev/null; then
  group=dialout
fi
if getent group "$group" >/dev/null; then
  usermod -aG "$group" "$user" || true
fi
if [ -n "$port" ] && [ -e "$port" ]; then
  if command -v setfacl >/dev/null; then
    setfacl -m "u:${user}:rw" "$port" || chmod a+rw "$port"
  else
    chmod a+rw "$port"
  fi
fi
rule=/etc/udev/rules.d/99-tqt-deploy-firmware.rules
printf '%s\n' 'SUBSYSTEM=="tty", KERNEL=="ttyUSB*", MODE="0666"' 'SUBSYSTEM=="tty", KERNEL=="ttyACM*", MODE="0666"' > "$rule"
if command -v udevadm >/dev/null; then
  udevadm control --reload-rules || true
  udevadm trigger --subsystem-match=tty || true
fi
mkdir -p "$dir"
chown -R "$user:$user" "$dir" || chown -R "$user" "$dir"
chmod -R u+rwX "$dir"
"#;
    let output = Command::new(pkexec)
        .arg("/bin/sh")
        .arg("-c")
        .arg(script)
        .arg("sh")
        .arg(&user)
        .arg(&port)
        .arg(&dir)
        .output()
        .map_err(|err| format!("Không mở được hộp thoại quyền: {err}"))?;
    if output.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&output.stderr);
    let err = err.trim();
    if err.is_empty() {
        Err("Anh không cấp quyền.".into())
    } else {
        Err(format!("Không xin được quyền: {err}"))
    }
}

#[cfg(target_os = "linux")]
fn safe_user(user: &str) -> bool {
    !user.is_empty() && user.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[cfg(target_os = "windows")]
fn request_windows(dir: &Path, port: Option<&str>) -> Result<(), String> {
    let user = std::env::var("USERNAME").map_err(|_| "Không biết user hiện tại")?;
    if user.contains(['\'', '"', '\n', '\r']) {
        return Err("Tên user không hợp lệ, không xin quyền.".into());
    }
    let dir_text = dir.to_string_lossy().replace('\'', "''");
    if dir_text.contains(['\n', '\r']) {
        return Err("Thư mục dữ liệu không hợp lệ.".into());
    }
    let port = port.unwrap_or("");
    if !port.is_empty() && !known_port(port) {
        return Err("Cổng không phải COMx.".into());
    }
    let script_path = std::env::temp_dir().join("tqt-deploy-firmware-grant.ps1");
    let body = format!(
        "$ErrorActionPreference = 'Stop'\n$dir = '{dir_text}'\nNew-Item -ItemType Directory -Force -Path $dir | Out-Null\nicacls $dir /grant '{user}:(OI)(CI)M' /T | Out-Null\n"
    );
    fs::write(&script_path, body).map_err(|err| err.to_string())?;
    let command = format!(
        "Start-Process -FilePath powershell -Verb RunAs -Wait -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','{}'",
        script_path.display()
    );
    let output = Command::new("powershell")
        .args(["-NoProfile", "-Command", &command])
        .output()
        .map_err(|err| format!("Không mở được hộp thoại quyền: {err}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err("Anh không cấp quyền.".into())
}

#[cfg(windows)]
pub fn elevated_cli(program: &Path, args: &[&str]) -> Result<String, String> {
    let runner = std::env::temp_dir().join("tqt-deploy-firmware-upload.ps1");
    let log = std::env::temp_dir().join("tqt-deploy-firmware-upload.log");
    let mut body = String::from("$ErrorActionPreference = 'Continue'\n");
    body.push_str(&format!("$log = '{}'\n", ps_literal(&log.to_string_lossy())));
    body.push_str(&format!("& '{}' ", ps_literal(&program.to_string_lossy())));
    for arg in args {
        if arg.contains(['\n', '\r']) {
            return Err("Tham số nạp không hợp lệ.".into());
        }
        body.push_str(&format!("'{}' ", ps_literal(arg)));
    }
    body.push_str("*> $log\nexit $LASTEXITCODE\n");
    fs::write(&runner, body).map_err(|err| err.to_string())?;
    let command = format!(
        "$p = Start-Process -FilePath powershell -Verb RunAs -Wait -PassThru -ArgumentList @('-NoProfile','-ExecutionPolicy','Bypass','-File','{}'); if ($null -eq $p) {{ exit 1 }}; exit $p.ExitCode",
        ps_literal(&runner.to_string_lossy())
    );
    let output = Command::new("powershell")
        .args(["-NoProfile", "-Command", &command])
        .output()
        .map_err(|err| format!("Không mở được hộp thoại quyền: {err}"))?;
    let log_text = fs::read_to_string(&log).unwrap_or_default();
    if output.status.success() {
        return Ok(log_text);
    }
    if log_text.trim().is_empty() {
        Err("Anh không cấp quyền.".into())
    } else {
        Err(log_text)
    }
}

#[cfg(windows)]
fn ps_literal(value: &str) -> String {
    value.replace('\'', "''")
}
