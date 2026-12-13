//! NVIDIA's shader heap for this program, through the driver's own
//! per-program profiles (ported from Larp's `nv-profile`, from Darner).
//!
//! NVIDIA's Windows driver keeps the compiled code of every pipeline in a
//! heap of 512 MiB by default. The title under the layer makes far more
//! pipelines than that holds, and the card is then lost: `0x887A0005`
//! (`DXGI_ERROR_DEVICE_REMOVED`, -2005270523) or `0x887A0006`. Driver
//! setting [`SETTING`] (not in NVAPI's header) is the heap's size in bytes;
//! LarpCity's testers found 2048 MiB ends those crashes. It is set here
//! through NVAPI's driver settings calls, which NVIDIA Profile Inspector
//! uses too:
//!
//! - The profile is the one the driver has for the program (by its path or
//!   file name): one a user made by hand is kept and used. With none, the
//!   program's file name is put into a profile of our own ([`PROFILE`]).
//! - Writing the driver's settings needs administrator rights: NVAPI answers
//!   `NVAPI_INVALID_USER_PRIVILEGE` (-137) otherwise, and the game is not
//!   started as administrator. So the write is the command
//!   `victory nv-profile [--mb 1024|2048]` ([`command`]), which the launcher
//!   and the in-game menu run as administrator (one prompt of Windows').
//! - At each start ([`apply`]) the layer reads the setting and, when it is
//!   under [`DEFAULT_MB`] and is not a size the user chose, tries the same
//!   write; refused, it says in the log how to do it once.
//! - The change is the user's driver configuration: it stays when the
//!   program is gone. `victory nv-profile --remove` deletes our profile.
//!
//! The driver reads the profile when the program starts: a change applies
//! from the next start. Nothing is done under Wine, whose driver has no such
//! database, nor where the driver is not NVIDIA's. `VICTORY_NVPROFILE=0`
//! leaves the driver's settings alone at the start.

use std::ffi::c_void;


/// `nvapi_QueryInterface`.
type Query = unsafe extern "C" fn(u32) -> *mut c_void;

/// `NvAPI_Initialize`'s number.
const INITIALIZE: u32 = 0x0150_E828;

/// NVAPI's `MAKE_NVAPI_VERSION`: the structure's size and version 1.
const fn version<T>() -> u32 {
    size_of::<T>() as u32 | 1 << 16
}

/// NVAPI's lookup, with NVAPI initialised; `Err` without NVIDIA's driver.
fn interface() -> Result<Query, String> {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    static QUERY: OnceLock<Result<Query, String>> = OnceLock::new();
    QUERY
        .get_or_init(|| {
            let name: Vec<u16> = "nvapi64.dll\0".encode_utf16().collect();
            // SAFETY: a terminated name.
            let module = unsafe { LoadLibraryW(name.as_ptr()) };
            if module.is_null() {
                return Err("no nvapi64.dll: the card's driver is not NVIDIA's".into());
            }
            // SAFETY: a loaded module and a terminated name.
            let query = unsafe { GetProcAddress(module, c"nvapi_QueryInterface".as_ptr().cast()) }
                .ok_or("nvapi64.dll has no nvapi_QueryInterface")?;
            // SAFETY: the export is of that signature.
            let query: Query = unsafe { std::mem::transmute(query) };
            // SAFETY: as above.
            let initialize = unsafe { query(INITIALIZE) };
            if initialize.is_null() {
                return Err("NVAPI has no NvAPI_Initialize".into());
            }
            // SAFETY: NVAPI's initialisation, which takes nothing.
            let status = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(initialize)() };
            if status != 0 {
                return Err(format!("NvAPI_Initialize: status {status}"));
            }
            Ok(query)
        })
        .clone()
}

/// Whether this process runs under Wine (ntdll has `wine_get_version`).
pub(crate) fn on_wine() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
    // SAFETY: a terminated name; ntdll is loaded in every process.
    let ntdll = unsafe { GetModuleHandleW(name.as_ptr()) };
    // SAFETY: a loaded module and a terminated name.
    !ntdll.is_null() && unsafe { GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()) }.is_some()
}

