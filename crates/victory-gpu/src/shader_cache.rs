//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content, by the translator's
//! version ([`victory_shader::TRANSLATOR_VERSION`]) and by its settings.
//! A rebuild that leaves the version keeps every translation: the store
//! grows by the shaders a change made translate, not by a whole new set
//! each build (16 GB of sets of earlier builds had piled up when the key
//! was the translator's source). Entries go through `victory-pipeline`'s
//! content-addressed cache, which writes them atomically; an entry that
//! does not read back is translated again.
//!
//! Each entry also names the build of the translator that made it (the
//! BLAKE3 of its sources, `build.rs`). One of an earlier build is served
//! as it is, and counted. `victory shaders --refresh` translates it again,
//! keeps the new one and says how many came out different (then the version
//! should have been bumped). `VICTORY_SHADER_FRESH=1` requests the same audit;
//! `VICTORY_SHADER_KEY=source` keys by the translator's
//! source as before (a separate set for each build).
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too, and [`FORMAT`] bumped.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The encoding of entries ([`encode`]), part of the key.
const FORMAT: u32 = 2;

use victory_pipeline::{Cache, CacheKey};
use victory_shader::emit::{HostShader, StaticSampler, UserData};
use victory_shader::resource::RootIndexedView;
use victory_shader::{HwStage, RootType};

pub use victory_shader::emit::gpu::Profile;

static CACHE: OnceLock<Cache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static WRITE_FAILURES: AtomicU64 = AtomicU64::new(0);
/// Hits on entries an earlier build of the translator made (served as they
/// are, or when refreshing translated again); of those translated again,
/// how many came out different.
static STALE: AtomicU64 = AtomicU64::new(0);
static REFRESHED: AtomicU64 = AtomicU64::new(0);
static CHANGED: AtomicU64 = AtomicU64::new(0);

/// The build of the translator (the BLAKE3 of its sources, `build.rs`).
const SOURCE: &str = env!("VICTORY_TRANSLATOR");

/// How cached translations are keyed (`VICTORY_SHADER_KEY`).
fn keyed_by_source() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_SHADER_KEY").is_ok_and(|v| v == "source"))
}

/// Whether to translate entries of an earlier build again.
fn refresh_requested() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SHADER_FRESH").is_some_and(|v| v == "1"))
}

/// Whether the translator was told of a GPU profile's host ([`pin`])
/// instead of this PC's device.
static PINNED: AtomicBool = AtomicBool::new(false);

/// From now on shaders are translated, and cached, as for a host of GPU
/// profile `profile` (`victory shaders --gpu`), whatever device this PC
/// has: no device is opened for them, and one opened later does not
/// change what the translator was told. Call before the first shader.
/// `twins`: raw twins of buffer views, as `VICTORY_RAW_VIEWS` (on unless
/// `0`) gives a run.
pub fn pin(profile: victory_shader::emit::gpu::Profile) -> victory_shader::emit::gpu::Translation {
    let twins = std::env::var_os("VICTORY_RAW_VIEWS").is_none_or(|v| v != "0");
    let t = profile.translation(twins);
    victory_shader::emit::gpu::apply(t);
    victory_shader::emit::set_host_nvidia(matches!(profile, victory_shader::emit::gpu::Profile::Nvidia));
    PINNED.store(true, Ordering::Relaxed);
    t
}

/// Whether [`pin`] was called.
pub(crate) fn pinned() -> bool {
    PINNED.load(Ordering::Relaxed)
}

/// Says once what this run's shaders are translated for, and which GPU
/// profile that is: a cache `victory shaders --gpu <profile>` filled serves
/// a run whose line names that profile (with the same `VICTORY_*` switches).
#[cfg(windows)]
pub(crate) fn say_translation(t: victory_shader::emit::gpu::Translation) {
    let profile = victory_shader::emit::gpu::Profile::of(t).map_or("none", |p| p.name());
    tracing::info!(
        profile,
        dynamic_user_data = victory_shader::emit::dynamic_user_data(),
        "shaders are translated for {t}; the GPU profile with the same translations: {profile} (`victory shaders --gpu {profile}` fills the cache for it)"
    );
}

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    match Cache::open(dir) {
        Ok(cache) => {
            let _ = CACHE.set(cache);
        }
        Err(e) => tracing::warn!(error = %e, "no shader cache"),
    }
}

