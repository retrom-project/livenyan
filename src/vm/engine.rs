use super::*;

impl Env for Vm {
    fn get_var(&mut self, name: &str) -> Value {
        if name == "@HistoryCount" {
            return Value::Int(self.history_pixel_height(None));
        }
        match self.lookup(name) {
            Some(v) => v.clone(),
            None => match self.system_var(name) {
                Some(v) => v,
                None => {
                    // LiveMaker trata las variables sin declarar como 0/""; solo se registra en debug
                    if self.warned.insert(format!("undef:{name}")) {
                        log::debug!("read of undefined variable {name} (as 0/\"\")");
                    }
                    Value::Empty
                }
            },
        }
    }
    fn set_var(&mut self, name: &str, v: Value) {
        self.assign(name, v);
    }
    fn call_engine(&mut self, f: u8, a: &[Value], raw: &[Param]) -> Option<Value> {
        let s = |i: usize| a.get(i).map(|v| v.as_str()).unwrap_or_default();
        Some(match f {
            Func::ASSIGNTEMP => {
                let name = s(0);
                self.temp_var = (!name.is_empty() && name != "@Temp").then_some(name);
                Value::Bool(true)
            }
            Func::GETITEM => {
                let index = a
                    .get(1)
                    .map(Value::as_int)
                    .and_then(|i| usize::try_from(i).ok());
                Value::Str(
                    index
                        .and_then(|i| self.prevmenus.get(&s(0))?.buttons.get(i))
                        .map(|b| b.name.clone())
                        .unwrap_or_default(),
                )
            }
            Func::GETPROP => {
                let p = prop_of(a.get(1)?)?;
                if p == Prop::COUNT
                    && let Some(pm) = self.prevmenus.get(&s(0))
                {
                    return Some(Value::Int(pm.buttons.len() as i64));
                }
                self.get_prop(&s(0), p)
            }
            Func::SETPROP => {
                let p = prop_of(a.get(1)?)?;
                let target = s(0);
                let val = a.get(2).cloned().unwrap_or_default();
                Value::Bool(self.apply_set_prop(&target, p, val))
            }
            Func::EXISTS => {
                let target = s(0);
                Value::Bool(self.scene.get(&target).is_some() || self.scene.has_motion(&target))
            }
            Func::VAREXISTS => {
                let n = match raw.first() {
                    Some(Param::Var(n)) if !n.starts_with("____") => n.clone(),
                    _ => s(0),
                };
                Value::Bool(self.lookup(&n).is_some())
            }
            Func::GETVISIBLE => Value::Bool(if let Some(item) = a.get(1) {
                if matches!(item, Value::Str(_)) || usize::try_from(item.as_int()).is_ok() {
                    self.menu_item_flag(&self.visible, &s(0), Some(item), true)
                        && self.scene.get(&s(0)).is_some_and(|o| o.visible())
                } else {
                    false
                }
            } else {
                self.scene.get(&s(0)).is_some_and(|o| o.visible())
            }),
            Func::SETVISIBLE => {
                if let (Some(index), Some(value)) = (a.get(1), a.get(2)) {
                    if !matches!(index, Value::Str(_)) && usize::try_from(index.as_int()).is_err() {
                        return Some(Value::Bool(false));
                    }
                    self.set_menu_item_visible_flag(&s(0), Some(index), value.truthy());
                    Value::Bool(true)
                } else {
                    Value::Bool(self.scene.set(
                        &s(0),
                        Prop::VISIBLE,
                        Value::Bool(a.get(1).is_some_and(|v| v.truthy())),
                    ))
                }
            }
            Func::INCABINET => Value::Bool(
                self.cabinets
                    .values()
                    .any(|objs| objs.iter().any(|o| o.name == s(0))),
            ),
            Func::FILEEXISTS => Value::Bool(self.assets.data().find(&s(0)).is_some()),
            Func::GETHISTORYCOUNT => {
                if let Some(fmt) = a.first().map(Value::as_str).filter(|s| !s.is_empty()) {
                    Value::Int(self.history_pixel_height(Some(&fmt)))
                } else {
                    Value::Int(self.history.len() as i64)
                }
            }
            Func::GETGROUPINDEX => {
                let (group, item_name) = self
                    .prevmenu_button(&s(0), a.get(1))
                    .map(|button| (button.group, button.name.clone()))
                    .unwrap_or((0, String::new()));
                if group != 0 {
                    return Some(Value::Int(i64::from(group)));
                }
                let object = if item_name.is_empty() {
                    self.scene.get(&s(0))
                } else {
                    self.scene.get(&item_name).or_else(|| self.scene.get(&s(0)))
                };
                Value::Int(
                    object
                        .map(|object| object.int(Prop::GROUPINDEX, 0))
                        .unwrap_or(0),
                )
            }
            // docs/livenovel/calc.html: ListCompo(var[, tipo[, padre[, recursivo]]]).
            // Sin padre (o "ALL"): todos. Padre "": frente. Padre "BACKSURFACE": detrás.
            // Tipo 0 / omitido (LT_NONE): todas las clases.
            Func::LISTCOMPO => {
                let raw_type = match a.get(1) {
                    None | Some(Value::Empty) => Some(0u8),
                    Some(v) => u8::try_from(v.as_int()).ok(),
                };
                let parent = a.get(2).map(|v| v.as_str());
                let recursive = a.get(3).map(|v| v.truthy()).unwrap_or(false);
                let list = match raw_type {
                    None => Vec::new(),
                    Some(layer_type)
                        if layer_type == crate::scene::LayerType::Cabinet as u8 =>
                    {
                        match parent.as_deref() {
                            None | Some("") => {
                                let mut names: Vec<String> =
                                    self.cabinets.keys().cloned().collect();
                                names.sort();
                                names
                            }
                            Some(p) if p.eq_ignore_ascii_case("ALL") => {
                                let mut names: Vec<String> =
                                    self.cabinets.keys().cloned().collect();
                                names.sort();
                                names
                            }
                            Some(_) => Vec::new(),
                        }
                    }
                    Some(layer_type) => {
                        if let Some(p) = parent.as_deref()
                            && let Some(cab_objs) = self.cabinets.get(p)
                        {
                            let lt_none = crate::scene::LayerType::None as u8;
                            cab_objs
                                .iter()
                                .filter(|o| layer_type == lt_none || o.layer_type == layer_type)
                                .map(|o| o.name.clone())
                                .collect()
                        } else {
                            self.scene
                                .list_components(layer_type, parent.as_deref(), recursive)
                        }
                    }
                };
                let n = list.len() as i64;
                if let Some(Param::Var(var)) = raw.first() {
                    let var = var.clone();
                    self.assign(
                        &var,
                        Value::Array(list.into_iter().map(Value::Str).collect()),
                    );
                }
                Value::Int(n)
            }
            // Ítems de PrevMenu: (objeto, índice|nombre[, valor]). Nombre e índice a la vez
            // (GetSelected/SetSelected del novel system: オート/スキップ/閉じる).
            Func::SETENABLED | Func::SETSELECTED => {
                let v = a.get(2).map(|v| v.truthy()).unwrap_or(true);
                let menu = s(0);
                if f == Func::SETENABLED {
                    self.set_menu_item_enabled(&menu, a.get(1), v);
                } else {
                    self.set_menu_item_selected(&menu, a.get(1), v);
                }
                Value::Bool(true)
            }
            Func::GETENABLED => {
                Value::Bool(self.menu_item_flag(&self.enabled, &s(0), a.get(1), true))
            }
            Func::GETSELECTED => {
                Value::Bool(self.menu_item_flag(&self.selected, &s(0), a.get(1), false))
            }
            // calc.html: índice del texto en el menú, o -1 si no está.
            Func::INDEXOFMENU => Value::Int(self.menu_label_index(&s(0), &s(1))),
            // Menú: checkmark por índice/nombre (manual LiveNovel GetCheck/SetCheck).
            Func::SETCHECK => {
                let keys = prevmenu_item_keys(self.prevmenus.get(&s(0)), a.get(1));
                let v = a.get(2).map(|v| v.truthy()).unwrap_or(true);
                for key in keys {
                    self.checked.insert((s(0), key), v);
                }
                Value::Bool(true)
            }
            Func::GETCHECK => {
                Value::Bool(self.menu_item_flag(&self.checked, &s(0), a.get(1), false))
            }
            // docs/livenovel/calc.html: el componente pertenece a la superficie delantera.
            Func::INPRIMARY => {
                let name = s(0);
                Value::Bool(
                    self.scene
                        .names()
                        .iter()
                        .any(|component| component == &name),
                )
            }
            Func::DELETESTACK => {
                let Some(index) = a
                    .first()
                    .map(Value::as_int)
                    .and_then(|i| usize::try_from(i).ok())
                else {
                    return Some(Value::Bool(false));
                };
                if index >= self.frames.len() {
                    Value::Bool(false)
                } else {
                    let removed = self.frames.remove(index);
                    if self.frames.is_empty() {
                        self.state = State::Ended;
                    } else if index == self.frames.len()
                        && let Some(saved) = removed.saved_state
                    {
                        self.state = saved;
                        self.reapply_modal_menu();
                    }
                    Value::Bool(true)
                }
            }
            Func::GETHISTORYMAXCOUNT => Value::Int(self.history_max),
            Func::SETHISTORYMAXCOUNT => {
                // LiveMaker signature: SetHistoryMaxCount(format, count)
                let count = if a.len() >= 2 {
                    a[1].as_int()
                } else {
                    a.first().map(|v| v.as_int()).unwrap_or(0)
                };
                self.history_max = count.max(0);
                if self.history_max > 0 {
                    while self.history.len() > self.history_max as usize {
                        self.history.pop_front();
                    }
                }
                Value::Bool(true)
            }
            // docs/livenovel/calc.html: ToScreenX/Y(comp, coord) and ToClientX/Y(comp, coord).
            Func::TOSCREENX | Func::TOSCREENY | Func::TOCLIENTX | Func::TOCLIENTY => {
                if a.len() >= 2 {
                    let (ox, oy) = self
                        .scene
                        .get(&s(0))
                        .map(|o| self.scene.abs_pos(o))
                        .unwrap_or((0.0, 0.0));
                    let coord = a[1].as_int();
                    Value::Int(match f {
                        Func::TOSCREENX => ox.round() as i64 + coord,
                        Func::TOSCREENY => oy.round() as i64 + coord,
                        Func::TOCLIENTX => coord - ox.round() as i64,
                        Func::TOCLIENTY => coord - oy.round() as i64,
                        _ => coord,
                    })
                } else {
                    a.last().cloned().unwrap_or(Value::Int(0))
                }
            }
            // docs/livenovel/calc.html: DBGetTable(index, out_name, out_is_status) -> bool.
            Func::DBGETTABLE if raw.len() >= 2 => {
                let idx = a.first().map(Value::as_int).unwrap_or(-1);
                if idx >= 0
                    && let Some((name, is_status)) = self
                        .db
                        .table_at(idx as usize)
                        .map(|(n, st)| (n.to_string(), st))
                {
                    if let Some(Param::Var(name_var)) = raw.get(1)
                        && !name_var.starts_with("____")
                    {
                        self.assign(name_var, Value::Str(name));
                    }
                    if let Some(Param::Var(status_var)) = raw.get(2)
                        && !status_var.starts_with("____")
                    {
                        self.assign(status_var, Value::Bool(is_status));
                    }
                    Value::Bool(true)
                } else {
                    Value::Bool(false)
                }
            }
            // LiveMaker 3: PushVar("var1", "var2", ...) / PopVar()
            Func::PUSHVAR => {
                let mut frame = Vec::with_capacity(a.len());
                for (i, val) in a.iter().enumerate() {
                    let name = {
                        let s_val = val.as_str();
                        if !s_val.is_empty() {
                            s_val
                        } else if let Some(Param::Var(v)) = raw.get(i)
                            && !v.starts_with("____")
                        {
                            v.clone()
                        } else {
                            continue;
                        }
                    };
                    let prev = self.lookup(&name).cloned();
                    frame.push((name, prev));
                }
                self.var_stack.push(frame);
                Value::Bool(true)
            }
            Func::POPVAR => {
                let Some(frame) = self.var_stack.pop() else {
                    return Some(Value::Bool(false));
                };
                for (name, prev) in frame.into_iter().rev() {
                    if let Some(val) = prev {
                        self.assign(&name, val);
                    } else {
                        if let Some(f) = self.frames.last_mut() {
                            f.locals.remove(&name);
                        }
                        self.globals.remove(&name);
                    }
                }
                Value::Bool(true)
            }
            // docs/livenovel/calc.html: SetCinemaProp(comp, clip, prop, value) / GetCinemaProp
            Func::SETCINEMAPROP => {
                let comp = s(0);
                let clip = s(1);
                let prop_val = a.get(2).cloned().unwrap_or_default();
                let prop_str = prop_val.as_str();
                let prop_id = match &prop_val {
                    Value::Int(n) => Some(*n),
                    Value::Str(s) => s.trim().parse::<i64>().ok(),
                    _ => None,
                };
                let value = a.get(3).map(Value::as_str).unwrap_or_default();
                let result = self
                    .cinema_mut(&comp)
                    .map(|c| c.movie.set_clip_prop(&clip, &prop_str, prop_id, &value));
                if let Some((matched, new_media)) = result {
                    if let Some(media) = new_media
                        && let Some(resolved) =
                            self.assets.data().resolve(&media, crate::assets::IMAGE_EXTS)
                    {
                        self.assets.request(&resolved);
                    }
                    Value::Bool(matched)
                } else {
                    Value::Bool(false)
                }
            }
            Func::GETCINEMAPROP => {
                let comp = s(0);
                let clip = s(1);
                let prop_val = a.get(2).cloned().unwrap_or_default();
                let prop_str = prop_val.as_str();
                let prop_id = match &prop_val {
                    Value::Int(n) => Some(*n),
                    Value::Str(s) => s.trim().parse::<i64>().ok(),
                    _ => None,
                };
                let val = self
                    .cinema(&comp)
                    .and_then(|c| c.movie.get_clip_prop(&clip, &prop_str, prop_id))
                    .unwrap_or_default();
                Value::Str(val)
            }
            // docs/livenovel/calc.html: ExtractFile(files, confirm, dest_dir) -> bool
            Func::EXTRACTFILE => {
                let patterns: Vec<String> = match a.first() {
                    Some(Value::Array(items)) => items.iter().map(Value::as_str).collect(),
                    Some(v) => vec![v.as_str()],
                    None => vec![],
                };
                let dest_dir = a
                    .get(2)
                    .map(Value::as_str)
                    .unwrap_or_default()
                    .replace("{Desktop}\\", "")
                    .replace("{Desktop}/", "")
                    .replace("{MyDocuments}\\", "")
                    .replace("{MyDocuments}/", "");
                let dest_dir = dest_dir.trim_matches(['\\', '/']).to_string();
                Value::Bool(extract_files(self, &patterns, &dest_dir))
            }
            // docs/livenovel/calc.html: LoadTextFile(variable, archivo) deja en la
            // variable un array de una entrada por línea y devuelve verdadero si leyó.
            Func::LOADTEXTFILE => {
                let Some(var) = (match raw.first() {
                    Some(Param::Var(name)) if !name.starts_with("____") => Some(name.clone()),
                    Some(Param::Str(name)) if !name.is_empty() => Some(name.clone()),
                    _ => None,
                }) else {
                    return Some(Value::Bool(false));
                };
                let path = a.get(1).map(Value::as_str).unwrap_or_default();
                let data = self.assets.data().clone();
                let Some(name) = data.resolve(&path, &[".txt"]) else {
                    return Some(Value::Bool(false));
                };
                let started = crate::clock::Instant::now();
                let Some(bytes) = data.read(&name).ok() else {
                    return Some(Value::Bool(false));
                };
                let text = crate::util::cp932(&bytes);
                let lines: Vec<Value> = text
                    .lines()
                    .map(|line| Value::Str(line.to_string()))
                    .collect();
                log::info!(
                    "load text {name}: {} bytes, {} lines in {:.1} ms",
                    bytes.len(),
                    lines.len(),
                    started.elapsed().as_secs_f64() * 1000.0
                );
                self.assign(&var, Value::Array(lines));
                Value::Bool(true)
            }
            Func::DBCREATETABLE..=Func::DBGETRECNO
            | Func::DBCLEARRECORD
            | Func::DBGETTABLECOUNT
            | Func::DBGETTABLE => {
                let d = self.assets.data().clone();
                let load = move |f: &str| {
                    let name = d.resolve(f, &[".tsv", ".txt"])?;
                    let started = crate::clock::Instant::now();
                    let bytes = d.read(&name).ok()?;
                    log::info!(
                        "load table {name}: {} bytes in {:.1} ms",
                        bytes.len(),
                        started.elapsed().as_secs_f64() * 1000.0
                    );
                    Some(crate::util::cp932(&bytes))
                };
                return self.db.call(f, a, &load);
            }
            // **interpretación:** siempre modo ventana lógica (0); no hay exclusive fullscreen LM.
            Func::GETDISPLAYMODE => Value::Int(0),
            Func::GETSAVECAPTION => {
                let slot = a.first().map(|v| v.as_int()).unwrap_or(-1);
                let caption = crate::save::read_save_caption(&self.save_dir, slot);
                Value::Str(caption)
            }
            // script.html `<OPENURL>` / calc OPENURL: abrir en el navegador del SO.
            Func::OPENURL => {
                let url = a.first().map(Value::as_str).unwrap_or_default();
                Value::Bool(open_external_url(&url))
            }
            // calc.html SetWallPaper: wallpaper del SO. Sin API host → FALSE honesto.
            Func::SETWALLPAPER => {
                self.warn_once(
                    "wallpaper:unsupported",
                    "SetWallPaper: desktop wallpaper not supported (returns false)",
                );
                Value::Bool(false)
            }
            // calc.html SaveScreen: captura pantalla → .gal / mem: / save:.
            Func::SAVESCREEN => Value::Bool(self.save_screen(a)),
            // calc.html CopyFile: mem:/save:/host; sobrescribe destino.
            Func::COPYFILE => {
                let src = a.first().map(Value::as_str).unwrap_or_default();
                let dst = a.get(1).map(Value::as_str).unwrap_or_default();
                Value::Bool(copy_file(self, &src, &dst))
            }
            _ => return None,
        })
    }

