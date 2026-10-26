#include "PMS.h"
#include "DHT.h"
#include <WiFi.h>
#include <WiFiClientSecure.h>
#include <PubSubClient.h>
#include <ArduinoJson.h>
#include <ArduinoOTA.h>

// Cảm biến MH-Z19 (CO2) là tuỳ chọn: đặt 1 nếu có gắn cảm biến, 0 để firmware
// không probe UART1 mỗi 5 giây và không log lỗi CO2.
#define ENABLE_MHZ19 0
#if ENABLE_MHZ19
#include <MHZ19.h>
#endif

// ===========================================
// CẤU HÌNH - TỰ ĐỘNG PATCH BỞI DEPLOY TOOL
// KHÔNG SỬA TRỰC TIẾP - dùng: python main.py config
// ===========================================
const char* WIFI_SSID      = "{{WIFI_SSID}}";
const char* WIFI_PASSWORD   = "{{WIFI_PASSWORD}}";

const char* MQTT_BROKER    = "{{MQTT_BROKER}}";
const int   MQTT_PORT      = {{MQTT_PORT}};
const char* MQTT_CLIENT_ID  = "{{MQTT_CLIENT_ID}}";
const char* MQTT_USERNAME   = "{{MQTT_USERNAME}}";
const char* MQTT_PASSWORD   = "{{MQTT_PASSWORD}}";
const char* LOCATION        = "{{LOCATION}}";

const unsigned long MEASUREMENT_INTERVAL    = {{MEASUREMENT_INTERVAL}};
const unsigned long WIFI_TIMEOUT            = 20000;
const unsigned long WIFI_RETRY_INTERVAL     = 15000;
const unsigned long MQTT_RECONNECT_INTERVAL = 5000;

// Chu kỳ đọc riêng của từng cảm biến. Không thể ép tất cả về cùng MEASUREMENT_INTERVAL
// vì mỗi cảm biến có giới hạn phần cứng riêng; MEASUREMENT_INTERVAL chỉ là nhịp publish.
const unsigned long DHT_INTERVAL            = 2500;   // DHT22 chỉ đọc được >= 2s/lần, đọc nhanh hơn trả NaN
const unsigned long CO2_INTERVAL            = 5000;   // MH-Z19 cập nhật nội bộ chậm, đọc dày cũng ra số cũ
const unsigned long PMS_REQUEST_INTERVAL    = 1000;   // PMS passive mode: gửi request mỗi giây
const unsigned long PMS_WARMUP              = 30000;  // quạt PMS cần ~30s sau khi cấp nguồn

// ===========================================
// MQTT Topics
// ===========================================
const char* MQTT_TOPIC_TEMPERATURE = "sensors/{{MQTT_CLIENT_ID}}/temperature";
const char* MQTT_TOPIC_HUMIDITY    = "sensors/{{MQTT_CLIENT_ID}}/humidity";
const char* MQTT_TOPIC_HEAT_INDEX  = "sensors/{{MQTT_CLIENT_ID}}/heatindex";
const char* MQTT_TOPIC_PM1         = "sensors/{{MQTT_CLIENT_ID}}/pm1";
const char* MQTT_TOPIC_PM25        = "sensors/{{MQTT_CLIENT_ID}}/pm25";
const char* MQTT_TOPIC_PM10        = "sensors/{{MQTT_CLIENT_ID}}/pm10";
const char* MQTT_TOPIC_CO2         = "sensors/{{MQTT_CLIENT_ID}}/co2";
const char* MQTT_TOPIC_STATUS      = "sensors/{{MQTT_CLIENT_ID}}/status";
String      MQTT_TOPIC_ALL_DATA;

// ===========================================
// HARDWARE
// ===========================================
PMS pms(Serial2);
PMS::DATA data;

#define PMS_RX_PIN 16
#define PMS_TX_PIN 17
#define DHTPIN     18
#define DHTTYPE    DHT22

#if ENABLE_MHZ19
// MH-Z19 CO2 (UART 9600). Dùng Serial1 remap sang chân tự do vì Serial2 đã
// dành cho PMS. MHZ19_TX_PIN nối với RX của cảm biến, MHZ19_RX_PIN nối với TX.
#define MHZ19_RX_PIN 26
#define MHZ19_TX_PIN 25
#endif

DHT dht(DHTPIN, DHTTYPE);
#if ENABLE_MHZ19
MHZ19 mhz19;
#endif
WiFiClientSecure wifiClient;
PubSubClient     mqttClient(wifiClient);

unsigned long lastMqttReconnectAttempt = 0;
unsigned long lastWiFiReconnectAttempt = 0;
bool          otaInProgress            = false;

