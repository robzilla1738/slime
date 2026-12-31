// Encode the complete toolchain tar as one gzip member with no filename or timestamp.
#define _POSIX_C_SOURCE 200809L
#include <libdeflate.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc != 3) {
        fprintf(stderr, "Usage: kit-gzip input.tar output.tar.gz\n");
        return 2;
    }
    FILE *file = fopen(argv[1], "rb");
    if (!file) {
        perror(argv[1]);
        return 1;
    }
    int status = 1;
    struct stat info;
    struct libdeflate_compressor *compressor = NULL;
    unsigned char *input = NULL, *output = NULL;
    if (fstat(fileno(file), &info) < 0) {
        perror(argv[1]);
        goto done;
    }
    if (!S_ISREG(info.st_mode) || info.st_size < 0 || (uintmax_t)info.st_size > SIZE_MAX) {
        fprintf(stderr, "Expected a regular tar file that fits in memory\n");
        goto done;
    }
    size_t size = (size_t)info.st_size;
    input = malloc(size ? size : 1);
    compressor = libdeflate_alloc_compressor(12);
    if (!input || !compressor) {
        fprintf(stderr, "Could not allocate input or gzip compressor\n");
        goto done;
    }
    if (fread(input, 1, size, file) != size || fgetc(file) != EOF || ferror(file)) {
        fprintf(stderr, "Failed to read %s or its size changed\n", argv[1]);
        goto done;
    }
    size_t capacity = libdeflate_gzip_compress_bound(compressor, size);
    if (capacity <= size || !(output = malloc(capacity))) {
        fprintf(stderr, "Could not allocate gzip buffer\n");
        goto done;
    }
    size_t written = libdeflate_gzip_compress(compressor, input, size, output, capacity);
    if (!written) {
        fprintf(stderr, "Gzip compression failed\n");
        goto done;
    }
    // The caller always stages in a fresh directory. Never truncate an existing file.
    FILE *dest = fopen(argv[2], "wbx");
    if (!dest) {
        perror(argv[2]);
        goto done;
    }
    size_t saved = fwrite(output, 1, written, dest);
    if (fclose(dest) != 0 || saved != written) {
        fprintf(stderr, "Failed to write %s\n", argv[2]);
        goto done;
    }
    status = 0;
done:
    free(output);
    free(input);
    libdeflate_free_compressor(compressor);
    if (fclose(file) != 0) {
        perror(argv[1]);
        return 1;
    }
    return status;
}
