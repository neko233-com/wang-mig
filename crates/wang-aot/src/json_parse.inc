/* Freestanding parser. No libc, no fixed-length string scratch buffer.
 * Every success consumes a complete value. Failures propagate to one diagnostic. */
int64_t wang_json_from_f64(double v);

static int jp_take(TJsonParser *j, char c) {
    if (j->i == j->len || j->p[j->i] != c) return 0;
    ++j->i;
    return 1;
}

static int jp_hex4(TJsonParser *j, unsigned *out) {
    unsigned v = 0;
    for (int i = 0; i < 4; ++i) {
        if (j->i == j->len) return 0;
        unsigned char c = j->p[j->i++];
        if (c >= '0' && c <= '9') v = v * 16 + c - '0';
        else if (c >= 'a' && c <= 'f') v = v * 16 + c - 'a' + 10;
        else if (c >= 'A' && c <= 'F') v = v * 16 + c - 'A' + 10;
        else return 0;
    }
    *out = v;
    return 1;
}

static slot_t jp_string(TJsonParser *j) {
    if (!jp_take(j, '"')) return 0;
    int64_t end = j->i;
    while (end < j->len && j->p[end] != '"') {
        if (j->p[end++] == '\\') ++end;
    }
    if (end >= j->len) return 0;
    TWangStr *s = t_wstr_new(0, end - j->i);
    if (!s) return 0;
    char *p = s->data;
    while (j->i < end) {
        unsigned char c = j->p[j->i++];
        if (c < 32) return 0;
        if (c != '\\') { *p++ = (char)c; continue; }
        char esc = j->p[j->i++];
        switch (esc) {
            case '"': case '\\': case '/': *p++ = esc; break;
            case 'n': *p++ = '\n'; break;
            case 'r': *p++ = '\r'; break;
            case 't': *p++ = '\t'; break;
            case 'b': *p++ = '\b'; break;
            case 'f': *p++ = '\f'; break;
            case 'u': {
                unsigned u, lo;
                if (!jp_hex4(j, &u)) return 0;
                if (u >= 0xd800 && u < 0xdc00) {
                    if (!jp_take(j, '\\') || !jp_take(j, 'u') || !jp_hex4(j, &lo)
                        || lo < 0xdc00 || lo > 0xdfff) return 0;
                    u = 0x10000 + ((u - 0xd800) << 10) + lo - 0xdc00;
                } else if (u >= 0xdc00 && u <= 0xdfff) return 0;
                if (u < 128) { *p++ = (char)u; break; }
                if (u >= 0x10000) {
                    *p++ = (char)(0xf0 | (u >> 18));
                    *p++ = (char)(0x80 | ((u >> 12) & 63));
                } else if (u >= 0x800) *p++ = (char)(0xe0 | (u >> 12));
                if (u >= 0x800) *p++ = (char)(0x80 | ((u >> 6) & 63));
                else *p++ = (char)(0xc0 | (u >> 6));
                *p++ = (char)(0x80 | (u & 63));
                break;
            }
            default: return 0;
        }
    }
    s->len = (t_u64)(p - s->data);
    *p = 0;
    ++j->i;
    return (slot_t)(intptr_t)s;
}

static int jp_digit(TJsonParser *j) {
    return j->i < j->len && j->p[j->i] >= '0' && j->p[j->i] <= '9';
}