// Giá trị mới nhất của từng cảm biến + mốc thời gian đọc được (millis)
float         lastTemp                 = NAN;
float         lastHum                  = NAN;
float         lastHeatIdx              = NAN;
unsigned long lastDhtOkAt              = 0;
bool          dhtValid                 = false;

uint16_t      lastPm1                  = 0;
uint16_t      lastPm25                 = 0;
uint16_t      lastPm10                 = 0;
unsigned long lastPmsOkAt              = 0;
bool          pmsValid                 = false;

int           lastCo2                  = 0;
unsigned long lastCo2OkAt              = 0;
bool          co2Valid                 = false;

unsigned long lastDhtRead              = 0;
unsigned long lastCo2Read              = 0;
unsigned long lastPmsRequest           = 0;
unsigned long lastPublish              = 0;
unsigned long pmsReadyAt               = 0;
unsigned long dhtErrors                = 0;
unsigned long pmsFramesOk              = 0;

// ===========================================
// OTA SETUP
// ===========================================
void setupOTA()
{
  ArduinoOTA.setHostname(MQTT_CLIENT_ID);
  // ArduinoOTA.setPassword("ota_password");  // bỏ comment nếu muốn bảo vệ

  ArduinoOTA.onStart([]() {
    otaInProgress = true;
    pms.sleep();  // tắt PMS để tránh xung đột serial
    String type = (ArduinoOTA.getCommand() == U_FLASH) ? "firmware" : "filesystem";
    Serial.println("[OTA] Bắt đầu update: " + type);
  });

  ArduinoOTA.onEnd([]() {
    otaInProgress = false;
    Serial.println("\n[OTA] Hoàn tất! Đang khởi động lại...");
  });

  ArduinoOTA.onProgress([](unsigned int progress, unsigned int total) {
    Serial.printf("[OTA] %u%%\r", (progress * 100) / total);
  });

  ArduinoOTA.onError([](ota_error_t error) {
    otaInProgress = false;
    Serial.printf("[OTA] Lỗi [%u]: ", error);
    if      (error == OTA_AUTH_ERROR)    Serial.println("Auth Failed");
    else if (error == OTA_BEGIN_ERROR)   Serial.println("Begin Failed");
    else if (error == OTA_CONNECT_ERROR) Serial.println("Connect Failed");
    else if (error == OTA_RECEIVE_ERROR) Serial.println("Receive Failed");
    else if (error == OTA_END_ERROR)     Serial.println("End Failed");
  });

  ArduinoOTA.begin();
  Serial.printf("[OTA] Sẵn sàng | hostname: %s | IP: %s\n",
                MQTT_CLIENT_ID, WiFi.localIP().toString().c_str());
}

// ===========================================
void setup()
{
  Serial.begin(115200);
  mqttClient.setBufferSize(512);
  Serial2.begin(9600, SERIAL_8N1, PMS_RX_PIN, PMS_TX_PIN);
  dht.begin();
#if ENABLE_MHZ19
  Serial1.begin(9600, SERIAL_8N1, MHZ19_RX_PIN, MHZ19_TX_PIN);
  mhz19.begin(Serial1);
  mhz19.autoCalibration(false);  // tắt ABC để đo trong nhà không bị trôi baseline
#endif

  MQTT_TOPIC_ALL_DATA = String("sensors/") + MQTT_CLIENT_ID + "/all";

  Serial.println("=== ESP32 Multi-Sensor MQTT Station ===");
  Serial.printf("Device   : %s\n", MQTT_CLIENT_ID);
  Serial.printf("Location : %s\n", LOCATION);
  Serial.printf("Interval : %lu ms\n", MEASUREMENT_INTERVAL);
  Serial.println("========================================");

  delay(1000);
  pms.passiveMode();                 // sensor chỉ trả frame khi được request
  pmsReadyAt = millis() + PMS_WARMUP; // chờ quạt ổn định rồi mới request

  connectToWiFi();
  setupOTA();

  wifiClient.setInsecure();
  mqttClient.setServer(MQTT_BROKER, MQTT_PORT);

  Serial.println("Hệ thống sẵn sàng!");
}

