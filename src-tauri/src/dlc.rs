use crate::audio::encode_audio_file_to_a18_track;
use byteorder::{LittleEndian, ReadBytesExt, WriteBytesExt};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::Path;

const HEADER_LEN: usize = 0x288;
const SECTION_ENTRY_LEN: usize = 38;
const WEIRD_COUNTER_INIT: u32 = 0x0040cfb5;

const HEADER_FIELDS: [&str; 16] = [
    "???", "PAL", "SPR", "CEL", "XLS", "???", "???", "???", "???", "AMF", "APL", "LPS", "SEQ",
    "MTR", "???", "???",
];

const DEFAULT_PREFIX: &[u8; 18] = b"D\x00L\x00C\x00_\x000\x000\x000\x000\x00.\x00";

fn magic_bytes() -> [u8; 40] {
    let mut m = [0u8; 40];
    let furby = b"F\x00U\x00R\x00B\x00Y";
    m[..9].copy_from_slice(furby);
    // 23 zero bytes at m[9..32]
    m[32..40].copy_from_slice(&[0x78, 0x56, 0x34, 0x12, 0x02, 0x00, 0x08, 0x00]);
    m
}

pub fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % MOD_ADLER;
        b = (b + a) % MOD_ADLER;
    }
    (b << 16) | a
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AmfTrackInfo {
    pub index: usize,
    pub byte_len: usize,
    pub sample_rate: u16,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct XlsSlotInfo {
    pub action: [u16; 4],
    pub callable: bool,
    pub vals: [u16; 5],
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DlcSummary {
    pub file_name: String,
    pub file_size: usize,
    pub checksum_hex: String,
    pub sections: Vec<String>,
    pub amf_tracks: Vec<AmfTrackInfo>,
    pub callable_actions: Vec<XlsSlotInfo>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackReplacement {
    pub track_index: usize,
    pub audio_path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DlcBuildResult {
    pub output_path: String,
    pub file_size: usize,
    pub checksum_hex: String,
    pub replaced_count: usize,
}

#[derive(Debug, Clone)]
pub struct AmfSection {
    /// Each track is `[u32 LE length][u16 LE sample_rate][a18 frames...]`
    pub tracks: Vec<Vec<u8>>,
}

impl AmfSection {
    pub fn parse(raw: &[u8]) -> Result<Self, String> {
        if raw.is_empty() {
            return Ok(Self { tracks: Vec::new() });
        }
        let mut cur = Cursor::new(raw);
        let track_count = cur
            .read_u32::<LittleEndian>()
            .map_err(|e| format!("AMF track_count read error: {e}"))? as usize;

        let mut offsets = Vec::with_capacity(track_count);
        for _ in 0..track_count {
            let off = cur
                .read_u32::<LittleEndian>()
                .map_err(|e| format!("AMF offset read error: {e}"))? as usize;
            offsets.push(off);
        }

        let mut tracks = Vec::with_capacity(track_count);
        for off in offsets {
            if off + 4 > raw.len() {
                return Err(format!("AMF track offset {off} out of bounds"));
            }
            let len = u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
                as usize;
            if off + 4 + len > raw.len() {
                return Err(format!("AMF track length {len} at {off} out of bounds"));
            }
            tracks.push(raw[off..off + 4 + len].to_vec());
        }

        Ok(Self { tracks })
    }

    pub fn compile(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = out.write_u32::<LittleEndian>(self.tracks.len() as u32);
        let mut next_offset = 4 * (1 + self.tracks.len()) as u32;
        for t in &self.tracks {
            let _ = out.write_u32::<LittleEndian>(next_offset);
            next_offset += t.len() as u32;
        }
        for t in &self.tracks {
            out.extend_from_slice(t);
        }
        out
    }

    pub fn track_infos(&self) -> Vec<AmfTrackInfo> {
        self.tracks
            .iter()
            .enumerate()
            .map(|(index, t)| {
                let sample_rate = if t.len() >= 6 {
                    u16::from_le_bytes([t[4], t[5]])
                } else {
                    16000
                };
                let audio_bytes = t.len().saturating_sub(6);
                let frames = audio_bytes / 40;
                AmfTrackInfo {
                    index,
                    byte_len: t.len(),
                    sample_rate,
                    duration_ms: (frames as u64) * 20,
                }
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct XlsType4Entry {
    pub vals: [u16; 5],
}

#[derive(Debug, Clone)]
pub struct XlsType3Entry {
    pub raw_header: [u16; 9],
    pub points_at: usize,
    pub entries: Vec<XlsType4Entry>,
}

#[derive(Debug, Clone)]
pub struct XlsType2Entry {
    pub points_at: usize,
    pub entries: Vec<XlsType3Entry>,
}

#[derive(Debug, Clone)]
pub struct XlsType1Entry {
    pub points_at: usize,
    pub entries: Vec<XlsType2Entry>,
}

#[derive(Debug, Clone)]
pub struct XlsSection {
    pub header_entry_length: u32,
    pub tree: Vec<XlsType1Entry>,
}

impl XlsSection {
    pub fn parse(raw: &[u8]) -> Result<Self, String> {
        if raw.len() < 6 {
            return Err("XLS section too short".to_string());
        }
        let mut cur = Cursor::new(raw);
        let type1_count = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;
        let header_entry_length = cur.read_u32::<LittleEndian>().map_err(|e| e.to_string())?;

        let mut t1_meta = Vec::with_capacity(type1_count);
        for _ in 0..type1_count {
            let len = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;
            let off_words = cur.read_u32::<LittleEndian>().map_err(|e| e.to_string())? as usize;
            t1_meta.push((len, off_words * 2));
        }

        let mut tree = Vec::with_capacity(type1_count);
        for (t1_len, t1_off) in t1_meta {
            let mut t2_list = Vec::with_capacity(t1_len);
            cur.set_position(t1_off as u64);
            let mut t2_meta = Vec::with_capacity(t1_len);
            for _ in 0..t1_len {
                let len = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;
                let off_words = cur.read_u32::<LittleEndian>().map_err(|e| e.to_string())? as usize;
                t2_meta.push((len, off_words * 2));
            }
            for (t2_len, t2_off) in t2_meta {
                cur.set_position(t2_off as u64);
                let mut t3_meta = Vec::with_capacity(t2_len);
                for _ in 0..t2_len {
                    let mut h = [0u16; 9];
                    for slot in &mut h {
                        *slot = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
                    }
                    // Note: h[3] + h[4] form the u32 offset_words in furby.py:
                    // kbamf = [u16, u16, u16(len), u32(off_words), u16, u16, u16, u16, u16]
                    // Wait: 9 entries where index 3 is u32 -> total 20 bytes!
                    // Re-read cleanly as 20 bytes:
                    t3_meta.push(h);
                }
                // Re-parse type3 accurately at 20 bytes per entry
                cur.set_position(t2_off as u64);
                let mut t3_list = Vec::with_capacity(t2_len);
                let mut t3_offsets = Vec::with_capacity(t2_len);
                for _ in 0..t2_len {
                    let h0 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
                    let h1 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
                    let klen = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;
                    let koff_words = cur.read_u32::<LittleEndian>().map_err(|e| e.to_string())? as usize;
                    let h4 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
                    let h5 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
                    let h6 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
                    let h7 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
                    let h8 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
                    t3_offsets.push((
                        [h0, h1, klen as u16, (koff_words & 0xffff) as u16, (koff_words >> 16) as u16, h4, h5, h6, h7],
                        h8,
                        klen,
                        koff_words * 2,
                    ));
                }
                for (raw_h, _h8, klen, koff) in t3_offsets {
                    cur.set_position(koff as u64);
                    let mut t4_list = Vec::with_capacity(klen);
                    for _ in 0..klen {
                        let mut vals = [0u16; 5];
                        for v in &mut vals {
                            *v = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
                        }
                        t4_list.push(XlsType4Entry { vals });
                    }
                    t3_list.push(XlsType3Entry {
                        raw_header: raw_h,
                        points_at: koff,
                        entries: t4_list,
                    });
                }
                t2_list.push(XlsType2Entry {
                    points_at: t2_off,
                    entries: t3_list,
                });
            }
            tree.push(XlsType1Entry {
                points_at: t1_off,
                entries: t2_list,
            });
        }

        Ok(Self {
            header_entry_length,
            tree,
        })
    }

    pub fn callable_actions(&self) -> Vec<XlsSlotInfo> {
        let mut out = Vec::new();
        for (i_idx, t1) in self.tree.iter().enumerate() {
            let input_num = (i_idx + 1) as u16;
            for (j_idx, t2) in t1.entries.iter().enumerate() {
                for (k_idx, t3) in t2.entries.iter().enumerate() {
                    let h = t3.raw_header;
                    let callable = h[0] == 0
                        && h[1] == 0x64
                        && h[5] == 5
                        && h[6] == 0
                        && h[7] == 0
                        && h[8] == 0;
                    if callable || input_num >= 70 {
                        for (l_idx, t4) in t3.entries.iter().enumerate() {
                            out.push(XlsSlotInfo {
                                action: [input_num, j_idx as u16, k_idx as u16, l_idx as u16],
                                callable,
                                vals: t4.vals,
                            });
                        }
                    }
                }
            }
        }
        out
    }
}

pub struct DlcFile {
    pub sections: BTreeMap<String, Vec<u8>>,
}

impl DlcFile {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < HEADER_LEN {
            return Err("DLC file smaller than 0x288 header".to_string());
        }
        let magic = magic_bytes();
        if &bytes[..40] != &magic {
            return Err("Invalid DLC magic bytes (expected FURBY header)".to_string());
        }

        let mut registered: Vec<(String, usize)> = Vec::new();
        for idx in 0..16 {
            let start = 40 + idx * SECTION_ENTRY_LEN;
            let entry = &bytes[start..start + SECTION_ENTRY_LEN];
            if &entry[..18] == DEFAULT_PREFIX {
                let sec_name = String::from_utf8_lossy(&[entry[18], entry[20], entry[22]]).to_string();
                let sec_len =
                    u32::from_le_bytes([entry[30], entry[31], entry[32], entry[33]]) as usize;
                registered.push((sec_name, sec_len));
            }
        }

        let mut cursor = HEADER_LEN;
        let mut sections = BTreeMap::new();
        for (name, len) in registered {
            if cursor + len > bytes.len() {
                return Err(format!("Section {name} length {len} exceeds file size"));
            }
            sections.insert(name, bytes[cursor..cursor + len].to_vec());
            cursor += len;
        }

        Ok(Self { sections })
    }

    pub fn compile(&self) -> Vec<u8> {
        let mut header = Vec::with_capacity(HEADER_LEN);
        header.extend_from_slice(&magic_bytes());

        let mut weird_counter = WEIRD_COUNTER_INIT;
        let mut body = Vec::new();

        for field in HEADER_FIELDS {
            if field != "???" {
                if let Some(sec_bytes) = self.sections.get(field) {
                    header.extend_from_slice(DEFAULT_PREFIX);
                    let fb = field.as_bytes();
                    header.extend_from_slice(&[fb[0], 0, fb[1], 0, fb[2], 0, 0, 0]);
                    let _ = header.write_u32::<LittleEndian>(weird_counter);
                    let _ = header.write_u32::<LittleEndian>(sec_bytes.len() as u32);
                    header.extend_from_slice(&[0u8; 4]);
                    weird_counter += 0x1A;
                    body.extend_from_slice(sec_bytes);
                    continue;
                }
            }
            header.extend_from_slice(&[0u8; SECTION_ENTRY_LEN]);
        }

        debug_assert_eq!(header.len(), HEADER_LEN);
        header.extend_from_slice(&body);
        header
    }
}

#[tauri::command]
pub fn inspect_dlc(path: String) -> Result<DlcSummary, String> {
    let bytes = std::fs::read(&path).map_err(|e| format!("Failed to read DLC: {e}"))?;
    let checksum = adler32(&bytes);
    let dlc = DlcFile::parse(&bytes)?;

    let amf_tracks = if let Some(amf_bytes) = dlc.sections.get("AMF") {
        AmfSection::parse(amf_bytes)?.track_infos()
    } else {
        Vec::new()
    };

    let callable_actions = if let Some(xls_bytes) = dlc.sections.get("XLS") {
        XlsSection::parse(xls_bytes)?.callable_actions()
    } else {
        Vec::new()
    };

    let file_name = Path::new(&path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown.dlc")
        .to_string();

    Ok(DlcSummary {
        file_name,
        file_size: bytes.len(),
        checksum_hex: format!("0x{checksum:08x}"),
        sections: dlc.sections.keys().cloned().collect(),
        amf_tracks,
        callable_actions,
    })
}

#[tauri::command]
pub fn build_custom_dlc(
    donor_path: String,
    output_path: String,
    replacements: Vec<TrackReplacement>,
) -> Result<DlcBuildResult, String> {
    let donor_bytes =
        std::fs::read(&donor_path).map_err(|e| format!("Failed to read donor DLC: {e}"))?;
    let mut dlc = DlcFile::parse(&donor_bytes)?;

    let amf_raw = dlc
        .sections
        .get("AMF")
        .ok_or_else(|| "Donor DLC has no AMF audio section".to_string())?;
    let mut amf = AmfSection::parse(amf_raw)?;

    let mut replaced_count = 0usize;
    for rep in replacements {
        let track_bytes = encode_audio_file_to_a18_track(&rep.audio_path)?;
        if rep.track_index < amf.tracks.len() {
            amf.tracks[rep.track_index] = track_bytes;
        } else {
            amf.tracks.push(track_bytes);
        }
        replaced_count += 1;
    }

    dlc.sections.insert("AMF".to_string(), amf.compile());
    let compiled = dlc.compile();
    let checksum = adler32(&compiled);

    std::fs::write(&output_path, &compiled)
        .map_err(|e| format!("Failed to write custom DLC: {e}"))?;

    Ok(DlcBuildResult {
        output_path,
        file_size: compiled.len(),
        checksum_hex: format!("0x{checksum:08x}"),
        replaced_count,
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoDlcEntry {
    pub file_name: String,
    pub path: String,
    pub file_size: u64,
    pub region: String,
}

#[tauri::command]
pub fn list_repo_dlcs() -> Vec<RepoDlcEntry> {
    let mut out = Vec::new();
    let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../dlc"));
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("dlc")).unwrap_or(false) {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
                let region = if name.to_ascii_lowercase().starts_with("tr") {
                    "RU (tr*)"
                } else {
                    "EN (tu*)"
                }
                .to_string();
                let file_size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                out.push(RepoDlcEntry {
                    file_name: name,
                    path: p.to_string_lossy().to_string(),
                    file_size,
                    region,
                });
            }
        }
    }
    out.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_chilli_dlc() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../dlc/chilli.dlc");
        let bytes = std::fs::read(path).expect("chilli.dlc exists");
        let dlc = DlcFile::parse(&bytes).expect("parse chilli.dlc");
        let recompiled = dlc.compile();
        assert_eq!(bytes.len(), recompiled.len());
        assert_eq!(adler32(&bytes), adler32(&recompiled));
    }
}
