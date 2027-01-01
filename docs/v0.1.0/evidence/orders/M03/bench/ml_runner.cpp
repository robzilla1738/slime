#include <algorithm>
#include <array>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

static inline uint32_t rotr32(uint32_t x, uint32_t n) { return (x >> n) | (x << (32u - n)); }

/* Identical pure-f32 software exp/log/pow/sqrt matching ml_metal_train.m bit-for-bit. */
static inline float soft_exp2_frac_f32(float f) {
    /* Minimax degree-6 polynomial on [-0.5, 0.5] using explicit mul/add (no FMA). */
    float p = 0.00015403530f;
    p = p * f + 0.00133335581f;
    p = p * f + 0.00961812911f;
    p = p * f + 0.05550410866f;
    p = p * f + 0.24022650696f;
    p = p * f + 0.69314718056f;
    return p * f + 1.0f;
}

static inline float soft_ldexp_f32(float x, int e) {
    uint32_t bits;
    std::memcpy(&bits, &x, 4);
    int exp = int((bits >> 23) & 0xffu) + e;
    if (exp <= 0) return 0.0f;
    if (exp >= 255) return 3.402823466e38f;
    bits = (bits & 0x807fffffu) | (uint32_t(exp) << 23);
    float out;
    std::memcpy(&out, &bits, 4);
    return out;
}

static inline float soft_exp_f32(float x) {
    if (x > 88.0f) return 3.402823466e38f;
    if (x < -87.0f) return 0.0f;
    float t = x * 1.4426950408889634f;
    int k = (t >= 0.0f) ? int(t + 0.5f) : int(t - 0.5f);
    float f = t - float(k);
    return soft_ldexp_f32(soft_exp2_frac_f32(f), k);
}

static inline float soft_log_f32(float x) {
    if (x <= 0.0f) return -88.0f;
    uint32_t bits;
    std::memcpy(&bits, &x, 4);
    int e = int((bits >> 23) & 0xffu) - 127;
    bits = (bits & 0x007fffffu) | (127u << 23);
    float m;
    std::memcpy(&m, &bits, 4);
    if (m > 1.41421356237f) { m *= 0.5f; e += 1; }
    float y = (m - 1.0f) / (m + 1.0f);
    float y2 = y * y;
    float s = y2 * 0.1111111111f + 0.1428571429f;
    s = s * y2 + 0.2f;
    s = s * y2 + 0.3333333333f;
    s = s * y2 + 1.0f;
    return 2.0f * y * s + float(e) * 0.69314718056f;
}

static inline float soft_pow_u32_f32(float base, uint64_t n) {
    float r = 1.0f;
    for (uint64_t i = 0; i < n; ++i) r = r * base;
    return r;
}

static inline float soft_sqrt_f32(float x) {
    if (x <= 0.0f) return 0.0f;
    uint32_t bits;
    std::memcpy(&bits, &x, 4);
    bits = 0x5f3759dfu - (bits >> 1);
    float inv;
    std::memcpy(&inv, &bits, 4);
    float g = 1.0f / inv;
    for (int i = 0; i < 6; ++i) g = 0.5f * (g + x / g);
    return g;
}

