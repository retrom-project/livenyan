//! Manejo de partidas guardadas compatibles con el formato original de LiveMaker (`save.dat`).
//!
//! LiveMaker almacena tanto las opciones globales (`STATUSSAVEDATA`) como los slots
//! de juego (`GAMESAVEDATA0` .. `GAMESAVEDATA29`) dentro de un único archivo VF (`save.dat`).

use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::archive::{decompress, parse_directory, write_vf_archive};
use crate::lsb::expr::Value;
use crate::util::{cp932, to_cp932};

const SAVE_MAGIC: &[u8] = b"NySave103\x00";
const STATUS_GLOBAL_PATH: &str = "global/statussavedata";
const BLOBS_GLOBAL_PATH: &str = "global/blobs.vf";
const USER_FILES_GLOBAL_PATH: &str = "global/user-files.vf";

type SavePersistCallback = Box<dyn Fn(&str, &[u8]) + Send + Sync>;

struct VirtualSaveStore {
    slots: HashMap<String, Vec<u8>>,
    status: Option<Vec<u8>>,
    blobs: Vec<(String, Vec<u8>)>,
    user_files: Vec<(String, Vec<u8>)>,
    on_write: Option<SavePersistCallback>,
}

static VIRTUAL_STORE: OnceLock<Mutex<Option<VirtualSaveStore>>> = OnceLock::new();

fn virtual_store_cell() -> &'static Mutex<Option<VirtualSaveStore>> {
    VIRTUAL_STORE.get_or_init(|| Mutex::new(None))
}

fn decode_vf_entries(data: &[u8]) -> Vec<(String, Vec<u8>)> {
    if data.len() < 2 || &data[..2] != b"vf" {
        return Vec::new();
    }
    let Ok((_, entries)) = parse_directory(data) else {
        return Vec::new();
    };
    let mut result = Vec::with_capacity(entries.len());
    for entry in entries {
        let end = (entry.offset + entry.size) as usize;
        if end <= data.len() {
            let slice = &data[entry.offset as usize..end];
            if let Ok(decomp) = decompress(&entry, slice.to_vec()) {
                result.push((entry.name, decomp));
            }
        }
    }
    result
}

/// Installs an in-memory virtual save store backed by host callbacks (`slots/*` vs `global/*`).
/// Any restored files are parsed and loaded before the VM starts.
pub fn install_virtual_save_store(
    restored: Vec<(String, Vec<u8>)>,
    on_write: Option<SavePersistCallback>,
) {
    let mut store = VirtualSaveStore {
        slots: HashMap::new(),
        status: None,
        blobs: Vec::new(),
        user_files: Vec::new(),
        on_write,
    };
    for (path, bytes) in restored {
        let lower = path.replace('\\', "/").to_ascii_lowercase();
        if let Some(slot_name) = lower.strip_prefix("slots/") {
            if !slot_name.is_empty() {
                store.slots.insert(slot_name.to_string(), bytes);
            }
        } else if lower == STATUS_GLOBAL_PATH {
            store.status = Some(bytes);
        } else if lower == BLOBS_GLOBAL_PATH {
            store.blobs = decode_vf_entries(&bytes);
        } else if lower == USER_FILES_GLOBAL_PATH {
            store.user_files = decode_vf_entries(&bytes);
        }
    }
    *virtual_store_cell().lock().unwrap() = Some(store);
}

/// Uninstalls the virtual save store (primarily for unit tests).
pub fn clear_virtual_save_store() {
    *virtual_store_cell().lock().unwrap() = None;
}

pub fn has_virtual_save_store() -> bool {
    virtual_store_cell().lock().unwrap().is_some()
}

pub fn read_virtual_user_file(rel_path: &str) -> Option<Vec<u8>> {
    let guard = virtual_store_cell().lock().unwrap();
    let store = guard.as_ref()?;
    let norm = rel_path.replace('\\', "/");
    store
        .user_files
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&norm))
        .map(|(_, v)| v.clone())
}

pub fn write_virtual_user_file(rel_path: &str, data: &[u8]) -> Option<io::Result<()>> {
    let mut guard = virtual_store_cell().lock().unwrap();
    let store = guard.as_mut()?;
    let norm = rel_path.replace('\\', "/");
    let mut replaced = false;
    for (k, v) in &mut store.user_files {
        if k.eq_ignore_ascii_case(&norm) {
            *v = data.to_vec();
            replaced = true;
            break;
        }
    }
    if !replaced {
        store.user_files.push((norm, data.to_vec()));
    }
    let refs: Vec<(&str, &[u8])> = store
        .user_files
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    match write_vf_archive(&refs) {
        Ok(vf_bytes) => {
            if let Some(cb) = &store.on_write {
                cb(USER_FILES_GLOBAL_PATH, &vf_bytes);
            }
            Some(Ok(()))
        }
        Err(e) => Some(Err(e)),
    }
}

