//! Validated inline-DXR replacements from the Larp AMD fork. The original
//! translation supplies the interface and console resource-use information.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use victory_shader::emit::sites::{RTAS_VIEWS, SLOT_RT_COUNTS, SLOT_RTAS, USER_RTAS, is_rtas_slot};
use victory_shader::emit::{
    HostShader, ROOT_CBV_SPACE, SAMPLER_SPACE, SLOT_STRIDES, SLOT_TABLE_STRIDES, StaticSampler, USER_DATA_SPACE,
    UserData,
};
use victory_shader::{
    Container, DxilProgram, FourCC, NativeProgram, ResourceType, RootType, ShaderKind,
};

pub(crate) const SLOT_POOL: u8 = 254;
pub(crate) const USER_NULL_SLOT: u32 = 0x114;
pub(crate) const USER_RAW_TWINS: u32 = 0x115;
const TILED_SHADOWS: &str = "191ecaed66eea3b1";
const WATER_TILES: &str = "1aa247ed3653b616";

// Signed without integer and with zero stride is impossible for an ordinary
// view. The translator masks these high bits when it reads an element stride.
#[cfg(any(windows, test))]
pub(crate) const STRUCTURE_STRIDE: u32 = victory_shader::emit::VIEW_SIGNED;

#[cfg(any(windows, test))]
pub(crate) fn clear_structure_stride(word: u32) -> u32 {
    if word == STRUCTURE_STRIDE { 0 } else { word }
}

/// A resource bound by register, as `PSV0` lists it.
#[derive(Debug, Clone, Copy)]
struct Binding {
    /// PSV resource type: 1 sampler, 2 CBV, 3 to 5 SRV (typed, raw,
    /// structured), 6 to 9 UAV (the same, and structured with a counter).
    kind: u32,
    space: u32,
    lower: u32,
    upper: u32,
    /// Whether the resource is a `RaytracingAccelerationStructure` (DXIL
    /// resource kind 16, in the records of `PSV0` version 1 and later; a raw
    /// SRV by its type).
    structure: bool,
}

/// DXIL's resource kind of a `RaytracingAccelerationStructure`.
const KIND_STRUCTURE: u32 = 16;

/// A structure view a replacement declares: the host top level bound at
/// `t<SLOT_RTAS + k> space1` is the one the title's view names that begins
/// at dword `dword` of the descriptor table at root parameter `slot`, as the
/// translation of a substituted walk declares it (`emit::sites`: root SRV
/// `SLOT_RTAS + k` and a user-data dword of kind `USER_RTAS + k` naming the
/// table and dword, which the shader does not read).
///
/// With `positions` (the word after the dword): also the root UAVs
/// `u<SLOT_INSTANCES + k> space1`, the instance array of that top level,
/// `u<SLOT_POOL> space1`, the pool of the bottom levels' copies of their
/// triangles' positions, and `u<SLOT_RT_COUNTS> space1`, the counters the
/// replacement adds to (`crate::rt::POSITION_COUNTS_AT`), all read only but
/// the counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct View {
    k: u8,
    slot: u8,
    dword: u32,
    positions: bool,
}

impl std::fmt::Display for Binding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (class, what) = match self.kind {
            4 if self.structure => ('t', "ray-tracing structure"),
            1 => ('s', "sampler"),
            2 => ('b', "constant buffer"),
            3 => ('t', "typed SRV"),
            4 => ('t', "raw SRV"),
            5 => ('t', "structured SRV"),
            6 => ('u', "typed UAV"),
            7 => ('u', "raw UAV"),
            8 => ('u', "structured UAV"),
            9 => ('u', "structured UAV with a counter"),
            _ => ('?', "resource of unknown type"),
        };
        write!(f, "{what} {class}{}", self.lower)?;
        if self.upper != self.lower {
            write!(f, "..{}", self.upper)?;
        }
        write!(f, " space{}", self.space)
    }
}

struct File {
    bytes: Vec<u8>,
    digest: blake3::Hash,
    bindings: Vec<Binding>,
    views: Vec<View>,
    heap: bool,
    words: Vec<UserData>,
    interface: Option<Interface>,
    path: PathBuf,
}

#[derive(Default)]
struct Interface {
    strides: bool,
    samplers: Vec<([u32; 4], bool)>,
}

pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("VICTORY_SHADER_REPLACE").is_none_or(|v| v != "0")
    })
}

