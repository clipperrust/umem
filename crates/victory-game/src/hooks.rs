//! Hooks in the title's own code for the one build [`crate::subrender::BUILD`]
//! (ported from Larp's table for the same executable): what is placed and
//! why is in `apps/victory` `hooks.rs`.

/// A title function a detour is placed in.
#[derive(Debug, Clone, Copy)]
pub struct Function {
    /// Its offset in the image.
    pub rva: usize,
    /// Its first whole instructions, five bytes or more: what the detour's
    /// jump displaces. None is a relative branch or a branch's target.
    pub entry: &'static [u8],
    /// Offsets in `entry` of the 32-bit displacements of RIP-relative
    /// operands.
    pub rip_relative: &'static [usize],
}

/// The two functions that bind a global block's shared table of views, and
/// the byte per block that says its table is written this frame.
///
/// A block's first bind in a frame rewrites its table and sets the byte; a
/// bind that finds the byte set binds the table's address alone. Nothing
/// orders the threads that record: each that binds a block before the first
/// has set its byte rewrites the same table, while one that has finished may
/// be recording draws that name it. The console reads the entries when the
/// card runs the draws; the layer reads them when a draw is recorded.
#[derive(Debug, Clone, Copy)]
pub struct GlobalTables {
    /// `desc_global_table_bind_gfx_q(context, block)` and
    /// `desc_global_table_bind_compute_q(context, block)`.
    pub binds: [Function; 2],
    /// Offset in the image of `g_desc_global_table_written`, and the blocks.
    pub written: usize,
    pub blocks: usize,
}

/// The streaming pager's placement and releases of physical chunks.
#[derive(Debug, Clone, Copy)]
pub struct StreamedChunks {
    /// `xmem_pager_writeback_ranges_if_unaliased_q(map)`: every store's
    /// place function ends with it, on the resource's map, once the resource
    /// is built: the title's own point at which those chunks are final. On
    /// the console it writes their cache lines back when the pager's two
    /// windows are one, nothing a host needs; it is replaced whole. The map:
    /// byte +0 the virtual chunks' count, +1 the physical chunks', chunks of
    /// 24 bytes `{source, destination, size}` from +16, the physical ones
    /// after the virtual ones; a destination is an address in window A.
    pub place: Function,
    /// `xmem_stream_free_single_chunk_q(address, size, is_physical)`.
    pub release: Function,
    /// `xmem_resource_map_release_q(manager, map)`: chunks under 0x801 bytes
    /// and a map with a page count at +2 go back here, not through
    /// `release`.
    pub release_map: Function,
    /// Offsets in the image of window A's base, the windows' size, window
    /// B's base.
    pub window_a: usize,
    pub window_size: usize,
    pub window_b: usize,
}

/// The title's settings manager, through which the layer's settings
/// (`crate::settings`) reach it: at every apply of a settings block, and
/// for a change made while the game runs, by the route the title's own
/// changes take.
#[derive(Debug, Clone, Copy)]
pub struct SettingsManager {
    /// `frame_settings_mgr_apply(manager, settings, flag)`: copies a settings
    /// block (0x6F8 bytes) over the manager's current one and applies it. The
    /// only writer of the current block: the boot preset, the pending and the
    /// restart-pending blocks all go through it, the boot one before the
    /// device's frame interval and the game timer's least step are made from
    /// the frame-rate cap.
    pub apply: Function,
    /// `frame_settings_mgr_update(manager)`, the manager's vt+0x18: commits
    /// the pending block when its flag is set (`frame_settings_mgr_commit_pending`,
    /// then `apply`) and clears the flag. One argument; `al` returned.
    pub update: Function,
    /// `frame_settings_mgr_needs_update(manager) -> bool`, the manager's
    /// vt+0x20: the condition of the update's node in a job graph the title
    /// begins every frame. True while the settings file is being read or
    /// written or a pending block waits; in the world neither holds and
    /// the update is not entered.
    pub needs_update: Function,
    /// Offsets in the manager: the current block, the pending block's flag
    /// (a byte, 1 while a pending block waits for the update) and the
    /// restart-pending flag (a byte; while it is 1 the update commits
    /// nothing).
    pub current_at: usize,
    pub pending_flag_at: usize,
    pub restart_flag_at: usize,
    /// The manager's vtable slot of `frame_settings_mgr_set(manager, settings)
    /// -> bool`: nothing when the block equals the current one; else a copy
    /// of it becomes the restart-pending block when a field of the title's
    /// restart list differs (`frame_settings_needs_restart_cmp`), the pending
    /// block otherwise. The title's menu pages change a setting so: a copy
    /// of the current block, the field changed, this call.
    pub set_slot: usize,
}