/// Entrada deserializada de un slot de guardado.
#[derive(Debug, Clone)]
pub struct SaveSlot {
    pub caption: String,
    pub page: String,
    pub label: u32,
    pub globals: HashMap<String, Value>,
    /// Snapshot comprimido opcional del estado completo de la VM (escena, pila, gabinetes).
    pub vm_state: Option<Vec<u8>>,
}

/// Ruta canónica a `save.dat` (busca en el directorio del juego o en data_dir).
pub fn save_file_path(game_dir: &Path) -> PathBuf {
    game_dir.join("save.dat")
}

/// Lee todas las entradas de `save.dat` si existe.
pub fn read_all_save_entries(path: &Path) -> io::Result<Vec<(String, Vec<u8>)>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if !path.exists() {
            return Ok(Vec::new());
        }
        let data = fs::read(path)?;
        if data.len() < 2 || &data[..2] != b"vf" {
            return Ok(Vec::new());
        }
        let (_, entries) = parse_directory(&data)?;
        let mut result = Vec::with_capacity(entries.len());
        for entry in entries {
            let end = (entry.offset + entry.size) as usize;
            if end <= data.len() {
                let slice = &data[entry.offset as usize..end];
                if let Ok(decomp) = decompress(&entry, slice.to_vec()) {
                    result.push((entry.name, decomp));
                }
            }
        }
        Ok(result)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        Ok(Vec::new())
    }
}

fn encode_array_item(out: &mut Vec<u8>, val: &Value) {
    match val {
        Value::Empty => out.push(0u8),
        Value::Int(i) => {
            out.push(1u8);
            out.extend_from_slice(&i.to_le_bytes());
        }
        Value::Float(f) => {
            out.push(2u8);
            out.extend_from_slice(&f.to_le_bytes());
        }
        Value::Bool(b) => {
            out.push(3u8);
            out.push(if *b { 1u8 } else { 0u8 });
        }
        Value::Str(s) => {
            out.push(4u8);
            let bytes = s.as_bytes();
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(bytes);
        }
        Value::Array(items) => {
            out.push(5u8);
            out.extend_from_slice(&(items.len() as u32).to_le_bytes());
            for item in items {
                encode_array_item(out, item);
            }
        }
    }
}

fn decode_array_item(data: &[u8], pos: &mut usize, depth: usize) -> Option<Value> {
    if depth > 16 || *pos >= data.len() {
        return None;
    }
    let tag = data[*pos];
    *pos += 1;
    match tag {
        0 => Some(Value::Empty),
        1 => {
            if *pos + 8 > data.len() {
                return None;
            }
            let v = i64::from_le_bytes(data[*pos..*pos + 8].try_into().unwrap());
            *pos += 8;
            Some(Value::Int(v))
        }
        2 => {
            if *pos + 8 > data.len() {
                return None;
            }
            let v = f64::from_le_bytes(data[*pos..*pos + 8].try_into().unwrap());
            *pos += 8;
            Some(Value::Float(v))
        }
        3 => {
            if *pos >= data.len() {
                return None;
            }
            let v = data[*pos] != 0;
            *pos += 1;
            Some(Value::Bool(v))
        }
        4 => {
            if *pos + 4 > data.len() {
                return None;
            }
            let len = u32::from_le_bytes(data[*pos..*pos + 4].try_into().unwrap()) as usize;
            *pos += 4;
            if *pos + len > data.len() {
                return None;
            }
            let s = String::from_utf8_lossy(&data[*pos..*pos + len]).into_owned();
            *pos += len;
            Some(Value::Str(s))
        }
        5 => {
            if *pos + 4 > data.len() {
                return None;
            }
            let len = u32::from_le_bytes(data[*pos..*pos + 4].try_into().unwrap()) as usize;
            *pos += 4;
            let mut items = Vec::with_capacity(len.min(4096));
            for _ in 0..len {
                items.push(decode_array_item(data, pos, depth + 1)?);
            }
            Some(Value::Array(items))
        }
        _ => None,
    }
}