// ===========================================
void loop()
{
  ArduinoOTA.handle();         // luôn đứng đầu loop
  if (otaInProgress) return;   // nhường toàn bộ CPU cho OTA

  if (WiFi.status() != WL_CONNECTED) {
    if (millis() - lastWiFiReconnectAttempt > WIFI_RETRY_INTERVAL) {
      lastWiFiReconnectAttempt = millis();
      Serial.println("WiFi mất kết nối, đang thử lại...");
      connectToWiFi();
      setupOTA();  // đăng ký lại OTA sau khi kết nối WiFi mới
    }
  }

  if (!mqttClient.connected()) {
    if (millis() - lastMqttReconnectAttempt > MQTT_RECONNECT_INTERVAL) {
      lastMqttReconnectAttempt = millis();
      connectToMQTT();
    }
  } else {
    mqttClient.loop();
  }

  // Mỗi cảm biến tự chạy theo nhịp riêng, không block loop
  servicePms();
  serviceDht();
  serviceCo2();

  if (millis() - lastPublish >= MEASUREMENT_INTERVAL) {
    lastPublish = millis();
    publishSnapshot();
  }

  delay(10);  // loop phải quay nhanh để bắt kịp frame PMS và MQTT
}

// ===========================================
// In lý do WiFi thất bại kèm kết quả scan để biết AP có nhìn thấy không
const char* wifiStatusText(wl_status_t st)
{
  switch (st) {
    case WL_IDLE_STATUS:      return "WL_IDLE_STATUS (chưa bắt đầu kết nối)";
    case WL_NO_SSID_AVAIL:    return "WL_NO_SSID_AVAIL (không thấy SSID - sai tên, AP tắt, hoặc AP chỉ 5GHz)";
    case WL_SCAN_COMPLETED:   return "WL_SCAN_COMPLETED";
    case WL_CONNECTED:        return "WL_CONNECTED";
    case WL_CONNECT_FAILED:   return "WL_CONNECT_FAILED (bắt tay thất bại - thường do sai mật khẩu)";
    case WL_CONNECTION_LOST:  return "WL_CONNECTION_LOST";
    case WL_DISCONNECTED:     return "WL_DISCONNECTED (đang thử lại / sai mật khẩu / WPA3-only)";
    default:                  return "UNKNOWN";
  }
}

void printWifiScanDiagnostics()
{
  Serial.println("[WiFi] Đang scan các AP xung quanh...");
  int n = WiFi.scanNetworks();
  if (n <= 0) {
    Serial.println("[WiFi] Scan không thấy AP nào - kiểm tra ăng-ten / board / nguồn");
    return;
  }

  Serial.printf("[WiFi] Thấy %d AP:\n", n);
  bool found = false;
  for (int i = 0; i < n; i++) {
    String ssid = WiFi.SSID(i);
    bool hit = ssid.equals(WIFI_SSID);
    Serial.printf("  %s%2d) %-32s ch=%2d RSSI=%4d auth=%d %s\n",
                  hit ? "->" : "  ", i + 1, ssid.c_str(), WiFi.channel(i),
                  WiFi.RSSI(i), (int)WiFi.encryptionType(i),
                  hit ? "<== SSID trong config" : "");
    if (hit) {
      found = true;
      if (WiFi.channel(i) > 14) {
        Serial.println("[WiFi] SSID này nằm trên kênh 5GHz - ESP32 chỉ chạy 2.4GHz, phải bật băng 2.4GHz trên router/điện thoại");
      }
    }
  }

  if (!found) {
    Serial.println("[WiFi] KHÔNG thấy SSID trong config - nhiều khả năng: sai tên (phân biệt hoa/thường), AP chỉ phát 5GHz, hoặc AP để SSID ẩn/khoảng cách quá xa");
  }
  WiFi.scanDelete();
}

// ===========================================
void connectToWiFi()
{
  Serial.printf("Kết nối WiFi: %s\n", WIFI_SSID);
  WiFi.mode(WIFI_STA);
  WiFi.begin(WIFI_SSID, WIFI_PASSWORD);

  unsigned long t = millis();
  while (WiFi.status() != WL_CONNECTED && millis() - t < WIFI_TIMEOUT) {
    delay(500); Serial.print(".");
  }
  Serial.println();

  if (WiFi.status() == WL_CONNECTED) {
    Serial.printf("WiFi OK | IP: %s | RSSI: %d dBm\n",
                  WiFi.localIP().toString().c_str(), WiFi.RSSI());
  } else {
    Serial.printf("Kết nối WiFi thất bại! status=%d -> %s\n",
                  (int)WiFi.status(), wifiStatusText(WiFi.status()));
    printWifiScanDiagnostics();
  }
}

