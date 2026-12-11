//! Hooks at the start of the title's rendering passes, for the native
//! renderer (`victory_gpu::native`; `VICTORY_NATIVE`, off by default): the
//! sites `victory_game::native` lists for the build.
//!
//! A pass function's arguments are not all known (how many, which are
//! floats, which are on the stack), so the hook leaves them all as they are:
//! a stub of its own per site saves the four argument registers and the
//! four first vector registers, asks [`victory_gpu::native::enter`] (with
//! the integer arguments and where the call returns to) and puts them back.
//! If the pass was recorded natively the stub returns to the caller.
//! Otherwise it puts the address of its second half where the function
//! returns to and jumps to the title's function with every register and the
//! stack as they came; when that returns, the second half keeps the return
//! value, tells [`victory_gpu::native::leave`] (which gives back where the
//! call returns to) and goes there.
//!
//! What it changes: while the title's function runs, its return address is
//! the stub's. Nothing in the title reads it; a stack walk from inside the
//! pass (the caller census, a crash report) sees the stub's address in that
//! frame and walks on less well from there.

use std::sync::atomic::AtomicUsize;

/// The title's functions as they were, by site (the detours' trampolines).
static ORIGINALS: [AtomicUsize; victory_hle::native::MOST] = [const { AtomicUsize::new(0) }; victory_hle::native::MOST];

/// From a stub: before site `site`'s function; `saved` holds r9, r8, rdx,
/// rcx in that order. Whether the pass was recorded natively.
extern "system" fn pass_enter(site: u32, back: u64, saved: *const [u64; 4]) -> bool {
    // SAFETY: the stub's own saved registers, on its stack.
    let s = unsafe { *saved };
    victory_hle::native::enter(site as usize, back as usize, [s[3], s[2], s[1], s[0]])
}

/// From a stub: after site `site`'s function; where the call returns to.
extern "system" fn pass_leave(site: u32) -> u64 {
    victory_hle::native::leave(site as usize) as u64
}

macro_rules! stubs {
    ($($n:literal),*) => {
        $(std::arch::global_asm!(
            concat!(".globl victory_pass_entry_", $n),
            concat!("victory_pass_entry_", $n, ":"),
            // At entry rsp is 8 past a multiple of 16; after four pushes too.
            "push rcx",
            "push rdx",
            "push r8",
            "push r9",
            // Shadow space and xmm0-3: rsp a multiple of 16 for the call.
            "sub rsp, 0x68",
            "movdqu [rsp + 0x20], xmm0",
            "movdqu [rsp + 0x30], xmm1",
            "movdqu [rsp + 0x40], xmm2",
            "movdqu [rsp + 0x50], xmm3",
            concat!("mov ecx, ", $n),
            "mov rdx, [rsp + 0x88]",
            "lea r8, [rsp + 0x68]",
            "call {enter}",
            "movdqu xmm0, [rsp + 0x20]",
            "movdqu xmm1, [rsp + 0x30]",
            "movdqu xmm2, [rsp + 0x40]",
            "movdqu xmm3, [rsp + 0x50]",
            "add rsp, 0x68",
            "pop r9",
            "pop r8",
            "pop rdx",
            "pop rcx",
            "test al, al",
            "jnz 2f",
            concat!("lea rax, [rip + victory_pass_after_", $n, "]"),
            "mov [rsp], rax",
            concat!("jmp qword ptr [rip + {originals} + 8 * ", $n, "]"),
            "2:",
            "xor eax, eax",
            "ret",
            concat!("victory_pass_after_", $n, ":"),
            // Returned into: rsp a multiple of 16. Keep rax and xmm0.
            "push rax",
            "sub rsp, 0x38",
            "movdqu [rsp + 0x20], xmm0",
            concat!("mov ecx, ", $n),
            "call {leave}",
            "mov r11, rax",
            "movdqu xmm0, [rsp + 0x20]",
            "add rsp, 0x38",
            "pop rax",
            "jmp r11",
            enter = sym pass_enter,
            leave = sym pass_leave,
            originals = sym ORIGINALS,
        );)*
    };
}