/// Serializa las variables en formato binario compatible con LiveMaker Status103.
pub fn encode_status_variables(vars: &HashMap<String, Value>) -> Vec<u8> {
    let mut entries: Vec<(&String, &Value)> = vars
        .iter()
        .filter(|(_, val)| !matches!(val, Value::Empty))
        .collect();
    entries.sort_by(|(a, _), (b, _)| a.cmp(b));

    let mut out = Vec::new();
    out.extend_from_slice(b"Status103");
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());

    for (name, val) in entries {
        let name_bytes = to_cp932(name);
        match val {
            Value::Bool(b) => {
                out.push(3u8); // Type 3 = Bool
                out.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
                out.extend_from_slice(&name_bytes);
                out.extend_from_slice(&0u32.to_le_bytes()); // scope
                out.extend_from_slice(&1u32.to_le_bytes()); // arr_len
                out.push(if *b { 1u8 } else { 0u8 });
                // Extra padding flags
                out.extend_from_slice(&[1, 0, 0xff, 0xff, 0xff, 0xff, 0]);
            }
            Value::Int(i) => {
                out.push(1u8); // Type 1 = Int
                out.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
                out.extend_from_slice(&name_bytes);
                out.extend_from_slice(&0u32.to_le_bytes()); // scope
                out.extend_from_slice(&1u32.to_le_bytes()); // arr_len
                out.extend_from_slice(&(*i as i32).to_le_bytes());
                out.extend_from_slice(&[1, 0, 0xff, 0xff, 0xff, 0xff, 0]);
            }
            Value::Float(f) => {
                out.push(2u8); // Type 2 = Float
                out.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
                out.extend_from_slice(&name_bytes);
                out.extend_from_slice(&0u32.to_le_bytes()); // scope
                out.extend_from_slice(&1u32.to_le_bytes()); // arr_len
                out.extend_from_slice(&f.to_le_bytes());
                out.extend_from_slice(&[1, 0, 0xff, 0xff, 0xff, 0xff, 0]);
            }
            Value::Str(s) => {
                let use_utf8 = !matches!(
                    crate::util::text_encoding(),
                    crate::util::TextEncoding::Utf8
                ) && encoding_rs::SHIFT_JIS.encode(s).2;
                if use_utf8 {
                    out.push(6u8); // Type 6 = UTF-8 Str (extension livenyan)
                    out.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
                    out.extend_from_slice(&name_bytes);
                    out.extend_from_slice(&0u32.to_le_bytes()); // scope
                    out.extend_from_slice(&1u32.to_le_bytes()); // arr_len
                    let s_bytes = s.as_bytes();
                    out.extend_from_slice(&(s_bytes.len() as u32).to_le_bytes());
                    out.extend_from_slice(s_bytes);
                    out.extend_from_slice(&[1, 0, 0xff, 0xff, 0xff, 0xff, 0]);
                } else {
                    out.push(4u8); // Type 4 = Str
                    out.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
                    out.extend_from_slice(&name_bytes);
                    out.extend_from_slice(&0u32.to_le_bytes()); // scope
                    out.extend_from_slice(&1u32.to_le_bytes()); // arr_len
                    let s_bytes = to_cp932(s);
                    out.extend_from_slice(&(s_bytes.len() as u32).to_le_bytes());
                    out.extend_from_slice(&s_bytes);
                    out.extend_from_slice(&[1, 0, 0xff, 0xff, 0xff, 0xff, 0]);
                }
            }
            Value::Array(items) => {
                out.push(5u8); // Type 5 = Array (extension livenyan)
                out.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
                out.extend_from_slice(&name_bytes);
                out.extend_from_slice(&0u32.to_le_bytes()); // scope
                out.extend_from_slice(&(items.len() as u32).to_le_bytes()); // arr_len
                let mut payload = Vec::new();
                for item in items {
                    encode_array_item(&mut payload, item);
                }
                out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                out.extend_from_slice(&payload);
                out.extend_from_slice(&[1, 0, 0xff, 0xff, 0xff, 0xff, 0]);
            }
            Value::Empty => {}
        }
    }
    out
}

