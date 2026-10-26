# Nạp firmware

App desktop để vá `config` vào firmware ESP32, compile bằng `arduino-cli`, rồi nạp qua USB hoặc OTA. Có bản Linux (AppImage) và Windows (file exe trong zip).

Lần mở đầu, app tự tải `arduino-cli` 1.5.1 vào thư mục dữ liệu, rồi cài ESP32 core và thư viện của sketch. Không kèm sẵn trong file cài. Không tự cài driver USB. Không tự thêm user vào nhóm `uucp`.

Cấu hình WiFi và MQTT nằm trong thư mục dữ liệu của app, không commit vào repo. Sketch đã vá cũng nằm ở đó và có mật khẩu.

Nhịp `measurement_interval` chỉ là nhịp publish. Cảm biến vẫn đọc theo nhịp riêng.

## Bản cài

CI chỉ chạy khi đẩy tag `v*` hoặc bấm tay. Tag thì gắn AppImage và zip Windows vào GitHub Release. Bấm tay thì chỉ build để kiểm tra, không upload. Không dùng workflow artifact.

## Linux

Cổng thường là `/dev/ttyUSB0`. User phải nằm trong nhóm `uucp` thì mới mở được cổng. Thiếu quyền thì nạp thất bại vì quyền, không phải vì sketch.
