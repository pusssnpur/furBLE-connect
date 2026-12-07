use crate::dlc::adler32;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tauri_plugin_blec::models::{BleDevice, ScanFilter, WriteType};
use tauri_plugin_blec::{get_handler, OnDisconnectHandler};
use std::sync::OnceLock;
use tokio::sync::{mpsc, Mutex, Notify};
use uuid::Uuid;

pub const FLUFF_SERVICE: Uuid = Uuid::from_u128(0xdab91435_b5a1_e29c_b041_bcd562613bde);
pub const GENERAL_PLUS_LISTEN: Uuid = Uuid::from_u128(0xdab91382_b5a1_e29c_b041_bcd562613bde);
pub const GENERAL_PLUS_WRITE: Uuid = Uuid::from_u128(0xdab91383_b5a1_e29c_b041_bcd562613bde);
pub const NORDIC_LISTEN: Uuid = Uuid::from_u128(0xdab90756_b5a1_e29c_b041_bcd562613bde);
pub const NORDIC_WRITE: Uuid = Uuid::from_u128(0xdab90757_b5a1_e29c_b041_bcd562613bde);
pub const FILE_WRITE: Uuid = Uuid::from_u128(0xdab90758_b5a1_e29c_b041_bcd562613bde);

const SLOT_FILLED: u8 = 2;
const SLOT_ACTIVE: u8 = 3;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FurbyDevice {
    pub name: String,
    pub address: String,
    pub rssi: Option<i16>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RgbStop {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DlcUploadProgress {
    pub sent_bytes: usize,
    pub total_bytes: usize,
    pub percent: f32,
    pub phase: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DlcUploadResult {
    pub slot: u8,
    pub checksum_hex: String,
    pub total_bytes: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DlcSlotInfo {
    pub slot: u8,
    pub status: String,
    pub name: String,
    pub length: u32,
    pub checksum_hex: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FurbySensorState {
    pub antenna: String,
    pub orientation: String,
    pub tickle_head_back: bool,
    pub tickle_tummy: bool,
    pub tickle_right_side: bool,
    pub tickle_left_side: bool,
    pub pull_tail: bool,
    pub push_tongue: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FurbySystemInfo {
    pub firmware_version: u8,
    pub language_code: u8,
}

struct BleRuntime {
    is_transferring: AtomicBool,
    last_cmd_ms: AtomicU64,
    rx_packets: AtomicU8,
    file_mode_tx: Mutex<Option<mpsc::UnboundedSender<u8>>>,
    gp_waiter_tx: Mutex<Option<(Vec<u8>, tokio::sync::oneshot::Sender<Vec<u8>>)>>,
    sequencer_stop: Arc<Notify>,
    sequencer_running: AtomicBool,
    keepalive_stop: Arc<Notify>,
}

static RUNTIME: OnceLock<BleRuntime> = OnceLock::new();

fn rt() -> &'static BleRuntime {
    RUNTIME.get_or_init(|| BleRuntime {
        is_transferring: AtomicBool::new(false),
        last_cmd_ms: AtomicU64::new(0),
        rx_packets: AtomicU8::new(0),
        file_mode_tx: Mutex::new(None),
        gp_waiter_tx: Mutex::new(None),
        sequencer_stop: Arc::new(Notify::new()),
        sequencer_running: AtomicBool::new(false),
        keepalive_stop: Arc::new(Notify::new()),
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

async fn send_gp(data: &[u8]) -> Result<(), String> {
    let handler = get_handler().map_err(|e| format!("BLE handler unavailable: {e}"))?;
    rt().last_cmd_ms.store(now_ms(), Ordering::Relaxed);
    handler
        .send_data(
            GENERAL_PLUS_WRITE,
            Some(FLUFF_SERVICE),
            data,
            WriteType::WithResponse,
        )
        .await
        .map_err(|e| format!("GeneralPlusWrite failed: {e}"))
}

async fn send_gp_expect(data: &[u8], prefix: Vec<u8>) -> Result<Vec<u8>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    {
        let mut guard = rt().gp_waiter_tx.lock().await;
        *guard = Some((prefix, tx));
    }
    send_gp(data).await?;
    tokio::time::timeout(Duration::from_secs(6), rx)
        .await
        .map_err(|_| "Timed out waiting for GeneralPlus response".to_string())?
        .map_err(|_| "GeneralPlus response channel closed".to_string())
}

#[tauri::command]
pub async fn scan_furbies(timeout_ms: Option<u64>) -> Result<Vec<FurbyDevice>, String> {
    let handler = get_handler().map_err(|e| format!("BLE handler unavailable: {e}"))?;
    let (tx, mut rx) = mpsc::channel::<Vec<BleDevice>>(8);
    let timeout = timeout_ms.unwrap_or(4000);

    handler
        .discover(Some(tx), timeout, ScanFilter::None, false)
        .await
        .map_err(|e| format!("BLE scan failed: {e}"))?;

    let mut latest: Vec<BleDevice> = Vec::new();
    while let Some(batch) = rx.recv().await {
        latest = batch;
    }

    let mut devices: Vec<FurbyDevice> = latest
        .into_iter()
        .map(|d| FurbyDevice {
            name: d.name,
            address: d.address,
            rssi: d.rssi,
        })
        .collect();

    // Sort Furby devices to the top
    devices.sort_by_key(|d| !d.name.to_lowercase().contains("furby"));
    Ok(devices)
}

#[tauri::command]
pub async fn connect_furby(app: AppHandle, address: String) -> Result<(), String> {
    let handler = get_handler().map_err(|e| format!("BLE handler unavailable: {e}"))?;
    let app_disc = app.clone();
    handler
        .connect(
            &address,
            OnDisconnectHandler::Sync(Box::new(move || {
                rt().keepalive_stop.notify_waiters();
                rt().sequencer_stop.notify_waiters();
                rt().sequencer_running.store(false, Ordering::Relaxed);
                let _ = app_disc.emit("furby-disconnected", ());
            })),
            false,
        )
        .await
        .map_err(|e| format!("Failed to connect to Furby: {e}"))?;

    let app_gp = app.clone();
    handler
        .subscribe(GENERAL_PLUS_LISTEN, Some(FLUFF_SERVICE), move |data: Vec<u8>| {
            if data.is_empty() {
                return;
            }
            if data[0] == 0x24 && data.len() >= 2 {
                let mode = data[1];
                if let Ok(guard) = rt().file_mode_tx.try_lock() {
                    if let Some(tx) = guard.as_ref() {
                        let _ = tx.send(mode);
                    }
                }
            }
            if let Ok(mut guard) = rt().gp_waiter_tx.try_lock() {
                if let Some((prefix, _)) = guard.as_ref() {
                    if data.starts_with(prefix) {
                        if let Some((_, tx)) = guard.take() {
                            let _ = tx.send(data.clone());
                        }
                    }
                }
            }
            if data[0] == 0x21 {
                let _ = app_gp.emit("furby-sensor", &data);
                if let Some(decoded) = decode_sensor_packet(&data) {
                    let _ = app_gp.emit("furby-sensor-decoded", decoded);
                }
            } else if data[0] != 0x22 {
                let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
                let _ = app_gp.emit("furby-log", format!("GP <- {hex}"));
            }
        })
        .await
        .map_err(|e| format!("Failed to subscribe GeneralPlusListen: {e}"))?;

    let app_nordic = app.clone();
    handler
        .subscribe(NORDIC_LISTEN, Some(FLUFF_SERVICE), move |data: Vec<u8>| {
            if data.len() >= 2 && data[0] == 0x09 {
                rt().rx_packets.store(data[1], Ordering::Relaxed);
            } else if !data.is_empty() && data[0] == 0x0a {
                let _ = app_nordic.emit("furby-log", "Nordic packet overload");
            }
        })
        .await
        .map_err(|e| format!("Failed to subscribe NordicListen: {e}"))?;

    // Start keepalive task (0x20, 0x06 every 3s when idle)
    let stop = rt().keepalive_stop.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = stop.notified() => break,
                _ = interval.tick() => {
                    let h = match get_handler() {
                        Ok(h) if h.is_connected() => h,
                        _ => break,
                    };
                    if rt().is_transferring.load(Ordering::Relaxed) {
                        continue;
                    }
                    if now_ms().saturating_sub(rt().last_cmd_ms.load(Ordering::Relaxed)) > 3000 {
                        let _ = h.send_data(
                            GENERAL_PLUS_WRITE,
                            Some(FLUFF_SERVICE),
                            &[0x20, 0x06],
                            WriteType::WithResponse,
                        ).await;
                        rt().last_cmd_ms.store(now_ms(), Ordering::Relaxed);
                    }
                }
            }
        }
    });

    Ok(())
}

#[tauri::command]
pub async fn disconnect_furby() -> Result<(), String> {
    rt().keepalive_stop.notify_waiters();
    rt().sequencer_stop.notify_waiters();
    rt().sequencer_running.store(false, Ordering::Relaxed);
    let handler = get_handler().map_err(|e| format!("BLE handler unavailable: {e}"))?;
    handler
        .disconnect()
        .await
        .map_err(|e| format!("Disconnect failed: {e}"))
}

#[tauri::command]
pub async fn set_antenna_color(r: u8, g: u8, b: u8) -> Result<(), String> {
    send_gp(&[0x14, r, g, b]).await
}

#[tauri::command]
pub async fn stop_antenna_sequence() -> Result<(), String> {
    rt().sequencer_stop.notify_waiters();
    rt().sequencer_running.store(false, Ordering::Relaxed);
    Ok(())
}

#[tauri::command]
pub async fn start_antenna_sequence(stops: Vec<RgbStop>, step_ms: u64) -> Result<(), String> {
    if stops.len() < 2 {
        return Err("Provide at least 2 color stops for a gradient loop".to_string());
    }
    rt().sequencer_stop.notify_waiters();
    tokio::time::sleep(Duration::from_millis(25)).await;
    rt().sequencer_running.store(true, Ordering::Relaxed);

    let stop = rt().sequencer_stop.clone();
    let tick_ms = step_ms.clamp(25, 500);

    tokio::spawn(async move {
        let mut idx = 0usize;
        'outer: loop {
            let from = &stops[idx % stops.len()];
            let to = &stops[(idx + 1) % stops.len()];
            let steps = (from.duration_ms.max(tick_ms) / tick_ms).max(1);

            for step in 0..=steps {
                let t = step as f32 / steps as f32;
                let r = (from.r as f32 + (to.r as f32 - from.r as f32) * t).round() as u8;
                let g = (from.g as f32 + (to.g as f32 - from.g as f32) * t).round() as u8;
                let b = (from.b as f32 + (to.b as f32 - from.b as f32) * t).round() as u8;

                if !rt().is_transferring.load(Ordering::Relaxed) {
                    if send_gp(&[0x14, r, g, b]).await.is_err() {
                        break 'outer;
                    }
                }

                tokio::select! {
                    _ = stop.notified() => break 'outer,
                    _ = tokio::time::sleep(Duration::from_millis(tick_ms)) => {}
                }
            }
            idx += 1;
        }
        rt().sequencer_running.store(false, Ordering::Relaxed);
    });

    Ok(())
}

#[tauri::command]
pub async fn trigger_action(
    input: u8,
    index: Option<u8>,
    subindex: Option<u8>,
    specific: Option<u8>,
) -> Result<(), String> {
    let payload: Vec<u8> = match (index, subindex, specific) {
        (None, _, _) => vec![0x10, 0, input],
        (Some(i), None, _) => vec![0x11, 0, input, i],
        (Some(i), Some(s), None) => vec![0x12, 0, input, i, s],
        (Some(i), Some(s), Some(sp)) => vec![0x13, 0, input, i, s, sp],
    };
    send_gp(&payload).await
}

#[tauri::command]
pub async fn set_eyes_enabled(enabled: bool) -> Result<(), String> {
    send_gp(&[0xcd, if enabled { 1 } else { 0 }]).await
}

fn decode_sensor_packet(buf: &[u8]) -> Option<FurbySensorState> {
    if buf.len() < 5 {
        return None;
    }
    let mut antenna = String::from("center");
    if (buf[1] & 2) != 0 {
        antenna = "left".to_string();
    }
    if (buf[1] & 1) != 0 {
        antenna = "right".to_string();
    }
    if buf[2] == 0xc0 {
        antenna = "down".to_string();
    } else if (buf[2] & 0x40) != 0 {
        antenna = "forward".to_string();
    } else if (buf[2] & 0x80) != 0 {
        antenna = "back".to_string();
    }

    let orientation = if (buf[4] & 1) != 0 {
        "upright"
    } else if (buf[4] & 2) != 0 {
        "upside-down"
    } else if (buf[4] & 4) != 0 {
        "lying right"
    } else if (buf[4] & 8) != 0 {
        "lying left"
    } else if (buf[4] & 0x20) != 0 {
        "leaning back"
    } else if (buf[4] & 0x40) != 0 {
        "tilted right"
    } else if (buf[4] & 0x80) != 0 {
        "tilted left"
    } else {
        "neutral"
    }
    .to_string();

    Some(FurbySensorState {
        antenna,
        orientation,
        tickle_head_back: (buf[2] & 1) != 0,
        tickle_tummy: (buf[2] & 2) != 0,
        tickle_right_side: (buf[2] & 4) != 0,
        tickle_left_side: (buf[2] & 8) != 0,
        pull_tail: (buf[2] & 0x10) != 0,
        push_tongue: (buf[2] & 0x20) != 0,
    })
}

#[tauri::command]
pub async fn set_mood_vectors(
    wellness: u8,
    fullness: u8,
    displeasedness: u8,
    tiredness: u8,
    excitedness: u8,
) -> Result<(), String> {
    // Bluefluff 0x24 Moodmeter: [0x24, action(1=set), type(0=Excited,1=Displeased,2=Tired,3=Full,4=Wellness), value]
    let vectors = [
        (0x00u8, excitedness.min(100)),
        (0x01u8, displeasedness.min(100)),
        (0x02u8, tiredness.min(100)),
        (0x03u8, fullness.min(100)),
        (0x04u8, wellness.min(100)),
    ];
    for (id, val) in vectors {
        send_gp(&[0x24, 0x01, id, val]).await?;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

#[tauri::command]
pub async fn get_furby_system_info() -> Result<FurbySystemInfo, String> {
    let fw = send_gp_expect(&[0xfe], vec![0xfe]).await?;
    let firmware_version = fw.get(1).copied().unwrap_or(0);
    let lang = send_gp_expect(&[0x20, 0x0f], vec![0x25]).await?;
    let language_code = lang.get(1).copied().unwrap_or(0);
    Ok(FurbySystemInfo {
        firmware_version,
        language_code,
    })
}

#[tauri::command]
pub async fn cycle_lcd_debug() -> Result<(), String> {
    send_gp(&[0xdb]).await
}

#[tauri::command]
pub async fn set_sensor_stream(enabled: bool) -> Result<(), String> {
    send_gp(&[0x20, if enabled { 0x0d } else { 0x0e }]).await
}

#[tauri::command]
pub async fn set_furby_name(name_id: u8) -> Result<(), String> {
    send_gp(&[0x21, name_id.min(128)]).await
}

#[tauri::command]
pub async fn list_dlc_slots() -> Result<Vec<DlcSlotInfo>, String> {
    let info = send_gp_expect(&[0x72], vec![0x72]).await?;
    if info.len() < 9 {
        return Err("Invalid 0x72 DLC info response".to_string());
    }
    let filled_mask = ((info[3] as u16) << 8) | (info[4] as u16);
    let active_mask = ((info[7] as u16) << 8) | (info[8] as u16);

    let mut out = Vec::new();
    for slot in 0..14u8 {
        let is_active = (active_mask & (1 << slot)) != 0;
        let is_filled = (filled_mask & (1 << slot)) != 0;
        if !is_active && !is_filled {
            continue;
        }
        let buf = send_gp_expect(&[0x73, slot], vec![0x73, slot]).await?;
        let length = if buf.len() >= 13 {
            u32::from_be_bytes([0, buf[10], buf[11], buf[12]])
        } else {
            0
        };
        let name = if buf.len() >= 10 {
            String::from_utf8_lossy(&buf[2..10]).trim_matches('\0').to_string()
        } else {
            String::new()
        };
        let checksum_hex = if buf.len() >= 17 {
            let c = u32::from_be_bytes([buf[13], buf[14], buf[15], buf[16]]);
            format!("0x{c:08x}")
        } else {
            "0x00000000".to_string()
        };
        out.push(DlcSlotInfo {
            slot,
            status: if is_active { "active" } else { "filled" }.to_string(),
            name,
            length,
            checksum_hex,
        });
    }
    Ok(out)
}

#[tauri::command]
pub async fn activate_dlc_slot(slot: u8) -> Result<(), String> {
    send_gp_expect(&[0x60, slot], vec![0xdc]).await?;
    send_gp_expect(&[0x61], vec![0xdc]).await?;
    Ok(())
}

#[tauri::command]
pub async fn deactivate_dlc_slot(slot: u8) -> Result<(), String> {
    send_gp_expect(&[0x62, slot], vec![0xdc]).await?;
    Ok(())
}

#[tauri::command]
pub async fn delete_dlc_slot(slot: u8) -> Result<(), String> {
    let _ = send_gp_expect(&[0x62, slot], vec![0xdc]).await;
    send_gp_expect(&[0x74, slot], vec![0x74]).await?;
    Ok(())
}

fn format_dlc_name_12(path: &str) -> [u8; 12] {
    let fname = Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("CUSTOM.DLC")
        .to_ascii_uppercase();
    let mut out = [b'_'; 12];
    let bytes = fname.as_bytes();
    let take = bytes.len().min(12);
    out[12 - take..].copy_from_slice(&bytes[bytes.len() - take..]);
    out
}

#[tauri::command]
pub async fn upload_and_activate_dlc(
    app: AppHandle,
    dlc_path: String,
) -> Result<DlcUploadResult, String> {
    if rt().is_transferring.swap(true, Ordering::SeqCst) {
        return Err("A DLC transfer is already in progress".to_string());
    }

    let result = upload_and_activate_inner(&app, &dlc_path).await;
    rt().is_transferring.store(false, Ordering::SeqCst);
    let _ = send_gp(&[0xcd, 1]).await; // ensure eyes restored
    result
}

async fn upload_and_activate_inner(
    app: &AppHandle,
    dlc_path: &str,
) -> Result<DlcUploadResult, String> {
    let handler = get_handler().map_err(|e| format!("BLE handler unavailable: {e}"))?;
    let dlc_bytes =
        std::fs::read(dlc_path).map_err(|e| format!("Failed to read DLC file: {e}"))?;
    let total = dlc_bytes.len();
    let expected_chksum = adler32(&dlc_bytes);
    let filename12 = format_dlc_name_12(dlc_path);

    let _ = app.emit(
        "dlc-upload-progress",
        DlcUploadProgress {
            sent_bytes: 0,
            total_bytes: total,
            percent: 0.0,
            phase: "Preparing Furby (eyes off)...".to_string(),
        },
    );

    let _ = send_gp(&[0xcd, 0]).await; // eyes off
    let _ = send_gp(&[0x14, 0, 0, 0]).await; // antenna off

    // Enable Nordic notifications
    handler
        .send_data(
            NORDIC_WRITE,
            Some(FLUFF_SERVICE),
            &[0x09, 0x01, 0x00],
            WriteType::WithResponse,
        )
        .await
        .map_err(|e| format!("Failed to enable Nordic notifications: {e}"))?;

    let (mode_tx, mut mode_rx) = mpsc::unbounded_channel::<u8>();
    {
        let mut guard = rt().file_mode_tx.lock().await;
        *guard = Some(mode_tx);
    }

    // Send init DLC command [0x50, 0x00, size(24-bit BE), 0x02, filename12..., 0x00, 0x00]
    let mut init_cmd = Vec::with_capacity(20);
    init_cmd.push(0x50);
    init_cmd.push(0x00);
    init_cmd.push(((total >> 16) & 0xff) as u8);
    init_cmd.push(((total >> 8) & 0xff) as u8);
    init_cmd.push((total & 0xff) as u8);
    init_cmd.push(0x02);
    init_cmd.extend_from_slice(&filename12);
    init_cmd.push(0x00);
    init_cmd.push(0x00);

    send_gp(&init_cmd).await?;

    // Wait for ReadyToReceive (2)
    loop {
        let mode = tokio::time::timeout(Duration::from_secs(10), mode_rx.recv())
            .await
            .map_err(|_| "Timed out waiting for ReadyToReceive".to_string())?
            .ok_or_else(|| "File mode channel closed".to_string())?;
        if mode == 2 {
            break;
        } else if mode == 3 || mode == 6 {
            return Err(format!("Furby rejected DLC init (mode {mode})"));
        }
    }

    // Stream 20-byte chunks with backpressure & automatic retries
    const CHUNK_SIZE: usize = 20;
    const MAX_BUFFERED: u8 = 10;
    const MAX_RETRIES: usize = 5;

    let mut sent = 0usize;
    for (idx, chunk) in dlc_bytes.chunks(CHUNK_SIZE).enumerate() {
        while rt().rx_packets.load(Ordering::Relaxed) > MAX_BUFFERED {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        let mut attempt = 0;
        loop {
            match handler
                .send_data(FILE_WRITE, Some(FLUFF_SERVICE), chunk, WriteType::WithResponse)
                .await
            {
                Ok(()) => break,
                Err(e) => {
                    attempt += 1;
                    if attempt >= MAX_RETRIES {
                        return Err(format!("Chunk {idx} failed after {MAX_RETRIES} retries: {e}"));
                    }
                    tokio::time::sleep(Duration::from_millis(20 * attempt as u64)).await;
                }
            }
        }

        rt().last_cmd_ms.store(now_ms(), Ordering::Relaxed);
        sent += chunk.len();
        if idx % 25 == 0 || sent == total {
            let _ = app.emit(
                "dlc-upload-progress",
                DlcUploadProgress {
                    sent_bytes: sent,
                    total_bytes: total,
                    percent: (sent as f32 / total.max(1) as f32) * 100.0,
                    phase: "Uploading DLC chunks...".to_string(),
                },
            );
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }

    // Wait for FileReceivedOk (5)
    loop {
        let mode = tokio::time::timeout(Duration::from_secs(15), mode_rx.recv())
            .await
            .map_err(|_| "Timed out waiting for FileReceivedOk".to_string())?
            .ok_or_else(|| "File mode channel closed".to_string())?;
        if mode == 5 {
            break;
        } else if mode == 3 || mode == 6 {
            return Err(format!("DLC transfer failed on Furby (mode {mode})"));
        }
    }

    let _ = handler
        .send_data(
            NORDIC_WRITE,
            Some(FLUFF_SERVICE),
            &[0x09, 0x00, 0x00],
            WriteType::WithResponse,
        )
        .await;
    {
        let mut guard = rt().file_mode_tx.lock().await;
        *guard = None;
    }

    let _ = app.emit(
        "dlc-upload-progress",
        DlcUploadProgress {
            sent_bytes: total,
            total_bytes: total,
            percent: 100.0,
            phase: "Verifying checksum & activating slot...".to_string(),
        },
    );

    // Query DLC slots [0x72]
    let info = send_gp_expect(&[0x72], vec![0x72]).await?;
    if info.len() < 9 {
        return Err("Invalid 0x72 DLC info response".to_string());
    }
    let filled_mask = ((info[3] as u16) << 8) | (info[4] as u16);
    let active_mask = ((info[7] as u16) << 8) | (info[8] as u16);

    let mut filled_slot: Option<u8> = None;
    let mut old_active: Option<u8> = None;
    for i in 0..14u8 {
        if (active_mask & (1 << i)) != 0 {
            old_active = Some(i);
        } else if (filled_mask & (1 << i)) != 0 && filled_slot.is_none() {
            filled_slot = Some(i);
        }
    }

    let target_slot = filled_slot.ok_or_else(|| "Upload finished but no filled DLC slot found".to_string())?;
    if let Some(old) = old_active {
        let _ = send_gp_expect(&[0x62, old], vec![0xdc]).await;
    }

    // Verify slot checksum [0x73, slot]
    let slot_info = send_gp_expect(&[0x73, target_slot], vec![0x73, target_slot]).await?;
    if slot_info.len() >= 17 {
        let got_chksum = u32::from_be_bytes([slot_info[13], slot_info[14], slot_info[15], slot_info[16]]);
        if got_chksum != expected_chksum {
            return Err(format!(
                "Checksum mismatch: expected 0x{expected_chksum:08x}, got 0x{got_chksum:08x}"
            ));
        }
    }

    // Load & activate
    send_gp_expect(&[0x60, target_slot], vec![0xdc]).await?;
    send_gp_expect(&[0x61], vec![0xdc]).await?;
    let _ = send_gp(&[0x14, 0, 255, 0]).await; // green antenna on success

    let _ = SLOT_FILLED;
    let _ = SLOT_ACTIVE;

    Ok(DlcUploadResult {
        slot: target_slot,
        checksum_hex: format!("0x{expected_chksum:08x}"),
        total_bytes: total,
    })
}