/// NVAPI's driver settings functions, by their numbers for
/// `nvapi_QueryInterface` (`nvapi_interface.h`).
const CREATE_SESSION: u32 = 0x0694_D52E;
const DESTROY_SESSION: u32 = 0xDAD9_CFF8;
const LOAD_SETTINGS: u32 = 0x375D_BD6B;
const SAVE_SETTINGS: u32 = 0xFCBC_7E14;
const CREATE_PROFILE: u32 = 0xCC17_6068;
const FIND_PROFILE_BY_NAME: u32 = 0x7E4A_9A0B;
const CREATE_APPLICATION: u32 = 0x4347_A9DE;
const FIND_APPLICATION_BY_NAME: u32 = 0xEEE5_66B2;
const SET_SETTING: u32 = 0x577D_D202;
const GET_SETTING: u32 = 0x73BF_8338;
const DELETE_PROFILE: u32 = 0x1709_3206;

/// The setting: the size of the driver's shader heap, in bytes (a DWORD).
pub const SETTING: u32 = 0x001A_BC0F;
/// The sizes offered, MiB; the first is what the driver has without one.
pub const SIZES_MB: [u32; 2] = [1024, 2048];
/// The size the command and the start set.
pub const DEFAULT_MB: u32 = 2048;

/// The profile a program with none is put into.
const PROFILE: &str = "VIctory";

/// `NvAPI_Status` values with a meaning here.
const SETTING_NOT_FOUND: i32 = -160;
const PROFILE_NOT_FOUND: i32 = -163;
const EXECUTABLE_NOT_FOUND: i32 = -166;
const INVALID_USER_PRIVILEGE: i32 = -137;

/// `NvAPI_UnicodeString`.
type Text = [u16; 2048];

/// `NVDRS_PROFILE_V1`.
#[repr(C)]
struct Profile {
    version: u32,
    name: Text,
    gpu_support: u32,
    is_predefined: u32,
    applications: u32,
    settings: u32,
}

/// `NVDRS_APPLICATION_V1`.
#[repr(C)]
struct Application {
    version: u32,
    is_predefined: u32,
    name: Text,
    friendly_name: Text,
    launcher: Text,
}

/// A value of `NVDRS_SETTING_V1`: a union whose largest member is the
/// binary one (a length and 4096 bytes), packed to 4; a DWORD is its first
/// four bytes.
#[repr(C)]
struct Value {
    dword: u32,
    rest: [u8; 4096],
}

/// `NVDRS_SETTING_V1` (packed to 4, which these fields are without it).
#[repr(C)]
struct Setting {
    version: u32,
    name: Text,
    id: u32,
    /// `NVDRS_SETTING_TYPE`: 0 is a DWORD.
    kind: u32,
    location: u32,
    is_current_predefined: u32,
    is_predefined_valid: u32,
    predefined: Value,
    current: Value,
}

const _: () = assert!(
    size_of::<Profile>() == 4116 && size_of::<Application>() == 12296 && size_of::<Setting>() == 12320
);

type Handle = *mut c_void;

/// The functions, each with its signature from NVAPI's header.
struct Api {
    create_session: unsafe extern "C" fn(*mut Handle) -> i32,
    destroy_session: unsafe extern "C" fn(Handle) -> i32,
    load_settings: unsafe extern "C" fn(Handle) -> i32,
    save_settings: unsafe extern "C" fn(Handle) -> i32,
    create_profile: unsafe extern "C" fn(Handle, *mut Profile, *mut Handle) -> i32,
    find_profile_by_name: unsafe extern "C" fn(Handle, *mut u16, *mut Handle) -> i32,
    create_application: unsafe extern "C" fn(Handle, Handle, *mut Application) -> i32,
    find_application_by_name: unsafe extern "C" fn(Handle, *mut u16, *mut Handle, *mut Application) -> i32,
    set_setting: unsafe extern "C" fn(Handle, Handle, *mut Setting) -> i32,
    get_setting: unsafe extern "C" fn(Handle, Handle, u32, *mut Setting) -> i32,
    delete_profile: unsafe extern "C" fn(Handle, Handle) -> i32,
}

/// A session of the settings database, ended when dropped.
struct Session<'a> {
    api: &'a Api,
    handle: Handle,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        // SAFETY: the session this made.
        unsafe { (self.api.destroy_session)(self.handle) };
    }
}

/// The shader heap this program had at its start, MiB ([`NOT_NVIDIA`]: no
/// NVIDIA driver settings here; 0: not read yet).
static HEAP_MB: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
const NOT_NVIDIA: u32 = u32::MAX;

/// The shader heap this program started with, MiB: `None` without NVIDIA's
/// driver settings (or not read yet).
pub(crate) fn heap_at_start() -> Option<u32> {
    let mb = HEAP_MB.load(std::sync::atomic::Ordering::Relaxed);
    (mb != 0 && mb != NOT_NVIDIA).then_some(mb)
}