static std::string sha256_hex(const uint8_t *data, size_t len) {
    static const uint32_t K[64] = {
        0x428a2f98u,0x71374491u,0xb5c0fbcfu,0xe9b5dba5u,0x3956c25bu,0x59f111f1u,0x923f82a4u,0xab1c5ed5u,
        0xd807aa98u,0x12835b01u,0x243185beu,0x550c7dc3u,0x72be5d74u,0x80deb1feu,0x9bdc06a7u,0xc19bf174u,
        0xe49b69c1u,0xefbe4786u,0x0fc19dc6u,0x240ca1ccu,0x2de92c6fu,0x4a7484aau,0x5cb0a9dcu,0x76f988dau,
        0x983e5152u,0xa831c66du,0xb00327c8u,0xbf597fc7u,0xc6e00bf3u,0xd5a79147u,0x06ca6351u,0x14292967u,
        0x27b70a85u,0x2e1b2138u,0x4d2c6dfcu,0x53380d13u,0x650a7354u,0x766a0abbu,0x81c2c92eu,0x92722c85u,
        0xa2bfe8a1u,0xa81a664bu,0xc24b8b70u,0xc76c51a3u,0xd192e819u,0xd6990624u,0xf40e3585u,0x106aa070u,
        0x19a4c116u,0x1e376c08u,0x2748774cu,0x34b0bcb5u,0x391c0cb3u,0x4ed8aa4au,0x5b9cca4fu,0x682e6ff3u,
        0x748f82eeu,0x78a5636fu,0x84c87814u,0x8cc70208u,0x90befffau,0xa4506cebu,0xbef9a3f7u,0xc67178f2u
    };
    std::vector<uint8_t> pad(data, data + len);
    uint64_t bits = static_cast<uint64_t>(len) * 8ull;
    pad.push_back(0x80u);
    while ((pad.size() % 64u) != 56u) pad.push_back(0u);
    for (int i = 7; i >= 0; --i) pad.push_back(static_cast<uint8_t>((bits >> (i * 8)) & 0xffu));
    uint32_t h[8] = {0x6a09e667u,0xbb67ae85u,0x3c6ef372u,0xa54ff53au,0x510e527fu,0x9b05688cu,0x1f83d9abu,0x5be0cd19u};
    for (size_t off = 0; off < pad.size(); off += 64) {
        uint32_t w[64];
        for (int t = 0; t < 16; ++t) {
            w[t] = (uint32_t(pad[off + t*4]) << 24) | (uint32_t(pad[off + t*4 + 1]) << 16) |
                   (uint32_t(pad[off + t*4 + 2]) << 8) | uint32_t(pad[off + t*4 + 3]);
        }
        for (int t = 16; t < 64; ++t) {
            uint32_t s0 = rotr32(w[t-15], 7) ^ rotr32(w[t-15], 18) ^ (w[t-15] >> 3);
            uint32_t s1 = rotr32(w[t-2], 17) ^ rotr32(w[t-2], 19) ^ (w[t-2] >> 10);
            w[t] = w[t-16] + s0 + w[t-7] + s1;
        }
        uint32_t a=h[0], b=h[1], c=h[2], d=h[3], e=h[4], f=h[5], g=h[6], hh=h[7];
        for (int r = 0; r < 64; ++r) {
            uint32_t S1 = rotr32(e, 6) ^ rotr32(e, 11) ^ rotr32(e, 25);
            uint32_t ch = (e & f) ^ ((~e) & g);
            uint32_t t1 = hh + S1 + ch + K[r] + w[r];
            uint32_t S0 = rotr32(a, 2) ^ rotr32(a, 13) ^ rotr32(a, 22);
            uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
            uint32_t t2 = S0 + maj;
            hh=g; g=f; f=e; e=d+t1; d=c; c=b; b=a; a=t1+t2;
        }
        h[0]+=a; h[1]+=b; h[2]+=c; h[3]+=d; h[4]+=e; h[5]+=f; h[6]+=g; h[7]+=hh;
    }
    char out[65];
    for (int i = 0; i < 8; ++i) std::snprintf(out + i * 8, 9, "%08x", h[i]);
    return std::string(out, 64);
}

struct Rng {
    uint64_t s;
    explicit Rng(uint64_t seed) : s(seed ? seed : 0x9e3779b97f4a7c15ull) {}
    uint64_t next_u64() {
        s += 0x9e3779b97f4a7c15ull;
        uint64_t z = s;
        z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ull;
        z = (z ^ (z >> 27)) * 0x94d049bb133111ebull;
        return z ^ (z >> 31);
    }
    float sym_f32(float lim) {
        double u = double(next_u64() >> 11) / 9007199254740992.0;
        return float((u * 2.0 - 1.0) * double(lim));
    }
};

