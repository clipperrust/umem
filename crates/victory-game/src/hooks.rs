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

// Streaming pager ABI and verified entry bytes from VODKA (GPL-3.0-or-later).
/// The streaming pager's entry points, which the layer's allocator
/// (`victory_hle::pager`) replaces whole: every call the rest of the title
/// makes into the pager for memory, and the readback's destination, which
/// decides between a copy and a read in place by the pager's windows. Each
/// `entry` is the function's first whole instructions, compared before the
/// replacement's jump is written over them.
#[derive(Debug, Clone, Copy)]
pub struct StreamPager {
    /// `xmem_pager_init(window_size, pool_size) -> bool`: reserves (or takes
    /// the prereserved) windows, the pool's physical pages, its view and the
    /// pager's copy queue; 0 if window A is already set. Its one caller is
    /// `xmem_pager_init_from_budget`, at the graphics init, after the device.
    pub init: Function,
    /// `xmem_pager_alloc_resource_map(cmds, map) -> bool` and
    /// `xmem_pager_free_resource_map(cmds, map)`, under `g_xmem_pager_lock`;
    /// reached through the stream devices' vfns.
    pub alloc_map: Function,
    pub free_map: Function,
    /// `xmem_pager_span_encode(address, size) -> u64`: a read's destination
    /// as a span of pool pages, 0 for none (the read then names the address).
    pub span_encode: Function,
    /// `xmem_readback_item_alloc_dest_q(item) -> i64`, and the title
    /// functions it calls: the format substitution, the blocks of a
    /// dimension, the bits per element, the getter's make and set, whether
    /// a copy is wanted, `xmem_new16`, the size of a plain texture.
    pub readback_dest: Function,
    pub readback_calls: ReadbackCalls,
    pub readback_items: ReadbackItems,
    /// Offsets in the image of `g_xmem_pager_lock` and the functions that
    /// take and give it.
    pub lock: usize,
    pub lock_fn: usize,
    pub unlock_fn: usize,
    /// `g_mem_stream_pool_used`, `g_mem_stream_pool_budget`,
    /// `g_mem_stream_starved`, the used count's peak.
    pub used: usize,
    pub budget: usize,
    pub starved: usize,
    pub peak: usize,
    /// `g_mem_stream_category_budgets`: ten budgets of eight bytes each,
    /// set with the pool's by `xmem_set_stream_budgets`.
    pub categories: usize,
    /// `g_mem_pager_window_A_prereserved` and
    /// `g_mem_pager_window_size_prereserved`: the windows the boot reserved
    /// (`xmem_init_memtype_heaps`), whose size overrides the init's argument.
    pub prereserved: usize,
    pub prereserved_size: usize,
    /// The windows' bases and size.
    pub window_a: usize,
    pub window_size: usize,
    pub window_b: usize,
}

/// Title functions `xmem_readback_item_alloc_dest_q` calls, by offset.
#[derive(Debug, Clone, Copy)]
pub struct ReadbackCalls {
    /// `fn(format) -> format`, for formats 20, 40, 55 and 118.
    pub substitute: usize,
    /// `fn(dimension, format, 0) -> blocks`.
    pub blocks: usize,
    /// `d3dx_format_bits_per_element_q(format)`.
    pub bits: usize,
    /// `fn(&block) -> getter` and `fn(item, getter)`.
    pub getter: usize,
    pub set_getter: usize,
    /// `tex_readback_copy_wanted_q(attributes, flags)`.
    pub copy_wanted: usize,
    /// `xmem_new16(size)`.
    pub new16: usize,
    /// `fn(&item.desc) -> bytes`.
    pub plain_size: usize,
}

/// VODKA's matched-build item copy and release hooks.
#[derive(Debug, Clone, Copy)]
pub struct ReadbackItems {
    pub copy: Function,
    pub free: Function,
    pub begin: usize,
    pub context_list: usize,
    pub context_begin: usize,
    /// VODKA's water query item initialization and its immediate CPU read.
    pub water_create: Function,
    pub water_read_rva: usize,
    pub water_read_entry: [u8; 5],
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
    pub stream_pager: StreamPager,
    pub frame_heap: FrameHeap,
    pub settings: SettingsManager,
    pub first_person: FirstPerson,
    /// Vtable slot and expected function for DualSense effect capture.
    pub dualsense_apply: [usize; 2],
    pub bvh: BvhMemory,
    pub fence_wait: FenceWait,
}