/// Decodifica variables en formato binario Status103.
pub fn decode_status_variables(data: &[u8]) -> io::Result<HashMap<String, Value>> {
    let mut vars = HashMap::new();
    if data.len() < 13 || !data.starts_with(b"Status103") {
        return Ok(vars);
    }
    let mut pos = 9;
    let count = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;

    for _ in 0..count {
        if pos >= data.len() {
            break;
        }
        let vtype = data[pos];
        pos += 1;
        if pos + 4 > data.len() {
            break;
        }
        let namelen = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        if pos + namelen > data.len() {
            break;
        }
        let name = cp932(&data[pos..pos + namelen]);
        pos += namelen;

        // Scope (4 bytes) + arr_len (4 bytes)
        if pos + 8 > data.len() {
            break;
        }
        let arr_len = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
        pos += 8;

        let val = match vtype {
            3 => {
                if pos >= data.len() {
                    break;
                }
                let b = data[pos] != 0;
                pos += 1;
                Value::Bool(b)
            }
            1 => {
                if pos + 4 > data.len() {
                    break;
                }
                let i = i32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
                pos += 4;
                Value::Int(i as i64)
            }
            2 => {
                if pos + 8 > data.len() {
                    break;
                }
                let f = f64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
                pos += 8;
                Value::Float(f)
            }
            4 => {
                // Str (u32 len + bytes)
                if pos + 4 > data.len() {
                    break;
                }
                let slen = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
                pos += 4;
                if pos + slen > data.len() {
                    break;
                }
                let s = cp932(&data[pos..pos + slen]);
                pos += slen;
                Value::Str(s)
            }
            6 => {
                // UTF-8 Str (extension livenyan)
                if pos + 4 > data.len() {
                    break;
                }
                let slen = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
                pos += 4;
                if pos + slen > data.len() {
                    break;
                }
                let s = String::from_utf8_lossy(&data[pos..pos + slen]).into_owned();
                pos += slen;
                Value::Str(s)
            }
            5 => {
                if pos + 4 > data.len() {
                    break;
                }
                let plen = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
                pos += 4;
                if pos + plen > data.len() {
                    break;
                }
                let slice = &data[pos..pos + plen];
                pos += plen;
                let mut inner = 0usize;
                let mut items = Vec::with_capacity(arr_len.min(4096));
                for _ in 0..arr_len {
                    match decode_array_item(slice, &mut inner, 0) {
                        Some(item) => items.push(item),
                        None => break,
                    }
                }
                Value::Array(items)
            }
            _ => Value::Empty,
        };

        vars.insert(name, val);
        // Saltamos los 7 bytes de extra flags
        pos += 7;
    }

    Ok(vars)
}