static int jp_number(TJsonParser *j, slot_t *out) {
    int neg = jp_take(j, '-');
    if (!jp_digit(j)) return 0;
    int64_t start = j->i;
    if (!jp_take(j, '0')) {
        while (jp_digit(j)) ++j->i;
    }
    int64_t end = j->i;
    int fractional = (j->i < j->len && (j->p[j->i] == '.' || j->p[j->i] == 'e' || j->p[j->i] == 'E'));
    if (!fractional) {
        uint64_t value = 0;
        for (int64_t k = start; k < end; ++k) {
            unsigned digit = (unsigned)(j->p[k] - '0');
            if (value > (UINT64_MAX - digit) / 10) return 0;
            value = value * 10 + digit;
        }
        if (neg) {
            const uint64_t min_magnitude = (uint64_t)INT64_MAX + 1ULL;
            if (value > min_magnitude) return 0;
            if (value == 0) *out = wang_json_from_f64(-0.0);
            else if (value == min_magnitude) *out = t_json_int(INT64_MIN);
            else *out = t_json_int(-(int64_t)value);
        } else {
            *out = value <= (uint64_t)INT64_MAX ? t_json_int((int64_t)value) : t_json_u64(value);
        }
        return *out != 0;
    }
    uint64_t mantissa = 0;
    for (int64_t k = start; k < end; ++k) {
        if (mantissa > 999999999999999999ULL) return 0;
        mantissa = mantissa * 10 + (uint64_t)(j->p[k] - '0');
    }
    int scale = 0;
    if (jp_take(j, '.')) {
        if (!jp_digit(j)) return 0;
        while (jp_digit(j)) {
            if (mantissa > 999999999999999999ULL || scale < -400) return 0;
            mantissa = mantissa * 10 + (uint64_t)(j->p[j->i++] - '0');
            --scale;
        }
    }
    if (jp_take(j, 'e') || jp_take(j, 'E')) {
        int negative = jp_take(j, '-'), exp = 0;
        if (!negative) jp_take(j, '+');
        if (!jp_digit(j)) return 0;
        while (jp_digit(j)) {
            if (exp > 1000) return 0;
            exp = exp * 10 + j->p[j->i++] - '0';
        }
        scale += negative ? -exp : exp;
    }
    if (scale > 308 || scale < -308) return 0;
    double factor = 1;
    for (int i = 0; i < (scale < 0 ? -scale : scale); ++i) factor *= 10;
    double v = scale < 0 ? (double)mantissa / factor : (double)mantissa * factor;
    if (v > 1.7976931348623157e308) return 0;
    *out = wang_json_from_f64(neg ? -v : v);
    return *out != 0;
}

static int jp_value(TJsonParser *j, slot_t *out, unsigned depth) {
    jp_ws(j);
    if (j->i == j->len || depth > 128) return 0;
    char c = j->p[j->i];
    if (c == '"') { *out = jp_string(j); return *out != 0; }
    if (c == '-' || jp_digit(j)) return jp_number(j, out);
    if (c == 't' || c == 'f' || c == 'n') {
        ++j->i;
        if (c == 't' && !(jp_take(j,'r') && jp_take(j,'u') && jp_take(j,'e'))) return 0;
        if (c == 'f' && !(jp_take(j,'a') && jp_take(j,'l') && jp_take(j,'s') && jp_take(j,'e'))) return 0;
        if (c == 'n' && !(jp_take(j,'u') && jp_take(j,'l') && jp_take(j,'l'))) return 0;
        *out = c == 'n' ? 0 : t_json_bool(c == 't');
        return 1;
    }
    if (c != '{' && c != '[') return 0;
    ++j->i;
    int object = c == '{';
    char close = object ? '}' : ']';
    *out = object ? wang_map_new() : wang_list_new();
    jp_ws(j);
    if (jp_take(j, close)) return 1;
    for (;;) {
        slot_t key = 0, value;
        if (object) {
            jp_ws(j);
            key = jp_string(j);
            jp_ws(j);
            if (!key || !jp_take(j, ':')) return 0;
        }
        if (!jp_value(j, &value, depth + 1)) return 0;
        if (object) wang_map_set(*out, key, value, 1);
        else wang_list_push(*out, value);
        jp_ws(j);
        if (jp_take(j, close)) return 1;
        if (!jp_take(j, ',')) return 0;
    }
}

int64_t wang_json_parse(int64_t str_handle) {
    TWangStr *doc = (TWangStr *)(intptr_t)str_handle;
    if (doc && doc->data) {
        TJsonParser j = {doc->data, (int64_t)doc->len, 0};
        slot_t value;
        if (jp_value(&j, &value, 0)) {
            jp_ws(&j);
            if (j.i == j.len) return value;
        }
    }
    wang_fail("invalid json", 12);
    return 0;
}
