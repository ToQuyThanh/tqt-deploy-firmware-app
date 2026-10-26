<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { listen } from "@tauri-apps/api/event";
  import { onMount } from "svelte";

  type Port = { name: string; description: string; usb: boolean };
  type Doctor = {
    arduino_cli: string | null;
    esp32_core: boolean;
    libraries: boolean;
    ports: Port[];
    note: string;
  };
  type Config = {
    wifi: { ssid: string; password: string };
    mqtt: {
      broker: string;
      port: number;
      client_id: string;
      username: string;
      password: string;
    };
    sensor: { location: string; measurement_interval: number };
  };

  let doctor = $state<Doctor | null>(null);
  let config = $state<Config>({
    wifi: { ssid: "", password: "" },
    mqtt: { broker: "", port: 8883, client_id: "air_quality_sensor_001", username: "", password: "" },
    sensor: { location: "Ha Noi", measurement_interval: 1000 },
  });
  let port = $state("");
  let host = $state("");
  let busy = $state(false);
  let monitoring = $state(false);
  let error = $state("");
  let lines = $state<string[]>([]);

  function push(line: string) {
    lines = [...lines, line].slice(-400);
  }

  async function refresh() {
    error = "";
    doctor = await invoke<Doctor>("doctor");
    if (!port && doctor.ports[0]) {
      port = doctor.ports[0].name;
    }
  }

  async function run(name: string, args: Record<string, unknown>) {
    error = "";
    busy = true;
    try {
      await invoke(name, args);
      return true;
    } catch (err) {
      const message = typeof err === "string" ? err : "Lệnh thất bại";
      error = message;
      push(message);
      return false;
    } finally {
      busy = false;
    }
  }

  onMount(() => {
    const unlisten = listen<string>("log", (event) => push(event.payload));
    void (async () => {
      config = await invoke<Config>("load_config");
      await refresh();
      await run("setup", {});
      await refresh();
    })();
    return () => {
      void unlisten.then((stop) => stop());
    };
  });
</script>

<main>
  <aside>
    <h1>Nạp firmware</h1>
    <p class="note">{doctor?.note ?? "Đang kiểm tra máy..."}</p>
    <h2>Máy</h2>
    <p>arduino-cli: {doctor?.arduino_cli ?? "không thấy"}</p>
    <p>ESP32 core: {doctor?.esp32_core ? "có" : "chưa cài"}</p>
    <p>Thư viện: {doctor?.libraries ? "có" : "chưa cài"}</p>
    <button type="button" class="ghost" disabled={busy} onclick={() => void refresh()}>Kiểm tra lại</button>
    <button type="button" disabled={busy} onclick={() => void run("setup", {})}>Cài lại công cụ</button>
    <h2>Cổng USB</h2>
    {#if doctor && doctor.ports.length === 0}
      <p class="note">Không thấy cổng. Cắm cáp dữ liệu rồi kiểm tra lại.</p>
    {/if}
    {#each doctor?.ports ?? [] as item}
      <button type="button" class="port" class:on={port === item.name} onclick={() => (port = item.name)}>
        {item.name}
        <span class="note">{item.description}</span>
      </button>
    {/each}
  </aside>
  <section>
    <form>
      <label>WiFi SSID<input bind:value={config.wifi.ssid} /></label>
      <label>WiFi password<input type="password" bind:value={config.wifi.password} /></label>
      <label>MQTT broker<input bind:value={config.mqtt.broker} /></label>
      <label>MQTT port<input type="number" bind:value={config.mqtt.port} /></label>
      <label>MQTT client id<input bind:value={config.mqtt.client_id} /></label>
      <label>MQTT username<input bind:value={config.mqtt.username} /></label>
      <label>MQTT password<input type="password" bind:value={config.mqtt.password} /></label>
      <label>Vị trí<input bind:value={config.sensor.location} /></label>
      <label>
        Nhịp publish (ms)
        <input type="number" bind:value={config.sensor.measurement_interval} />
      </label>
      <p class="note">Nhịp này chỉ là lúc publish. DHT22, PMS và MH-Z19 vẫn đọc theo nhịp riêng của cảm biến.</p>
      <label>IP cho OTA<input bind:value={host} placeholder="192.168.0.20" /></label>
      <div class="actions">
        <button type="button" class="ghost" disabled={busy} onclick={() => void run("save_config", { config })}>Lưu cấu hình</button>
        <button type="button" disabled={busy || !port} onclick={() => void run("flash", { port, config })}>Nạp USB</button>
        <button type="button" disabled={busy || !host} onclick={() => void run("ota", { host, config })}>Nạp OTA</button>
        <button type="button" class="ghost" disabled={busy || !port || monitoring} onclick={() => void run("monitor_start", { port }).then((ok) => (monitoring = ok))}>
          Xem serial
        </button>
        <button type="button" class="ghost" disabled={!monitoring} onclick={() => { monitoring = false; void invoke("monitor_stop"); }}>
          Ngắt monitor
        </button>
      </div>
      {#if error}<p class="error">{error}</p>{/if}
      <div class="log">{lines.join("\n")}</div>
    </form>
  </section>
</main>