/// Codifica el contenido completo de una entrada `GAMESAVEDATA<slot>`.
pub fn encode_game_save_slot(slot: &SaveSlot) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(SAVE_MAGIC);

    // Caption en UTF-8 para soportar tildes, japonés y caracteres de cualquier idioma
    let cap_bytes = slot.caption.as_bytes();
    out.extend_from_slice(&(cap_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(cap_bytes);

    let page_bytes = slot.page.as_bytes();
    out.extend_from_slice(&(page_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(page_bytes);

    out.extend_from_slice(&slot.label.to_le_bytes());

    let vars_bytes = encode_status_variables(&slot.globals);
    out.extend_from_slice(&(vars_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&vars_bytes);

    if let Some(state) = &slot.vm_state {
        out.extend_from_slice(b"VMST");
        out.extend_from_slice(&(state.len() as u32).to_le_bytes());
        out.extend_from_slice(state);
    }

    out
}

/// Decodifica una entrada `GAMESAVEDATA<slot>`.
pub fn decode_game_save_slot(data: &[u8]) -> io::Result<SaveSlot> {
    if data.starts_with(SAVE_MAGIC) {
        let mut pos = SAVE_MAGIC.len();
        if pos + 4 > data.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "save slot truncated",
            ));
        }
        let cap_len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let caption = String::from_utf8_lossy(&data[pos..pos + cap_len]).into_owned();
        pos += cap_len;

        let page_len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let page = String::from_utf8_lossy(&data[pos..pos + page_len]).into_owned();
        pos += page_len;

        let label = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
        pos += 4;

        let vars_len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let globals = decode_status_variables(&data[pos..pos + vars_len])?;
        pos += vars_len;

        let vm_state = if pos + 8 <= data.len() && &data[pos..pos + 4] == b"VMST" {
            let state_len = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
            pos += 8;
            if pos + state_len <= data.len() {
                Some(data[pos..pos + state_len].to_vec())
            } else {
                None
            }
        } else {
            None
        };

        Ok(SaveSlot {
            caption,
            page,
            label,
            globals,
            vm_state,
        })
    } else {
        // Compatibilidad con save original de LiveMaker si empieza con Status103 o estructura clásica
        let globals = decode_status_variables(data)?;
        Ok(SaveSlot {
            caption: String::new(),
            page: String::new(),
            label: 0,
            globals,
            vm_state: None,
        })
    }
}

/// Consulta el caption de un slot de guardado sin necesidad de deserializar todo el estado.
pub fn read_save_caption(game_dir: &Path, slot: i64) -> String {
    if slot < 0 {
        return String::new();
    }
    {
        let guard = virtual_store_cell().lock().unwrap();
        if let Some(store) = guard.as_ref() {
            let key = format!("gamesavedata{slot}");
            return store
                .slots
                .get(&key)
                .and_then(|data| decode_game_save_slot(data).ok())
                .map(|s| s.caption)
                .unwrap_or_default();
        }
    }
    let save_path = save_file_path(game_dir);
    let Ok(entries) = read_all_save_entries(&save_path) else {
        return String::new();
    };

    let target_name = format!("GAMESAVEDATA{slot}");
    for (name, data) in entries {
        if name.eq_ignore_ascii_case(&target_name)
            && let Ok(slot_data) = decode_game_save_slot(&data)
        {
            return slot_data.caption;
        }
    }
    String::new()
}

/// Guarda una partida en el archivo `save.dat` bajo `GAMESAVEDATA{slot}`.
pub fn save_game(
    game_dir: &Path,
    slot: i64,
    page: &str,
    label: u32,
    caption: &str,
    globals: &HashMap<String, Value>,
) -> io::Result<()> {
    save_game_with_state(game_dir, slot, page, label, caption, globals, None)
}

/// Carga las variables globales de estado persistentes (`STATUSSAVEDATA`).
pub fn load_status(game_dir: &Path) -> io::Result<HashMap<String, Value>> {
    {
        let guard = virtual_store_cell().lock().unwrap();
        if let Some(store) = guard.as_ref() {
            return match &store.status {
                Some(bytes) => decode_status_variables(bytes),
                None => Ok(HashMap::new()),
            };
        }
    }
    let save_path = save_file_path(game_dir);
    let Ok(entries) = read_all_save_entries(&save_path) else {
        return Ok(HashMap::new());
    };
    for (name, data) in entries {
        if name.eq_ignore_ascii_case("STATUSSAVEDATA") {
            return decode_status_variables(&data);
        }
    }
    Ok(HashMap::new())
}

/// Persiste las variables globales de estado (`STATUSSAVEDATA`).
pub fn save_status(game_dir: &Path, status_globals: &HashMap<String, Value>) -> io::Result<()> {
    let status_bytes = encode_status_variables(status_globals);
    {
        let mut guard = virtual_store_cell().lock().unwrap();
        if let Some(store) = guard.as_mut() {
            if store.status.as_deref() == Some(status_bytes.as_slice()) {
                return Ok(());
            }
            store.status = Some(status_bytes.clone());
            if let Some(cb) = &store.on_write {
                cb(STATUS_GLOBAL_PATH, &status_bytes);
            }
            return Ok(());
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let save_path = save_file_path(game_dir);
        let mut all_entries = read_all_save_entries(&save_path).unwrap_or_default();
        let mut replaced = false;
        for (name, content) in &mut all_entries {
            if name.eq_ignore_ascii_case("STATUSSAVEDATA") {
                *content = status_bytes.clone();
                replaced = true;
                break;
            }
        }
        if !replaced {
            all_entries.insert(0, ("STATUSSAVEDATA".to_string(), status_bytes));
        }
        let refs: Vec<(&str, &[u8])> = all_entries
            .iter()
            .map(|(n, c)| (n.as_str(), c.as_slice()))
            .collect();
        let vf_bytes = write_vf_archive(&refs)?;
        let tmp_path = game_dir.join("save.dat.$$$");
        fs::write(&tmp_path, &vf_bytes)?;
        fs::rename(&tmp_path, &save_path)?;
        Ok(())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (game_dir, status_bytes);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "virtual save store not initialized",
        ))
    }
}

/// Guarda una partida en `save.dat` incluyendo opcionalmente el snapshot completo de la VM.
pub fn save_game_with_state(
    game_dir: &Path,
    slot: i64,
    page: &str,
    label: u32,
    caption: &str,
    globals: &HashMap<String, Value>,
    vm_state: Option<Vec<u8>>,
) -> io::Result<()> {
    save_game_with_state_and_status(game_dir, slot, page, label, caption, globals, None, vm_state)
}