fn folder() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("VICTORY_SHADER_REPLACE") {
        return Ok(path.into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    exe.ancestors()
        .skip(1)
        .take(3)
        .map(|p| p.join("shader-replace"))
        .find(|p| p.is_dir())
        .ok_or_else(|| format!("shader-replace missing for {}", exe.display()))
}

fn file(hash: &str, stage: &str) -> Option<&'static File> {
    if stage != "compute" || !enabled() {
        return None;
    }
    if !matches!(hash, TILED_SHADOWS | WATER_TILES) && !victory_shader::emit::sites::host_rt() {
        return None;
    }
    static FILES: OnceLock<HashMap<String, File>> = OnceLock::new();
    FILES
        .get_or_init(|| {
            let mut files = HashMap::new();
            let dir = folder();
            for hash in env!("VICTORY_RT_PROGRAMS").split_whitespace().filter(|&hash| {
                matches!(hash, TILED_SHADOWS | WATER_TILES) || victory_shader::emit::sites::host_rt()
            }) {
                let result = dir
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|d| if hash == TILED_SHADOWS { load_shadow(d) } else { load(d, hash) });
                match result {
                    Ok(file) => {
                        files.insert(hash.to_owned(), file);
                    }
                    Err(why) => tracing::warn!(hash, "shader replacement unavailable: {why}"),
                }
            }
            if let Ok(dir) = dir {
                tracing::info!(folder = %dir.display(), usable = files.len(), "shader replacements loaded");
            }
            files
        })
        .get(hash)
}

pub(crate) fn digest(hash: &str, stage: &str) -> Option<blake3::Hash> {
    file(hash, stage).map(|f| f.digest)
}

#[derive(Debug, PartialEq, Eq)]
enum ShadowVariant {
    O3,
    Od,
    Skip,
}

fn shadow_variant(value: &str, blackwell: bool, driver: Option<u32>) -> ShadowVariant {
    match value.trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "skip" => ShadowVariant::Skip,
        "1" | "on" | "o3" => ShadowVariant::O3,
        "od" => ShadowVariant::Od,
        _ if blackwell && driver.is_some_and(|n| (61_600..62_100).contains(&n)) => ShadowVariant::Od,
        _ => ShadowVariant::O3,
    }
}

#[cfg(any(windows, test))]
fn nvidia_shadow_adapter(name: &str, version: i64) -> (bool, Option<u32>) {
    let name = name.to_ascii_uppercase();
    let blackwell = name.contains("BLACKWELL")
        || name.contains("RTX 50") && !name.contains("RTX 5000")
            && !name.contains("QUADRO") && !name.contains("ADA");
    let version = (version != 0).then(|| {
        let words = version as u64;
        (((words >> 16) & 0xffff) as u32 % 10) * 10_000 + (words & 0xffff) as u32
    });
    (blackwell, version)
}

fn load_shadow(dir: &Path) -> Result<File, String> {
    let value = std::env::var("VICTORY_NVIDIA_SHADOW_REPLACE").unwrap_or_default();
    #[cfg(windows)]
    let (blackwell, driver) = crate::host::made_host().and_then(|h| h.nvidia_identity())
        .map_or((false, None), |(name, ver)| nvidia_shadow_adapter(&name, ver));
    #[cfg(not(windows))]
    let (blackwell, driver) = (false, None);
    match shadow_variant(&value, blackwell, driver) {
        ShadowVariant::Skip => Err("disabled by VICTORY_NVIDIA_SHADOW_REPLACE".into()),
        ShadowVariant::O3 => load(dir, TILED_SHADOWS),
        ShadowVariant::Od => match load_from(&dir.join("nvidia-od"), dir, TILED_SHADOWS) {
            Ok(file) => {
                tracing::info!(hash = TILED_SHADOWS, ?driver, "shader replacement using -Od shadow variant");
                Ok(file)
            }
            Err(e) if value.trim().eq_ignore_ascii_case("od") && !(blackwell && driver.is_some_and(|n| (61_600..62_100).contains(&n))) => {
                tracing::warn!(hash = TILED_SHADOWS, "requested -Od shadow variant unavailable: {e}; using -O3");
                load(dir, TILED_SHADOWS)
            }
            Err(e) => Err(format!("required -Od shadow variant unavailable: {e}")),
        },
    }
}

