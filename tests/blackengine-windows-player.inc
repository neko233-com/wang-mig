// A standalone GUI executable accepts only its own bounded PE resources.
// It keeps presentation and keyboard behavior in the unchanged BlackEngine emitters.
struct Resource {
    const BYTE* bytes;
    DWORD size;
};
Resource player_resource(WORD id, DWORD limit) {
    const HRSRC resource = FindResourceW(nullptr, MAKEINTRESOURCEW(id), MAKEINTRESOURCEW(10));
    require(resource != nullptr, "missing player RCDATA");
    const DWORD size = SizeofResource(nullptr, resource);
    const HGLOBAL memory = LoadResource(nullptr, resource);
    const auto bytes = memory ? static_cast<const BYTE*>(LockResource(memory)) : nullptr;
    require(bytes && size > 0 && size <= limit, "invalid player RCDATA");
    return {bytes, size};
}

LRESULT CALLBACK player_messages(HWND window, UINT message, WPARAM key, LPARAM data) {
    if (message == WM_NCCREATE) {
        const auto* create = reinterpret_cast<CREATESTRUCTW*>(data);
        SetWindowLongPtrW(window, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(create->lpCreateParams));
    }
    auto* keyboard = reinterpret_cast<ProjectKeyboard*>(GetWindowLongPtrW(window, GWLP_USERDATA));
    if (keyboard && (message == WM_KEYDOWN || message == WM_KEYUP)) {
        keyboard->update(key, message == WM_KEYDOWN);
        return 0;
    }
    return DefWindowProcW(window, message, key, data);
}

size_t different_pixels(const std::vector<BYTE>& a, const std::vector<BYTE>& b) {
    require(a.size() == b.size() && a.size() % 4 == 0, "invalid player readback lengths");
    size_t count = 0;
    for (size_t i = 0; i < a.size(); i += 4)
        if (!std::equal(a.begin() + i, a.begin() + i + 3, b.begin() + i)) ++count;
    return count;
}

