use serde::{Deserialize, Serialize};
use serialport::{SerialPortType, UsbPortInfo};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

mod setup;
mod access;

const TEMPLATE: &str = include_str!("../../firmware/sensor.ino");
const FQBN: &str = "esp32:esp32:esp32";
const ESP32_PLATFORM: &str = "esp32:esp32";
const ESP32_INDEX: &str = "https://espressif.github.io/arduino-esp32/package_esp32_index.json";
const LIBRARIES: &[&str] = &[
    "DHT sensor library",
    "Adafruit Unified Sensor",
    "PMS Library",
    "PubSubClient",
    "ArduinoJson",
    "MH-Z19",
];

struct AppState {
    busy: Mutex<bool>,
    monitor_stop: Mutex<Option<Arc<AtomicBool>>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Wifi {
    ssid: String,
    password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Mqtt {
    broker: String,
    port: u16,
    client_id: String,
    username: String,
    password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Sensor {
    location: String,
    measurement_interval: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Config {
    wifi: Wifi,
    mqtt: Mqtt,
    sensor: Sensor,
}

#[derive(Debug, Clone, Serialize)]
struct PortInfo {
    name: String,
    description: String,
    usb: bool,
}

#[derive(Debug, Clone, Serialize)]
struct Doctor {
    arduino_cli: Option<String>,
    esp32_core: bool,
    libraries: bool,
    ports: Vec<PortInfo>,
    note: String,
}

fn default_config() -> Config {
    Config {
        wifi: Wifi {
            ssid: String::new(),
            password: String::new(),
        },
        mqtt: Mqtt {
            broker: String::new(),
            port: 8883,
            client_id: "air_quality_sensor_001".into(),
            username: String::new(),
            password: String::new(),
        },
        sensor: Sensor {
            location: "Ha Noi".into(),
            measurement_interval: 1000,
        },
    }
}

fn app_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|err| err.to_string())?;
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    Ok(dir)
}

fn config_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_dir(app)?.join("config.json"))
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let plain = dir.join(name);
        if plain.is_file() {
            return Some(plain);
        }
        let exe = dir.join(format!("{name}.exe"));
        if exe.is_file() {
            return Some(exe);
        }
    }
    None
}

fn find_arduino_cli(app: &AppHandle) -> Option<PathBuf> {
    if let Some(found) = setup::bundled_cli(app) {
        return Some(found);
    }
    if let Some(found) = which("arduino-cli") {
        return Some(found);
    }
    let mut extra = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        extra.push(PathBuf::from(home).join(".local/bin/arduino-cli"));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        extra.push(PathBuf::from(local).join("Programs/arduino-cli/arduino-cli.exe"));
    }
    extra.push(PathBuf::from("C:/Program Files/arduino-cli/arduino-cli.exe"));
    extra.push(PathBuf::from("C:/arduino-cli/arduino-cli.exe"));
    extra.into_iter().find(|path| path.is_file())
}

fn emit_line(app: &AppHandle, line: &str) {
    let _ = app.emit("log", line.to_string());
}

fn list_ports() -> Vec<PortInfo> {
    let Ok(ports) = serialport::available_ports() else {
        return Vec::new();
    };
    ports
        .into_iter()
        .map(|port| {
            let (description, usb) = match port.port_type {
                SerialPortType::UsbPort(UsbPortInfo {
                    manufacturer,
                    product,
                    ..
                }) => {
                    let description = match (manufacturer, product) {
                        (Some(maker), Some(product)) => format!("{maker} {product}"),
                        (Some(maker), None) => maker,
                        (None, Some(product)) => product,
                        (None, None) => "USB serial".into(),
                    };
                    (description, true)
                }
                SerialPortType::BluetoothPort => ("Bluetooth".into(), false),
                _ => ("Serial".into(), true),
            };
            PortInfo {
                name: port.port_name,
                description,
                usb,
            }
        })
        .filter(|port| !port.description.to_lowercase().contains("bluetooth"))
        .collect()
}