// ===========================================
void connectToMQTT()
{
  Serial.printf("Kết nối MQTT: %s:%d\n", MQTT_BROKER, MQTT_PORT);
  mqttClient.setKeepAlive(60);

  bool ok = (strlen(MQTT_USERNAME) == 0)
    ? mqttClient.connect(MQTT_CLIENT_ID)
    : mqttClient.connect(MQTT_CLIENT_ID, MQTT_USERNAME, MQTT_PASSWORD);

  if (ok) {
    Serial.println("MQTT OK!");
    mqttClient.publish(MQTT_TOPIC_STATUS, "online", true);
  } else {
    Serial.printf("MQTT thất bại, rc=%d\n", mqttClient.state());
  }
}

// ===========================================
// Publish ảnh chụp giá trị mới nhất của tất cả cảm biến
void publishSnapshot()
{
  if (!mqttClient.connected()) {
    connectToMQTT();
    if (!mqttClient.connected()) return;
  }
  sendDataToMQTT(dhtValid, lastTemp, lastHum, lastHeatIdx,
                 pmsValid, lastPm1, lastPm25, lastPm10,
                 co2Valid, lastCo2);
}

// ===========================================
// DHT22: đọc tối đa mỗi 2.5s, giữa hai lần đọc dùng lại giá trị cũ
void serviceDht()
{
  if (millis() - lastDhtRead < DHT_INTERVAL) return;
  lastDhtRead = millis();

  float hum = dht.readHumidity();
  float temp = dht.readTemperature();
  if (isnan(hum) || isnan(temp)) {
    dhtErrors++;
    if (dhtErrors % 10 == 1) Serial.printf("Lỗi đọc DHT (tổng %lu lần), giữ giá trị cũ\n", dhtErrors);
    return;
  }

  lastTemp    = temp;
  lastHum     = hum;
  lastHeatIdx = dht.computeHeatIndex(temp, hum, false);
  lastDhtOkAt = millis();
  dhtValid    = true;
  evaluateComfort(temp, hum);
}

// ===========================================
// PMS: passive mode, request mỗi giây, đọc frame kiểu non-blocking
void servicePms()
{
  if (millis() < pmsReadyAt) return;   // còn trong thời gian quạt khởi động

  // Đọc hết byte đang có trong buffer; mỗi lần read() xử lý 1 byte
  while (Serial2.available()) {
    if (pms.read(data)) {
      lastPm1     = data.PM_AE_UG_1_0;
      lastPm25    = data.PM_AE_UG_2_5;
      lastPm10    = data.PM_AE_UG_10_0;
      lastPmsOkAt = millis();
      pmsValid    = true;
      pmsFramesOk++;
      evaluateAirQuality(lastPm25);
      break;
    }
  }

  if (millis() - lastPmsRequest >= PMS_REQUEST_INTERVAL) {
    lastPmsRequest = millis();
    pms.requestRead();
  }
}

// ===========================================
// MH-Z19: đọc tối đa mỗi 5s (getCO2 block tới ~500ms nên không đọc dày hơn),
// giữa hai lần đọc dùng lại giá trị cũ
void serviceCo2()
{
#if !ENABLE_MHZ19
  return;   // không gắn MH-Z19
#else
  if (millis() - lastCo2Read < CO2_INTERVAL) return;
  lastCo2Read = millis();

  int co2 = mhz19.getCO2();
  if (co2 <= 0) {
    if (co2Valid) return;             // đã có số cũ thì giữ, không làm mất dữ liệu
    Serial.println("Không đọc được CO2 (MH-Z19 đang warm-up hoặc chưa nối dây).");
    return;
  }

  lastCo2     = co2;
  lastCo2OkAt = millis();
  co2Valid    = true;
  evaluateCO2(co2);
#endif
}