fn load(dir: &Path, hash: &str) -> Result<File, String> {
    load_from(dir, dir, hash)
}

fn load_from(dir: &Path, sidecars: &Path, hash: &str) -> Result<File, String> {
    let name = format!("{hash}.compute");
    let path = dir.join(format!("{name}.dxil"));
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let bytes = read(&path)?;
    let c = Container::parse(&bytes).map_err(|e| e.to_string())?;
    let dxil = c.part(FourCC::DXIL).ok_or("missing DXIL")?;
    if c.raw.len() != bytes.len()
        || c.part(FourCC::RTS0).is_some()
        || DxilProgram::parse(dxil.data)
            .map_err(|e| e.to_string())?
            .kind
            != ShaderKind::Compute
    {
        return Err("expected a compute container with the host root signature".into());
    }
    if c.digest == [0; 16] {
        return Err("DXIL has no container digest; rebuild with validation enabled".into());
    }
    let bindings = bindings(&c)?;
    let (views, heap, words) = views(&sidecars.join(format!("{name}.views")))?;
    let inline = bindings.iter().any(|b| b.structure);
    if matches!(hash, TILED_SHADOWS | WATER_TILES) {
        if inline || heap || !views.is_empty() {
            return Err("unexpected RT binding in raster replacement".into());
        }
    } else if !inline || views.is_empty() {
        return Err("missing inline RT structure binding or sidecar".into());
    }
    if heap && !bindings.iter().any(|b| b.kind == 4 && b.space == ROOT_CBV_SPACE && b.lower == u32::from(SLOT_TABLE_STRIDES)) {
        return Err("heap-picked RT replacement lacks structure slot validation".into());
    }
    let side = sidecars.join(format!("{name}.interface"));
    let interface = match std::fs::read_to_string(&side) {
        Ok(text) => Some(read_interface(&text)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", side.display())),
    };
    Ok(File {
        digest: blake3::hash(&bytes),
        bytes,
        bindings,
        views,
        heap,
        words,
        interface,
        path,
    })
}
fn views(path: &Path) -> Result<(Vec<View>, bool, Vec<UserData>), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("unreadable: {e}"))?;
    let mut views: Vec<View> = Vec::new();
    let mut heap = false;
    let mut layout = false;
    let mut words = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if line == "cgbj-layout 1" {
            layout = true;
            continue;
        }
        if let Some(word) = line.strip_prefix("word ") {
            let fields: Vec<_> = word.split_whitespace().collect();
            let [i, s, t, d] = fields.as_slice() else {
                return Err("invalid interface word".into());
            };
            let root = match *t {
                "table" => RootType::Table,
                "constant" => RootType::Constants,
                n => RootType::Other(n.parse().map_err(|_| "invalid user word type")?),
            };
            words.push(UserData {
                index: i.parse().map_err(|_| "invalid word index")?,
                slot: s.parse().map_err(|_| "invalid root slot")?,
                root,
                dword: d.parse().map_err(|_| "invalid root offset")?,
            });
            continue;
        }
        if line == "heap" {
            heap = true;
            continue;
        }
        let bad = |what: &str| {
            format!(
                "line {}: {what} (a line is `<k> <root parameter> <dword>` [positions])",
                n + 1
            )
        };
        let mut words: Vec<&str> = line.split_whitespace().collect();
        let positions = words.len() == 4 && words[3] == "positions";
        if positions {
            words.pop();
        }
        let words: Vec<u32> = words
            .into_iter()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| bad("not three decimal numbers"))?;
        let &[k, slot, dword] = words.as_slice() else {
            return Err(bad("not three numbers"));
        };
        if k >= u32::from(RTAS_VIEWS) {
            return Err(bad(&format!(
                "structure view {k}: there are {RTAS_VIEWS} (t{SLOT_RTAS}..)"
            )));
        }
        let slot = u8::try_from(slot).map_err(|_| bad(&format!("root parameter {slot}")))?;
        if dword % 8 != 0 {
            return Err(bad(&format!(
                "dword {dword} is not the start of a descriptor (a multiple of 8)"
            )));
        }
        if views.iter().any(|v| u32::from(v.k) == k) {
            return Err(bad(&format!("structure view {k} declared twice")));
        }
        views.push(View {
            k: k as u8,
            slot,
            dword,
            positions,
        });
    }
    if !layout {
        return Err("missing CGBJ layout version".into());
    }
    Ok((views, heap, words))
}