fn reject_token(label: &str, value: &str) -> Result<(), String> {
    if value.contains('"') || value.contains('\\') || value.contains('\n') || value.contains('\r') || value.contains("{{")
    {
        return Err(format!("{label} có ký tự không nhét được vào firmware"));
    }
    Ok(())
}

fn patch_source(cfg: &Config) -> Result<String, String> {
    reject_token("SSID", &cfg.wifi.ssid)?;
    reject_token("mật khẩu WiFi", &cfg.wifi.password)?;
    reject_token("MQTT broker", &cfg.mqtt.broker)?;
    reject_token("MQTT client id", &cfg.mqtt.client_id)?;
    reject_token("MQTT username", &cfg.mqtt.username)?;
    reject_token("mật khẩu MQTT", &cfg.mqtt.password)?;
    reject_token("vị trí", &cfg.sensor.location)?;
    if cfg.sensor.measurement_interval == 0 {
        return Err("measurement_interval phải lớn hơn 0".into());
    }
    let pairs = [
        ("WIFI_SSID", cfg.wifi.ssid.clone()),
        ("WIFI_PASSWORD", cfg.wifi.password.clone()),
        ("MQTT_BROKER", cfg.mqtt.broker.clone()),
        ("MQTT_PORT", cfg.mqtt.port.to_string()),
        ("MQTT_CLIENT_ID", cfg.mqtt.client_id.clone()),
        ("MQTT_USERNAME", cfg.mqtt.username.clone()),
        ("MQTT_PASSWORD", cfg.mqtt.password.clone()),
        ("LOCATION", cfg.sensor.location.clone()),
        ("MEASUREMENT_INTERVAL", cfg.sensor.measurement_interval.to_string()),
    ];
    let mut src = TEMPLATE.to_string();
    for (key, value) in pairs {
        src = src.replace(&format!("{{{{{key}}}}}"), &value);
    }
    if src.contains("{{") {
        return Err("firmware còn placeholder chưa được thay".into());
    }
    Ok(src)
}

fn prepare_sketch(app: &AppHandle, cfg: &Config) -> Result<PathBuf, String> {
    let sketch = app_dir(app)?.join("build").join("sensor");
    let bin = app_dir(app)?.join("build").join("bin");
    if bin.exists() {
        fs::remove_dir_all(&bin).map_err(|err| err.to_string())?;
    }
    fs::create_dir_all(&sketch).map_err(|err| err.to_string())?;
    fs::write(sketch.join("sensor.ino"), patch_source(cfg)?).map_err(|err| err.to_string())?;
    Ok(sketch)
}

fn run_streaming(app: &AppHandle, mut command: Command) -> Result<(), String> {
    let program = command.get_program().to_string_lossy().to_string();
    let args: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().to_string())
        .collect();
    emit_line(app, &format!("$ {program} {}", args.join(" ")));
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|err| format!("không chạy được {program}: {err}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let app_out = app.clone();
    let app_err = app.clone();
    let out = thread::spawn(move || pipe_lines(app_out, stdout));
    let err = thread::spawn(move || pipe_lines(app_err, stderr));
    let status = child.wait().map_err(|err| err.to_string())?;
    let _ = out.join();
    let _ = err.join();
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} thoát mã {}", status.code().unwrap_or(-1)))
    }
}

fn pipe_lines<R: Read>(app: AppHandle, stream: Option<R>) {
    let Some(stream) = stream else {
        return;
    };
    let reader = BufReader::new(stream);
    for line in reader.lines().map_while(Result::ok) {
        emit_line(&app, &line);
    }
}

fn arduino(app: &AppHandle, args: &[&str]) -> Result<(), String> {
    let cli = find_arduino_cli(app).ok_or("Không thấy arduino-cli")?;
    let mut command = Command::new(cli);
    command.args(args);
    run_streaming(app, command)
}

