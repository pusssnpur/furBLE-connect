import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";
import {
  Activity,
  Bluetooth,
  Cpu,
  Eye,
  EyeOff,
  FileAudio,
  Flame,
  HardDrive,
  Monitor,
  Palette,
  Play,
  Plus,
  Radio,
  RefreshCw,
  ShieldAlert,
  Sparkles,
  Square,
  Trash2,
  Upload,
} from "lucide-react";
import { getFurbyNames, PERSONALITIES, QUICK_ACTIONS } from "./furbyData";

interface FurbyDevice {
  name: string;
  address: string;
  rssi: number | null;
}

interface RgbStop {
  hex: string;
  durationMs: number;
}

interface AmfTrackInfo {
  index: number;
  byteLen: number;
  sampleRate: number;
  durationMs: number;
}

interface DlcSummary {
  fileName: string;
  fileSize: number;
  checksumHex: string;
  sections: string[];
  amfTracks: AmfTrackInfo[];
}

interface DlcUploadProgress {
  sentBytes: number;
  totalBytes: number;
  percent: number;
  phase: string;
}

interface TrackReplacement {
  trackIndex: number;
  audioPath: string;
  previewText: string;
}

interface DlcSlotInfo {
  slot: number;
  status: string;
  name: string;
  length: number;
  checksumHex: string;
}

interface RepoDlcEntry {
  fileName: string;
  path: string;
  fileSize: number;
  region: string;
}

interface FurbySensorState {
  antenna: string;
  orientation: string;
  tickleHeadBack: boolean;
  tickleTummy: boolean;
  tickleRightSide: boolean;
  tickleLeftSide: boolean;
  pullTail: boolean;
  pushTongue: boolean;
}

interface FurbySystemInfo {
  firmwareVersion: number;
  languageCode: number;
}

function hexToRgb(hex: string): { r: number; g: number; b: number } {
  const clean = hex.replace("#", "");
  const num = parseInt(clean, 16);
  return {
    r: (num >> 16) & 255,
    g: (num >> 8) & 255,
    b: num & 255,
  };
}