fn read_interface(text: &str) -> Result<Interface, String> {
    let mut f = Interface::default();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let bad = |what: &str| format!("line {}: {what}", n + 1);
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["strides"] => f.strides = true,
            ["sampler", at, w @ ..] if (4..=5).contains(&w.len()) => {
                let at: usize = at
                    .parse()
                    .map_err(|_| bad("not a decimal sampler number"))?;
                if at != f.samplers.len() {
                    return Err(bad(&format!(
                        "sampler {at} where s{} comes next",
                        f.samplers.len()
                    )));
                }
                let compare = match w.get(4) {
                    None => false,
                    Some(&"compare") => true,
                    Some(_) => {
                        return Err(bad("the word after the sampler's four is not `compare`"));
                    }
                };
                let mut words = [0u32; 4];
                for (k, word) in w[..4].iter().enumerate() {
                    words[k] = u32::from_str_radix(word.trim_start_matches("0x"), 16)
                        .map_err(|_| bad("a sampler word that is not hex"))?;
                }
                f.samplers.push((words, compare));
            }
            _ => {
                return Err(bad(
                    "not `strides` or `sampler <n> <four hex words> [compare]`",
                ));
            }
        }
    }
    Ok(f)
}

fn bindings(c: &Container) -> Result<Vec<Binding>, String> {
    let psv = c
        .part(FourCC::PSV0)
        .ok_or("no PSV0 part: its bindings cannot be checked")?
        .data;
    let word = |at: usize| {
        psv.get(at..at + 4)
            .map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")))
            .ok_or_else(|| "a PSV0 part cut short".to_owned())
    };
    let info = word(0)? as usize;
    let count = word(4 + info)? as usize;
    if count == 0 {
        return Ok(Vec::new());
    }
    let stride = word(8 + info)? as usize;
    if stride < 16 {
        return Err(format!("PSV0 resource records of {stride} bytes"));
    }
    let records = 12 + info;
    if count > psv.len().saturating_sub(records) / stride {
        return Err("PSV0 resource list exceeds its part".into());
    }
    (0..count)
        .map(|i| {
            let at = records + i * stride;
            Ok(Binding {
                kind: word(at)?,
                space: word(at + 4)?,
                lower: word(at + 8)?,
                upper: word(at + 12)?,
                structure: stride >= 24 && word(at + 16)? == KIND_STRUCTURE,
            })
        })
        .collect()
}

/// Whether the host's root signature declares register `register` of
/// binding `b`'s kind for a stage translated as `host`
/// (`pipeline::host::HostPipeline::new`): user data as root constants at
/// `b0 space0`, root views at `b/t/u<root parameter> space1` (SRVs and UAVs
/// are raw views or, the layer's own, root descriptors), immediate samplers
/// at `s<n> space0`. A structure binds only at a host structure's slot
/// (`t<SLOT_RTAS + k>`), and nothing else does.
fn declared(host: &HostShader, b: &Binding, register: u32) -> bool {
    let root = |slots: &[u8]| {
        b.space == ROOT_CBV_SPACE && u8::try_from(register).is_ok_and(|r| slots.contains(&r))
    };
    match b.kind {
        2 => {
            (b.space == USER_DATA_SPACE && register == 0 && host.user_data_dwords() > 0)
                || root(&host.root_cbvs)
        }
        4 => root(&host.root_srvs) && u8::try_from(register).is_ok_and(is_rtas_slot) == b.structure,
        7 => root(&host.root_uavs),
        1 => b.space == SAMPLER_SPACE && (register as usize) < host.static_samplers.len(),
        _ => false,
    }
}