fn core_ready(cli: &PathBuf) -> bool {
    Command::new(cli)
        .args(["core", "list"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).contains(ESP32_PLATFORM))
        .unwrap_or(false)
}

fn libraries_ready(cli: &PathBuf) -> bool {
    let Ok(out) = Command::new(cli).args(["lib", "list"]).output() else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    LIBRARIES.iter().all(|name| text.contains(name))
}

fn ensure_ready(app: &AppHandle) -> Result<(), String> {
    let dir = app_dir(app)?;
    let blocked = blocked_port();
    access::ensure(app, &dir, blocked.as_deref())?;
    if let Err(err) = setup::ensure_cli(app) {
        if find_arduino_cli(app).is_none() {
            return Err(err);
        }
        emit_line(app, &format!("Không tải được arduino-cli ({err}). Dùng bản có sẵn trên máy."));
    }
    let cli = find_arduino_cli(app).ok_or("Không thấy arduino-cli sau khi tải")?;
    if !core_ready(&cli) {
        emit_line(app, "Cài ESP32 core. Lần đầu có thể mất vài phút.");
        arduino(app, &["core", "update-index", "--additional-urls", ESP32_INDEX])?;
        arduino(app, &["core", "install", ESP32_PLATFORM, "--additional-urls", ESP32_INDEX])?;
    } else {
        emit_line(app, "ESP32 core đã có.");
    }
    if !libraries_ready(&cli) {
        emit_line(app, "Cài thư viện của sketch.");
        arduino(app, &["lib", "update-index"])?;
        let mut args = vec!["lib", "install"];
        args.extend(LIBRARIES);
        arduino(app, &args)?;
    } else {
        emit_line(app, "Thư viện đã có.");
    }
    Ok(())
}

fn compile_and_stage(app: &AppHandle, cfg: &Config) -> Result<PathBuf, String> {
    ensure_ready(app)?;
    if cfg.wifi.ssid.is_empty() {
        emit_line(app, "Cảnh báo: SSID trống. Board sẽ không vào được WiFi.");
    }
    let sketch = prepare_sketch(app, cfg)?;
    let bin = app_dir(app)?.join("build").join("bin");
    let bin_s = bin.to_string_lossy().into_owned();
    let sketch_s = sketch.to_string_lossy().into_owned();
    arduino(
        app,
        &[
            "compile",
            "--fqbn",
            FQBN,
            "--output-dir",
            &bin_s,
            &sketch_s,
        ],
    )?;
    let firmware = bin.join("sensor.ino.bin");
    if !firmware.is_file() {
        return Err("Compile xong nhưng không thấy sensor.ino.bin".into());
    }
    let len = fs::metadata(&firmware).map(|meta| meta.len()).unwrap_or(0);
    emit_line(app, &format!("Bin {} byte: {}", len, firmware.display()));
    Ok(sketch)
}

fn lock_job(state: &AppState) -> Result<(), String> {
    let mut busy = state.busy.lock().map_err(|_| "khóa job lỗi")?;
    if *busy {
        return Err("Đang có lệnh chạy. Đợi xong rồi thử lại.".into());
    }
    if let Some(stop) = state.monitor_stop.lock().map_err(|_| "khóa monitor lỗi")?.as_ref() {
        if !stop.load(Ordering::Relaxed) {
            return Err("Monitor đang giữ cổng. Bấm Ngắt monitor trước.".into());
        }
    }
    *busy = true;
    Ok(())
}

fn unlock_job(state: &AppState) {
    if let Ok(mut busy) = state.busy.lock() {
        *busy = false;
    }
}

struct BusyGuard<'a>(&'a AppState);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        unlock_job(self.0);
    }
}