/// What [`write`] found or did for one program.
pub struct Done {
    /// The program's file name.
    pub program: String,
    /// The program was in no profile and was put into [`PROFILE`].
    pub added: bool,
    /// The setting's value in the profile before (0: not set), and now.
    pub before: u32,
    pub now: u32,
}

/// Why [`write`] did not finish: the step, and NVAPI's status where a call
/// refused (0 otherwise).
struct Refused {
    why: String,
    status: i32,
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Self { why, status: 0 }
    }
}

impl From<&str> for Refused {
    fn from(why: &str) -> Self {
        why.to_owned().into()
    }
}

/// `text` as NVAPI takes a string; `None` if it does not fit.
fn text(text: &str) -> Option<Box<Text>> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut out: Box<Text> = Box::new([0; 2048]);
    // One unit at least stays the terminator.
    out.get_mut(..units.len()).filter(|_| units.len() < 2048)?.copy_from_slice(&units);
    Some(out)
}

/// A structure of NVAPI's, zeroed.
fn zeroed<T>() -> Box<T> {
    // SAFETY: called for the structures above, plain integers throughout.
    Box::new(unsafe { std::mem::zeroed() })
}

/// The functions; `Err` where NVAPI or its driver is not there.
fn load() -> Result<Api, String> {
    let query = interface()?;
    let find = |id: u32, name: &str| {
        // SAFETY: NVAPI's one export, which takes a function's number and
        // returns the function or null.
        let f = unsafe { query(id) };
        if f.is_null() { Err(format!("NVAPI has no {name}")) } else { Ok(f) }
    };
    // SAFETY: each is NVAPI's function of that number, with its signature
    // from NVAPI's header.
    let api = unsafe {
        Api {
            create_session: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut Handle) -> i32>(find(
                CREATE_SESSION,
                "NvAPI_DRS_CreateSession",
            )?),
            destroy_session: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Handle) -> i32>(find(
                DESTROY_SESSION,
                "NvAPI_DRS_DestroySession",
            )?),
            load_settings: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Handle) -> i32>(find(
                LOAD_SETTINGS,
                "NvAPI_DRS_LoadSettings",
            )?),
            save_settings: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Handle) -> i32>(find(
                SAVE_SETTINGS,
                "NvAPI_DRS_SaveSettings",
            )?),
            create_profile: std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(Handle, *mut Profile, *mut Handle) -> i32,
            >(find(CREATE_PROFILE, "NvAPI_DRS_CreateProfile")?),
            find_profile_by_name: std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(Handle, *mut u16, *mut Handle) -> i32,
            >(find(FIND_PROFILE_BY_NAME, "NvAPI_DRS_FindProfileByName")?),
            create_application: std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(Handle, Handle, *mut Application) -> i32,
            >(find(CREATE_APPLICATION, "NvAPI_DRS_CreateApplication")?),
            find_application_by_name: std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(Handle, *mut u16, *mut Handle, *mut Application) -> i32,
            >(find(FIND_APPLICATION_BY_NAME, "NvAPI_DRS_FindApplicationByName")?),
            set_setting: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Handle, Handle, *mut Setting) -> i32>(
                find(SET_SETTING, "NvAPI_DRS_SetSetting")?,
            ),
            get_setting: std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(Handle, Handle, u32, *mut Setting) -> i32,
            >(find(GET_SETTING, "NvAPI_DRS_GetSetting")?),
            delete_profile: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Handle, Handle) -> i32>(find(
                DELETE_PROFILE,
                "NvAPI_DRS_DeleteProfile",
            )?),
        }
    };
    Ok(api)
}

/// `Ok` for status 0, else the call and its status.
fn ok(status: i32, call: &str) -> Result<(), Refused> {
    if status == 0 { Ok(()) } else { Err(Refused { why: format!("{call}: status {status}"), status }) }
}

/// What a write asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Want {
    /// This size, in bytes.
    Exact(u32),
    /// [`DEFAULT_MB`] where the value is under it and not one of
    /// [`SIZES_MB`] (a size the user chose, or the 1 GiB earlier builds set).
    Start,
}

/// The value to write where the profile has `before` (0: not set).
fn wanted(want: Want, before: u32) -> u32 {
    match want {
        Want::Exact(bytes) => bytes,
        Want::Start if before >= DEFAULT_MB << 20 || SIZES_MB.iter().any(|&mb| before == mb << 20) => before,
        Want::Start => DEFAULT_MB << 20,
    }
}