/// Limits the on-disk shader store in the game process, once per session.
pub fn prune_during_play() {
    let Some(cache) = CACHE.get() else { return };
    let cap_mib = std::env::var("VICTORY_SHADER_CACHE_MAX_MB").ok()
        .and_then(|s| s.parse::<u64>().ok()).unwrap_or(4096);
    if cap_mib == 0 {
        return;
    }
    let budget = cap_mib.saturating_mul(1 << 20);
    if let Err(error) = std::thread::Builder::new().name("victory shader cache maintenance".into()).spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(60));
        match cache.prune(budget, std::time::Duration::from_secs(600)) {
            Ok((removed, bytes)) if removed > 0 || bytes > budget => {
                tracing::info!(removed, remaining_bytes = bytes, budget, "shader cache: disk maintenance");
            }
            Err(error) => tracing::warn!(%error, "shader cache: disk maintenance failed"),
            _ => {}
        }
    }) {
        tracing::warn!(%error, "shader cache: maintenance thread unavailable");
    }
}

/// Cache the geometry stage generated for rectangle-list graphics pipelines.
/// The preparation workers and the game use the same translated inputs.
#[cfg(windows)]
pub(crate) fn rectangle_gs(vs: &[u8], ps: Option<&[u8]>) -> Result<Vec<u8>, victory_shader::ShaderError> {
    let emit = || victory_shader::emit::rect_list_gs(vs, ps);
    match CACHE.get() {
        Some(cache) => cached_rectangle(cache, vs, ps, emit),
        None => emit(),
    }
}

#[cfg(any(windows, test))]
fn rectangle_key(vs: &[u8], ps: Option<&[u8]>) -> victory_pipeline::CacheKey {
    let mut input = blake3::Hasher::new();
    input.update(SOURCE.as_bytes());
    input.update(blake3::hash(vs).as_bytes());
    if let Some(ps) = ps {
        input.update(blake3::hash(ps).as_bytes());
    }
    victory_pipeline::CacheKey::for_input("shader.rectangle-gs", 1, input.finalize().as_bytes())
}

#[cfg(any(windows, test))]
fn cached_rectangle(
    cache: &Cache,
    vs: &[u8],
    ps: Option<&[u8]>,
    emit: impl FnOnce() -> Result<Vec<u8>, victory_shader::ShaderError>,
) -> Result<Vec<u8>, victory_shader::ShaderError> {
    cached_bytes(cache, &rectangle_key(vs, ps), "rectangle geometry shader", emit)
}

/// A mesh shader's translation cut to what one pixel stage declares
/// (`Shader::mesh_for_pixel`), kept on disk: every preparation worker and
/// every run used to translate it again. `what` names the shader and the
/// outputs kept; an empty result is kept too ("no cut to use").
#[cfg(windows)]
pub(crate) fn mesh_cut<E>(what: &[u8], emit: impl FnOnce() -> Result<Vec<u8>, E>) -> Result<Vec<u8>, E> {
    let Some(cache) = CACHE.get() else { return emit() };
    let mut input = blake3::Hasher::new();
    input.update(&build());
    input.update(what);
    let key = victory_pipeline::CacheKey::for_input("shader.mesh-cut", 1, input.finalize().as_bytes());
    cached_bytes(cache, &key, "mesh output cut", emit)
}

