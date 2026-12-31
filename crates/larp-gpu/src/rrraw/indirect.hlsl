
cbuffer Ask : register(b0) {
    uint records;
    uint stride_words;
    uint has_count;
    uint word;
};
StructuredBuffer<uint> args : register(t0);
StructuredBuffer<uint> count : register(t1);
RWStructuredBuffer<uint> found : register(u0);
[numthreads(1, 1, 1)]
void main() {
    uint n = records;
    if (has_count != 0u) {
        n = min(n, count[0]);
    }
    uint ran = 0u;
    for (uint i = 0u; i < n && ran == 0u; i++) {
        uint at = i * stride_words;
        if (args[at] != 0u && args[at + 1u] != 0u && args[at + 2u] != 0u) {
            ran = n;
        }
    }
    found[word] = ran;
    found[word + 1u] = 0u;
}