#ifndef WANG_BE_SPRITE_PLAYER
int run_cooked_player() {
    try {
        require(wang_embed_abi_version() == WANG_EMBED_ABI_VERSION, "wrong Embed ABI");
        const auto archive = player_resource(311, 16 * 1024 * 1024);
        const auto scene = player_resource(303, 8650836);
        const auto detail = player_resource(301, 16777228);
        // This standalone shell accepts the validated 3D gameplay profile:
        // scalar camera/light header, 11 floats per vertex, BTX2 texture array.
        require(scene.size >= 216 && (scene.size - 84) % 132 == 0, "invalid cooked BE2 size");
        std::vector<float> geometry(scene.size / sizeof(float));
        std::memcpy(geometry.data(), scene.bytes, scene.size);
        require(geometry[21] != -16777216.0F, "behavior-table BE2 is not a cooked game profile");
        unsigned actor_mask = 0;
        for (size_t i = 0; i < geometry.size(); ++i) {
            const float value = geometry[i];
            require(std::isfinite(value) && std::abs(value) <= 16777215.0F, "invalid BE2 scalar");
            if (i >= 31 && (i - 31) % 11 == 0) {
                require(value >= 0 && value == std::trunc(value), "invalid BE2 actor code");
                const unsigned slot = static_cast<unsigned>(value) >> 10;
                require(slot <= 16, "invalid BE2 actor slot");
                actor_mask |= 1u << slot;
            }
        }
        require(actor_mask == 31, "expected actual Demo3D scene actors 0 through 4");
        require(detail.size >= 16 && std::memcmp(detail.bytes, "BTX2", 4) == 0, "expected actual BTX2 array");
        const unsigned texture_w = detail.bytes[4] + 256u * detail.bytes[5];
        const unsigned texture_h = detail.bytes[6] + 256u * detail.bytes[7];
        uint32_t layers = 0;
        std::memcpy(&layers, detail.bytes + 8, sizeof(layers));
        require(texture_w > 0 && texture_h > 0 && texture_w <= 2048 && texture_h <= 2048 &&
                layers == 2 && 12u + uint64_t{texture_w} * texture_h * layers * 4u == detail.size,
                "invalid cooked BTX2 size");

        WangConfig options{};
        options.single_thread = 1;
        options.allow_ffi = 1;
        options.allow_native_pointer = 1;
        WangEngine* raw = nullptr;
        status(wang_embed_init_checked(WANG_EMBED_ABI_VERSION, sizeof(WangConfig),
                                       sizeof(WangValue), sizeof(WangError),
                                       &options, &raw),
               WANG_OK, "initialize Embed engine");
        const std::unique_ptr<WangEngine, decltype(&wang_embed_shutdown)> engine(
            raw, &wang_embed_shutdown);
        require(engine != nullptr, "create cooked player's Embed engine");
        auto* vm = engine.get();
        status(wang_embed_load_bytecode(vm, archive.bytes, archive.size), WANG_OK, "load game resource");
        const auto session = create_session(vm);

        constexpr int side = 320;
        constexpr wchar_t name[] = L"WangHiddenCookedBlackEnginePlayer";
        ProjectKeyboard keyboard;
        WNDCLASSW wc{};
        wc.style = CS_OWNDC;
        wc.lpfnWndProc = player_messages;
        wc.hInstance = GetModuleHandleW(nullptr);
        wc.lpszClassName = name;
        require(RegisterClassW(&wc) != 0, "register cooked player window");
        const std::unique_ptr<std::remove_pointer_t<HWND>, decltype(&DestroyWindow)> window(
            CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, name, L"", WS_POPUP,
                            0, 0, side, side, nullptr, nullptr, wc.hInstance, &keyboard),
            &DestroyWindow);
        require(window && !IsWindowVisible(window.get()), "create hidden cooked player window");
        BePresentation presenter(window.get(), true);
        const auto mesh = presenter.mesh(geometry.data() + 21, scene.size - 84);
        const auto texture = presenter.texture(texture_w, texture_h, layers, detail.bytes + 12);
        require(mesh && texture && presenter.bind(mesh, texture, geometry.data()), "upload cooked scene and texture");
        const int vertices = static_cast<int>((geometry.size() - 21) / 11);
        const auto input = [&](UINT message, WPARAM key) {
            // Send only to the private, hidden window; never global keyboard input.
            SendMessageW(window.get(), message, key, 0);
        };
        const auto frame = [&](int ticks) {
            const unsigned buttons = keyboard.held() | keyboard.taps;
            if (ticks > 0) keyboard.taps = 0;
            return read_frame(vm, session, ticks, buttons);
        };
        unsigned presented = 0;
        const auto present = [&](const Frame& poses) {
            std::array<float, 96> constants{};
            std::copy_n(geometry.begin(), 21, constants.begin());
            constants[21] = 1.0F;
            constants[23] = -1.0F;
            std::copy(poses.begin(), poses.end(), constants.begin() + 24);
            constants[93] = 1.0F;
            std::vector<BYTE> pixels(side * side * 4);
            const bool swap_ok = presenter.draw(side, side, texture, mesh, vertices,
                                                        constants.data(), nullptr, pixels.data());
            presented += swap_ok ? 1 : 0;
#ifndef WANG_BE_D3D12
            require(swap_ok, "WGL swap failed");
#endif
            // A hidden DXGI swapchain can return DXGI_STATUS_OCCLUDED. Its
            // original renderer still waits for and copies the GPU buffer.
            // Surface visibility and verified pixels are checked independently.
            require(!IsWindowVisible(window.get()), "cooked player became visible");
            return pixels;
        };

        const auto start = present(frame(0));
        std::vector<BYTE> walked_pixels;
        Frame walked{};
        input(WM_KEYDOWN, VK_RIGHT);
        for (int i = 0; i < 3; ++i) {
            walked = frame(8);
            walked_pixels = present(walked);
        }
        input(WM_KEYUP, VK_RIGHT);
        require(std::abs(walked[4] - 1.92F) < 0.0001F && walked[1] == 0.0F, "keyboard right did not move actor");
        input(WM_KEYDOWN, VK_SPACE);
        const auto pickup = frame(1);
        input(WM_KEYUP, VK_SPACE);
        const auto picked_pixels = present(pickup);
        require(pickup[1] == 1.0F && pickup[11] == 100.0F, "keyboard pickup did not hide the target");
        input(WM_KEYDOWN, 'R');
        const auto reset = present(frame(1));
        input(WM_KEYUP, 'R');

        const auto walk_delta = different_pixels(start, walked_pixels);
        const auto pick_delta = different_pixels(walked_pixels, picked_pixels);
        require(walk_delta > 128 && pick_delta > 64 && reset == start,
                "cooked readback must change with movement and pickup, then reset exactly");
        presenter.dropMesh(mesh);
        presenter.dropTexture(texture);
        status(wang_embed_value_release(vm, session), WANG_OK, "release cooked player's session");
#ifdef WANG_BE_D3D12
        constexpr char backend[] = "D3D12";
#else
        constexpr char backend[] = "WGL";
#endif
        std::cout << "BlackEngine cooked Embed player (" << backend << "): " << side << 'x' << side << ", triangles="
                  << vertices / 3 << ", texture=" << texture_w << 'x' << texture_h << 'x' << layers
                  << ", walk-changed=" << walk_delta << ", pickup-changed=" << pick_delta
                  << ", reset matched BGRA, swap successes=" << presented
                  << ", application exited normally\n";
        return 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
#endif