    fn random(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64
    }
    fn warn_once(&mut self, key: &str, msg: &str) {
        let k = if msg.starts_with("unimplemented function") {
            format!("unimpl:func {key}")
        } else {
            key.to_string()
        };
        self.warn(&k, msg);
    }
}

/// Prefijo `mem:` / `save:` sin distinguir mayúsculas (calc.html).
pub(super) fn strip_vfs_prefix<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    if path.len() >= prefix.len()
        && path.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    {
        Some(&path[prefix.len()..])
    } else {
        None
    }
}

pub(super) fn read_vfs_bytes(vm: &Vm, path: &str) -> Option<Vec<u8>> {
    if let Some(name) = strip_vfs_prefix(path, "mem:") {
        return vm
            .mem_files
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone());
    }
    if let Some(name) = strip_vfs_prefix(path, "save:") {
        return crate::save::read_save_blob(&vm.save_dir, name);
    }
    if crate::save::has_virtual_save_store() {
        return crate::save::read_virtual_user_file(path);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let src_path = if PathBuf::from(path).is_absolute() {
            PathBuf::from(path)
        } else {
            vm.save_dir.join(path.replace('\\', "/"))
        };
        std::fs::read(&src_path).ok()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (vm, path);
        None
    }
}

pub(crate) fn resample_nearest(rgba: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dw as usize) * (dh as usize) * 4];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return out;
    }
    for y in 0..dh as usize {
        let sy = y * sh as usize / dh as usize;
        for x in 0..dw as usize {
            let sx = x * sw as usize / dw as usize;
            let si = (sy * sw as usize + sx) * 4;
            let di = (y * dw as usize + x) * 4;
            if si + 4 <= rgba.len() {
                out[di..di + 4].copy_from_slice(&rgba[si..si + 4]);
            }
        }
    }
    out
}