/// The title's first-person view, which no control of its reaches
/// (`victory_hle::firstperson`). Seen working in this build on foot and in a
/// car (2026-12-04, under another layer, from the same hook). What did not
/// work there: asking for the camera's hash at the camera switch
/// (title+0x1DBBD50) or holding the director's phone flags (+0xBEB to
/// +0xBEE) leaves the camera at the hips; the class
/// `camFirstPersonOrFreeCam` (factory title+0x3236360) ships no metadata.
#[derive(Debug, Clone, Copy)]
pub struct FirstPerson {
    /// The camera selector, on the title's camera thread: it picks the
    /// first-person camera (metadata hash 0xE7F48565, the one the phone
    /// uses in a car) when the title's own test (title+0xB79480) finds the
    /// view mode 2. Its arguments are not known: the hook keeps every
    /// register.
    pub select: Function,
    /// Offset in the image of the accessor (no arguments) of the object
    /// that holds the view mode, a u32 at `view_mode_at` in it.
    pub view_state: usize,
    pub view_mode_at: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct Hooks {
    /// `mov r8d, 10h` before the transient pool's allocation in the title's
    /// constant buffer uploads: made `mov r8d, 100h`, so a table's constant
    /// view lies on 256 bytes, as D3D12 asks of one.
    pub constant_alignments: &'static [usize],
    pub global_tables: GlobalTables,
    /// `frame_render_phases_create()`: builds every render phase once and
    /// ends with the title's wait for its own pipeline jobs.
    pub render_phases_create: Function,
    pub streamed: StreamedChunks,
    pub settings: SettingsManager,
    pub first_person: FirstPerson,
    /// Vtable slot and expected function for DualSense effect capture.
    pub dualsense_apply: [usize; 2],
    pub bvh: BvhMemory,
    pub fence_wait: FenceWait,
}

/// The title's fence wait, which spins on the fence's value, and the
/// default comparison it passes in its descriptor (from LarpCity #4477).
#[derive(Debug, Clone, Copy)]
pub struct FenceWait {
    /// `wait(fence, expected, desc, mode)`.
    pub wait: Function,
    /// Offset in the image of the comparison a plain wait names.
    pub default_compare: usize,
}

/// The two title functions every block of ray-tracing structure memory
/// comes from and goes back through, and the structure arena (from Larp):
/// with host ray tracing that memory is the layer's buffers
/// (`victory_gpu::bvh`).
#[derive(Debug, Clone, Copy)]
pub struct BvhMemory {
    /// `xmem_alloc_wc_256_or_break(size)`: a block of the write-combined
    /// heap on 256 bytes, or a break. Its callers: the structure arena's
    /// block, each top level's, the cube's and the quad's.
    pub alloc: Function,
    /// `xmem_free_bvh(memory)`: gives a structure's memory back (to the
    /// arena when it holds it, else to the write-combined heap); every
    /// caller delays it past the GPU's last use.
    pub free: Function,
    /// Offset in the image of `g_mem_bvh_arena_q`, the structure arena (an
    /// allocator object; its vtable entry +0x48 gives the size of a range it
    /// handed out), and of `g_mem_bvh_alloc_fail_count_q` (two qwords).
    pub arena: usize,
    pub alloc_fail: usize,
}

const HOOKS: Hooks = Hooks {
    fence_wait: FenceWait {
        // Pushes r15, r14, r13, r12, rsi, rdi, rbp, rbx; sub rsp, 58h.
        wait: Function {
            rva: 0x4FB_0AD0,
            entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x58],
            rip_relative: &[],
        },
        default_compare: 0x10_A330,
    },
    dualsense_apply: [0x65f_1cf0, 0xc1_6250],
    constant_alignments: &[0x4D9_F530, 0x4EE_CCD0, 0x3_78DD, 0x4_C11D, 0x248_D6ED, 0x248_D79D],
    global_tables: GlobalTables {
        // Each begins with four pushes (r15, r14, r13, r12).
        binds: [
            Function { rva: 0x4D_5880, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] },
            Function { rva: 0x10_2830, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] },
        ],
        written: 0x765_1190,
        blocks: 62,
    },
    render_phases_create: Function { rva: 0x1D8_7EF0, entry: &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57], rip_relative: &[] },
    streamed: StreamedChunks {
        // The load of window A's base, RIP-relative (then the compare with
        // window B's, a short branch and a return).
        place: Function { rva: 0x50F_75C0, entry: &[0x48, 0x8B, 0x05, 0xF9, 0x64, 0xD2, 0x04], rip_relative: &[3] },
        // The frame's allocation.
        release: Function { rva: 0x4F8_EB60, entry: &[0x48, 0x81, 0xEC, 0x98, 0x00, 0x00, 0x00], rip_relative: &[] },
        // Five pushes.
        release_map: Function { rva: 0x4F8_EA40, entry: &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53], rip_relative: &[] },
        window_a: 0x9E1_DAC0,
        window_size: 0x9E1_DAC8,
        window_b: 0x9E1_DAD0,
    },
    settings: SettingsManager {
        apply: Function {
            rva: 0x1D7_0C40,
            // push r15, r14, r13, r12, rsi, rdi, rbp, rbx.
            entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53],
            rip_relative: &[],
        },
        // push rsi; sub rsp, 20h.
        update: Function { rva: 0xCA_B420, entry: &[0x56, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] },
        // mov edx, [rcx+840h]; mov al, 1.
        needs_update: Function { rva: 0x4F_6C90, entry: &[0x8B, 0x91, 0x40, 0x08, 0x00, 0x00, 0xB0, 0x01], rip_relative: &[] },
        current_at: 0x848,
        pending_flag_at: 0x2488,
        restart_flag_at: 0x248B,
        set_slot: 0x40,
    },
    first_person: FirstPerson {
        // push r15, r14, rsi, rdi, rbx.
        select: Function { rva: 0x83_17A0, entry: &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53], rip_relative: &[] },
        view_state: 0x507_3C20,
        view_mode_at: 0x98,
    },
    bvh: BvhMemory {
        // The frame's allocation; mov dl, 1.
        alloc: Function { rva: 0x56A_BF90, entry: &[0x48, 0x83, 0xEC, 0x28, 0xB2, 0x01], rip_relative: &[] },
        // A push and the frame's allocation.
        free: Function { rva: 0xBF_AFB0, entry: &[0x56, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] },
        arena: 0x842_0808,
        alloc_fail: 0x840_DB20,
    },
};

/// The hooks for the build whose executable hashes to `blake3_hex`.
pub fn for_build(blake3_hex: &str) -> Option<&'static Hooks> {
    crate::subrender::BUILD.eq_ignore_ascii_case(blake3_hex).then_some(&HOOKS)
}