/// A session of the settings database, loaded.
fn session(api: &Api) -> Result<Session<'_>, Refused> {
    let mut handle: Handle = std::ptr::null_mut();
    // SAFETY: an out pointer for the session's handle.
    ok(unsafe { (api.create_session)(&mut handle) }, "NvAPI_DRS_CreateSession")?;
    let session = Session { api, handle };
    // SAFETY: the session.
    ok(unsafe { (api.load_settings)(session.handle) }, "NvAPI_DRS_LoadSettings")?;
    Ok(session)
}

/// The profile the driver has for program `name` (a path or a file name),
/// if any.
fn profile_of(session: &Session<'_>, name: &str) -> Result<Option<Handle>, Refused> {
    let mut name = text(name).ok_or("a program's name does not fit an NVAPI string")?;
    let mut profile: Handle = std::ptr::null_mut();
    let mut application = zeroed::<Application>();
    application.version = version::<Application>();
    // SAFETY: the session, a terminated string of NVAPI's length, and out
    // pointers for the profile and the application's record.
    let found = unsafe {
        (session.api.find_application_by_name)(session.handle, name.as_mut_ptr(), &mut profile, &mut *application)
    };
    if found == EXECUTABLE_NOT_FOUND {
        return Ok(None);
    }
    ok(found, "NvAPI_DRS_FindApplicationByName")?;
    Ok(Some(profile))
}

/// Our profile, if the driver has it.
fn ours(session: &Session<'_>) -> Result<Option<Handle>, Refused> {
    let mut name = text(PROFILE).expect("a short name");
    let mut profile: Handle = std::ptr::null_mut();
    // SAFETY: the session, a terminated string and an out pointer.
    let status = unsafe { (session.api.find_profile_by_name)(session.handle, name.as_mut_ptr(), &mut profile) };
    if status == PROFILE_NOT_FOUND {
        return Ok(None);
    }
    ok(status, "NvAPI_DRS_FindProfileByName")?;
    Ok(Some(profile))
}

/// The setting's value in `profile` (0: not set).
fn value(session: &Session<'_>, profile: Handle) -> Result<u32, Refused> {
    let mut setting = zeroed::<Setting>();
    setting.version = version::<Setting>();
    // SAFETY: the session, the profile and an out structure.
    let status = unsafe { (session.api.get_setting)(session.handle, profile, SETTING, &mut *setting) };
    match status {
        0 if setting.kind == 0 => Ok(setting.current.dword),
        0 => Err(format!("the setting is of type {}, not a DWORD", setting.kind).into()),
        SETTING_NOT_FOUND => Ok(0),
        _ => Err(Refused { why: format!("NvAPI_DRS_GetSetting: status {status}"), status }),
    }
}

/// This program's path and file name.
fn this_program() -> Result<(String, String), Refused> {
    let path = std::env::current_exe().map_err(|e| format!("the program's path: {e}"))?;
    let file = path.file_name().and_then(|n| n.to_str()).ok_or("the program's file name is not text")?.to_owned();
    let path = path.to_str().ok_or("the program's path is not text")?.to_owned();
    Ok((path, file))
}

/// Has the setting as `want` says in the profile of this program and of
/// each program in `more` (file names), through `api` (the module's comment).
fn write(api: &Api, want: Want, more: &[String]) -> Result<Vec<Done>, Refused> {
    let session = session(api)?;
    let (path, file) = this_program()?;
    let mut programs = vec![(path, file)];
    programs.extend(more.iter().filter(|m| !m.is_empty()).map(|m| (m.clone(), m.clone())));
    let mut done = Vec::new();
    let mut changed = false;
    for (lookup, file) in programs {
        let (profile, added) = match profile_of(&session, &lookup)? {
            Some(profile) => (profile, false),
            None => {
                let profile = match ours(&session)? {
                    Some(profile) => profile,
                    None => {
                        let mut made = zeroed::<Profile>();
                        made.version = version::<Profile>();
                        made.name = *text(PROFILE).expect("a short name");
                        let mut profile: Handle = std::ptr::null_mut();
                        // SAFETY: the session, the profile's description and an out pointer.
                        ok(
                            unsafe { (api.create_profile)(session.handle, &mut *made, &mut profile) },
                            "NvAPI_DRS_CreateProfile",
                        )?;
                        profile
                    }
                };
                let mut application = zeroed::<Application>();
                application.version = version::<Application>();
                application.name = *text(&file).ok_or("a program's file name does not fit an NVAPI string")?;
                // SAFETY: the session, the profile and the application's record.
                ok(
                    unsafe { (api.create_application)(session.handle, profile, &mut *application) },
                    "NvAPI_DRS_CreateApplication",
                )?;
                (profile, true)
            }
        };
        let before = value(&session, profile)?;
        let now = wanted(want, before);
        if now != before {
            let mut setting = zeroed::<Setting>();
            setting.version = version::<Setting>();
            setting.id = SETTING;
            setting.current.dword = now;
            // SAFETY: the session, the profile and the setting.
            ok(unsafe { (api.set_setting)(session.handle, profile, &mut *setting) }, "NvAPI_DRS_SetSetting")?;
        }
        changed |= added || now != before;
        done.push(Done { program: file, added, before, now });
    }
    if changed {
        // SAFETY: the session.
        ok(unsafe { (api.save_settings)(session.handle) }, "NvAPI_DRS_SaveSettings")?;
    }
    Ok(done)
}

