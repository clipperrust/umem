use std::path::Path;

#[cfg(windows)]
use anyhow::Context;
use anyhow::Result;

use crate::{Console, Unimplemented};

#[cfg(any(windows, test))]
#[path = "fsr_4k.rs"]
mod fsr_4k;

#[cfg(any(windows, test))]
fn runtime_dir(
    explicit: Option<std::path::PathBuf>,
    executable: Option<&Path>,
    vendor: &str,
    entry_dll: &str,
) -> Option<std::path::PathBuf> {
    explicit.or_else(|| {
        let dir = executable?.parent()?.join("upscalers").join(vendor);
        dir.join(entry_dll).is_file().then_some(dir)
    })
}

#[cfg(test)]
#[test]
fn runtime_search_prefers_overrides_and_finds_installed_dlls() {
    let root = tempfile::tempdir().unwrap();
    let exe = root.path().join("victory.exe");
    let dir = root.path().join("upscalers/amd");
    let override_dir = root.path().join("custom");
    let dll = "amd_fidelityfx_upscaler_dx12.dll";
    assert_eq!(runtime_dir(None, Some(&exe), "amd", dll), None);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(dll), []).unwrap();
    assert_eq!(runtime_dir(None, Some(&exe), "amd", dll), Some(dir));
    assert_eq!(runtime_dir(Some(override_dir.clone()), Some(&exe), "amd", dll), Some(override_dir));
}

#[cfg(any(windows, test))]
const SKIP_CPU_CHECK_ENV: &str = "VICTORY_SKIP_CPU_CHECK";

#[cfg(any(windows, test))]
fn skip_cpu_check(value: Option<&str>) -> bool {
    value == Some("1")
}

#[cfg(any(windows, test))]
fn check_cpu_features_with(has_avx2: bool, skip_env: Option<&str>) -> Result<()> {
    if has_avx2 || skip_cpu_check(skip_env) {
        return Ok(());
    }
    anyhow::bail!(
        "this CPU does not support AVX2, which Xbox Series titles require; \
         set {SKIP_CPU_CHECK_ENV}=1 to bypass this check (for example under CPU emulation such as Intel SDE)"
    );
}

/// Pre-flight check before executing title code: Xbox Series binaries are
/// compiled for Zen 2 and require AVX2.
#[cfg(windows)]
fn check_cpu_features() -> Result<()> {
    #[cfg(target_arch = "x86_64")]
    let has_avx2 = std::arch::is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    let has_avx2 = true;
    let skip = std::env::var(SKIP_CPU_CHECK_ENV).ok();
    check_cpu_features_with(has_avx2, skip.as_deref())
}