/// `emit`'s bytes, from the cache when an entry under `key` checks out.
#[cfg(any(windows, test))]
fn cached_bytes<E>(
    cache: &Cache,
    key: &victory_pipeline::CacheKey,
    what: &str,
    emit: impl FnOnce() -> Result<Vec<u8>, E>,
) -> Result<Vec<u8>, E> {
    let path = cache.path_for(key);
    if let Ok(mut entry) = std::fs::read(&path) {
        if entry.len() >= 32 && entry[..32] == *blake3::hash(&entry[32..]).as_bytes() {
            tracing::debug!("restored a generated {what}");
            return Ok(entry.split_off(32));
        }
        tracing::debug!(file = %path.display(), "rebuilding a corrupt {what} cache entry");
    }
    let code = emit()?;
    let mut entry = Vec::with_capacity(32 + code.len());
    entry.extend_from_slice(blake3::hash(&code).as_bytes());
    entry.extend_from_slice(&code);
    if let Err(error) = cache.store(key, &entry) {
        tracing::debug!(%error, file = %path.display(), "could not cache a generated {what}");
    }
    Ok(code)
}

/// Shaders found in the cache and translated since the start.
pub fn counts() -> (u64, u64, u64) {
    (
        HITS.load(Ordering::Relaxed),
        MISSES.load(Ordering::Relaxed),
        WRITE_FAILURES.load(Ordering::Relaxed),
    )
}

/// Since the start: entries of an earlier build of the translator met,
/// those of them translated again, and those that came out different.
pub fn stale_counts() -> (u64, u64, u64) {
    (STALE.load(Ordering::Relaxed), REFRESHED.load(Ordering::Relaxed), CHANGED.load(Ordering::Relaxed))
}

/// What identifies a translation beside its container: the translator's
/// version (or with `VICTORY_SHADER_KEY=source` its sources), the form of
/// entries, the settings it runs with, and what it was told of the host.
/// Not our executable: a rebuild of anything else used to translate every
/// shader again.
fn build() -> [u8; 32] {
    // The view heap's null slot differs by host GPU: a translation cached
    // without the clamp must not be served (`host_settings` below).
    #[cfg(windows)]
    crate::descriptor::host::probe_view_limit();
    static FIXED: OnceLock<Vec<u8>> = OnceLock::new();
    let fixed = FIXED.get_or_init(|| {
        let limit = victory_shader::emit::loop_limit();
        if limit != victory_shader::emit::DEFAULT_LOOP_LIMIT {
            tracing::warn!(
                limit,
                "VICTORY_SHADER_LOOP_LIMIT: translated loops stop sooner"
            );
        }
        let mut bytes = if keyed_by_source() {
            SOURCE.as_bytes().to_vec()
        } else {
            format!("version {}", victory_shader::TRANSLATOR_VERSION).into_bytes()
        };
        bytes.extend_from_slice(&FORMAT.to_le_bytes());
        bytes.extend_from_slice(&limit.to_le_bytes());
        // Which group barriers wait is part of the translation too.
        bytes.push(victory_shader::emit::group_sync());
        // So are the switches that pick the form of a wave64 program:
        // without them here a run with `VICTORY_WAVE_WIDE=0` was
        // served the translations an earlier run of the same
        // executable had cached with the switch unset.
        for name in [
            "VICTORY_WAVE_WIDE",
            "VICTORY_WAVE_DEEP_SKIPS",
            "VICTORY_WAVE_OWN_BITS",
            "VICTORY_WAVE_LOCAL",
            "VICTORY_LDS_FLAGS",
            "VICTORY_F16_NEAREST",
            "VICTORY_HELPER_OWN",
            "VICTORY_FIRSTLANE_OWN",
            "VICTORY_FIRST_HALF",
            "VICTORY_STRICT_JOINS",
            "VICTORY_MESH_OUTPUT_STRICT",
            "VICTORY_BVH_FENCES",
            "VICTORY_BVH_BOUNDS",
            "VICTORY_HEAP_FIRST_LANE",
            "VICTORY_WAVE32_RETRY",
            "VICTORY_HOST_RT",
        ] {
            bytes.extend_from_slice(name.as_bytes());
            bytes.push(b'=');
            if let Some(value) = std::env::var_os(name) {
                bytes.extend_from_slice(value.as_encoded_bytes());
            }
            bytes.push(0);
        }
        // And which clean-up passes ran over the translated code.
        bytes.extend_from_slice(&victory_shader::emit::shader_opt().to_le_bytes());
        // Renderer port 5 (`VICTORY_PORT_CBV=1`): constant buffers read as raw
        // bytes. Only when on, so the translations cached without it keep
        // their key.
        if victory_shader::emit::constants_raw() {
            bytes.extend_from_slice(b"VICTORY_PORT_CBV=1");
        }
        if victory_shader::emit::wave_local_early() {
            bytes.extend_from_slice(b"VICTORY_WAVE_LOCAL_EARLY=1");
        }
        bytes
    });
    let mut hash = blake3::Hasher::new();
    hash.update(fixed);
    for value in victory_shader::emit::host_settings() {
        hash.update(&value.to_le_bytes());
    }
    if victory_shader::emit::dynamic_user_data() {
        hash.update(b"VICTORY_NVIDIA_DYNAMIC_USER_DATA=1");
    }
    *hash.finalize().as_bytes()
}

