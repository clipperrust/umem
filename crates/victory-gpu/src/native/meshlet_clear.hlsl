RWByteAddressBuffer output_buffer : register(u0);
cbuffer ClearRange : register(b0) {
    uint count;
};

[RootSignature("UAV(u0), RootConstants(num32BitConstants=1, b0)")]
[numthreads(1, 1, 1)]
void init_counter() {
    output_buffer.Store4(0, uint4(0, 0, 0, 0));
}

[RootSignature("UAV(u0), RootConstants(num32BitConstants=1, b0)")]
[numthreads(64, 1, 1)]
void clear_offsets(uint3 thread : SV_DispatchThreadID) {
    if (thread.x < count) {
        output_buffer.Store4(thread.x * 16, uint4(0, 0, 0, 0));
    }
}
