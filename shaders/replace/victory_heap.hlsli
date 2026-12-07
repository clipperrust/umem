// CGBJ leaves user SGPRs 0 and 1 unused in these programs. The loader
// verifies that before binding the active heap's last index and raw-twin base.
cbuffer VictoryUserData : register(b0, space0) { uint4 victory_user[VICTORY_USER_ROWS]; }
#define VICTORY_NULL_SLOT victory_user[0].x
uint victory_raw_slot(uint i) { return min(i, VICTORY_NULL_SLOT) + (victory_user[0].y & 0x7fffffffu); }
uint victory_table_index(uint byte_offset) { return byte_offset >> 2u; }
// The host does not round its view down to an earlier 16-byte boundary.
uint victory_raw_shift(uint ignored) { return 0u; }
Buffer<uint> victory_uint_buffer(uint slot) { Buffer<uint> buffer = ResourceDescriptorHeap[slot]; return buffer; }

struct VictoryConstants { uint4 rows[4096]; };
float4 table_cbv(uint slot, uint row) {
    if (row >= 4096u) return 0;
    if ((victory_user[0].y >> 31u) != 0u) {
        ByteAddressBuffer raw = ResourceDescriptorHeap[victory_raw_slot(slot)];
        return asfloat(raw.Load4(row << 4u));
    }
    ConstantBuffer<VictoryConstants> cb = ResourceDescriptorHeap[min(slot, VICTORY_NULL_SLOT)];
    return asfloat(cb.rows[row]);
}
// Decompiled scalar CBV reads arrive at the same helper as raw SRV reads.
// The tag is local to the shader and never reaches a descriptor heap lookup.
uint victory_cbv_slot(uint i) { return 0x80000000u | min(i, VICTORY_NULL_SLOT); }
struct VictoryReadBuffer {
    uint slot;
    template<typename T> T Load(uint offset) {
        if ((slot & 0x80000000u) != 0u) {
            uint4 words = asuint(table_cbv(slot & 0x7fffffffu, offset >> 4));
            return (T)words[(offset >> 2u) & 3u];
        }
        ByteAddressBuffer buffer = ResourceDescriptorHeap[victory_raw_slot(slot)];
        return buffer.Load<T>(offset);
    }
};
