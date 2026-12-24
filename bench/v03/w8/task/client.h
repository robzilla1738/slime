#ifndef W8_CLIENT_H
#define W8_CLIENT_H
#include "lens_core.h"
#include <stddef.h>

/* Borrow input and return a value. Never read beyond available bytes. */
ParseRecordResult parse_line(const uint8_t *input, size_t available, uint32_t declared,
                             uint64_t line, uint64_t offset);

/* Return required count. Leave out untouched if capacity is insufficient. */
size_t select_rows(const ParseRecordResult *rows, size_t count, uint32_t mask, uint32_t component,
                   uint64_t start, uint64_t end, size_t *out, size_t capacity);
#endif