fn blocked_port() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        return list_ports().into_iter().find_map(|port| {
            if access::needs_grant(&port.name) {
                Some(port.name)
            } else {
                None
            }
        });
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn upload_port(app: &AppHandle, port: &str, bin: &str, sketch: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        if access::needs_grant(port) {
            emit_line(app, "Cổng bị từ chối. Đang xin quyền quản trị để nạp.");
            let cli = find_arduino_cli(app).ok_or("Không thấy arduino-cli")?;
            let log = access::elevated_cli(
                &cli,
                &[
                    "upload",
                    "-p",
                    port,
                    "--fqbn",
                    FQBN,
                    "--input-dir",
                    bin,
                    sketch,
                ],
            )?;
            for line in log.lines() {
                emit_line(app, line);
            }
            return Ok(());
        }
    }
    arduino(
        app,
        &[
            "upload",
            "-p",
            port,
            "--fqbn",
            FQBN,
            "--input-dir",
            bin,
            sketch,
        ],
    )
}

fn platform_note() -> String {
    #[cfg(target_os = "linux")]
    {
        "Mở app là tự tải công cụ. Thiếu quyền cổng hoặc file thì app hiện hộp thoại mật khẩu.".into()
    }
    #[cfg(target_os = "windows")]
    {
        "Mở app là tự tải công cụ. Thiếu quyền file thì app hiện UAC. Cổng COM bị từ chối thì lúc nạp xin quyền quản trị. Không tự cài driver.".into()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        "Chỉ tự tải công cụ trên Linux và Windows.".into()
    }
}

#[tauri::command]
fn doctor(app: AppHandle) -> Doctor {
    let cli = find_arduino_cli(&app);
    let esp32_core = cli.as_ref().is_some_and(core_ready);
    let libraries = cli.as_ref().is_some_and(libraries_ready);
    Doctor {
        arduino_cli: cli.map(|path| path.display().to_string()),
        esp32_core,
        libraries,
        ports: list_ports(),
        note: platform_note(),
    }
}

#[tauri::command]
fn load_config(app: AppHandle) -> Result<Config, String> {
    let path = config_path(&app)?;
    if !path.exists() {
        return Ok(default_config());
    }
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    serde_json::from_str(&text).map_err(|err| err.to_string())
}

#[tauri::command]
fn save_config(app: AppHandle, config: Config) -> Result<(), String> {
    reject_token("SSID", &config.wifi.ssid)?;
    reject_token("mật khẩu WiFi", &config.wifi.password)?;
    reject_token("MQTT broker", &config.mqtt.broker)?;
    reject_token("MQTT client id", &config.mqtt.client_id)?;
    reject_token("MQTT username", &config.mqtt.username)?;
    reject_token("mật khẩu MQTT", &config.mqtt.password)?;
    reject_token("vị trí", &config.sensor.location)?;
    let path = config_path(&app)?;
    let text = serde_json::to_string_pretty(&config).map_err(|err| err.to_string())?;
    fs::write(path, text).map_err(|err| err.to_string())
}

#[tauri::command]
async fn setup(app: AppHandle, state: tauri::State<'_, AppState>) -> Result<(), String> {
    lock_job(&state)?;
    let _guard = BusyGuard(&state);
    let result = tauri::async_runtime::spawn_blocking(move || ensure_ready(&app))
        .await
        .map_err(|err| err.to_string())?;
    result
}

#[tauri::command]
async fn flash(app: AppHandle, state: tauri::State<'_, AppState>, port: String, config: Config) -> Result<(), String> {
    if port.trim().is_empty() {
        return Err("Chưa chọn cổng".into());
    }
    lock_job(&state)?;
    let _guard = BusyGuard(&state);
    let result = tauri::async_runtime::spawn_blocking(move || {
        let asked = if cfg!(windows) { None } else { Some(port.as_str()) };
        access::ensure(&app, &app_dir(&app)?, asked)?;
        let sketch = compile_and_stage(&app, &config)?;
        let bin = app_dir(&app)?.join("build").join("bin");
        let bin_s = bin.to_string_lossy().into_owned();
        let sketch_s = sketch.to_string_lossy().into_owned();
        emit_line(&app, &format!("Nạp USB qua {port}"));
        upload_port(&app, &port, &bin_s, &sketch_s)?;
        emit_line(&app, "Nạp USB xong. Chưa đọc serial, nên chưa biết board đã chạy.");
        Ok(())
    })
    .await
    .map_err(|err| err.to_string())?;
    result
}