pub(super) fn write_vfs_bytes(vm: &mut Vm, path: &str, data: &[u8]) -> bool {
    vm.vfs_layout
        .retain(|known_path, _| !known_path.eq_ignore_ascii_case(path));
    if let Some(name) = strip_vfs_prefix(path, "mem:") {
        if name.is_empty() {
            return false;
        }
        vm.mem_files.retain(|k, _| !k.eq_ignore_ascii_case(name));
        vm.mem_files.insert(name.to_string(), data.to_vec());
        vm.vfs_image_cache
            .borrow_mut()
            .retain(|k, _| strip_vfs_prefix(k, "mem:") != Some(name));
        return true;
    }
    if let Some(name) = strip_vfs_prefix(path, "save:") {
        if name.is_empty() {
            return false;
        }
        let ok = crate::save::write_save_blob(&vm.save_dir, name, data).is_ok();
        if ok {
            vm.vfs_image_cache
                .borrow_mut()
                .retain(|k, _| strip_vfs_prefix(k, "save:") != Some(name));
        }
        return ok;
    }
    if let Some(result) = crate::save::write_virtual_user_file(path, data) {
        return match result {
            Ok(()) => true,
            Err(e) => {
                log::warn!("CopyFile virtual write {path:?}: {e}");
                false
            }
        };
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let dst_path = if PathBuf::from(path).is_absolute() {
            PathBuf::from(path)
        } else {
            vm.save_dir.join(path.replace('\\', "/"))
        };
        if let Some(parent) = dst_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::write(&dst_path, data) {
            Ok(()) => true,
            Err(e) => {
                log::warn!("CopyFile write {dst_path:?}: {e}");
                false
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (vm, path, data);
        false
    }
}

/// CopyFile (calc.html): copia mem/save/archivos de host; sobrescribe destino.
fn copy_file(vm: &mut Vm, src: &str, dst: &str) -> bool {
    if src.is_empty() || dst.is_empty() {
        return false;
    }
    let Some(data) = read_vfs_bytes(vm, src) else {
        log::warn!("CopyFile: source not found {src:?}");
        return false;
    };
    write_vfs_bytes(vm, dst, &data)
}

fn wildcard_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.replace('/', "\\").to_lowercase().chars().collect();
    let t: Vec<char> = text.replace('/', "\\").to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut match_t) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            match_t = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            match_t += 1;
            ti = match_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn extract_files(vm: &mut Vm, patterns: &[String], dest_dir: &str) -> bool {
    let mut extracted = false;
    let join_dest = |rel: &str| -> String {
        let base = rel
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(rel)
            .trim_matches(['\\', '/']);
        if dest_dir.is_empty() {
            base.to_string()
        } else {
            format!("{dest_dir}\\{base}")
        }
    };
    for pat in patterns {
        let pat = pat.trim();
        if pat.is_empty() {
            continue;
        }
        if let Some(bytes) = read_vfs_bytes(vm, pat) {
            let rel = strip_vfs_prefix(pat, "mem:")
                .or_else(|| strip_vfs_prefix(pat, "save:"))
                .unwrap_or(pat);
            let dst = join_dest(rel);
            if write_vfs_bytes(vm, &dst, &bytes) {
                extracted = true;
            }
            continue;
        }
        let data = vm.assets.data().clone();
        if pat.contains('*') || pat.contains('?') {
            let names: Vec<String> = data
                .names()
                .into_iter()
                .filter(|n| wildcard_matches(pat, n))
                .cloned()
                .collect();
            for name in names {
                if let Ok(bytes) = data.read(&name) {
                    let dst = join_dest(&name);
                    if write_vfs_bytes(vm, &dst, &bytes) {
                        extracted = true;
                    }
                }
            }
        } else if let Some(resolved) = data.resolve(pat, &[""])
            && let Ok(bytes) = data.read(&resolved)
        {
            let dst = join_dest(&resolved);
            if write_vfs_bytes(vm, &dst, &bytes) {
                extracted = true;
            }
        }
    }
    extracted
}

/// Abre una URL con el manejador del sistema. **fuente primaria** script.html OPENURL.
pub(crate) fn open_external_url(url: &str) -> bool {
    let url = url.trim();
    if url.is_empty() {
        return false;
    }
    #[cfg(target_arch = "wasm32")]
    {
        log::info!("OpenUrl suppressed in browser sandbox: {url}");
        false
    }
    #[cfg(all(not(target_arch = "wasm32"), target_os = "windows"))]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
            .is_ok()
    }
    #[cfg(all(not(target_arch = "wasm32"), target_os = "macos"))]
    {
        std::process::Command::new("open").arg(url).spawn().is_ok()
    }
    #[cfg(all(
        not(target_arch = "wasm32"),
        not(any(target_os = "windows", target_os = "macos"))
    ))]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .is_ok()
    }
}