#[cfg(windows)]
pub fn run(
    exe: &Path,
    unimplemented: Unimplemented,
    strict: bool,
    execute: bool,
    console: Option<Console>,
) -> Result<()> {
    use std::sync::Arc;
    use victory_hle::{HleResolver, HostPolicy};
    use victory_loader::{BindReport, UnimplementedPolicy, WithTitleDlls};

    let _memory_test = execute.then(crate::memory_test::Sampler::start).flatten();
    if execute {
        check_cpu_features()?;
    }
    // A title that relaunched itself: the old process must be gone first.
    victory_hle::modules::lifecycle::wait_for_previous();
    let cfg = victory_core::Config::load()?;
    let fsr = fsr_4k::FsrPreset::requested()?;
    let original = std::fs::read(exe).with_context(|| format!("reading {}", exe.display()))?;
    let mut prepared = victory_loader::prepare(&original)?;
    let hash = prepared.original_hash.to_hex();
    match victory_game::identify(&hash) {
        Some(build) => println!("build          {} ({hash})", build.label),
        None => println!("build          unknown ({hash})"),
    }

    let images = cfg.cache_subdir("images")?;
    victory_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
    if execute {
        victory_hle::modules::d3d12x::prune_shader_cache();
    }
    // `VICTORY_BCPACK_CACHE=1`: BCPack chunks from the BCPack cache
    // (`victory textures` fills it; runs add what they unpack). Off without it.
    // The unified-memory plan learned and applied by `VICTORY_UMEM`.
    #[cfg(windows)]
    victory_hle::use_umem_plan_dir(cfg.cache_subdir("umem")?);
    #[cfg(windows)]
    if std::env::var_os("VICTORY_BCPACK_CACHE").is_some_and(|v| v == "1") {
        victory_hle::modules::dstorage::use_bcpack_cache(cfg.cache_subdir("bcpack")?);
    }
    let image = if let Some(preset) = fsr {
        anyhow::ensure!(!matches!(console, Some(Console::SeriesS)), "PC upscaling requires Series X mode");
        let output = std::env::var("VICTORY_OUTPUT").ok().filter(|v| !v.is_empty())
            .map(|v| victory_loader::resolution::parse_output(&v).context("Invalid PC upscaling output resolution"))
            .transpose()?.unwrap_or((3840, 2160));
        fsr_4k::prepare_fsr(&mut prepared, preset, output)?;
        let installed = std::env::current_exe().ok();
        let ffx_dir = runtime_dir(
            cfg.fidelityfx_dir.clone(), installed.as_deref(), "amd", "amd_fidelityfx_upscaler_dx12.dll",
        ).context("FSR requires amd_fidelityfx_upscaler_dx12.dll. Use the installer with upscalers or set VICTORY_FIDELITYFX_DIR.")?;
        victory_hle::modules::fidelityfx::initialize_frame_generation(&ffx_dir);
        // DLSS (VICTORY_DLSS_DIR, a Streamline release's folder), before the
        // host device is made (FidelityFX's loading makes it): the in-game
        // menu (F4) then switches the title's upscaling between DLSS and FSR.
        #[cfg(windows)]
        if let Some(sl) = runtime_dir(
            std::env::var_os("VICTORY_DLSS_DIR").filter(|v| !v.is_empty()).map(Into::into),
            installed.as_deref(), "nvidia", "sl.interposer.dll",
        ) {
            victory_hle::modules::dlss::use_streamline_dir(&sl);
        } else if std::env::var("VICTORY_FRAMEGEN").as_deref() == Ok("dlss") {
            tracing::warn!("DLSS Frame Generation needs the installed NVIDIA runtime or VICTORY_DLSS_DIR");
        }
        // Select the provider before the first lookup builds the import registry.
        victory_hle::modules::fidelityfx::use_host_dir(&ffx_dir)
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("loading the PC FSR upscaler from {}", ffx_dir.display()))?;
        // No title code has run or queried DXGI yet.
        victory_hle::use_display_mode(output.0, output.1);
        let output = format!("{}x{}", output.0, output.1);
        let profile = if output == "3840x2160" { "4k" } else { &output };
        let cache = cfg.cache_subdir(&format!("images/fsr-{}-{profile}-sdr", preset.name()))?;
        victory_loader::load(&prepared, &cache)?
    } else {
        if std::env::var("VICTORY_FRAMEGEN").as_deref() == Ok("dlss") {
            tracing::warn!("DLSS Frame Generation requires Series X PC upscaling");
        }
        if std::env::var_os("VICTORY_DLSS_DIR").is_some_and(|v| !v.is_empty()) {
            println!("DLSS: not used: select a PC upscaling quality mode (VICTORY_FSR_4K) to enable it");
        }
        victory_loader::load(&prepared, &images)?
    };
    // The program is mapped from the copy `load` wrote: the file's bytes
    // and their patched copy are not read again, and were held for the
    // whole run (two blocks of 114.7 MB each for the title, in
    // physical memory: run 65's memory map).
    let image_name = prepared.file_name();
    drop(prepared);
    drop(original);
    victory_core::checkpoint::reach(victory_core::checkpoint::Checkpoint::ImageLoaded);
    victory_hle::runtime::set_main_image(image.base());
    victory_hle::runtime::set_image_path(image.base(), exe);
    println!(
        "mapped at      {:#x} (preferred {:#x})",
        image.base(),
        image.info().image_base
    );
    let resolver = HleResolver::new(if strict {
        HostPolicy::none()
    } else {
        HostPolicy::default()
    });
    let wanted = |dll: &str| title_dll(&resolver.host, dll);
    let title_dir = exe.parent().unwrap_or(Path::new("."));
    // A missing manifest leaves id 0 and no storage quota.
    let manifest =
        std::fs::read_to_string(title_dir.join("MicrosoftGame.config")).unwrap_or_default();
    let title = victory_hle::runtime::Title::from_manifest(&manifest);
    let storage = cfg.data_subdir(&format!("{:08X}/storage", title.id))?;
    println!(
        "title          {:08X}, storage {} ({} MB)",
        title.id,
        storage.display(),
        title.storage_bytes >> 20
    );
    // The console's fixed drives: the package as `G:`, temporary files `T:`.
    victory_hle::modules::files::mount_at('G', title_dir);
    let temp = cfg.data_subdir(&format!("{:08X}/temp", title.id))?;
    victory_hle::modules::files::mount_at('T', &temp);
    victory_hle::runtime::set_title(victory_hle::runtime::Title { storage, ..title });
    let settings_file = victory_hle::runtime::title().settings_file();
    // The start options chosen in the settings menu (F10), where the
    // environment leaves them.
    menu_choices(&settings_file);
    // The command line's console, else the one chosen in the settings menu
    // (kept beside the settings file), else Series X.
    let chosen = victory_hle::settings::chosen_console(&settings_file);
    victory_hle::settings::console_from_command_line(console.is_some());
    let console = console.unwrap_or(if chosen == Some(true) { Console::SeriesS } else { Console::SeriesX });
    anyhow::ensure!(
        fsr.is_none() || matches!(console, Console::SeriesX),
        "PC upscaling requires Series X mode (the settings menu chose Series S)"
    );
    victory_hle::console::set(match console {
        Console::SeriesX => victory_hle::console::Console::SeriesX,
        Console::SeriesS => victory_hle::console::Console::SeriesS,
    });
    println!("console        {}", victory_hle::console::current().name());
    let dlls = victory_loader::load_title_dlls(image.info(), title_dir, &images, &wanted)?;
    for (name, dll) in &dlls {
        println!("title dll      {name} at {:#x}", dll.base());
        victory_hle::runtime::set_image_path(dll.base(), &title_dir.join(name));
    }
    let imported: Vec<&str> = image
        .info()
        .imports
        .iter()
        .map(|m| m.dll.as_str())
        .collect();
    let mapped: Vec<&str> = dlls.iter().map(|(name, _)| name.as_str()).collect();
    let absent = absent_title_dlls(&imported, &mapped, &wanted);
    if !absent.is_empty() {
        let message = format!(
            "{} not in {}, and neither the host nor VIctory provides {}: the package is \
             incomplete; copy every file of the package next to the executable",
            absent.join(", "),
            title_dir.display(),
            if absent.len() == 1 { "it" } else { "them" },
        );
        println!("missing dlls   {message}");
        // None of their imports can be bound, so the title stops at its first
        // call into one (Grand Theft Auto VI 1.0.2.1 at +0x2237178 during
        // System Init, #930) with nothing saying why. Stubs only if asked for.
        if execute && matches!(unimplemented, Unimplemented::Trap) {
            anyhow::bail!(
                "the title's own DLLs are missing: {message} (`--unimplemented zero` runs it anyway)"
            );
        }
    }

    let policy = match unimplemented {
        Unimplemented::Trap => UnimplementedPolicy::Trap,
        Unimplemented::Zero => UnimplementedPolicy::ReturnZero,
    };
    let with_dlls = WithTitleDlls {
        inner: &resolver,
        dlls: &dlls,
    };
    // The title's Bink exports go through the movie skipper when
    // VICTORY_SKIP_BINK asks for it (bound as before otherwise; ReVIctory).
    let with_dlls = victory_hle::bink::SkipMovies { inner: &with_dlls };
    let show = |name: &str, report: BindReport| {
        println!(
            "bound          {name}: {} hle, {} host, {} title, {} missing",
            report.hle,
            report.host,
            report.title,
            report.missing.len()
        );
        for m in &report.missing {
            println!("  missing      {}!{}", m.dll, m.symbol);
        }
    };
    for (name, dll) in &dlls {
        show(name, dll.bind_imports(&with_dlls, policy)?);
    }
    let exe_name = exe.file_name().unwrap_or_default().to_string_lossy();
    show(&exe_name, image.bind_imports(&with_dlls, policy)?);
    // More recording threads (VICTORY_SUBRENDER_WORKERS, 8 unless 5): before
    // any other patch, since it aims the title's instructions at moved
    // arrays and a patch's copy of one would not follow.
    #[cfg(windows)]
    if execute {
        crate::subrender::recording_threads(&hash, image.base());
        // Button prompts (PlayStation symbols or key caps), then the
        // settings file before the hooks that read it.
        prompts(&image, &hash);
        victory_hle::settings::load(settings_file.clone());
        crate::hooks::place(&hash, image.base());
        crate::native_hooks::place(&hash, image.base());
        crate::hooks::input(&hash, image.base());
        victory_core::checkpoint::reach(victory_core::checkpoint::Checkpoint::HooksPlaced);
        // Hardware ray tracing (`VICTORY_HOST_RT=1`, from Larp): the title's
        // structures are host DXR structures.
        if victory_shader::emit::sites::host_rt() {
            bvh_builder(&image, &hash)?;
        }
    }
    if execute {
        let size = image.info().size_of_image as usize;
        // SAFETY: the image stays mapped, and nothing of it has run yet.
        unsafe { victory_loader::write_sites::apply_asked(&image_name, image.base(), size) };
        // The allocator hook (VICTORY_ALLOC_HOOK=1): told of every block
        // the title's heaps hand out and take back. Nothing of it runs yet.
        #[cfg(windows)]
        crate::alloc_hook::apply(image.base(), size);
    }
    // Renderer port #2 (VICTORY_PORT_DESCRIPTORS=1): the title's stores of
    // descriptor records tell the layer their slots.
    #[cfg(windows)]
    if execute && victory_hle::port_descriptors::on() {
        use victory_loader::descriptor_sites::{Hooked, SITES, apply};
        let size = image.info().size_of_image as usize;
        // SAFETY: the image stays mapped, nothing of it has run yet, and the
        // marks are a static.
        let done = unsafe { apply(image.base(), size, victory_hle::port_descriptors::marks_address(), &SITES) };
        let patched = done.iter().filter(|d| **d == Hooked::Done).count();
        println!("renderer port 2: {patched} of {} descriptor record stores of the title patched", SITES.len());
        victory_hle::port_descriptors::hooked(image.base(), size, patched);
    }
    // The frame rate (VICTORY_FRAME_INTERVAL_MS, off without it): our frame
    // clock ticks at that interval (victory-gpu), and the title is given
    // the matching rate in place of its setting's 30 (VICTORY_TITLE_FPS
    // overrides it; `off` leaves the title alone).
    #[cfg(windows)]
    if execute && let Some(ms) = victory_loader::frame_rate::asked_interval_ms() {
        use victory_loader::frame_rate::{Patched, SITES, apply, title_interval_us, title_rate};
        let asked = std::env::var("VICTORY_TITLE_FPS").ok();
        match title_rate(ms, asked.as_deref()) {
            Some(rate) => {
                let size = image.info().size_of_image as usize;
                // SAFETY: the image stays mapped and nothing of it has run yet.
                let done = unsafe { apply(image.base(), size, rate, &SITES) };
                let patched = done.iter().filter(|d| **d == Patched::Done).count();
                println!(
                    "frame rate: our clock {ms} ms; the title's rate {rate} ({patched} of {} reads of its setting patched; it asks for {} us at 60 Hz)",
                    SITES.len(),
                    title_interval_us(rate, false)
                );
            }
            None => println!("frame rate: our clock {ms} ms; the title's own rate (30) left as it is"),
        }
    }
    // The output size, ultrawide aspect and interface scale, render scale
    // (VICTORY_OUTPUT, VICTORY_ULTRAWIDE, VICTORY_RENDER_SCALE,
    // VICTORY_UPSCALER; each off without it; from ReVIctory).
    #[cfg(windows)]
    if execute && fsr.is_none() {
        let size = image.info().size_of_image as usize;
        // (Series S: the title fits its interface to the output itself.)
        let own_interface = matches!(console, Console::SeriesS);
        // SAFETY: the image stays mapped and nothing of it has run yet.
        unsafe { victory_loader::resolution::apply_asked(image.base(), size, true, own_interface) };
    }
    if !execute {
        println!("not executing (pass --execute to start the title)");
        return Ok(());
    }
    // Diagnostics of the title's own code (each off without its switch):
    // which of its functions make the list calls (VICTORY_CALLERS), and its
    // allocator table (VICTORY_ALLOCATORS).
    {
        let size = image.info().size_of_image as usize;
        victory_hle::callers::set_title(image.base(), size);
        crate::allocators::start(image.base(), size);
    }
    // The commit reserve (VICTORY_COMMIT_RESERVE_MB): given up, and the
    // allocation tried again, where Windows refuses memory at its limit.
    match victory_core::reserve::arm_from_env() {
        Some(bytes) => println!("commit reserve {} MiB held: given up if Windows refuses memory at its limit", bytes >> 20),
        None if std::env::var_os("VICTORY_COMMIT_RESERVE_MB").is_some() => {
            println!("commit reserve: not taken (0, unreadable, or Windows refused it)")
        }
        None => {}
    }
    #[cfg(not(feature = "diagnostics"))]
    match victory_core::reserve::first_arena() {
        0 if std::env::var_os("VICTORY_FAST_HEAP").is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("off")) => {
            tracing::info!("fast heap: off, the system heap serves the layer (VICTORY_FAST_HEAP)")
        }
        0 => tracing::warn!("fast heap: mimalloc, no arena above the title's address space; its memory lies where the system puts it"),
        at => tracing::info!(at = format_args!("{at:#x}"), "fast heap: mimalloc, arenas above the title's address space (VICTORY_FAST_HEAP=0 turns it off)"),
    }
    victory_loader::report_crashes();
    victory_loader::set_before_thread_shutdown(victory_hle::known_pipelines::flush);
    victory_loader::log_crashes_to(temp.with_file_name("crashes.log"));
    // Minidumps beside it: on a crash, and when the frames stop for
    // VICTORY_HANG_DUMP seconds (20; 0 off) before the title's watchdog fires
    // (VICTORY_DUMP=0 none, full whole memory; from ReVIctory).
    victory_loader::write_dumps_to(temp.with_file_name("dumps"));
    victory_loader::watch_for_hangs(victory_hle::frames_presented);
    victory_hle::runtime::use_console_timers();
    #[cfg(feature = "diagnostics")]
    diagnostics(&image, &cfg);
    let late = LateDlls {
        host: resolver.host.clone(),
        title_dir: title_dir.to_owned(),
        cache_dir: images,
        policy,
        mapped: std::sync::Mutex::new(dlls.clone()),
        lock: LoaderLock::default(),
    };
    victory_hle::runtime::set_title_dll_loader(Box::new(move |file| {
        late.load(file, show).map_err(|e| format!("{e:#}"))
    }));
    // SAFETY: imports are bound; from here on we run title code.
    let main = unsafe { Arc::new(image).spawn_main(dlls)? };
    let code = main
        .join()
        .map_err(|_| anyhow::anyhow!("title main thread panicked"))??;
    victory_hle::known_pipelines::flush();
    println!("title exited with {code}");
    Ok(())
}