/// Guarda una partida en `save.dat` actualizando también `STATUSSAVEDATA` con los globals de estado.
#[allow(clippy::too_many_arguments)]
pub fn save_game_with_state_and_status(
    game_dir: &Path,
    slot: i64,
    page: &str,
    label: u32,
    caption: &str,
    globals: &HashMap<String, Value>,
    status_globals: Option<&HashMap<String, Value>>,
    vm_state: Option<Vec<u8>>,
) -> io::Result<()> {
    let slot_entry = SaveSlot {
        caption: caption.to_string(),
        page: page.to_string(),
        label,
        globals: globals.clone(),
        vm_state,
    };
    let encoded = encode_game_save_slot(&slot_entry);
    let status_bytes = encode_status_variables(status_globals.unwrap_or(globals));

    {
        let mut guard = virtual_store_cell().lock().unwrap();
        if let Some(store) = guard.as_mut() {
            let key = format!("gamesavedata{slot}");
            store.slots.insert(key.clone(), encoded.clone());
            if store.status.as_deref() != Some(status_bytes.as_slice()) {
                store.status = Some(status_bytes.clone());
                if let Some(cb) = &store.on_write {
                    cb(STATUS_GLOBAL_PATH, &status_bytes);
                }
            }
            if let Some(cb) = &store.on_write {
                cb(&format!("slots/{key}"), &encoded);
            }
            log::info!("Guardada partida en slot virtual {slot}");
            return Ok(());
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let save_path = save_file_path(game_dir);
        let mut all_entries = read_all_save_entries(&save_path).unwrap_or_default();

        let target_name = format!("GAMESAVEDATA{slot}");
        let mut replaced = false;
        for (name, content) in &mut all_entries {
            if name.eq_ignore_ascii_case(&target_name) {
                *content = encoded.clone();
                replaced = true;
                break;
            }
        }
        if !replaced {
            all_entries.push((target_name, encoded));
        }

        // Mantener STATUSSAVEDATA siempre actualizado con las variables de estado más recientes.
        let mut status_replaced = false;
        for (name, content) in &mut all_entries {
            if name.eq_ignore_ascii_case("STATUSSAVEDATA") {
                *content = status_bytes.clone();
                status_replaced = true;
                break;
            }
        }
        if !status_replaced {
            all_entries.insert(0, ("STATUSSAVEDATA".to_string(), status_bytes));
        }

        let refs: Vec<(&str, &[u8])> = all_entries
            .iter()
            .map(|(n, c)| (n.as_str(), c.as_slice()))
            .collect();

        let vf_bytes = write_vf_archive(&refs)?;

        // Escritura atómica vía archivo temporal
        let tmp_path = game_dir.join("save.dat.$$$");
        fs::write(&tmp_path, &vf_bytes)?;
        fs::rename(&tmp_path, &save_path)?;

        log::info!("Guardada partida en slot {slot} en {}", save_path.display());
        Ok(())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = game_dir;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "virtual save store not initialized",
        ))
    }
}

/// Lee un blob con nombre propio dentro de `save.dat` (rutas `save:…` de calc.html).
pub fn read_save_blob(game_dir: &Path, name: &str) -> Option<Vec<u8>> {
    {
        let guard = virtual_store_cell().lock().unwrap();
        if let Some(store) = guard.as_ref() {
            return store
                .blobs
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, data)| data.clone());
        }
    }
    let save_path = save_file_path(game_dir);
    let Ok(entries) = read_all_save_entries(&save_path) else {
        return None;
    };
    entries
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, data)| data)
}

/// Escribe/sobrescribe un blob con nombre propio en `save.dat` (`save:…`).
pub fn write_save_blob(game_dir: &Path, name: &str, data: &[u8]) -> io::Result<()> {
    {
        let mut guard = virtual_store_cell().lock().unwrap();
        if let Some(store) = guard.as_mut() {
            let mut replaced = false;
            for (entry_name, content) in &mut store.blobs {
                if entry_name.eq_ignore_ascii_case(name) {
                    *content = data.to_vec();
                    replaced = true;
                    break;
                }
            }
            if !replaced {
                store.blobs.push((name.to_string(), data.to_vec()));
            }
            let refs: Vec<(&str, &[u8])> = store
                .blobs
                .iter()
                .map(|(n, c)| (n.as_str(), c.as_slice()))
                .collect();
            let vf_bytes = write_vf_archive(&refs)?;
            if let Some(cb) = &store.on_write {
                cb(BLOBS_GLOBAL_PATH, &vf_bytes);
            }
            return Ok(());
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let save_path = save_file_path(game_dir);
        let mut all_entries = read_all_save_entries(&save_path).unwrap_or_default();
        let mut replaced = false;
        for (entry_name, content) in &mut all_entries {
            if entry_name.eq_ignore_ascii_case(name) {
                *content = data.to_vec();
                replaced = true;
                break;
            }
        }
        if !replaced {
            all_entries.push((name.to_string(), data.to_vec()));
        }
        let refs: Vec<(&str, &[u8])> = all_entries
            .iter()
            .map(|(n, c)| (n.as_str(), c.as_slice()))
            .collect();
        let vf_bytes = write_vf_archive(&refs)?;
        let tmp_path = game_dir.join("save.dat.$$$");
        fs::write(&tmp_path, &vf_bytes)?;
        fs::rename(&tmp_path, &save_path)?;
        Ok(())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (game_dir, name, data);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "virtual save store not initialized",
        ))
    }
}