/// VODKA v0.7.0's frame heap producers for the matched title build.
#[derive(Debug, Clone, Copy)]
pub struct FrameHeap {
    pub writeback: Function,
    pub flip: Function,
    pub drawpacket: Function,
    pub enqueue_lists: Function,
    pub enqueue_batch: Function,
    pub buffers: usize,
    pub sizes: usize,
    pub counts: usize,
    pub bases: usize,
    pub cursors: usize,
    pub draw_address: usize,
    pub draw_bytes: usize,
    pub transient: TransientHeap,
}

/// VODKA's transient command-buffer page rings, for CPU producer notices.
#[derive(Debug, Clone, Copy)]
pub struct TransientHeap {
    pub base: usize,
    pub size: usize,
    pub page_count: usize,
    pub page_size: usize,
    pub batch_entries: usize,
    pub entry_next: usize,
    pub freed: usize,
    pub taken: usize,
    pub freed_next: usize,
    pub taken_next: usize,
    pub memory: usize,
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
    stream_pager: StreamPager {
        // Four pushes (r15, r14, r13, r12).
        init: Function { rva: 0x1E6_C110, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], rip_relative: &[] },
        // Four pushes (r14, rsi, rdi, rbx).
        alloc_map: Function { rva: 0x14_C640, entry: &[0x41, 0x56, 0x56, 0x57, 0x53], rip_relative: &[] },
        // Three pushes (r15, r14, r13).
        free_map: Function { rva: 0x4F8_ED40, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        // Four pushes (r14, rsi, rdi, rbx).
        span_encode: Function { rva: 0x4FF_D920, entry: &[0x41, 0x56, 0x56, 0x57, 0x53], rip_relative: &[] },
        // Six pushes (r15, r14, rsi, rdi, rbp, rbx).
        readback_dest: Function {
            rva: 0x97_99E0,
            entry: &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53],
            rip_relative: &[],
        },
        readback_calls: ReadbackCalls {
            substitute: 0x248_4B20,
            blocks: 0x515_1F10,
            bits: 0x4D9_F3C0,
            getter: 0x97_9BC0,
            set_getter: 0x19_C380,
            copy_wanted: 0x4F6_68F0,
            new16: 0x4F9_7130,
            plain_size: 0x97_9820,
        },
        readback_items: ReadbackItems {
            copy: Function { rva: 0x97_9650, entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30], rip_relative: &[] },
            free: Function { rva: 0x1F7_9130, entry: &[0x56, 0x48, 0x83, 0xEC, 0x20], rip_relative: &[] },
            begin: 0x18_8430,
            context_list: 0x1_27C8,
            context_begin: 0x1_2780,
            water_create: Function { rva: 0x292_60E0, entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30], rip_relative: &[] },
            water_read_rva: 0x149_1356,
            water_read_entry: [0xE8, 0xE5, 0x15, 0xB4, 0x03],
        },
        lock: 0x71B_FAD8,
        lock_fn: 0x4B40,
        unlock_fn: 0x4D9_DAB0,
        used: 0x98D_26D8,
        budget: 0x9C3_E060,
        starved: 0x98D_26D0,
        peak: 0x75D_DB98,
        categories: 0x98D_26E0,
        prereserved: 0x71B_F970,
        prereserved_size: 0x71B_F980,
        window_a: 0x9E1_DAC0,
        window_size: 0x9E1_DAC8,
        window_b: 0x9E1_DAD0,
    },
    frame_heap: FrameHeap {
        writeback: Function { rva: 0x4E4_B670, entry: &[0x48, 0x8D, 0x44, 0x0A, 0xFF], rip_relative: &[] },
        flip: Function { rva: 0x267_84B0, entry: &[0x0F, 0xB6, 0x05, 0x4D, 0x5E, 0x13, 0x05], rip_relative: &[3] },
        drawpacket: Function { rva: 0x35A_3B80, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        enqueue_lists: Function { rva: 0x2A_42D0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        enqueue_batch: Function { rva: 0x60_7530, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] },
        buffers: 0x77A_E1D0,
        sizes: 0x77A_E260,
        counts: 0x77A_E280,
        bases: 0x77A_E310,
        cursors: 0x77A_E340,
        draw_address: 0x60,
        draw_bytes: 92,
        transient: TransientHeap {
            base: 0x75D_F1B8,
            size: 0x75D_F1D0,
            page_count: 0x75D_F1C8,
            page_size: 0x75D_F1CC,
            batch_entries: 0x58,
            entry_next: 0x70,
            freed: 0x68,
            taken: 0x60,
            freed_next: 0x38,
            taken_next: 0x30,
            memory: 0x10,
        },
    },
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