struct AdamF32 {
    std::vector<float> m, v;
    uint64_t t = 0;
    explicit AdamF32(size_t n) : m(n, 0.0f), v(n, 0.0f) {}
    void step(std::vector<float> &p, const std::vector<float> &g, float lr) {
        t += 1;
        float bc1 = 1.0f - soft_pow_u32_f32(0.9f, t);
        float bc2 = 1.0f - soft_pow_u32_f32(0.999f, t);
        for (size_t i = 0; i < p.size(); ++i) {
            m[i] = 0.9f * m[i] + 0.1f * g[i];
            v[i] = 0.999f * v[i] + 0.001f * g[i] * g[i];
            float mh = m[i] / bc1;
            float vh = v[i] / bc2;
            p[i] = p[i] - lr * mh / (soft_sqrt_f32(vh) + 1.0e-8f);
        }
    }
};

/* Deterministic FP32 image CNN matching ml_metal_train.m bit-for-bit!
   Params layout: cw[36], cb[4], hw[16], hb[4] => 60 floats (240 bytes). */
static void run_image_cnn_f32(uint64_t seed, int steps, float lr, std::string &digest, double &ms, float &loss0, float &lossN, float &acc) {
    Rng r1(seed), r2(seed + 7);
    std::vector<float> cw(36), cb(4, 0.0f), hw(16), hb(4, 0.0f);
    float clim = std::sqrt(2.0f / 9.0f);
    float hlim = std::sqrt(6.0f / 8.0f);
    for (auto &x : cw) x = r1.sym_f32(clim);
    for (auto &x : hw) x = r2.sym_f32(hlim);

    std::vector<float> xs(4 * 36);
    for (int c = 0; c < 4; ++c) {
        for (int y = 0; y < 6; ++y) {
            for (int x = 0; x < 6; ++x) {
                float v = -0.5f;
                if (c == 0 && (x == 2 || x == 3)) v = 1.0f;
                else if (c == 1 && (y == 2 || y == 3)) v = 1.0f;
                else if (c == 2 && (x == 2 || y == 2)) v = 1.0f;
                else if (c == 3 && (x == 0 || x == 5 || y == 0 || y == 5)) v = 1.0f;
                xs[c * 36 + y * 6 + x] = v;
            }
        }
    }

    AdamF32 ocw(36), ocb(4), ohw(16), ohb(4);
    auto t0 = std::chrono::steady_clock::now();
    loss0 = 0.0f; lossN = 0.0f;
    for (int st = 0; st < steps; ++st) {
        float fm[4 * 4 * 16];
        float pooled[16];
        float logits[16];
        float dlogits[16];
        float total_loss = 0.0f;
        for (int bi = 0; bi < 4; ++bi) {
            for (int co = 0; co < 4; ++co) {
                float s = 0.0f;
                for (int oy = 0; oy < 4; ++oy) {
                    for (int ox = 0; ox < 4; ++ox) {
                        float accv = cb[co];
                        for (int ry = 0; ry < 3; ++ry)
                            for (int rx = 0; rx < 3; ++rx)
                                accv += xs[bi * 36 + (oy + ry) * 6 + (ox + rx)] * cw[co * 9 + ry * 3 + rx];
                        fm[(bi * 4 + co) * 16 + oy * 4 + ox] = accv;
                        if (accv > 0.0f) s += accv;
                    }
                }
                pooled[bi * 4 + co] = s / 16.0f;
            }
            float maxv = -1e30f;
            for (int o = 0; o < 4; ++o) {
                float accv = hb[o];
                for (int k = 0; k < 4; ++k) accv += pooled[bi * 4 + k] * hw[o * 4 + k];
                logits[bi * 4 + o] = accv;
                if (accv > maxv) maxv = accv;
            }
            float se = 0.0f;
            for (int o = 0; o < 4; ++o) se += soft_exp_f32(logits[bi * 4 + o] - maxv);
            float lse = maxv + soft_log_f32(se);
            total_loss += lse - logits[bi * 4 + bi];
            for (int o = 0; o < 4; ++o) {
                float p = soft_exp_f32(logits[bi * 4 + o] - lse);
                dlogits[bi * 4 + o] = ((o == bi) ? (p - 1.0f) : p) * 0.25f;
            }
        }
        float loss = total_loss * 0.25f;
        if (st == 0) loss0 = loss;
        lossN = loss;

        std::vector<float> dcw(36, 0.0f), dcb(4, 0.0f), dhw(16, 0.0f), dhb(4, 0.0f);
        float dpooled[16] = {0};
        for (int bi = 0; bi < 4; ++bi) {
            for (int o = 0; o < 4; ++o) {
                float g = dlogits[bi * 4 + o];
                dhb[o] += g;
                for (int k = 0; k < 4; ++k) {
                    dhw[o * 4 + k] += g * pooled[bi * 4 + k];
                    dpooled[bi * 4 + k] += g * hw[o * 4 + k];
                }
            }
            for (int co = 0; co < 4; ++co) {
                float g = dpooled[bi * 4 + co] / 16.0f;
                for (int oy = 0; oy < 4; ++oy) {
                    for (int ox = 0; ox < 4; ++ox) {
                        if (fm[(bi * 4 + co) * 16 + oy * 4 + ox] > 0.0f) {
                            dcb[co] += g;
                            for (int ry = 0; ry < 3; ++ry)
                                for (int rx = 0; rx < 3; ++rx)
                                    dcw[co * 9 + ry * 3 + rx] += g * xs[bi * 36 + (oy + ry) * 6 + (ox + rx)];
                        }
                    }
                }
            }
        }
        ocw.step(cw, dcw, lr);
        ocb.step(cb, dcb, lr);
        ohw.step(hw, dhw, lr);
        ohb.step(hb, dhb, lr);
    }
    auto t1 = std::chrono::steady_clock::now();
    ms = std::chrono::duration<double, std::milli>(t1 - t0).count();

    int correct = 0;
    for (int bi = 0; bi < 4; ++bi) {
        float pooled[4];
        for (int co = 0; co < 4; ++co) {
            float s = 0.0f;
            for (int oy = 0; oy < 4; ++oy)
                for (int ox = 0; ox < 4; ++ox) {
                    float accv = cb[co];
                    for (int ry = 0; ry < 3; ++ry)
                        for (int rx = 0; rx < 3; ++rx)
                            accv += xs[bi * 36 + (oy + ry) * 6 + (ox + rx)] * cw[co * 9 + ry * 3 + rx];
                    if (accv > 0.0f) s += accv;
                }
            pooled[co] = s / 16.0f;
        }
        int best_c = 0; float best_v = -1e30f;
        for (int o = 0; o < 4; ++o) {
            float accv = hb[o];
            for (int k = 0; k < 4; ++k) accv += pooled[k] * hw[o * 4 + k];
            if (accv > best_v) { best_v = accv; best_c = o; }
        }
        if (best_c == bi) ++correct;
    }
    acc = float(correct) / 4.0f;
    std::vector<float> flat;
    flat.insert(flat.end(), cw.begin(), cw.end());
    flat.insert(flat.end(), cb.begin(), cb.end());
    flat.insert(flat.end(), hw.begin(), hw.end());
    flat.insert(flat.end(), hb.begin(), hb.end());
    digest = sha256_hex(reinterpret_cast<const uint8_t *>(flat.data()), flat.size() * 4);
}

int main() {
    std::string digest;
    double ms = 0.0;
    float loss0 = 0.0f, lossN = 0.0f, acc = 0.0f;
    /* Warmup once, then median/single measured 1000-rep timing for clean resolution. */
    run_image_cnn_f32(1337, 60, 0.08f, digest, ms, loss0, lossN, acc);
    double total_ms = 0.0;
    const int reps = 500;
    for (int i = 0; i < reps; ++i) {
        double r_ms = 0.0;
        run_image_cnn_f32(1337, 60, 0.08f, digest, r_ms, loss0, lossN, acc);
        total_ms += r_ms;
    }
    std::printf("{\"runner\":\"cpp20\",\"loss0\":%.6f,\"lossN\":%.6f,\"acc\":%.4f,\"avg_ms\":%.5f,\"weights_sha256\":\"%s\"}\n",
                loss0, lossN, acc, total_ms / reps, digest.c_str());
    return 0;
}