/// The debugging aids (README): scheduled stack dumps, watched values and
/// memory saved on a crash.
#[cfg(all(windows, feature = "diagnostics"))]
fn diagnostics(image: &victory_loader::LoadedImage, cfg: &victory_core::Config) {
    victory_loader::dump_stacks_on_schedule();
    victory_loader::profile_on_schedule(victory_hle::frame_phase);
    victory_hle::modules::audio::capture::start();
    watch(image.base(), image.info().size_of_image as usize);
    timers(image.base(), image.info().size_of_image as usize);
    poke(image.base(), image.info().size_of_image as usize);
    // Debugging aid: `VICTORY_CRASH_SAVE=<rva>:<len>,...` (hex) writes those
    // title ranges to `crash-<rva>.bin` in the cache dir on a crash.
    let size = image.info().size_of_image as usize;
    let ranges = std::env::var("VICTORY_CRASH_SAVE").unwrap_or_default();
    let hex = |s: &str| usize::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
    victory_loader::save_on_crash(
        ranges
            .split(',')
            .filter_map(|r| r.split_once(':'))
            .filter_map(|(rva, len)| Some((hex(rva)?, hex(len)?)))
            .filter(|&(rva, len)| rva.checked_add(len).is_some_and(|end| end <= size))
            .map(|(rva, len)| {
                let file = cfg.cache_dir.join(format!("crash-{rva:x}.bin"));
                (image.base() + rva, len, file)
            })
            .collect(),
    );
}