// (One stub per site; `victory_hle::native::MOST` of them.)
stubs!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15);

// The stubs (not called from Rust as declared: their addresses are taken).
unsafe extern "C" {
    safe fn victory_pass_entry_0();
    safe fn victory_pass_entry_1();
    safe fn victory_pass_entry_2();
    safe fn victory_pass_entry_3();
    safe fn victory_pass_entry_4();
    safe fn victory_pass_entry_5();
    safe fn victory_pass_entry_6();
    safe fn victory_pass_entry_7();
    safe fn victory_pass_entry_8();
    safe fn victory_pass_entry_9();
    safe fn victory_pass_entry_10();
    safe fn victory_pass_entry_11();
    safe fn victory_pass_entry_12();
    safe fn victory_pass_entry_13();
    safe fn victory_pass_entry_14();
    safe fn victory_pass_entry_15();
}

/// The stubs, by site.
fn entries() -> [usize; victory_hle::native::MOST] {
    [
        victory_pass_entry_0 as *const () as usize, victory_pass_entry_1 as *const () as usize, victory_pass_entry_2 as *const () as usize,
        victory_pass_entry_3 as *const () as usize, victory_pass_entry_4 as *const () as usize, victory_pass_entry_5 as *const () as usize,
        victory_pass_entry_6 as *const () as usize, victory_pass_entry_7 as *const () as usize, victory_pass_entry_8 as *const () as usize,
        victory_pass_entry_9 as *const () as usize, victory_pass_entry_10 as *const () as usize, victory_pass_entry_11 as *const () as usize,
        victory_pass_entry_12 as *const () as usize, victory_pass_entry_13 as *const () as usize, victory_pass_entry_14 as *const () as usize,
        victory_pass_entry_15 as *const () as usize,
    ]
}

/// Places the hooks of the build's pass sites, in the image at `base`, with
/// `VICTORY_NATIVE` set.
pub fn place(blake3_hex: &str, base: usize) {
    if *victory_hle::native::mode() == victory_hle::native::Mode::Off {
        return;
    }
    let sites = victory_game::native::sites(blake3_hex);
    let sites = &sites[..sites.len().min(victory_hle::native::MOST)];
    victory_hle::native::register(sites.iter().map(|s| s.name).collect());
    let stubs = entries();
    let mut placed = 0;
    for (i, site) in sites.iter().enumerate() {
        let f = &site.function;
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        match unsafe { victory_loader::detour(base + f.rva, f.entry, f.rip_relative, stubs[i], &ORIGINALS[i]) } {
            Ok(()) => placed += 1,
            Err(e) => tracing::warn!("native renderer: pass {} at title+{:#x} not hooked: {e}", site.name, f.rva),
        }
    }
    println!("native renderer ({:?}): {placed} of {} pass sites hooked", victory_hle::native::mode(), sites.len());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    /// A function of every kind of argument: integers, floats in vector
    /// registers, and on the stack.
    extern "system" fn pass(a: u64, x: f64, c: u64, y: f32, e: u64, f: f64) -> f64 {
        a as f64 + x * 10.0 + c as f64 * 100.0 + y as f64 * 1000.0 + e as f64 * 10000.0 + f * 100000.0
    }

    #[test]
    fn a_stub_passes_every_argument_and_the_result_through() {
        victory_hle::native::register((0..victory_hle::native::MOST).map(|_| "test").collect());
        ORIGINALS[15].store(pass as *const () as usize, Ordering::Release);
        // SAFETY: the stub, called as the function it stands in front of.
        let through: extern "system" fn(u64, f64, u64, f32, u64, f64) -> f64 = unsafe { std::mem::transmute(entries()[15]) };
        for _ in 0..3 {
            assert_eq!(through(1, 2.0, 3, 4.0, 5, 6.0), pass(1, 2.0, 3, 4.0, 5, 6.0));
        }
    }
}