// ===========================================
void sendDataToMQTT(bool dhtOk, float temp, float hum, float heatIdx,
                    bool pmsOk, uint16_t pm1, uint16_t pm25, uint16_t pm10,
                    bool co2Ok, int co2)
{
  // Ở nhịp 1 giây, chỉ publish topic riêng khi giá trị đổi để khỏi bắn
  // 8 message lặp lại mỗi giây lên broker.
  static bool     firstRun      = true;
  static float    prevTemp = 0, prevHum = 0, prevHeat = 0;
  static uint16_t prevPm1 = 0, prevPm25 = 0, prevPm10 = 0;
  static int      prevCo2 = 0;

  if (dhtOk && (firstRun || temp != prevTemp || hum != prevHum || heatIdx != prevHeat)) {
    mqttClient.publish(MQTT_TOPIC_TEMPERATURE, String(temp, 2).c_str());
    mqttClient.publish(MQTT_TOPIC_HUMIDITY,    String(hum,  2).c_str());
    mqttClient.publish(MQTT_TOPIC_HEAT_INDEX,  String(heatIdx, 2).c_str());
    prevTemp = temp; prevHum = hum; prevHeat = heatIdx;
  }
  if (pmsOk && (firstRun || pm1 != prevPm1 || pm25 != prevPm25 || pm10 != prevPm10)) {
    mqttClient.publish(MQTT_TOPIC_PM1,  String(pm1).c_str());
    mqttClient.publish(MQTT_TOPIC_PM25, String(pm25).c_str());
    mqttClient.publish(MQTT_TOPIC_PM10, String(pm10).c_str());
    prevPm1 = pm1; prevPm25 = pm25; prevPm10 = pm10;
  }
  if (co2Ok && (firstRun || co2 != prevCo2)) {
    mqttClient.publish(MQTT_TOPIC_CO2, String(co2).c_str());
    prevCo2 = co2;
  }
  firstRun = false;

  StaticJsonDocument<640> doc;
  JsonObject root = doc.to<JsonObject>();
  root["timestamp"] = millis();
  root["device_id"] = MQTT_CLIENT_ID;
  root["location"]  = LOCATION;

  if (dhtOk) {
    JsonObject c = root.createNestedObject("climate");
    c["temperature"] = round(temp * 100) / 100.0;
    c["humidity"]    = round(hum  * 100) / 100.0;
    c["heat_index"]  = round(heatIdx * 100) / 100.0;
    c["comfort"]     = getComfortStatus(temp, hum);
    c["age_s"]       = (millis() - lastDhtOkAt) / 1000;   // số cũ hay mới
  }
  if (pmsOk || co2Ok) {
    JsonObject a = root.createNestedObject("air_quality");
    if (pmsOk) {
      a["pm1"]        = pm1;
      a["pm25"]       = pm25;
      a["pm10"]       = pm10;
      a["aqi_status"] = getAQIStatus(pm25);
      a["pm_age_s"]   = (millis() - lastPmsOkAt) / 1000;
    }
    if (co2Ok) {
      a["co2"]        = co2;
      a["co2_status"] = getCO2Status(co2);
      a["co2_age_s"]  = (millis() - lastCo2OkAt) / 1000;
    }
  }

  String json;
  serializeJson(doc, json);
  mqttClient.publish(MQTT_TOPIC_ALL_DATA.c_str(), json.c_str());
  Serial.println("JSON: " + json);
}

// ===========================================
String getComfortStatus(float t, float h)
{
  bool tOk = (t >= 20.0 && t <= 26.0);
  bool hOk = (h >= 40.0 && h <= 60.0);
  if (tOk && hOk) return "comfortable";
  if (tOk || hOk) return "moderate";
  return "uncomfortable";
}

String getAQIStatus(uint16_t pm25)
{
  if (pm25 <= 12)  return "good";
  if (pm25 <= 35)  return "moderate";
  if (pm25 <= 55)  return "unhealthy_sensitive";
  if (pm25 <= 150) return "unhealthy";
  if (pm25 <= 250) return "very_unhealthy";
  return "hazardous";
}

String getCO2Status(int co2)
{
  if (co2 <= 600)  return "excellent";
  if (co2 <= 1000) return "good";
  if (co2 <= 1500) return "moderate";
  if (co2 <= 2000) return "high";
  return "hazardous";
}

void evaluateCO2(int co2)
{
  String s =
    co2 <= 600  ? "Tuyệt vời" :
    co2 <= 1000 ? "Tốt" :
    co2 <= 1500 ? "Trung bình" :
    co2 <= 2000 ? "Cao" : "Rất cao";
  static String last;
  if (s == last) return;   // chỉ in khi mức thay đổi
  last = s;
  Serial.printf("CO2 mức: %s\n", s.c_str());
}

void evaluateAirQuality(uint16_t pm25)
{
  String s =
    pm25 <= 12  ? "Tốt" :
    pm25 <= 35  ? "Trung bình" :
    pm25 <= 55  ? "Không tốt (nhạy cảm)" :
    pm25 <= 150 ? "Không tốt" :
    pm25 <= 250 ? "Rất không tốt" : "Nguy hiểm";
  static String last;
  if (s == last) return;
  last = s;
  Serial.printf("AQI: %s\n", s.c_str());
}

void evaluateComfort(float t, float h)
{
  bool tOk = (t >= 20.0 && t <= 26.0);
  bool hOk = (h >= 40.0 && h <= 60.0);
  String s = (tOk && hOk) ? "Thoải mái"
             : (tOk || hOk) ? "Tương đối thoải mái"
             :                 "Không thoải mái";
  static String last;
  if (s == last) return;
  last = s;
  Serial.printf("Comfort: %s\n", s.c_str());
}