/// Debugging aid: `VICTORY_WATCH=<rva>,...` (hex) logs the u32 at each
/// title+rva whenever it changes, polled every 5 ms (an engine's state, say).
#[cfg(all(windows, feature = "diagnostics"))]
fn watch(base: usize, size: usize) {
    let Ok(list) = std::env::var("VICTORY_WATCH") else {
        return;
    };
    let rvas: Vec<usize> = list
        .split(',')
        .filter_map(|r| usize::from_str_radix(r.trim().trim_start_matches("0x"), 16).ok())
        .filter(|&rva| rva + 4 <= size)
        .collect();
    std::thread::spawn(move || {
        let mut seen = vec![None; rvas.len()];
        loop {
            for (&rva, seen) in rvas.iter().zip(&mut seen) {
                // SAFETY: four bytes inside the mapped image, checked above.
                let value = unsafe { ((base + rva) as *const u32).read_volatile() };
                if *seen != Some(value) {
                    eprintln!("VIctory: title+{rva:#x} = {value:#x}");
                    *seen = Some(value);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    });
}

/// Debugging aid: `VICTORY_TIMER_LOG=1` logs the title's timers once a
/// second (`victory_loader::frame_rate`): its frame time and limiter flag,
/// and each timer's two times, step in seconds and in milliseconds. Whether
/// game time keeps to the wall clock at any frame rate is read from these.
#[cfg(all(windows, feature = "diagnostics"))]
fn timers(base: usize, size: usize) {
    use victory_loader::frame_rate::{FRAME_US, LIMITER_ON, TIMERS};
    if std::env::var("VICTORY_TIMER_LOG").ok().as_deref() != Some("1") {
        return;
    }
    if TIMERS.iter().chain([&FRAME_US, &LIMITER_ON]).any(|&rva| rva + 0x14 > size) {
        return;
    }
    std::thread::spawn(move || {
        let start = std::time::Instant::now();
        let u32_at = |rva: usize| {
            // SAFETY: inside the mapped image (checked above), title data.
            unsafe { ((base + rva) as *const u32).read_volatile() }
        };
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let timers: Vec<String> = TIMERS
                .iter()
                .map(|&t| {
                    let step = f32::from_bits(u32_at(t + 0xc));
                    format!("{} {} {step:.4} {}", u32_at(t), u32_at(t + 4), u32_at(t + 0x10))
                })
                .collect();
            eprintln!(
                "VIctory: the title's timers at {} ms: frame_us {} limiter {} frames {}; timers (time ms, frames, step s, step ms): {}",
                start.elapsed().as_millis(),
                u32_at(FRAME_US),
                u32_at(LIMITER_ON) & 0xff,
                victory_hle::frames_begun(),
                timers.join(" | ")
            );
        }
    });
}

/// Debugging aid: `VICTORY_POKE=<rva>:<byte>,...` (hex) writes the byte at
/// each title+rva twice a second. A title that ends itself when its main
/// loop has not ticked for a while (Grand Theft Auto VI: 30 s) runs on
/// through slower frames with its tick flag poked. The address must be
/// writable title data.
#[cfg(all(windows, feature = "diagnostics"))]
fn poke(base: usize, size: usize) {
    let Ok(list) = std::env::var("VICTORY_POKE") else {
        return;
    };
    let hex = |s: &str| usize::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
    let pokes: Vec<(usize, u8)> = list
        .split(',')
        .filter_map(|p| p.split_once(':'))
        .filter_map(|(rva, byte)| Some((hex(rva)?, u8::try_from(hex(byte)?).ok()?)))
        .filter(|&(rva, _)| rva < size)
        .collect();
    std::thread::spawn(move || {
        loop {
            for &(rva, byte) in &pokes {
                // SAFETY: a byte inside the mapped image, checked above.
                unsafe { ((base + rva) as *mut u8).write_volatile(byte) };
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
}

/// DLLs the host or our runtime provide are never taken from the title.
#[cfg(windows)]
fn title_dll(host: &victory_hle::HostPolicy, dll: &str) -> bool {
    !host.allows(dll) && !victory_hle::registry().iter().any(|m| m.serves(dll))
}

/// The DLLs among `imported` (the main image's static imports) that must
/// come from the title's folder (`wanted`) but were not mapped from it:
/// none of their imports can be bound. Each named once, case ignored.
#[cfg(any(windows, test))]
fn absent_title_dlls(
    imported: &[&str],
    mapped: &[&str],
    wanted: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut absent: Vec<String> = Vec::new();
    for &dll in imported {
        let known = |list: &[&str]| list.iter().any(|m| m.eq_ignore_ascii_case(dll));
        if wanted(dll) && !known(mapped) && !absent.iter().any(|a| a.eq_ignore_ascii_case(dll)) {
            absent.push(dll.to_owned());
        }
    }
    absent
}

/// Title DLLs the title loads itself (`LoadLibrary`) that nothing imports,
/// e.g. The title's upscaler behind its FidelityFX loader.
#[cfg(windows)]
struct LateDlls {
    host: victory_hle::HostPolicy,
    title_dir: std::path::PathBuf,
    cache_dir: std::path::PathBuf,
    policy: victory_loader::UnimplementedPolicy,
    /// Every title DLL mapped so far, to bind new ones against.
    mapped: std::sync::Mutex<Vec<(String, victory_loader::LoadedImage)>>,
    lock: LoaderLock,
}

#[cfg(windows)]
impl LateDlls {
    /// Every `LoadLibrary` of the title comes here first. Returns a title
    /// image called `file`, mapping it and the title DLLs it needs first,
    /// binding them and running their `DllMain` on the calling thread, as
    /// the Windows loader would; `None` if `file` is no title image.
    fn load(
        &self,
        file: &str,
        show: impl Fn(&str, victory_loader::BindReport),
    ) -> Result<Option<usize>> {
        use victory_hle::runtime::{forget_image, image_named, set_image_path};
        // Waits while another thread initialises a DLL; a `DllMain` that
        // loads another DLL re-enters.
        self.lock.hold(|| {
            if let Some(base) = image_named(file) {
                return Ok(Some(base));
            }
            let new = {
                let mut mapped = self.mapped.lock().unwrap_or_else(|e| e.into_inner());
                let wanted = |dll: &str| title_dll(&self.host, dll) && image_named(dll).is_none();
                let new = victory_loader::load_title_dll(
                    file,
                    &self.title_dir,
                    &self.cache_dir,
                    &wanted,
                )?;
                let hle = victory_hle::HleResolver::new(self.host.clone());
                let old = victory_loader::WithTitleDlls {
                    inner: &hle,
                    dlls: &mapped,
                };
                let resolver = victory_loader::WithTitleDlls {
                    inner: &old,
                    dlls: &new,
                };
                let resolver = victory_hle::bink::SkipMovies { inner: &resolver };
                for (name, dll) in &new {
                    println!(
                        "title dll      {name} at {:#x} (loaded by the title)",
                        dll.base()
                    );
                    show(name, dll.bind_imports(&resolver, self.policy)?);
                    set_image_path(dll.base(), &self.title_dir.join(name));
                }
                // Visible before their `DllMain`s run, which may load more.
                mapped.extend(new.iter().cloned());
                new
            };
            let failed = new.iter().enumerate().find_map(|(i, (name, dll))| {
                // SAFETY: bound above, dependencies attached first.
                let attached = unsafe { dll.attach() };
                attached
                    .err()
                    .map(|e| (i, e.context(format!("attaching {name}"))))
            });
            let Some((i, error)) = failed else {
                return Ok(new.last().map(|(_, dll)| dll.base()));
            };
            // As `LoadLibrary` does when a `DllMain` fails: detach what this
            // load attached (the failed one too) and unmap all of it.
            let bases: Vec<_> = new.iter().map(|(_, d)| d.base()).collect();
            self.mapped
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(_, d)| !bases.contains(&d.base()));
            for (_, done) in new[..=i].iter().rev() {
                // SAFETY: attached (or failing to) on this thread just now.
                unsafe { done.detach() };
            }
            for (_, dll) in new {
                forget_image(dll.base());
                // SAFETY: detached, and no title code holds it yet.
                unsafe { dll.unload() };
            }
            Err(error)
        })
    }
}

/// The Windows loader lock's shape: one thread at a time, re-entered by
/// the thread that holds it.
#[cfg(windows)]
#[derive(Default)]
struct LoaderLock {
    owner: std::sync::Mutex<(Option<std::thread::ThreadId>, usize)>,
    free: std::sync::Condvar,
}

#[cfg(windows)]
impl LoaderLock {
    fn hold<T>(&self, f: impl FnOnce() -> T) -> T {
        let me = std::thread::current().id();
        let lock = || self.owner.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut owner = lock();
            while owner.0.is_some_and(|o| o != me) {
                owner = self.free.wait(owner).unwrap_or_else(|e| e.into_inner());
            }
            *owner = (Some(me), owner.1 + 1);
        }
        let result = f();
        let mut owner = lock();
        owner.1 -= 1;
        if owner.1 == 0 {
            owner.0 = None;
            self.free.notify_one();
        }
        result
    }
}

#[cfg(test)]
mod absent_tests {
    use super::absent_title_dlls;

    #[test]
    fn title_dlls_missing_from_the_folder_are_named_once() {
        // The host provides kernel32, our runtime d3d12_xs; the rest are the
        // title's own (#930: the four DLLs beside the executable missing).
        let wanted = |dll: &str| {
            !["KERNEL32.dll", "d3d12_xs.dll"]
                .iter()
                .any(|h| h.eq_ignore_ascii_case(dll))
        };
        let imported = [
            "KERNEL32.dll",
            "d3d12_xs.dll",
            "XboxBvhBuilder.dll",
            "MSVCP140.dll",
            "Bink2Scarlett.dll",
            "xboxbvhbuilder.dll",
        ];
        let mapped = ["msvcp140.dll"];
        assert_eq!(
            absent_title_dlls(&imported, &mapped, &wanted),
            ["XboxBvhBuilder.dll", "Bink2Scarlett.dll"]
        );
    }

    #[test]
    fn a_complete_package_has_nothing_absent() {
        let wanted = |dll: &str| dll.starts_with("Title");
        assert!(absent_title_dlls(&["Title.dll", "Host.dll"], &["TITLE.DLL"], &wanted).is_empty());
        assert!(absent_title_dlls(&[], &[], &wanted).is_empty());
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::sync::{Arc, Mutex};

    #[test]
    fn loader_lock_is_reentrant_and_exclusive() {
        let lock = Arc::new(super::LoaderLock::default());
        assert_eq!(lock.hold(|| lock.hold(|| 7)), 7);
        let order = Arc::new(Mutex::new(Vec::new()));
        let other = lock.hold(|| {
            let (theirs, their_order) = (lock.clone(), order.clone());
            let other = std::thread::spawn(move || {
                theirs.hold(|| their_order.lock().unwrap().push(2));
            });
            std::thread::sleep(std::time::Duration::from_millis(50));
            order.lock().unwrap().push(1);
            other
        });
        other.join().unwrap();
        assert_eq!(*order.lock().unwrap(), [1, 2]);
    }

    #[test]
    fn cpu_feature_check_matches_host() {
        let skip = std::env::var(super::SKIP_CPU_CHECK_ENV).ok();
        #[cfg(target_arch = "x86_64")]
        let expected_ok =
            std::arch::is_x86_feature_detected!("avx2") || skip.as_deref() == Some("1");
        #[cfg(not(target_arch = "x86_64"))]
        let expected_ok = true;
        assert_eq!(super::check_cpu_features().is_ok(), expected_ok);
    }
}

#[cfg(test)]
mod cpu_check_tests {
    use super::{SKIP_CPU_CHECK_ENV, check_cpu_features_with};

    #[test]
    fn avx2_present_passes() {
        assert!(check_cpu_features_with(true, None).is_ok());
        assert!(check_cpu_features_with(true, Some("0")).is_ok());
        assert!(check_cpu_features_with(true, Some("1")).is_ok());
    }

    #[test]
    fn avx2_missing_fails_with_clear_error() {
        for skip in [None, Some(""), Some("0"), Some("true")] {
            let err = check_cpu_features_with(false, skip).unwrap_err();
            let msg = err.to_string();
            assert!(msg.contains("AVX2"), "unexpected error: {msg}");
            assert!(msg.contains("Xbox Series"), "unexpected error: {msg}");
            assert!(msg.contains(SKIP_CPU_CHECK_ENV), "unexpected error: {msg}");
        }
    }

    #[test]
    fn skip_env_var_bypasses_missing_avx2() {
        assert!(check_cpu_features_with(false, Some("1")).is_ok());
    }
}

/// The title's calls into the console's ray-tracing structure builder
/// (`XboxBvhBuilder.dll`) go to `victory_gpu::bvh` (from Larp), which answers
/// the prebuild with the host's sizes and the build, rehydrate and copy calls
/// with host structures alone, and the title's structure memory is the
/// layer's buffers (`crate::hooks::bvh_memory`). Only if all four imports are
/// there and both memory functions are detoured; else no import is touched,
/// and the title builds its structures as before (the console builder's
/// programs, `VICTORY_BVH_BUILDER=1`).
#[cfg(windows)]
fn bvh_builder(image: &victory_loader::LoadedImage, hash: &str) -> Result<()> {
    use victory_hle::bvh;
    const DLL: &str = "xboxbvhbuilder";
    const PREBUILD: &str = "?GetRaytracingAccelerationStructurePrebuildInfo@XboxBvhBuilder@@";
    let imports = [
        (PREBUILD, bvh::prebuild as *const () as usize),
        ("?BuildRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@", bvh::build as *const () as usize),
        ("?RehydrateRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@", bvh::rehydrate as *const () as usize),
        ("?CopyRaytracingAccelerationStructure@XboxBvhBuilder@@", bvh::copy as *const () as usize),
    ];
    let bound = |symbol: &str| image.bound_import(DLL, symbol).is_some_and(|(_, at)| at != 0);
    if let Some((missing, _)) = imports.iter().find(|(symbol, _)| !bound(symbol)) {
        println!("ray tracing    host RT not on: no bound import {missing}");
        return Ok(());
    }
    if !crate::hooks::bvh_memory(hash, image.base()) {
        println!("ray tracing    host RT not on: the structure memory's functions are not detoured");
        return Ok(());
    }
    let mut console_prebuild = 0;
    for (symbol, entry) in imports {
        let original = image.hook_import(DLL, symbol, entry)?;
        if symbol == PREBUILD {
            console_prebuild = original.unwrap_or(0);
        }
    }
    bvh::now_hooked(console_prebuild);
    println!("ray tracing    host DXR structures (VICTORY_HOST_RT=1)");
    Ok(())
}

/// The start options chosen in the settings menu (its own file beside the
/// title's settings file, `victory_hle::settings`): each variable the
/// environment does not set is set from it. Run before anything reads them.
#[cfg(windows)]
fn menu_choices(settings: &Path) {
    let value = |key: &str| victory_hle::settings::menu_value(settings, key);
    let vars: [(&str, &'static str, fn(&str) -> Option<&'static str>); 6] = [
        ("prompts", "VICTORY_PROMPTS", |v| match v {
            "xbox" => Some("xbox"),
            "playstation" => Some("playstation"),
            "keys" => Some("keys"),
            _ => None,
        }),
        ("ds_triggers", "VICTORY_DS_TRIGGERS", |v| match v { "0" => Some("0"), "1" => Some("1"), _ => None }),
        ("perf_overlay", "VICTORY_PERF_OVERLAY", |v| (v == "1").then_some("1")),
        ("display_mode", "VICTORY_BORDERLESS", |v| (v == "borderless").then_some("1")),
        ("vignette", "VICTORY_VIGNETTE", |v| (v == "0").then_some("0")),
        ("depth_of_field", "VICTORY_DOF", |v| (v == "0").then_some("0")),
    ];
    for (key, var, to) in vars {
        if std::env::var_os(var).is_some() {
            continue;
        }
        if let Some(to) = value(key).as_deref().and_then(to) {
            // SAFETY: at the start, before any thread of ours reads the environment.
            unsafe { std::env::set_var(var, to) };
            victory_hle::settings::set_by_menu(var);
            println!("settings       menu: {var}={to}");
        }
    }
}

/// Native PlayStation button prompts (Cross / Circle / Square / Triangle /
/// L1-R2 / Touchpad) and PC keyboard key-cap prompts (from Larp):
///   `VICTORY_PROMPTS=auto` (default), chosen once at start:
///     `VICTORY_CONTROLS=mnk`               -> keyboard key caps
///     a DualSense/DS4 pad is connected     -> PlayStation prompts
///     `VICTORY_CONTROLS=pad`, or an XInput pad -> stock Xbox prompts
///     no controller at all                 -> keyboard key caps
///   `VICTORY_PROMPTS=playstation|ps|dualsense`, `keys|keycaps|keyboard|kb`
///   or `xbox` forces one.
#[cfg(windows)]
fn prompts(image: &victory_loader::LoadedImage, hash: &str) {
    use victory_game::prompts::Style;
    let asked = std::env::var("VICTORY_PROMPTS").ok().map(|s| s.trim().to_ascii_lowercase());
    let style = match asked.as_deref() {
        Some("xbox") => None,
        Some("playstation" | "ps" | "dualsense") => Some(Style::PlayStation),
        Some("keys" | "keycaps" | "keyboard" | "kb") => Some(Style::KeyCaps),
        _ => auto_prompt_style(),
    };
    if let Some(style) = style {
        let label = match style {
            Style::PlayStation => "PlayStation symbols",
            Style::KeyCaps => "Keyboard key caps",
        };
        if style == Style::KeyCaps && victory_hle::modules::gameinput::mouse::mnk_enabled() {
            victory_game::prompts::use_bound_keys(victory_hle::modules::gameinput::mouse::bound_keys());
        }
        match victory_game::identify(hash) {
            // SAFETY: the mapped title image of this build; no title thread runs yet.
            Some(b) => match unsafe { victory_game::prompts::hook::install(image, b.key_prompts, style) } {
                Ok(()) => println!("prompts        {label}: hook placed"),
                Err(refused) => println!("prompts        {label}: {refused}"),
            },
            None => println!("prompts        {label}: not this build, stock prompts"),
        }
    }
}

/// The prompt style `VICTORY_PROMPTS=auto` picks, once at start.
#[cfg(windows)]
fn auto_prompt_style() -> Option<victory_game::prompts::Style> {
    use victory_hle::modules::gameinput::{self, mouse::ControlsMode};
    let mode = gameinput::mouse::controls_mode();
    let style = pick_prompt_style(mode, gameinput::playstation_pad_present, gameinput::xinput_pad_present);
    tracing::info!(
        controls = match mode {
            ControlsMode::Mnk => "mnk",
            ControlsMode::Pad => "pad",
            ControlsMode::Auto => "auto",
        },
        style = match style {
            Some(victory_game::prompts::Style::KeyCaps) => "key caps",
            Some(victory_game::prompts::Style::PlayStation) => "PlayStation",
            None => "Xbox",
        },
        "prompts: VICTORY_PROMPTS=auto picked the button style"
    );
    style
}

/// [`auto_prompt_style`]'s choice; the pad checks are asked only when needed
/// (an empty XInput slot is slow to answer).
#[cfg(windows)]
fn pick_prompt_style(
    mode: victory_hle::modules::gameinput::mouse::ControlsMode,
    playstation_pad: impl FnOnce() -> bool,
    xinput_pad: impl FnOnce() -> bool,
) -> Option<victory_game::prompts::Style> {
    use victory_game::prompts::Style;
    use victory_hle::modules::gameinput::mouse::ControlsMode;
    if mode == ControlsMode::Mnk {
        Some(Style::KeyCaps)
    } else if playstation_pad() {
        Some(Style::PlayStation)
    } else if mode == ControlsMode::Pad || xinput_pad() {
        None
    } else {
        Some(Style::KeyCaps)
    }
}

#[cfg(all(test, windows))]
mod prompt_style_tests {
    use super::pick_prompt_style;
    use victory_game::prompts::Style;
    use victory_hle::modules::gameinput::mouse::ControlsMode;

    #[test]
    fn mouse_and_keyboard_asked_for_shows_key_caps_even_with_pads() {
        assert_eq!(pick_prompt_style(ControlsMode::Mnk, || true, || true), Some(Style::KeyCaps));
    }

    #[test]
    fn a_playstation_pad_shows_its_symbols() {
        assert_eq!(pick_prompt_style(ControlsMode::Auto, || true, || panic!("XInput check asked")), Some(Style::PlayStation));
    }

    #[test]
    fn an_xinput_pad_keeps_the_stock_prompts() {
        assert_eq!(pick_prompt_style(ControlsMode::Auto, || false, || true), None);
    }

    #[test]
    fn no_controller_shows_key_caps() {
        assert_eq!(pick_prompt_style(ControlsMode::Auto, || false, || false), Some(Style::KeyCaps));
    }
}

#[cfg(not(windows))]
pub fn run(_: &Path, _: Unimplemented, _: bool, _: bool, _: Option<Console>) -> Result<()> {
    anyhow::bail!("running titles requires Windows")
}

#[cfg(test)]
#[test]
fn retail_frame_rate_sites_match_for_100_fps() {
    use victory_loader::frame_rate::{SITES, replacement, title_frame_us, title_rate};

    let Some(path) = std::env::var_os("VICTORY_DISPLAY_PROFILE_TEST_IMAGE") else {
        return;
    };
    let bytes = std::fs::read(path).unwrap();
    let info = victory_pe::ImageInfo::parse(&bytes).unwrap();
    let rate = title_rate(10.0, None).unwrap();
    assert_eq!(rate, 100);
    assert_eq!(title_frame_us(rate), 10_000);
    for site in SITES {
        let offset = info.rva_to_file_offset(site.at as u32).unwrap() as usize;
        assert_eq!(
            &bytes[offset..offset + site.bytes.len()],
            site.bytes,
            "unexpected bytes at RVA {:#x}",
            site.at
        );
        let patch = replacement(site.kind, rate);
        assert!(patch.len() <= site.bytes.len());
        assert_eq!(patch[1..5], 100u32.to_le_bytes());
    }
}