/// What tells one set of translations from another ([`build`]).
#[cfg(windows)]
pub(crate) fn translation() -> [u8; 32] {
    build()
}

/// Puts the translation of `container` into the cache before any title asks
/// for it (`victory shaders`): whether it was there already, or why it does
/// not translate. The host is opened first, as a run does: what the card
/// can do decides the form of some programs.
pub fn precompile(container: &[u8], refresh: bool) -> Result<bool, String> {
    // (Not for a GPU profile's translations, [`pin`]: no device is needed.)
    #[cfg(windows)]
    if !pinned() {
        let _ = crate::host::host();
    }
    #[cfg(not(windows))]
    if !pinned() {
        return Err("an explicit GPU profile is required outside Windows".into());
    }
    let translate = |c: &[u8]| victory_shader::emit::translate(c).map_err(|e| e.to_string());
    let Some(cache) = CACHE.get() else {
        translate(container)?;
        return Ok(false);
    };
    let refresh = refresh || refresh_requested();
    let digest = crate::shader_replace::enabled()
        .then(|| blake3::hash(container).to_hex())
        .and_then(|hash| crate::shader_replace::digest(&hash[..16], "compute"));
    let (_, hit) = cached(cache, build(), digest, container, translate, refresh)?;
    // A vertex shader's export program has its own entry. A failed export
    // translation is reported if a graphics pipeline eventually uses it.
    if has_export_program(container) {
        let es = |c: &[u8]| {
            victory_shader::emit::translate_stage(c, Some(HwStage::Es)).map_err(|e| e.to_string())
        };
        let _ = cached(cache, key(Some(HwStage::Es)), None, container, es, refresh);
    }
    Ok(hit)
}

/// The cached original shader. A replacement uses this interface and is
/// applied after lookup, so changing its DXIL need not retranslate the original.
#[cfg(windows)]
pub(crate) fn host_shader_for(container: &[u8], stage: Option<HwStage>, replacement: Option<blake3::Hash>) -> Result<HostShader, String> {
    let translate = |c: &[u8]| victory_shader::emit::translate_stage(c, stage).map_err(|e| e.to_string());
    match CACHE.get() {
        Some(cache) => cached(cache, key(stage), replacement, container, translate, refresh_requested())
            .map(|(shader, _)| shader),
        None => translate(container),
    }
}

/// The original shader was previously stored under a replacement-specific key.
fn previous_replacement_key(base: [u8; 32], digest: blake3::Hash) -> [u8; 32] {
    *blake3::Hasher::new().update(&base).update(digest.as_bytes()).finalize().as_bytes()
}

fn key(stage: Option<HwStage>) -> [u8; 32] {
    match stage {
        None => build(),
        Some(s) => *blake3::Hasher::new()
            .update(&build())
            .update(format!("stage {s:?}").as_bytes())
            .finalize()
            .as_bytes(),
    }
}

/// Whether the container carries an export program (a vertex shader's
/// form for pipelines with a geometry stage, `victory_shader::merged`).
fn has_export_program(container: &[u8]) -> bool {
    use victory_shader::{Container, FourCC};
    Container::parse(container)
        .ok()
        .and_then(|c| c.part(FourCC::DXIL).map(|p| victory_shader::native_programs(p.data)))
        .and_then(Result::ok)
        .is_some_and(|programs| programs.iter().any(|p| p.stage == HwStage::Es))
}

