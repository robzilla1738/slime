
int slime_audio_init(SlimeAudio *audio, uint32_t sample_rate, uint16_t channels, size_t cap_frames) {
    if (!audio || sample_rate == 0 || channels == 0 || cap_frames == 0) {
        return -1;
    }
    if (cap_frames > (size_t)-1 / channels || (cap_frames * channels) > (size_t)-1 / sizeof(float)) {
        return -1;
    }
    size_t bytes = cap_frames * channels * sizeof(float);
    float *buf = (float *)slime_alloc(bytes, sizeof(float));
    if (!buf) {
        return -1;
    }
    memset(buf, 0, bytes);
    audio->samples = buf;
    audio->sample_rate = sample_rate;
    audio->channels = channels;
    audio->cap_frames = cap_frames;
    audio->frame_count = 0;
    audio->owns_buffer = 1;
    return 0;
}

void slime_audio_init_borrowed(SlimeAudio *audio, float *buf, uint32_t sample_rate, uint16_t channels, size_t cap_frames) {
    if (!audio || !buf || sample_rate == 0 || channels == 0) {
        slime_trap(SLIME_TRAP_PANIC);
    }
    if (cap_frames > (size_t)-1 / channels || (cap_frames * channels) > (size_t)-1 / sizeof(float)) {
        slime_trap(SLIME_TRAP_OOM);
    }
    audio->samples = buf;
    audio->sample_rate = sample_rate;
    audio->channels = channels;
    audio->cap_frames = cap_frames;
    audio->frame_count = 0;
    audio->owns_buffer = 0;
}

void slime_audio_free(SlimeAudio *audio) {
    if (!audio) {
        return;
    }
    if (audio->owns_buffer && audio->samples) {
        size_t bytes = audio->cap_frames * audio->channels * sizeof(float);
        slime_free(audio->samples, bytes);
    }
    memset(audio, 0, sizeof(*audio));
}

void slime_audio_clear(SlimeAudio *audio) {
    if (!audio || !audio->samples) {
        return;
    }
    audio->frame_count = 0;
}

int slime_audio_push_frame(SlimeAudio *audio, const float *frame_samples) {
    if (!audio || !audio->samples || !frame_samples || audio->frame_count >= audio->cap_frames) {
        return -1;
    }
    size_t base = audio->frame_count * audio->channels;
    for (uint16_t ch = 0; ch < audio->channels; ch++) {
        float s = frame_samples[ch];
        if (!(s == s)) {
            s = 0.0f; /* NaN -> silence */
        } else if (s > 1.0f) {
            s = 1.0f;
        } else if (s < -1.0f) {
            s = -1.0f;
        }
        audio->samples[base + ch] = s;
    }
    audio->frame_count += 1;
    return 0;
}

float slime_audio_peak(const SlimeAudio *audio) {
    if (!audio || !audio->samples || audio->frame_count == 0) {
        return 0.0f;
    }
    size_t total = audio->frame_count * audio->channels;
    float peak = 0.0f;
    for (size_t i = 0; i < total; i++) {
        float v = audio->samples[i];
        if (v < 0.0f) {
            v = -v;
        }
        if (v > peak) {
            peak = v;
        }
    }
    return peak;
}

double slime_audio_rms(const SlimeAudio *audio) {
    if (!audio || !audio->samples || audio->frame_count == 0) {
        return 0.0;
    }
    size_t total = audio->frame_count * audio->channels;
    double sum_sq = 0.0;
    for (size_t i = 0; i < total; i++) {
        double v = (double)audio->samples[i];
        sum_sq += v * v;
    }
    return slime_sqrt_d(sum_sq / (double)total);
}

static int16_t sample_to_pcm16(float s) {
    if (!(s == s)) {
        return 0;
    }
    if (s >= 1.0f) {
        return 32767;
    }
    if (s <= -1.0f) {
        return -32767;
    }
    float scaled = s * 32767.0f;
    return scaled >= 0.0f ? (int16_t)(scaled + 0.5f) : (int16_t)(scaled - 0.5f);
}

uint64_t slime_audio_hash_fnv1a(const SlimeAudio *audio) {
    uint64_t h = fnv1a_init();
    if (!audio || !audio->samples) {
        return h;
    }
    h = fnv1a_update(h, &audio->sample_rate, sizeof(audio->sample_rate));
    h = fnv1a_update(h, &audio->channels, sizeof(audio->channels));
    size_t total = audio->frame_count * audio->channels;
    for (size_t i = 0; i < total; i++) {
        int16_t pcm = sample_to_pcm16(audio->samples[i]);
        uint8_t le[2];
        write_le16(le, (uint16_t)pcm);
        h = fnv1a_update(h, le, 2);
    }
    return h;
}

int slime_audio_write_wav(const SlimeAudio *audio, const char *path) {
    if (!audio || !audio->samples || !path || audio->channels == 0 || audio->sample_rate == 0) {
        return -1;
    }
    size_t total_samples = audio->frame_count * audio->channels;
    if (total_samples > (size_t)0xFFFFFFD0u / 2u) {
        return -1;
    }
    uint64_t byte_rate64 = (uint64_t)audio->sample_rate * (uint64_t)audio->channels * 2u;
    if (byte_rate64 > 0xFFFFFFFFu) {
        return -1;
    }
    uint32_t data_bytes = (uint32_t)(total_samples * 2u);
    uint32_t byte_rate = (uint32_t)byte_rate64;
    uint16_t block_align = (uint16_t)(audio->channels * 2u);

    uint8_t header[44];
    memcpy(header + 0, "RIFF", 4);
    write_le32(header + 4, 36u + data_bytes);
    memcpy(header + 8, "WAVE", 4);
    memcpy(header + 12, "fmt ", 4);
    write_le32(header + 16, 16u); /* PCM fmt chunk size */
    write_le16(header + 20, 1u);  /* PCM format = 1 */
    write_le16(header + 22, audio->channels);
    write_le32(header + 24, audio->sample_rate);
    write_le32(header + 28, byte_rate);
    write_le16(header + 32, block_align);
    write_le16(header + 34, 16u); /* bits per sample */
    memcpy(header + 36, "data", 4);
    write_le32(header + 40, data_bytes);

    FILE *fp = fopen(path, "wb");
    if (!fp) {
        return -1;
    }
    int ok = (fwrite(header, 1, sizeof(header), fp) == sizeof(header));
    for (size_t i = 0; ok && i < total_samples; i++) {
        uint8_t le[2];
        write_le16(le, (uint16_t)sample_to_pcm16(audio->samples[i]));
        if (fwrite(le, 1, 2, fp) != 2) {
            ok = 0;
        }
    }
    if (fclose(fp) != 0) {
        ok = 0;
    }
    return ok ? 0 : -1;
}

/* --- FrameBuffer --- */
