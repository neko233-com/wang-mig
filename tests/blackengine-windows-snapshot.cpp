// Windows integration probe for the pinned Demo3D project's explicit record.
// Only published Wang Embed APIs are used; no legacy value layout or snapshot code.
#include "wang_embed.h"
#include <array>
#include <cmath>
#include <cstring>
#include <cwchar>
#include <filesystem>
#include <fstream>
#include <initializer_list>
#include <iostream>
#include <memory>
#include <stdexcept>
#include <string>
#include <vector>

namespace {
constexpr char schema[] = "be.demo3d.session.e327269880170ce1f89eb864b68b651c4beb895f.f9b541a406c63b11ec42c9849e5071852d42b26f";
using Bytes = std::vector<uint8_t>;
using Frame = std::array<uint64_t, 68>;
constexpr int64_t input[][2]{{0,0}, {1,2}, {3,32}, {2,8}, {1,64}, {0,0}};
using Frames = std::array<Frame, sizeof(input) / sizeof(input[0])>;

void require(bool ok, const char* step) {
    if (!ok) throw std::runtime_error(step);
}
void check(int32_t actual, int32_t expected, const char* step) {
    if (actual != expected)
        throw std::runtime_error(std::string(step) + " -> " + std::to_string(actual));
}
WangValue int_arg(int64_t number) {
    WangValue value{};
    value.kind = WANG_KIND_INT;
    value.i = number;
    return value;
}
WangValue handle_arg(uint64_t handle) {
    WangValue value{};
    value.kind = WANG_KIND_HANDLE;
    value.u = handle;
    return value;
}
WangValue call(WangEngine* vm, const char* function, std::initializer_list<WangValue> args = {}) {
    WangValue value{};
    check(wang_embed_call(vm, nullptr, 0, function, std::strlen(function),
                          args.begin(), args.size(), &value), WANG_OK, function);
    return value;
}
void release(WangEngine* vm, uint64_t handle) {
    check(wang_embed_value_release(vm, handle), WANG_OK, "release owned handle");
}
uint64_t session(WangEngine* vm) {
    require(call(vm, "project_create").kind == WANG_KIND_OBJ, "project's session object");
    const auto handle = wang_embed_result_handle(vm);
    require(handle != 0, "project session handle");
    return handle;
}

Frame frame(WangEngine* vm, uint64_t game, int64_t ticks, int64_t keys) {
    require(call(vm, "project_frame", {handle_arg(game), int_arg(ticks), int_arg(keys)}).kind
            == WANG_KIND_ARRAY, "project's frame array");
    const auto result = wang_embed_result_handle(vm);
    size_t n = 0;
    check(wang_embed_value_len(vm, result, &n), WANG_OK, "frame lane count");
    Frame bits{};
    require(n == bits.size(), "expected 68 binary64 lanes");
    for (size_t i = 0; i < n; ++i) {
        WangValue value{};
        check(wang_embed_value_get_index(vm, result, i, &value), WANG_OK, "frame lane");
        require(value.kind == WANG_KIND_FLOAT && std::isfinite(value.f), "finite float64 lane");
        std::memcpy(&bits[i], &value.f, sizeof(value.f));
    }
    release(vm, result);
    return bits;
}
double floating(uint64_t bits) {
    double value;
    std::memcpy(&value, &bits, sizeof(value));
    return value;
}
Frames continuation(WangEngine* vm, uint64_t game) {
    Frames out{};
    for (size_t i = 0; i < out.size(); ++i)
        out[i] = frame(vm, game, input[i][0], input[i][1]);
    return out;
}

Bytes read_bytes(const std::filesystem::path& path, size_t maximum) {
    const auto len = std::filesystem::file_size(path);
    require(len > 0 && len <= maximum, "unexpected input size");
    Bytes result(static_cast<size_t>(len));
    std::ifstream file(path, std::ios::binary);
    require(static_cast<bool>(file.read(reinterpret_cast<char*>(result.data()),
                                        static_cast<std::streamsize>(result.size()))), "read probe file");
    return result;
}
void write_bytes(const std::filesystem::path& path, const void* data, size_t n) {
    std::ofstream output(path, std::ios::binary | std::ios::trunc);
    output.write(static_cast<const char*>(data), static_cast<std::streamsize>(n));
    output.close();
    require(static_cast<bool>(output), "write probe file");
}

Bytes save_record(WangEngine* vm, uint64_t game) {
    require(call(vm, "project_stage_snapshot", {handle_arg(game)}).kind == WANG_KIND_VOID,
            "stage typed demo snapshot");
    constexpr char slot[] = "snapshot_slot";
    size_t needed = 0;
    check(wang_embed_record_export(vm, nullptr, 0, slot, sizeof(slot)-1, nullptr, 0, &needed),
         WANG_OK, "size record");
    require(needed < 4096 && needed > 64, "bounded Demo3D record");
    Bytes bytes(needed, 0xAA);
    check(wang_embed_record_export(vm, nullptr, 0, slot, sizeof(slot)-1, bytes.data(), bytes.size(), &needed),
         WANG_OK, "export record");
    require(needed == bytes.size() && std::memcmp(bytes.data(), "WNGR\1", 5) == 0,
            "expected portable record V1 magic");
    return bytes;
}

void save(WangEngine* vm, const std::filesystem::path& record, const std::filesystem::path& future) {
    const auto playing = session(vm);
    require(floating(frame(vm, playing, 0, 0)[4]) == 0.0, "fresh real player");
    for (int i = 0; i < 3; ++i) frame(vm, playing, 8, 2);
    const auto picked = frame(vm, playing, 1, 64);
    require(floating(picked[1]) == 1.0 && floating(picked[11]) == 100.0 &&
            std::abs(floating(picked[4]) - 1.92) < 1e-10, "real walk, pickup and hidden actor");
    const auto speed = call(vm, "project_speed", {handle_arg(playing), int_arg(3)});
    require(speed.kind == WANG_KIND_INT && speed.i == 3, "non-default playback speed saved");
    const auto bytes = save_record(vm, playing);
    require(save_record(vm, playing) == bytes, "the same snapshot must encode identically");
    write_bytes(record, bytes.data(), bytes.size());
    const auto expected = continuation(vm, playing);
    require(expected[0] != expected[1] && expected[1] != expected[2], "continuation must really advance");
    write_bytes(future, expected.data(), sizeof(expected));
    release(vm, playing);
    std::cout << "Demo3D saved WNGR1: " << bytes.size() << " bytes, x=1.92, score=1, speed=3\n";
}

uint64_t import_dto(WangEngine* vm, const Bytes& bytes, int32_t expected) {
    constexpr uint64_t untouched = UINT64_C(0xBAD112233);
    uint64_t handle = untouched;
    check(wang_embed_record_import(vm, schema, sizeof(schema)-1, bytes.data(), bytes.size(), &handle),
          expected, "record import");
    if (expected != WANG_OK) {
        require(handle == untouched, "rejected decode modified output handle");
        return 0;
    }
    require(handle != untouched && handle != 0, "missing newly owned record object");
    return handle;
}

void restore(WangEngine* vm, const std::filesystem::path& record, const std::filesystem::path& future) {
    const auto bytes = read_bytes(record, 4096);
    const auto expected = read_bytes(future, sizeof(Frames));
    require(expected.size() == sizeof(Frames), "missing writer-process continuation frames");
    require(bytes.size() > 80 && std::memcmp(bytes.data(), "WNGR\1", 5) == 0 &&
            bytes[5] == sizeof(schema)-1 && std::memcmp(bytes.data()+6, schema, sizeof(schema)-1) == 0,
            "fixed template identity and the WNGR1 decoder must agree");
    const size_t version = 6 + bytes[5];
    const size_t speed = version + 6 + 9; // writer version/count, ID/tag/length of first scalar
    require(bytes[version] == 1 && bytes[version+6] == 1 && bytes[version+10] == 5
            && bytes[version+11] == 8 && bytes[speed] == 3, "expected V1 checked speed entry");

    const auto original = session(vm);
    const auto old = frame(vm, original, 8, 1);
    require(floating(old[4]) < 0 && floating(old[1]) == 0, "independent incumbent session");
    const auto unchanged = [&] {
        require(frame(vm, original, 0, 0) == old, "restore rejection changed the live incumbent");
    };
    auto bad = bytes;
    bad.pop_back();
    import_dto(vm, bad, WANG_ERR_INVALID);
    unchanged();
    bad = bytes;
    bad[version] = 2;
    import_dto(vm, bad, WANG_ERR_INVALID);
    unchanged();
    bad = bytes;
    bad[version-1] = 'b'; // different project/revision schema, still a legal ID
    import_dto(vm, bad, WANG_ERR_INVALID);
    unchanged();
    bad = bytes;
    bad[speed] = 5; // scalar structure valid, but not an allowed demo speed
    const auto invalid = import_dto(vm, bad, WANG_OK);
    WangValue out{};
    constexpr char restore_name[] = "project_restore_snapshot";
    const auto arg = handle_arg(invalid);
    check(wang_embed_call(vm, nullptr, 0, restore_name, sizeof(restore_name)-1, &arg, 1, &out),
          WANG_ERR_RUNTIME, "gameplay domain rejects an invalid speed");
    release(vm, invalid);
    unchanged();

    const auto dto = import_dto(vm, bytes, WANG_OK);
    require(call(vm, restore_name, {handle_arg(dto)}).kind == WANG_KIND_OBJ, "restore created a new Session");
    const auto active = wang_embed_result_handle(vm);
    require(active != 0 && active != original && active != dto, "restore created an independent owned handle");
    release(vm, dto); // the restored game owns no data through this record handle
    require(save_record(vm, active) == bytes, "restore then save must reproduce the same portable bytes");
    const auto actual = continuation(vm, active);
    require(std::memcmp(actual.data(), expected.data(), expected.size()) == 0,
            "complete future float64 frames differ from independent writer process");
    unchanged(); // the restored session also did not alias incumbent during play
    release(vm, active);
    release(vm, original);
    std::cout << "Demo3D restored: 6 x 68 exact float64 values, 4 independent rejections kept live session\n";
}

#include "blackengine-windows-handoff.inc"
} // namespace