/// The format and hash are the same as the entries prepared by older builds.
fn entry_key(build: &[u8; 32], container: &[u8]) -> CacheKey {
    CacheKey::for_input_parts("shader.dxil", 1, &[build, container])
}

fn cached(
    cache: &Cache,
    build: [u8; 32],
    replacement: Option<blake3::Hash>,
    container: &[u8],
    translate: impl FnOnce(&[u8]) -> Result<HostShader, String>,
    refresh: bool,
) -> Result<(HostShader, bool), String> {
    cached_by(cache, build, replacement, SOURCE, container, translate, refresh)
}

fn cached_by(
    cache: &Cache,
    build: [u8; 32],
    replacement: Option<blake3::Hash>,
    source: &str,
    container: &[u8],
    translate: impl FnOnce(&[u8]) -> Result<HostShader, String>,
    refresh: bool,
) -> Result<(HostShader, bool), String> {
    let key = entry_key(&build, container);
    let read = |key: &CacheKey| {
        use std::io::Read;
        const MAX_ENTRY: u64 = 64 << 20;
        let path = cache.path_for(key);
        let file = std::fs::File::open(&path).ok()?;
        let mut bytes = Vec::new();
        file.take(MAX_ENTRY + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > MAX_ENTRY {
            tracing::warn!(file = %path.display(), "shader cache: oversized entry ignored");
            return None;
        }
        let Some((shader, made_by)) = decode(&bytes) else {
            tracing::warn!(file = %path.display(), "shader cache: corrupt entry ignored");
            return None;
        };
        if bytes.starts_with(LEGACY_MAGIC) {
            let wrapped = encode(&shader, &String::from_utf8_lossy(&made_by));
            store(cache, key, &wrapped);
            return Some((shader, made_by, wrapped));
        }
        Some((shader, made_by, bytes))
    };
    let entry = read(&key).map(|entry| (entry, false)).or_else(|| {
        let legacy = entry_key(&previous_replacement_key(build, replacement?), container);
        read(&legacy).map(|entry| (entry, true))
    });
    let mut old = None;
    if let Some(((shader, made_by, bytes), legacy)) = entry {
        let stale = made_by != source.as_bytes();
        if stale {
            STALE.fetch_add(1, Ordering::Relaxed);
        }
        if stale && refresh {
            old = Some(shader);
        } else {
            if legacy {
                store(cache, &key, &bytes);
            }
            HITS.fetch_add(1, Ordering::Relaxed);
            return Ok((shader, true));
        }
    }

    let shader = translate(container)?;
    MISSES.fetch_add(1, Ordering::Relaxed);
    if let Some(old) = old {
        REFRESHED.fetch_add(1, Ordering::Relaxed);
        if old != shader {
            CHANGED.fetch_add(1, Ordering::Relaxed);
        }
    }
    store(cache, &key, &encode(&shader, source));
    Ok((shader, false))
}

fn store(cache: &Cache, key: &CacheKey, bytes: &[u8]) {
    if let Err(error) = cache.store(key, bytes)
        && WRITE_FAILURES.fetch_add(1, Ordering::Relaxed) == 0
    {
        tracing::warn!(%error, "shader cache could not save an entry; using shaders in memory");
    }
}

const MAGIC: &[u8; 4] = b"VSH3";
const LEGACY_MAGIC: &[u8; 4] = b"VSH2";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Little-endian words and length-prefixed lists, after the build of the
/// translator that made the entry (`source`, length-prefixed).
fn encode(s: &HostShader, source: &str) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    word(&mut out, source.len() as u32);
    out.extend(source.as_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    let hash = blake3::hash(&out);
    out.extend(hash.as_bytes());
    out
}

/// The shader and the build of the translator that made it.
fn decode(bytes: &[u8]) -> Option<(HostShader, Vec<u8>)> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let payload = if bytes.starts_with(MAGIC) {
        let (payload, hash) = bytes.split_at(bytes.len().checked_sub(32)?);
        if blake3::hash(payload).as_bytes() != hash {
            return None;
        }
        payload
    } else if bytes.starts_with(LEGACY_MAGIC) {
        bytes
    } else {
        return None;
    };
    let mut r = Reader(payload);
    r.take(4)?;
    let made_by = r.list()?;
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    r.0.is_empty().then_some((
        HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        },
        made_by,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rectangle_cache_reuses_valid_stages_and_rebuilds_corrupt_entries() {
        let dir = tempfile::tempdir().unwrap();
        let shader = b"geometry bytecode".to_vec();
        let vs = b"vertex bytecode";
        let ps = Some(&b"pixel bytecode"[..]);
        let cache = Cache::open(dir.path()).unwrap();
        assert_eq!(cached_rectangle(&cache, vs, ps, || Ok(shader.clone())).unwrap(), shader);
        let cache = Cache::open(dir.path()).unwrap();
        assert_eq!(cached_rectangle(&cache, vs, ps, || panic!("expected cached stage")).unwrap(), shader);
        assert_ne!(rectangle_key(vs, ps), rectangle_key(vs, None));
        assert_ne!(rectangle_key(vs, ps), rectangle_key(b"other vertex bytecode", ps));

        let path = cache.path_for(&rectangle_key(vs, ps));
        let mut broken = std::fs::read(&path).unwrap();
        broken[32] ^= 1;
        std::fs::write(path, broken).unwrap();
        assert_eq!(cached_rectangle(&cache, vs, ps, || Ok(shader.clone())).unwrap(), shader);
        assert_eq!(cached_rectangle(&cache, vs, ps, || panic!("expected repaired stage")).unwrap(), shader);
    }

    fn shader() -> HostShader {
        HostShader {
            stage: HwStage::Ps,
            dxil: b"DXBC and the rest".to_vec(),
            user_data: vec![UserData {
                index: 8,
                slot: 1,
                root: RootType::Table,
                dword: 0,
            }],
            samplers: vec![[0x400, 0xc0_0000, 0x18f0_0000, 0]],
            static_samplers: vec![StaticSampler::from_words([
                0x400,
                0xc0_0000,
                0x18f0_0000,
                0,
            ])],
            root_cbvs: vec![2],
            root_srvs: vec![0, 3],
            root_uavs: vec![1],
            root_indexed_views: vec![RootIndexedView {
                table_slot: 1,
                constant_slot: 2,
                constant_dword: 3,
                byte_offset: 32,
                shift: 5,
            }],
        }
    }

    #[test]
    fn translations_come_back_from_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [7u8; 32];
        let container = b"a console container".as_slice();
        let runs = AtomicU64::new(0);
        let translate = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        assert_eq!(cached(&cache, build, None, container, translate, false), Ok((shader(), false)));
        assert_eq!(cached(&cache, build, None, container, translate, false), Ok((shader(), true)));
        assert_eq!(runs.load(Ordering::Relaxed), 1, "the second came from disk");

        // Another build translates again.
        assert_eq!(cached(&cache, [8; 32], None, container, translate, false), Ok((shader(), false)));
        assert_eq!(runs.load(Ordering::Relaxed), 2);

        // A damaged entry is a miss, translated and stored again.
        for e in walk(dir.path()) {
            std::fs::write(e, b"VSH2 broken").unwrap();
        }
        assert_eq!(cached(&cache, build, None, container, translate, false), Ok((shader(), false)));
        assert_eq!(runs.load(Ordering::Relaxed), 3);
        assert_eq!(cached(&cache, build, None, container, translate, false), Ok((shader(), true)));
        assert_eq!(runs.load(Ordering::Relaxed), 3);

        // Failures are not stored.
        let fail = |_: &[u8]| Err::<HostShader, _>("unsupported".to_owned());
        assert!(cached(&cache, build, None, b"other", fail, false).is_err());
    }

    fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                files.extend(walk(&e.path()));
            } else {
                files.push(e.path());
            }
        }
        files
    }

    #[test]
    fn entries_round_trip_and_reject_damage() {
        let bytes = encode(&shader(), "made by");
        assert_eq!(decode(&bytes), Some((shader(), b"made by".to_vec())));
        assert_eq!(decode(&bytes[..bytes.len() - 1]), None);
        assert_eq!(decode(&[bytes.as_slice(), &[0]].concat()), None);
        assert_eq!(decode(b"VSH0"), None);
        let mut corrupt = bytes.clone();
        corrupt[8] ^= 1;
        assert!(decode(&corrupt).is_none());
        let mut legacy = bytes[..bytes.len() - 32].to_vec();
        legacy[..4].copy_from_slice(LEGACY_MAGIC);
        assert_eq!(decode(&legacy), Some((shader(), b"made by".to_vec())));
        // Entries of the encoding before the translator's build was in them.
        let mut v1 = bytes.clone();
        v1[3] = b'1';
        assert_eq!(decode(&v1), None);
    }

    #[test]
    fn old_replacement_entries_are_reused_across_replacement_rebuilds() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [7; 32];
        let container = b"the console shader";
        let replacement = blake3::hash(b"first replacement DXIL");
        let legacy = previous_replacement_key(build, replacement);
        // Write the entry under its original path, using the old input layout.
        let input = [&legacy[..], container].concat();
        let old_key = CacheKey::for_input("shader.dxil", 1, &input);
        cache.store(&old_key, &encode(&shader(), SOURCE)).unwrap();
        let unexpected = |_: &[u8]| panic!("expected the saved original shader");

        assert_eq!(cached(&cache, build, Some(replacement), container, unexpected, false), Ok((shader(), true)));
        assert_eq!(cached(&cache, build, Some(blake3::hash(b"rebuilt replacement")), container, unexpected, false), Ok((shader(), true)));
        assert_eq!(cached(&cache, build, None, container, unexpected, false), Ok((shader(), true)));
    }

    #[test]
    fn failed_cache_write_still_returns_the_translation() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [4; 32];
        let container = b"a shader whose cache path cannot be replaced";
        let path = cache.path_for(&entry_key(&build, container));
        std::fs::create_dir_all(&path).unwrap();

        let (_, _, failures) = counts();
        assert_eq!(cached(&cache, build, None, container, |_| Ok(shader()), false), Ok((shader(), false)));
        assert!(counts().2 > failures);
        assert!(path.is_dir());
    }

    /// An entry an earlier build of the translator made, under the same
    /// version: served as it is; when refreshing translated again in its
    /// place, and a different result counted.
    #[test]
    fn entries_of_an_earlier_translator_are_served_or_refreshed() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [9u8; 32];
        let container = b"a container of an earlier build".as_slice();
        let runs = AtomicU64::new(0);
        let old = || {
            let mut s = shader();
            s.dxil = b"the old translation".to_vec();
            s
        };
        let first = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(old())
        };
        assert_eq!(cached_by(&cache, build, None, "build a", container, first, false), Ok((old(), false)));
        let now = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        let (stale, refreshed, changed) = stale_counts();
        // The next build, same version: the old translation, not translated.
        assert_eq!(cached_by(&cache, build, None, "build b", container, now, false), Ok((old(), true)));
        assert_eq!(runs.load(Ordering::Relaxed), 1);
        // Refreshing: translated again and kept.
        assert_eq!(cached_by(&cache, build, None, "build b", container, now, true), Ok((shader(), false)));
        assert_eq!(runs.load(Ordering::Relaxed), 2);
        // Now the entry is this build's: served when refreshing too.
        assert_eq!(cached_by(&cache, build, None, "build b", container, now, true), Ok((shader(), true)));
        assert_eq!(runs.load(Ordering::Relaxed), 2);
        // (Other tests count too; these at least.)
        let (s, r, c) = stale_counts();
        assert!(s >= stale + 2 && r > refreshed && c > changed, "{s} {r} {c}");
    }
}