/// Carga una partida desde el archivo `save.dat`.
pub fn load_game(game_dir: &Path, slot: i64) -> io::Result<SaveSlot> {
    {
        let guard = virtual_store_cell().lock().unwrap();
        if let Some(store) = guard.as_ref() {
            let key = format!("gamesavedata{slot}");
            return store
                .slots
                .get(&key)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("Slot {slot} no encontrado en memoria virtual"),
                    )
                })
                .and_then(|data| decode_game_save_slot(data));
        }
    }
    let save_path = save_file_path(game_dir);
    let all_entries = read_all_save_entries(&save_path)?;
    let target_name = format!("GAMESAVEDATA{slot}");

    for (name, data) in all_entries {
        if name.eq_ignore_ascii_case(&target_name) {
            return decode_game_save_slot(&data);
        }
    }

    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("Slot {slot} no encontrado en {}", save_path.display()),
    ))
}

#[cfg(test)]
pub(crate) static SAVE_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_save_slot_roundtrip() {
        let mut globals = HashMap::new();
        globals.insert("Score".to_string(), Value::Int(9999));
        globals.insert("PlayerName".to_string(), Value::Str("NyanHero".to_string()));
        globals.insert("FlagClear".to_string(), Value::Bool(true));

        let slot = SaveSlot {
            caption: "Capítulo 1 - Inicio".to_string(),
            page: "ノベルシステム\\セーブ.lsb".to_string(),
            label: 46,
            globals: globals.clone(),
            vm_state: Some(vec![1, 2, 3, 4]),
        };

        let encoded = encode_game_save_slot(&slot);
        let decoded = decode_game_save_slot(&encoded).expect("decode save slot ok");

        assert_eq!(decoded.caption, "Capítulo 1 - Inicio");
        assert_eq!(decoded.page, "ノベルシステム\\セーブ.lsb");
        assert_eq!(decoded.label, 46);
        assert_eq!(decoded.vm_state, Some(vec![1, 2, 3, 4]));
        assert_eq!(decoded.globals.get("Score"), Some(&Value::Int(9999)));
        assert_eq!(
            decoded.globals.get("PlayerName"),
            Some(&Value::Str("NyanHero".to_string()))
        );
        assert_eq!(decoded.globals.get("FlagClear"), Some(&Value::Bool(true)));
    }

    #[test]
    fn test_save_dat_file_lifecycle() {
        let _guard = SAVE_TEST_LOCK.lock().unwrap();
        clear_virtual_save_store();
        let temp_dir = std::env::temp_dir().join("livenyan_save_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).expect("create temp dir ok");

        let mut globals = HashMap::new();
        globals.insert("StatusBGMVolume".to_string(), Value::Int(800));
        globals.insert("SceneIndex".to_string(), Value::Int(42));

        save_game(&temp_dir, 0, "main.lsb", 10, "Partida 001", &globals).expect("save 0 ok");

        assert_eq!(read_save_caption(&temp_dir, 0), "Partida 001");
        assert_eq!(read_save_caption(&temp_dir, 1), ""); // slot 1 aun vacio

        globals.insert("SceneIndex".to_string(), Value::Int(99));
        save_game(&temp_dir, 1, "next.lsb", 25, "Partida 002 Final", &globals).expect("save 1 ok");

        assert_eq!(read_save_caption(&temp_dir, 0), "Partida 001");
        assert_eq!(read_save_caption(&temp_dir, 1), "Partida 002 Final");

        let loaded0 = load_game(&temp_dir, 0).expect("load 0 ok");
        assert_eq!(loaded0.page, "main.lsb");
        assert_eq!(loaded0.label, 10);
        assert_eq!(loaded0.globals.get("SceneIndex"), Some(&Value::Int(42)));

        let loaded1 = load_game(&temp_dir, 1).expect("load 1 ok");
        assert_eq!(loaded1.page, "next.lsb");
        assert_eq!(loaded1.label, 25);
        assert_eq!(loaded1.globals.get("SceneIndex"), Some(&Value::Int(99)));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn save_blob_roundtrip_in_save_dat() {
        let _guard = SAVE_TEST_LOCK.lock().unwrap();
        clear_virtual_save_store();
        let temp_dir = std::env::temp_dir().join("livenyan_save_blob_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).expect("create temp dir ok");
        write_save_blob(&temp_dir, "__savescr0.gal", b"gal-bytes").expect("write blob");
        assert_eq!(
            read_save_blob(&temp_dir, "__savescr0.gal").as_deref(),
            Some(b"gal-bytes".as_slice())
        );
        // Convive con un slot de partida.
        let mut globals = HashMap::new();
        globals.insert("x".into(), Value::Int(1));
        save_game(&temp_dir, 0, "p.lsb", 1, "c", &globals).expect("save game");
        assert_eq!(
            read_save_blob(&temp_dir, "__savescr0.gal").as_deref(),
            Some(b"gal-bytes".as_slice()),
            "GameSave must not drop named save: blobs"
        );
        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn virtual_save_store_partitions_slots_and_globals_and_restores() {
        let _guard = SAVE_TEST_LOCK.lock().unwrap();
        use std::sync::{Arc, Mutex};
        let written: Arc<Mutex<Vec<(String, Vec<u8>)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = written.clone();
        install_virtual_save_store(
            Vec::new(),
            Some(Box::new(move |path, bytes| {
                let mut guard = sink.lock().unwrap();
                guard.retain(|(p, _)| p != path);
                guard.push((path.to_string(), bytes.to_vec()));
            })),
        );
        let dummy = PathBuf::from(".");
        write_save_blob(&dummy, "__savescr0.gal", b"thumb-0").unwrap();
        let mut globals = HashMap::new();
        globals.insert("FlagA".into(), Value::Int(7));
        save_game(&dummy, 0, "main.lsb", 12, "Slot Zero", &globals).unwrap();
        assert_eq!(read_save_caption(&dummy, 0), "Slot Zero");

        let persisted = written.lock().unwrap().clone();
        assert!(persisted.iter().any(|(p, _)| p == "slots/gamesavedata0"));
        assert!(persisted.iter().any(|(p, _)| p == "global/statussavedata"));
        assert!(persisted.iter().any(|(p, _)| p == "global/blobs.vf"));

        // Re-install from persisted snapshot (simulating fresh browser session)
        install_virtual_save_store(persisted, None);
        assert_eq!(read_save_caption(&dummy, 0), "Slot Zero");
        let loaded = load_game(&dummy, 0).unwrap();
        assert_eq!(loaded.page, "main.lsb");
        assert_eq!(loaded.label, 12);
        assert_eq!(loaded.globals.get("FlagA"), Some(&Value::Int(7)));
        assert_eq!(
            read_save_blob(&dummy, "__savescr0.gal").as_deref(),
            Some(b"thumb-0".as_slice())
        );

        clear_virtual_save_store();
    }

    #[test]
    fn status_variables_roundtrip_arrays_and_update_on_subsequent_saves() {
        let _guard = SAVE_TEST_LOCK.lock().unwrap();
        use std::sync::{Arc, Mutex};
        let written: Arc<Mutex<Vec<(String, Vec<u8>)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = written.clone();
        install_virtual_save_store(
            Vec::new(),
            Some(Box::new(move |path, bytes| {
                let mut guard = sink.lock().unwrap();
                guard.retain(|(p, _)| p != path);
                guard.push((path.to_string(), bytes.to_vec()));
            })),
        );
        let dummy = PathBuf::from(".");

        let mut status1 = HashMap::new();
        status1.insert("初回起動チェック".into(), Value::Bool(false));
        status1.insert(
            "解禁配列".into(),
            Value::Array(vec![Value::Int(1), Value::Array(vec![Value::Bool(true)])]),
        );
        save_game_with_state_and_status(&dummy, 0, "p.lsb", 1, "c", &status1, Some(&status1), None)
            .unwrap();

        let mut status2 = status1.clone();
        status2.insert("初回起動チェック".into(), Value::Bool(true));
        save_game_with_state_and_status(&dummy, 0, "p.lsb", 2, "c2", &status2, Some(&status2), None)
            .unwrap();

        let persisted = written.lock().unwrap().clone();
        install_virtual_save_store(persisted, None);
        let restored = load_status(&dummy).unwrap();
        assert_eq!(restored.get("初回起動チェック"), Some(&Value::Bool(true)));
        assert_eq!(
            restored.get("解禁配列"),
            Some(&Value::Array(vec![
                Value::Int(1),
                Value::Array(vec![Value::Bool(true)])
            ]))
        );
        clear_virtual_save_store();
    }

    #[test]
    fn status_variables_preserve_utf8_simplified_chinese_under_sjis_encoding() {
        let prev = crate::util::text_encoding();
        crate::util::set_text_encoding(crate::util::TextEncoding::Sjis);

        let mut vars = HashMap::new();
        vars.insert(
            "ステータス最新メモ".into(),
            Value::Str("【Retrom实测】鲷鱼烧·邋遢·骤".into()),
        );
        vars.insert("通常文字".into(), Value::Str("おはよう".into()));
        let encoded = encode_status_variables(&vars);
        let decoded = decode_status_variables(&encoded).unwrap();
        assert_eq!(
            decoded.get("ステータス最新メモ"),
            Some(&Value::Str("【Retrom实测】鲷鱼烧·邋遢·骤".into()))
        );
        assert_eq!(decoded.get("通常文字"), Some(&Value::Str("おはよう".into())));

        crate::util::set_text_encoding(prev);
    }
}