/// What [`ensure`] or [`remove`] found or did.
pub enum Outcome {
    /// No NVAPI driver settings here (Wine, another card's driver): why.
    NotHere(String),
    /// What was found or written, per program.
    Done(Vec<Done>),
    /// A step failed: why, and whether it was refused for want of
    /// administrator rights.
    Refused { why: String, needs_administrator: bool },
}

fn refused(r: Refused) -> Outcome {
    Outcome::Refused { why: r.why, needs_administrator: r.status == INVALID_USER_PRIVILEGE }
}

/// The driver's settings calls here, or why there are none.
fn here() -> Result<Api, String> {
    if on_wine() {
        return Err("under Wine, whose driver has no settings database".to_owned());
    }
    load()
}

/// Has the setting as `want` says for this program and `more`.
pub fn ensure(want: Want, more: &[String]) -> Outcome {
    match here() {
        Err(why) => Outcome::NotHere(why),
        Ok(api) => write(&api, want, more).map_or_else(refused, Outcome::Done),
    }
}

/// The shader heap the driver has for this program, MiB: `Err` without
/// NVIDIA's driver settings, `Ok(None)` for the driver's default. Needs no
/// administrator rights.
pub fn read_mb() -> Result<Option<u32>, String> {
    let api = here()?;
    let session = session(&api).map_err(|r| r.why)?;
    let (path, _) = this_program().map_err(|r| r.why)?;
    let Some(profile) = profile_of(&session, &path).map_err(|r| r.why)? else { return Ok(None) };
    let bytes = value(&session, profile).map_err(|r| r.why)?;
    Ok((bytes != 0).then_some(bytes >> 20))
}

/// Whether the start would raise the heap this program has
/// ([`Want::Start`]): `Ok(true)` when it is below [`DEFAULT_MB`] and not a
/// size the user chose. Needs no administrator rights.
pub fn needs_raise() -> Result<bool, String> {
    let api = here()?;
    let session = session(&api).map_err(|r| r.why)?;
    let (path, _) = this_program().map_err(|r| r.why)?;
    let before = match profile_of(&session, &path).map_err(|r| r.why)? {
        Some(profile) => value(&session, profile).map_err(|r| r.why)?,
        None => 0,
    };
    Ok(wanted(Want::Start, before) != before)
}

/// Deletes our profile ([`PROFILE`]): whether it was there. A profile a
/// user made by hand is left as it is.
pub fn remove() -> Result<bool, Outcome> {
    let api = here().map_err(Outcome::NotHere)?;
    let session = session(&api).map_err(refused)?;
    let Some(profile) = ours(&session).map_err(refused)? else { return Ok(false) };
    // SAFETY: the session and its profile.
    ok(unsafe { (api.delete_profile)(session.handle, profile) }, "NvAPI_DRS_DeleteProfile").map_err(refused)?;
    // SAFETY: the session.
    ok(unsafe { (api.save_settings)(session.handle) }, "NvAPI_DRS_SaveSettings").map_err(refused)?;
    Ok(true)
}

fn mib(bytes: u32) -> String {
    if bytes == 0 { "the driver's default (512 MiB)".to_owned() } else { format!("{} MiB", bytes >> 20) }
}