export default function App() {
  const furbyNames = useMemo(() => getFurbyNames(), []);
  const [tab, setTab] = useState<"ble" | "dlc">("ble");
  const [devices, setDevices] = useState<FurbyDevice[]>([]);
  const [scanning, setScanning] = useState(false);
  const [connectedAddr, setConnectedAddr] = useState<string | null>(null);
  const [sysInfo, setSysInfo] = useState<FurbySystemInfo | null>(null);
  const [sensor, setSensor] = useState<FurbySensorState | null>(null);
  const [sensorStream, setSensorStream] = useState(false);
  const [logs, setLogs] = useState<string[]>(["FurbyStudio ready."]);

  // Antenna sequencer state
  const [singleColor, setSingleColor] = useState("#ff3b7f");
  const [stops, setStops] = useState<RgbStop[]>([
    { hex: "#ff3b7f", durationMs: 1200 },
    { hex: "#ff9a5a", durationMs: 1200 },
    { hex: "#c850c0", durationMs: 1200 },
  ]);
  const [stepMs, setStepMs] = useState(60);
  const [seqRunning, setSeqRunning] = useState(false);

  // Mood, Name & Actions state
  const [eyesOn, setEyesOn] = useState(true);
  const [selectedNameId, setSelectedNameId] = useState(0);
  const [mood, setMood] = useState({
    wellness: 80,
    fullness: 75,
    displeasedness: 10,
    tiredness: 15,
    excitedness: 85,
  });
  const [customSeq, setCustomSeq] = useState<[number, number, number, number]>([
    75, 0, 0, 0,
  ]);

  // DLC Builder, Slots & Flasher state
  const [repoDlcs, setRepoDlcs] = useState<RepoDlcEntry[]>([]);
  const [dlcSlots, setDlcSlots] = useState<DlcSlotInfo[]>([]);
  const [donorPath, setDonorPath] = useState<string>("");
  const [dlcSummary, setDlcSummary] = useState<DlcSummary | null>(null);
  const [selectedTrackIdx, setSelectedTrackIdx] = useState<number>(0);
  const [replacements, setReplacements] = useState<TrackReplacement[]>([]);
  const [builtDlcPath, setBuiltDlcPath] = useState<string>("");
  const [uploadProgress, setUploadProgress] = useState<DlcUploadProgress | null>(
    null
  );

  const pushLog = (msg: string) =>
    setLogs((prev) => [...prev.slice(-80), msg]);

  useEffect(() => {
    invoke<RepoDlcEntry[]>("list_repo_dlcs")
      .then(setRepoDlcs)
      .catch(() => {});

    const unlistenLog = listen<string>("furby-log", (e) => pushLog(e.payload));
    const unlistenSensor = listen<FurbySensorState>(
      "furby-sensor-decoded",
      (e) => setSensor(e.payload)
    );
    const unlistenDisc = listen("furby-disconnected", () => {
      setConnectedAddr(null);
      setSysInfo(null);
      setSeqRunning(false);
      setSensorStream(false);
      pushLog("Furby disconnected.");
    });
    const unlistenProg = listen<DlcUploadProgress>(
      "dlc-upload-progress",
      (e) => setUploadProgress(e.payload)
    );

    return () => {
      unlistenLog.then((f) => f());
      unlistenSensor.then((f) => f());
      unlistenDisc.then((f) => f());
      unlistenProg.then((f) => f());
    };
  }, []);

  async function handleScan() {
    setScanning(true);
    pushLog("Scanning for Furby Connect BLE devices...");
    try {
      const found = await invoke<FurbyDevice[]>("scan_furbies", {
        timeoutMs: 4000,
      });
      setDevices(found);
      pushLog(`Scan complete: ${found.length} device(s) found.`);
    } catch (e) {
      pushLog(`Scan error: ${String(e)}`);
    } finally {
      setScanning(false);
    }
  }

  async function handleConnect(address: string) {
    try {
      await invoke("connect_furby", { address });
      setConnectedAddr(address);
      pushLog(`Connected to ${address}`);
      try {
        const info = await invoke<FurbySystemInfo>("get_furby_system_info");
        setSysInfo(info);
        pushLog(
          `Firmware v${info.firmwareVersion}, Language 0x${info.languageCode.toString(16)}`
        );
      } catch {
        // non-fatal if Furby is busy
      }
      refreshSlots();
    } catch (e) {
      pushLog(`Connect error: ${String(e)}`);
    }
  }

  async function handleDisconnect() {
    try {
      await invoke("disconnect_furby");
      setConnectedAddr(null);
      setSysInfo(null);
      setSeqRunning(false);
      pushLog("Disconnected.");
    } catch (e) {
      pushLog(`Disconnect error: ${String(e)}`);
    }
  }

  async function refreshSlots() {
    try {
      const slots = await invoke<DlcSlotInfo[]>("list_dlc_slots");
      setDlcSlots(slots);
    } catch (e) {
      pushLog(`Slot query error: ${String(e)}`);
    }
  }

  async function applyAntennaColor(hex: string) {
    setSingleColor(hex);
    const { r, g, b } = hexToRgb(hex);
    try {
      await invoke("set_antenna_color", { r, g, b });
    } catch (e) {
      pushLog(`Antenna error: ${String(e)}`);
    }
  }

  async function toggleSequencer() {
    if (seqRunning) {
      await invoke("stop_antenna_sequence");
      setSeqRunning(false);
      return;
    }
    try {
      const payload = stops.map((s) => ({
        ...hexToRgb(s.hex),
        durationMs: s.durationMs,
      }));
      await invoke("start_antenna_sequence", { stops: payload, stepMs });
      setSeqRunning(true);
    } catch (e) {
      pushLog(`Sequencer error: ${String(e)}`);
    }
  }

  async function toggleEyes() {
    const next = !eyesOn;
    try {
      await invoke("set_eyes_enabled", { enabled: next });
      setEyesOn(next);
    } catch (e) {
      pushLog(`Eyes toggle error: ${String(e)}`);
    }
  }

  async function toggleSensorStream() {
    const next = !sensorStream;
    try {
      await invoke("set_sensor_stream", { enabled: next });
      setSensorStream(next);
      pushLog(`Sensor stream ${next ? "enabled" : "disabled"}.`);
    } catch (e) {
      pushLog(`Sensor stream error: ${String(e)}`);
    }
  }

  async function applyMood() {
    try {
      await invoke("set_mood_vectors", mood);
      pushLog("Updated 5 mood vectors (0x24 Moodmeter).");
    } catch (e) {
      pushLog(`Mood error: ${String(e)}`);
    }
  }

  async function sendSequence(seq: [number, number, number, number]) {
    try {
      await invoke("trigger_action", {
        input: seq[0],
        index: seq[1],
        subindex: seq[2],
        specific: seq[3],
      });
      pushLog(`Triggered action ${seq.join("-")}`);
    } catch (e) {
      pushLog(`Action error: ${String(e)}`);
    }
  }

  async function loadDonorPath(path: string) {
    setDonorPath(path);
    setReplacements([]);
    try {
      const summary = await invoke<DlcSummary>("inspect_dlc", { path });
      setDlcSummary(summary);
      setBuiltDlcPath(path);
      pushLog(
        `Loaded ${summary.fileName} (${summary.amfTracks.length} AMF tracks, ${summary.checksumHex})`
      );
    } catch (e) {
      pushLog(`DLC inspect error: ${String(e)}`);
    }
  }

  async function pickDonorDlc() {
    const selected = await open({
      multiple: false,
      filters: [{ name: "Furby DLC", extensions: ["dlc", "DLC"] }],
    });
    if (selected && typeof selected === "string") {
      await loadDonorPath(selected);
    }
  }

  async function addAudioReplacement() {
    const selected = await open({
      multiple: false,
      filters: [{ name: "Audio", extensions: ["mp3", "wav", "a18"] }],
    });
    if (!selected || typeof selected !== "string") return;
    try {
      const preview = await invoke<{
        frameCount: number;
        durationMs: number;
        trackBytesLen: number;
      }>("preview_audio_conversion", { inputPath: selected });

      const text = `${preview.durationMs} ms (${preview.frameCount} A18 frames, ${preview.trackBytesLen} B)`;
      setReplacements((prev) => [
        ...prev.filter((r) => r.trackIndex !== selectedTrackIdx),
        { trackIndex: selectedTrackIdx, audioPath: selected, previewText: text },
      ]);
      pushLog(`Staged track #${selectedTrackIdx} -> ${text}`);
    } catch (e) {
      pushLog(`Audio conversion error: ${String(e)}`);
    }
  }

  async function buildCustomDlc() {
    if (!donorPath) return;
    const out = await save({
      defaultPath: "TU009999.DLC",
      filters: [{ name: "Furby DLC", extensions: ["dlc", "DLC"] }],
    });
    if (!out) return;
    try {
      const res = await invoke<{
        outputPath: string;
        fileSize: number;
        checksumHex: string;
        replacedCount: number;
      }>("build_custom_dlc", {
        donorPath,
        outputPath: out,
        replacements: replacements.map((r) => ({
          trackIndex: r.trackIndex,
          audioPath: r.audioPath,
        })),
      });
      setBuiltDlcPath(res.outputPath);
      pushLog(
        `Built custom DLC (${res.fileSize} B, ${res.checksumHex}, ${res.replacedCount} replaced)`
      );
    } catch (e) {
      pushLog(`Build DLC error: ${String(e)}`);
    }
  }

  async function flashDlc() {
    if (!builtDlcPath) return;
    try {
      const res = await invoke<{
        slot: number;
        checksumHex: string;
        totalBytes: number;
      }>("upload_and_activate_dlc", { dlcPath: builtDlcPath });
      pushLog(
        `Flashed & activated DLC in slot ${res.slot} (${res.checksumHex})`
      );
      refreshSlots();
    } catch (e) {
      pushLog(`Flash error: ${String(e)}`);
    }
  }

  const regionMismatchWarning =
    sysInfo &&
    builtDlcPath &&
    ((sysInfo.languageCode !== 0 &&
      !builtDlcPath.toLowerCase().includes("/tr") &&
      !builtDlcPath.toLowerCase().includes("\\tr")) ||
      (sysInfo.languageCode === 0 &&
        (builtDlcPath.toLowerCase().includes("/tr") ||
          builtDlcPath.toLowerCase().includes("\\tr"))));

  return (
    <div className="app-shell">
      <header className="topbar">
        <div className="brand">
          <Sparkles size={22} color="#ec4899" />
          <h1>FurbyStudio</h1>
          <span className={`pill ${connectedAddr ? "connected" : ""}`}>
            {connectedAddr ? `Connected (${connectedAddr})` : "Disconnected"}
          </span>
          {sysInfo && (
            <span className="pill">
              FW v{sysInfo.firmwareVersion} •{" "}
              {sysInfo.languageCode === 0
                ? "EN (0x00)"
                : `Lang 0x${sysInfo.languageCode.toString(16)}`}
            </span>
          )}
        </div>

        <div className="row">
          <button onClick={handleScan} disabled={scanning}>
            <Radio size={16} />
            {scanning ? "Scanning..." : "Scan BLE"}
          </button>
          {connectedAddr && (
            <button onClick={handleDisconnect}>Disconnect</button>
          )}
        </div>
      </header>

      {devices.length > 0 && !connectedAddr && (
        <div className="card">
          <h2>
            <Bluetooth size={16} /> Discovered BLE Devices
          </h2>
          <div className="device-list">
            {devices.map((d) => (
              <div key={d.address} className="device-item">
                <span>
                  <strong>{d.name || "Unknown"}</strong> ({d.address})
                </span>
                <button
                  className="primary"
                  onClick={() => handleConnect(d.address)}
                >
                  Connect
                </button>
              </div>
            ))}
          </div>
        </div>
      )}

      <nav className="tabs">
        <button
          className={`tab-btn ${tab === "ble" ? "active" : ""}`}
          onClick={() => setTab("ble")}
        >
          <Cpu size={16} /> BLE Controller
        </button>
        <button
          className={`tab-btn ${tab === "dlc" ? "active" : ""}`}
          onClick={() => setTab("dlc")}
        >
          <FileAudio size={16} /> Custom .DLC Builder & Slots
        </button>
      </nav>

      {tab === "ble" ? (
        <div className="grid">
          <section className="card">
            <h2>
              <Palette size={16} /> RGB Antenna Sequencer
            </h2>
            <div className="row">
              <input
                type="color"
                value={singleColor}
                onChange={(e) => applyAntennaColor(e.target.value)}
              />
              <button onClick={() => applyAntennaColor("#ff3b7f")}>
                Sunset Pink
              </button>
              <button onClick={() => applyAntennaColor("#00ff88")}>
                Mint
              </button>
              <button onClick={() => applyAntennaColor("#3b82f6")}>
                Cobalt
              </button>
              <button onClick={() => applyAntennaColor("#ffffff")}>
                White
              </button>
            </div>

            {stops.map((stop, idx) => (
              <div key={idx} className="stop-item">
                <input
                  type="color"
                  value={stop.hex}
                  onChange={(e) => {
                    const next = [...stops];
                    next[idx] = { ...stop, hex: e.target.value };
                    setStops(next);
                  }}
                />
                <input
                  type="number"
                  min={100}
                  max={10000}
                  step={100}
                  value={stop.durationMs}
                  onChange={(e) => {
                    const next = [...stops];
                    next[idx] = {
                      ...stop,
                      durationMs: Number(e.target.value) || 500,
                    };
                    setStops(next);
                  }}
                />
                <span style={{ fontSize: "0.8rem", color: "var(--muted)" }}>
                  ms
                </span>
                {stops.length > 2 && (
                  <button
                    onClick={() =>
                      setStops(stops.filter((_, i) => i !== idx))
                    }
                  >
                    <Trash2 size={14} />
                  </button>
                )}
              </div>
            ))}

            <div className="row">
              <button
                onClick={() =>
                  setStops([...stops, { hex: "#a855f7", durationMs: 1000 }])
                }
              >
                <Plus size={14} /> Add Stop
              </button>
              <label style={{ fontSize: "0.82rem", color: "var(--muted)" }}>
                Step (ms):
                <input
                  type="number"
                  min={25}
                  max={500}
                  value={stepMs}
                  onChange={(e) => setStepMs(Number(e.target.value) || 60)}
                  style={{ width: 70, marginLeft: 6 }}
                />
              </label>
              <button
                className="primary"
                disabled={!connectedAddr}
                onClick={toggleSequencer}
              >
                {seqRunning ? <Square size={14} /> : <Play size={14} />}
                {seqRunning ? "Stop Fade Loop" : "Start Fade Loop"}
              </button>
            </div>

            <h2 style={{ marginTop: 8 }}>
              <Activity size={16} /> Live Sensors
            </h2>
            <div className="row">
              <button disabled={!connectedAddr} onClick={toggleSensorStream}>
                {sensorStream ? "Stop Sensor Stream" : "Start Sensor Stream"}
              </button>
              <button
                disabled={!connectedAddr}
                onClick={() => invoke("cycle_lcd_debug")}
              >
                <Monitor size={14} /> Cycle LCD Debug
              </button>
            </div>
            {sensor && (
              <div className="pill">
                Antenna: {sensor.antenna} • Pose: {sensor.orientation}
                {sensor.tickleTummy ? " • Tummy" : ""}
                {sensor.tickleHeadBack ? " • Head" : ""}
                {sensor.pullTail ? " • Tail" : ""}
                {sensor.pushTongue ? " • Tongue" : ""}
              </div>
            )}
          </section>

          <section className="card">
            <h2>
              <Flame size={16} /> Mood, Name & Personalities
            </h2>

            <div className="row">
              <button disabled={!connectedAddr} onClick={toggleEyes}>
                {eyesOn ? <Eye size={15} /> : <EyeOff size={15} />}
                {eyesOn ? "Eyes: ON (Power Save)" : "Eyes: OFF"}
              </button>
              <select
                value={selectedNameId}
                onChange={(e) => setSelectedNameId(Number(e.target.value))}
              >
                {furbyNames.map((n) => (
                  <option key={n.id} value={n.id}>
                    {n.name}
                  </option>
                ))}
              </select>
              <button
                disabled={!connectedAddr}
                onClick={() =>
                  invoke("set_furby_name", { nameId: selectedNameId })
                }
              >
                Set Name
              </button>
            </div>

            {(
              [
                ["wellness", "Wellness"],
                ["fullness", "Fullness"],
                ["displeasedness", "Displeasedness"],
                ["tiredness", "Tiredness"],
                ["excitedness", "Excitedness"],
              ] as const
            ).map(([key, label]) => (
              <div key={key} className="slider-row">
                <div className="slider-label">
                  <span>{label}</span>
                  <span>{mood[key]}</span>
                </div>
                <input
                  type="range"
                  min={0}
                  max={100}
                  value={mood[key]}
                  onChange={(e) =>
                    setMood({ ...mood, [key]: Number(e.target.value) })
                  }
                />
              </div>
            ))}

            <button
              className="primary"
              disabled={!connectedAddr}
              onClick={applyMood}
            >
              Apply Mood Vectors
            </button>

            <h2 style={{ marginTop: 6 }}>Hidden Personalities (74-0-x-x)</h2>
            <div className="row">
              {PERSONALITIES.map((p) => (
                <button
                  key={p.label}
                  disabled={!connectedAddr}
                  onClick={() => sendSequence([...p.action])}
                >
                  {p.label}
                </button>
              ))}
            </div>

            <h2 style={{ marginTop: 6 }}>Quick Actions (Bluefluff / FurBLE+)</h2>
            <div className="row">
              {QUICK_ACTIONS.map((q) => (
                <button
                  key={q.label}
                  disabled={!connectedAddr}
                  onClick={() => sendSequence([...q.action])}
                >
                  {q.label}
                </button>
              ))}
            </div>

            <div className="row">
              {customSeq.map((val, idx) => (
                <input
                  key={idx}
                  type="number"
                  min={0}
                  max={255}
                  value={val}
                  style={{ width: 64 }}
                  onChange={(e) => {
                    const next = [...customSeq] as [
                      number,
                      number,
                      number,
                      number,
                    ];
                    next[idx] = Number(e.target.value) || 0;
                    setCustomSeq(next);
                  }}
                />
              ))}
              <button
                disabled={!connectedAddr}
                onClick={() => sendSequence(customSeq)}
              >
                Send Action
              </button>
            </div>
          </section>
        </div>
      ) : (
        <div className="grid">
          <section className="card">
            <h2>
              <FileAudio size={16} /> 1. Donor .DLC & Audio Replacement
            </h2>
            <div className="row">
              <button onClick={pickDonorDlc}>Browse Donor .DLC</button>
              {repoDlcs.length > 0 && (
                <select
                  defaultValue=""
                  onChange={(e) => {
                    if (e.target.value) loadDonorPath(e.target.value);
                  }}
                >
                  <option value="" disabled>
                    Load Bundled Repo DLC...
                  </option>
                  {repoDlcs.map((d) => (
                    <option key={d.path} value={d.path}>
                      {d.fileName} [{d.region}] ({Math.round(d.fileSize / 1024)} KB)
                    </option>
                  ))}
                </select>
              )}
            </div>

            {dlcSummary && (
              <>
                <span className="pill">
                  {dlcSummary.fileName} • {dlcSummary.amfTracks.length} tracks •{" "}
                  {dlcSummary.checksumHex}
                </span>
                <div className="row">
                  <label style={{ fontSize: "0.84rem" }}>
                    Target AMF Track:
                    <select
                      value={selectedTrackIdx}
                      onChange={(e) =>
                        setSelectedTrackIdx(Number(e.target.value))
                      }
                      style={{ marginLeft: 8 }}
                    >
                      {dlcSummary.amfTracks.map((t) => (
                        <option key={t.index} value={t.index}>
                          Track #{t.index} ({t.durationMs} ms, {t.byteLen} B)
                        </option>
                      ))}
                    </select>
                  </label>
                  <button onClick={addAudioReplacement}>
                    <Plus size={14} /> Import .mp3 / .wav / .a18
                  </button>
                </div>

                {replacements.length > 0 && (
                  <div className="device-list">
                    {replacements.map((r) => (
                      <div key={r.trackIndex} className="device-item">
                        <span>
                          <strong>Track #{r.trackIndex}</strong> ←{" "}
                          {r.audioPath.split(/[\\/]/).pop()} ({r.previewText})
                        </span>
                        <button
                          onClick={() =>
                            setReplacements(
                              replacements.filter(
                                (x) => x.trackIndex !== r.trackIndex
                              )
                            )
                          }
                        >
                          <Trash2 size={14} />
                        </button>
                      </div>
                    ))}
                  </div>
                )}

                <div className="row">
                  <button
                    className="primary"
                    disabled={replacements.length === 0}
                    onClick={buildCustomDlc}
                  >
                    Pack Custom .DLC
                  </button>
                </div>
              </>
            )}
          </section>

          <section className="card">
            <h2>
              <Upload size={16} /> 2. Nordic BLE Flasher & 14-Slot Manager
            </h2>
            <p style={{ margin: 0, fontSize: "0.86rem", color: "var(--muted)" }}>
              Active target:{" "}
              <code>{builtDlcPath || "No .dlc selected or built yet"}</code>
            </p>
            {regionMismatchWarning && (
              <div
                className="pill"
                style={{
                  borderColor: "rgba(239, 68, 68, 0.6)",
                  color: "#fca5a5",
                  background: "rgba(239, 68, 68, 0.14)",
                }}
              >
                <ShieldAlert size={14} /> Region mismatch warning: flashing EN
                (tu*) DLC to non-EN / Russian Furby (or vice versa) can brick
                firmware!
              </div>
            )}
            <button
              className="primary"
              disabled={!connectedAddr || !builtDlcPath}
              onClick={flashDlc}
            >
              <Upload size={15} /> Flash & Activate on Furby
            </button>

            {uploadProgress && (
              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <div className="slider-label">
                  <span>{uploadProgress.phase}</span>
                  <span>
                    {uploadProgress.percent.toFixed(1)}% (
                    {uploadProgress.sentBytes}/{uploadProgress.totalBytes} B)
                  </span>
                </div>
                <div className="progress-track">
                  <div
                    className="progress-fill"
                    style={{ width: `${uploadProgress.percent}%` }}
                  />
                </div>
              </div>
            )}

            <div className="row" style={{ marginTop: 8 }}>
              <h2 style={{ margin: 0 }}>
                <HardDrive size={15} /> Furby DLC Slots
              </h2>
              <button disabled={!connectedAddr} onClick={refreshSlots}>
                <RefreshCw size={13} /> Refresh
              </button>
            </div>
            {dlcSlots.length > 0 && (
              <div className="device-list">
                {dlcSlots.map((s) => (
                  <div key={s.slot} className="device-item">
                    <span>
                      <strong>Slot {s.slot}</strong> ({s.status}) • {s.name} •{" "}
                      {s.checksumHex}
                    </span>
                    <div className="row">
                      {s.status !== "active" ? (
                        <button
                          onClick={() =>
                            invoke("activate_dlc_slot", { slot: s.slot }).then(
                              refreshSlots
                            )
                          }
                        >
                          Activate
                        </button>
                      ) : (
                        <button
                          onClick={() =>
                            invoke("deactivate_dlc_slot", { slot: s.slot }).then(
                              refreshSlots
                            )
                          }
                        >
                          Deactivate
                        </button>
                      )}
                      <button
                        onClick={() =>
                          invoke("delete_dlc_slot", { slot: s.slot }).then(
                            refreshSlots
                          )
                        }
                      >
                        <Trash2 size={14} />
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </section>
        </div>
      )}

      <section className="card">
        <h2>BLE & Studio Log</h2>
        <div className="log-box">
          {logs.map((line, i) => (
            <div key={i}>{line}</div>
          ))}
        </div>
      </section>
    </div>
  );
}