int wmain(int argc, wchar_t** argv) {
    try {
        require(wang_embed_abi_version() == WANG_EMBED_ABI_VERSION, "wrong Embed ABI");
        if (argc == 6 && std::wcscmp(argv[1], L"handoff") == 0) {
            constexpr size_t archive_limit = 16 * 1024 * 1024;
            run_handoff(read_bytes(argv[2], archive_limit), read_bytes(argv[3], archive_limit),
                        read_bytes(argv[4], archive_limit), read_bytes(argv[5], archive_limit));
            return 0;
        }
        require(argc == 5, "use save|restore archive record continuation, or handoff v1 v2 different-schema drift");
        const auto archive = read_bytes(argv[2], 16 * 1024 * 1024);
        WangConfig options{};
        options.single_thread = 1;
        options.allow_ffi = 1;
        options.allow_native_pointer = 1;
        WangEngine* raw = nullptr;
        check(wang_embed_init_checked(WANG_EMBED_ABI_VERSION, sizeof(WangConfig),
                                       sizeof(WangValue), sizeof(WangError),
                                       &options, &raw),
              WANG_OK, "initialize Embed engine");
        const std::unique_ptr<WangEngine, decltype(&wang_embed_shutdown)> vm(
            raw, &wang_embed_shutdown);
        require(vm != nullptr, "initialize Embed engine");
        check(wang_embed_load_bytecode(vm.get(), archive.data(), archive.size()), WANG_OK, "load pinned game archive");
        if (std::wcscmp(argv[1], L"save") == 0) save(vm.get(), argv[3], argv[4]);
        else if (std::wcscmp(argv[1], L"restore") == 0) restore(vm.get(), argv[3], argv[4]);
        else throw std::runtime_error("expected save or restore mode");
        return 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