/// Before the host device is made ([`Want::Start`]). What was found or done
/// is said in one line; a refusal says how to do it once.
pub(crate) fn apply() {
    // What the overlay says (`crate::overlay::perf`): read whatever is done next.
    match read_mb() {
        Ok(mb) => HEAP_MB.store(mb.unwrap_or(512), std::sync::atomic::Ordering::Relaxed),
        Err(_) => HEAP_MB.store(NOT_NVIDIA, std::sync::atomic::Ordering::Relaxed),
    }
    if std::env::var("VICTORY_NVPROFILE").is_ok_and(|v| v.trim() == "0") {
        return;
    }
    match ensure(Want::Start, &[]) {
        Outcome::NotHere(why) => tracing::debug!(why, "NVIDIA shader heap: nothing set, no NVAPI driver settings here"),
        Outcome::Done(done) => {
            for d in done {
                if d.before == d.now {
                    tracing::info!(program = d.program, size = mib(d.now), "NVIDIA shader heap");
                } else {
                    tracing::info!(
                        program = d.program,
                        before = mib(d.before),
                        now = mib(d.now),
                        "NVIDIA shader heap set; it applies from the next start"
                    );
                }
            }
        }
        Outcome::Refused { why, needs_administrator } => tracing::warn!(
            why,
            "NVIDIA shader heap: not raised to {DEFAULT_MB} MiB{}. Without it the game can crash with 0x887A0005 \
             (device removed). Fix once: the launcher's Fix NVIDIA crashes, or `victory.exe nv-profile` from an \
             administrator PowerShell",
            if needs_administrator { ", which needs administrator rights" } else { "" }
        ),
    }
}

/// `victory nv-profile [--mb 1024|2048] [--exe name]... | --remove |
/// --check`, said on standard output. The exit code: 0 done (now or
/// before), 1 a step failed, 2 the write needs administrator rights (with
/// `--check`: the heap would be raised), 3 nothing to do here (no NVIDIA
/// driver settings).
pub fn command(mb: Option<u32>, remove_profile: bool, check: bool, more: &[String]) -> i32 {
    if check {
        return match needs_raise() {
            Ok(false) => {
                println!("NVIDIA shader heap: set");
                0
            }
            Ok(true) => {
                println!("NVIDIA shader heap: below {DEFAULT_MB} MiB; `victory nv-profile` as administrator raises it");
                2
            }
            Err(why) => {
                println!("NVIDIA shader heap: nothing to check here ({why})");
                3
            }
        };
    }
    let outcome = if remove_profile {
        match remove() {
            Ok(there) => {
                println!(
                    "NVIDIA shader heap: {}",
                    if there { "profile \"VIctory\" removed" } else { "no profile \"VIctory\" to remove" }
                );
                return 0;
            }
            Err(outcome) => outcome,
        }
    } else {
        let mb = mb.unwrap_or(DEFAULT_MB);
        if !SIZES_MB.contains(&mb) {
            println!("NVIDIA shader heap: --mb takes {} or {}", SIZES_MB[0], SIZES_MB[1]);
            return 1;
        }
        ensure(Want::Exact(mb << 20), more)
    };
    match outcome {
        Outcome::NotHere(why) => {
            println!("NVIDIA shader heap: nothing to set here ({why})");
            3
        }
        Outcome::Done(done) => {
            for d in done {
                let profile = if d.added { format!(" (put into profile \"{PROFILE}\")") } else { String::new() };
                if d.before == d.now {
                    println!("NVIDIA shader heap for {}{profile}: {} already", d.program, mib(d.now));
                } else {
                    println!("NVIDIA shader heap for {}{profile}: {} -> {}", d.program, mib(d.before), mib(d.now));
                }
            }
            println!("Start the game again for it to apply.");
            0
        }
        Outcome::Refused { why, needs_administrator: true } => {
            println!("NVIDIA shader heap: needs administrator rights ({why}). Run this from an administrator PowerShell.");
            2
        }
        Outcome::Refused { why, needs_administrator: false } => {
            println!("NVIDIA shader heap: could not be written ({why})");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_raises_only_sizes_nobody_chose() {
        const MIB: u32 = 1 << 20;
        assert_eq!(wanted(Want::Start, 0), 2048 * MIB);
        assert_eq!(wanted(Want::Start, 512 * MIB), 2048 * MIB);
        assert_eq!(wanted(Want::Start, 0x6000_0000), 2048 * MIB);
        assert_eq!(wanted(Want::Start, 1024 * MIB), 1024 * MIB);
        assert_eq!(wanted(Want::Start, 2048 * MIB), 2048 * MIB);
        assert_eq!(wanted(Want::Start, 0xC000_0000), 0xC000_0000);
        assert_eq!(wanted(Want::Exact(1024 * MIB), 2048 * MIB), 1024 * MIB);
    }
}