/// The declared structure views, for the log: `t<slot>=<root parameter>/<dword>`, and
/// `+positions` for one declared with them.
fn views_text(views: &[View]) -> String {
    if views.is_empty() {
        return "none declared".to_owned();
    }
    let positions = |v: &View| {
        if v.positions {
            format!("+positions(u{},u{})", SLOT_RTAS + v.k, SLOT_POOL)
        } else {
            String::new()
        }
    };
    views
        .iter()
        .map(|v| {
            format!(
                "t{}={}/{}{}",
                SLOT_RTAS + v.k,
                v.slot,
                v.dword,
                positions(v)
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn with_views(host: &HostShader, views: &[View]) -> Result<HostShader, String> {
    let mut with = host.clone();
    for v in views {
        if !host
            .user_data
            .iter()
            .any(|u| u.slot == v.slot && u.root == RootType::Table)
        {
            return Err(format!(
                "structure view {} names an undeclared table at root {}",
                v.k, v.slot
            ));
        }
        let root = RootType::Other(USER_RTAS + u32::from(v.k));
        if let Some(u) = host.user_data.iter().find(|u| u.root == root) {
            if (u.slot, u.dword) != (v.slot, v.dword) {
                return Err(format!(
                    "it declares structure view {} at root parameter {} dword {}, the translation at root parameter {} \
                     dword {}",
                    v.k, v.slot, v.dword, u.slot, u.dword
                ));
            }
        } else {
            let index = with
                .user_data
                .iter()
                .map(|u| u.index + 1)
                .max()
                .unwrap_or(0);
            with.user_data.push(UserData {
                index,
                slot: v.slot,
                root,
                dword: v.dword,
            });
        }
        let slot = SLOT_RTAS + v.k;
        if !with.root_srvs.contains(&slot) {
            with.root_srvs.push(slot);
        }
        if v.positions {
            for slot in [SLOT_RTAS + v.k, SLOT_POOL, SLOT_RT_COUNTS] {
                if !with.root_uavs.contains(&slot) {
                    with.root_uavs.push(slot);
                }
            }
        }
    }
    Ok(with)
}

/// Swap code only after every register and user-data mapping has been checked.
/// Returns whether a successful replacement also picks structures from the heap.
pub fn apply(hash: &str, stage: &str, host: &mut HostShader) -> Option<bool> {
    let file = file(hash, stage)?;
    let mut with = with_views(host, &file.views)
        .map_err(|why| tracing::warn!(hash, "shader replacement refused: {why}"))
        .ok()?;
    if file.heap && !with.root_srvs.contains(&SLOT_TABLE_STRIDES) {
        with.root_srvs.push(SLOT_TABLE_STRIDES);
    }
    let contract = host.stage == victory_shader::HwStage::Cs
        && host.user_data.iter().all(|u| u.index > 1)
        && file.words.iter().all(|u| host.user_data.contains(u));
    for (index, kind) in [(0, USER_NULL_SLOT), (1, USER_RAW_TWINS)] {
        with.user_data.push(UserData {
            index,
            slot: 0,
            root: RootType::Other(kind),
            dword: 0,
        });
    }
    let interface = victory_shader::emit::interface(&with);
    if !contract {
        tracing::warn!(hash,%interface,"shader replacement refused: user-data layout differs");
        return None;
    }
    if let Some(b) = file.bindings.iter().find(|b| {
        b.upper < b.lower
            || b.upper - b.lower >= 256
            || (b.lower..=b.upper).any(|r| !declared(&with, b, r))
    }) {
        tracing::warn!(hash,%interface,"shader replacement refused: undeclared binding {b}");
        return None;
    }
    with.dxil.clone_from(&file.bytes);
    *host = with;
    tracing::info!(hash, stage, path=%file.path.display(), blake3=%file.digest,
        structure_views=%views_text(&file.views),heap_structures=file.heap,%interface,"shader replaced");
    Some(file.heap)
}
/// Construct a fallback using the title layout and this program’s sampler declarations.
pub fn without_translation(hash: &str, stage: &str, native: &NativeProgram) -> Option<HostShader> {
    let file = file(hash, stage)?;
    let f = file.interface.as_ref()?;
    let refuse = |why: String| {
        tracing::warn!(hash, stage, file = %file.path.display(), "shader replacement refused: {why}");
        None
    };
    if victory_shader::spill::is_spilled(native) {
        return refuse(
            "the program does not translate and has a spilled user-data table".to_owned(),
        );
    }
    let mut host = HostShader {
        stage: native.stage,
        dxil: Vec::new(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
    };
    for p in &native.layout {
        match p.root {
            RootType::Constants | RootType::Table => {
                for dword in 0..p.sgprs.max(1) {
                    let index = u32::from(p.user_data) + dword;
                    if !host.user_data.iter().any(|u| u.index == index) {
                        host.user_data.push(UserData {
                            index,
                            slot: p.slot,
                            root: p.root,
                            dword,
                        });
                    }
                }
            }
            RootType::Descriptor => {
                let kinds: Vec<ResourceType> = native
                    .used
                    .iter()
                    .filter(|u| u.slot == p.slot && u.root == p.root)
                    .map(|u| u.kind)
                    .collect();
                let list = match kinds.first() {
                    Some(ResourceType::Cbv) => &mut host.root_cbvs,
                    Some(ResourceType::Srv) => &mut host.root_srvs,
                    Some(ResourceType::Uav) => &mut host.root_uavs,
                    _ => {
                        return refuse(format!(
                            "root descriptor parameter {} is read as {kinds:?}",
                            p.slot
                        ));
                    }
                };
                if !list.contains(&p.slot) {
                    list.push(p.slot);
                }
            }
            RootType::ImmediateSampler | RootType::ResourceHeap | RootType::SamplerHeap => {}
            RootType::Other(n) => return refuse(format!("a layout parameter of kind {n}")),
        }
    }
    if f.strides {
        host.root_srvs.push(SLOT_STRIDES);
    }
    for &(words, compare) in &f.samplers {
        let mut s = StaticSampler::from_words(words);
        if compare {
            s.filter |= 0x80;
        }
        host.samplers.push(words);
        host.static_samplers.push(s);
    }
    host.user_data.sort_by_key(|u| u.index);
    tracing::info!(
        hash,
        stage,
        file = %file.path.display(),
        interface = %victory_shader::emit::interface(&host),
        "shader replacement: the program does not translate, the replacement's interface is made from the console \
         layout and its .interface file"
    );
    Some(host)
}

#[cfg(test)]
mod tests {
    #[test]
    fn structure_slot_mark_is_installed_and_removed_without_changing_buffer_strides() {
        let slot = std::cell::Cell::new(0);
        let write_structure = || slot.set(super::STRUCTURE_STRIDE);
        let clear = || slot.set(super::clear_structure_stride(slot.get()));
        let typed = victory_shader::emit::VIEW_INTEGER | victory_shader::emit::VIEW_SIGNED | 4;

        write_structure();
        assert_eq!(slot.get(), 0x4000_0000);
        clear(); // before publishing a non-structure descriptor
        slot.set(typed);
        clear();
        assert_eq!(slot.get(), typed);
        write_structure();
        clear(); // releasing a slot
        assert_eq!(slot.get(), 0);
    }

    #[test]
    fn shadow_variant_uses_od_for_the_affected_blackwell_drivers() {
        use super::{ShadowVariant, nvidia_shadow_adapter, shadow_variant};
        let (blackwell, version) = nvidia_shadow_adapter("NVIDIA GeForce RTX 5090", (16 << 16) | 1642);
        assert_eq!(version, Some(61642));
        assert_eq!(shadow_variant("auto", blackwell, version), ShadowVariant::Od);
        assert_eq!(shadow_variant("auto", blackwell, Some(62099)), ShadowVariant::Od);
        assert_eq!(shadow_variant("auto", blackwell, Some(62100)), ShadowVariant::O3);
        assert!(!nvidia_shadow_adapter("NVIDIA RTX 5000 Ada", 0).0);
        assert_eq!(shadow_variant("o3", blackwell, version), ShadowVariant::O3);
        assert_eq!(shadow_variant("od", false, None), ShadowVariant::Od);
        assert_eq!(shadow_variant("0", blackwell, version), ShadowVariant::Skip);
    }
    use super::*;
    use std::io::Write;

    #[test]
    fn a_larp_views_file_requires_the_cgbj_layout_before_loading() {
        let mut side = tempfile::NamedTempFile::new().unwrap();
        writeln!(side, "0 1 8 positions\nheap").unwrap();
        assert!(views(side.path()).is_err());
        writeln!(side, "cgbj-layout 1\nword 5 1 table 0").unwrap();
        let (views, heap, words) = views(side.path()).unwrap();
        assert!(heap && views[0].positions);
        assert_eq!(
            words,
            [UserData {
                index: 5,
                slot: 1,
                root: RootType::Table,
                dword: 0
            }]
        );
    }

    #[test]
    fn oversized_psv_record_count_is_refused_before_allocation() {
        let data: Vec<u8> = [0, u32::MAX, 24]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let bytes = victory_shader::dxbc::build(&[(FourCC::PSV0, &data)]);
        let container = Container::parse(&bytes).unwrap();
        assert!(bindings(&container).is_err());
    }
}