#[tauri::command]
async fn ota(app: AppHandle, state: tauri::State<'_, AppState>, host: String, config: Config) -> Result<(), String> {
    let host = host.trim().to_string();
    if host.is_empty() {
        return Err("Chưa có IP".into());
    }
    lock_job(&state)?;
    let _guard = BusyGuard(&state);
    let result = tauri::async_runtime::spawn_blocking(move || {
        let sketch = compile_and_stage(&app, &config)?;
        let bin = app_dir(&app)?.join("build").join("bin");
        let bin_s = bin.to_string_lossy().into_owned();
        let sketch_s = sketch.to_string_lossy().into_owned();
        emit_line(&app, &format!("OTA tới {host}:3232"));
        arduino(
            &app,
            &[
                "upload",
                "--fqbn",
                FQBN,
                "--port",
                &host,
                "--protocol",
                "network",
                "--input-dir",
                &bin_s,
                &sketch_s,
            ],
        )?;
        emit_line(&app, "OTA xong. Chưa đọc serial, nên chưa biết board đã chạy.");
        Ok(())
    })
    .await
    .map_err(|err| err.to_string())?;
    result
}

#[tauri::command]
fn monitor_start(app: AppHandle, state: tauri::State<'_, AppState>, port: String) -> Result<(), String> {
    if port.trim().is_empty() {
        return Err("Chưa chọn cổng".into());
    }
    lock_job(&state)?;
    let _guard = BusyGuard(&state);
    access::ensure(&app, &app_dir(&app)?, Some(&port))?;
    let stop = Arc::new(AtomicBool::new(false));
    *state.monitor_stop.lock().map_err(|_| "khóa monitor lỗi")? = Some(stop.clone());
    let port_name = port.clone();
    thread::spawn(move || {
        emit_line(&app, &format!("Monitor {port_name} @ 115200"));
        let opened = serialport::new(&port_name, 115200)
            .timeout(Duration::from_millis(200))
            .open();
        let mut serial = match opened {
            Ok(port) => port,
            Err(err) => {
                emit_line(&app, &format!("Không mở được {port_name}: {err}"));
                stop.store(true, Ordering::Relaxed);
                return;
            }
        };
        let mut pending = String::new();
        let mut buf = [0u8; 256];
        while !stop.load(Ordering::Relaxed) {
            match serial.read(&mut buf) {
                Ok(0) => {}
                Ok(n) => {
                    pending.push_str(&String::from_utf8_lossy(&buf[..n]));
                    while let Some(idx) = pending.find('\n') {
                        let line = pending[..idx].trim_end_matches('\r').to_string();
                        pending.replace_range(..=idx, "");
                        if !line.is_empty() {
                            emit_line(&app, &line);
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {}
                Err(err) => {
                    emit_line(&app, &format!("Monitor dừng: {err}"));
                    break;
                }
            }
        }
        emit_line(&app, "Đã ngắt monitor.");
    });
    Ok(())
}

#[tauri::command]
fn monitor_stop(state: tauri::State<'_, AppState>) {
    if let Ok(guard) = state.monitor_stop.lock() {
        if let Some(stop) = guard.as_ref() {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState {
            busy: Mutex::new(false),
            monitor_stop: Mutex::new(None),
        })
        .invoke_handler(tauri::generate_handler![
            doctor,
            load_config,
            save_config,
            setup,
            flash,
            ota,
            monitor_start,
            monitor_stop
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
