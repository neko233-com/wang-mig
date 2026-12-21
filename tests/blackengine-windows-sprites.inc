// Actual BlackEngine Demo2D batch acceptance, using the original WGL sprite
// pass and keyboard emitter. No shaped/test-generated Wang list is substituted.
using SpriteBatch = std::vector<float>;

SpriteBatch read_sprite_batch(WangEngine* vm, uint64_t session, int w, int h) {
    require(call(vm, "project_sprites", {handle_value(session), integer(w), integer(h)}).kind
            == WANG_KIND_ARRAY, "the staged project must produce a sprite sequence");
    const auto batch = wang_embed_result_handle(vm);
    size_t count = 0;
    status(wang_embed_value_len(vm, batch, &count), WANG_OK, "sprite scalar count");
    require(count > 0 && count <= 8192 && count % 8 == 0, "invalid sprite batch layout");
    SpriteBatch scratch;
    scratch.reserve(count);
    for (size_t i = 0; i < count; ++i) {
        WangValue scalar{};
        status(wang_embed_value_get_index(vm, batch, i, &scalar), WANG_OK, "sprite scalar");
        require(scalar.kind == WANG_KIND_FLOAT && std::isfinite(scalar.f), "not a finite sprite scalar");
        const double x = scalar.f;
        switch (i % 8) {
            case 2: require(x != 0.0 && std::abs(x) <= 65536.0, "invalid signed width"); break;
            case 3: require(x > 0.0 && x <= 65536.0, "invalid height"); break;
            case 4: require(x >= 0.0 && x <= 255.0 && x == std::trunc(x), "invalid atlas tile"); break;
            case 5: require(x >= 0.0 && x <= 16777215.0 && x == std::trunc(x), "invalid RGB24"); break;
            case 6: require(x >= 0.0 && x <= 1.0, "invalid opacity"); break;
            default: require(std::abs(x) <= 65536.0, "invalid sprite coordinate or angle"); break;
        }
        scratch.push_back(static_cast<float>(x));
    }
    // Transfer ownership remains with the VM; the stock renderer only sees
    // this detached, completely validated float32 packet.
    status(wang_embed_value_release(vm, batch), WANG_OK, "release sprite sequence");
    return scratch;
}

#ifdef BE_PARTICLES
#include "blackengine-windows-canvas-particles.inc"
#endif

int run_sprite_player() {
    try {
        require(wang_embed_abi_version() == WANG_EMBED_ABI_VERSION, "wrong Embed ABI");
        const auto archive = player_resource(311, 16 * 1024 * 1024);
        const auto atlas = player_resource(301, 12 + 512 * 512 * 4);
        const BYTE atlas_header[]{'B', 'T', 'X', '1', 0, 2, 0, 0, 0, 2, 0, 0};
        require(atlas.size == 12 + 512 * 512 * 4 &&
                std::memcmp(atlas.bytes, atlas_header, sizeof(atlas_header)) == 0,
                "expected official 512x512 BTX1 atlas");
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
        require(engine != nullptr, "create sprite Embed engine");
        auto* vm = engine.get();
        status(wang_embed_load_bytecode(vm, archive.bytes, archive.size), WANG_OK, "load sprite source archive");
        const auto session = create_session(vm);

#ifdef BE_PARTICLES
        constexpr int width = 960, height = 540;
#else
        constexpr int width = 320, height = 240;
#endif
        constexpr wchar_t name[] = L"WangHiddenPinnedDemo2D";
        ProjectKeyboard keyboard;
        WNDCLASSW wc{};
        wc.style = CS_OWNDC;
        wc.lpfnWndProc = player_messages;
        wc.hInstance = GetModuleHandleW(nullptr);
        wc.lpszClassName = name;
        require(RegisterClassW(&wc) != 0, "register sprite player window");
        const std::unique_ptr<std::remove_pointer_t<HWND>, decltype(&DestroyWindow)> window(
            CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, name, L"", WS_POPUP,
                            0, 0, width, height, nullptr, nullptr, wc.hInstance, &keyboard),
            &DestroyWindow);
        require(window && !IsWindowVisible(window.get()), "create hidden sprite surface");
        BePresentation presenter(window.get(), true);
        const unsigned texture = presenter.texture(512, 512, 1, atlas.bytes + 12);
        require(texture && presenter.bind(0, texture, nullptr), "upload original atlas to sprite renderer");
        unsigned swap_successes = 0;
#ifdef BE_PARTICLES
        const auto render_overlay = [&](const SpriteBatch& batch, const BeParticleBatch& fx) {
#else
        const auto render = [&](const SpriteBatch& batch) {
#endif
            std::array<float, 96> constants{};
            constants[94] = static_cast<float>(width);
            constants[95] = static_cast<float>(height);
            std::vector<BYTE> pixels(width * height * 4);
            const bool swap_ok = presenter.draw(width, height, texture, 0, static_cast<int>(batch.size() / 8),
                                                constants.data(), batch.data(), pixels.data()
#ifdef BE_PARTICLES
                                                ,fx
#endif
                                                );
            swap_successes += swap_ok ? 1 : 0;
#ifndef WANG_BE_D3D12
            require(swap_ok, "WGL sprite swap failed");
#endif
            // An occluded DXGI window can produce a valid GPU readback without
            // a successful swap. The BGRA proof and visibility check are separate.
            require(!IsWindowVisible(window.get()), "sprite surface became visible");
            return pixels;
        };
#ifdef BE_PARTICLES
        const auto empty_overlay = std::make_unique<BeParticleBatch>();
        const auto render = [&](const SpriteBatch& batch) { return render_overlay(batch, *empty_overlay); };
#endif
        const auto input = [&](UINT message, WPARAM key) { SendMessageW(window.get(), message, key, 0); };
        const auto step = [&](int ticks) {
            const unsigned buttons = keyboard.held() | keyboard.taps;
            if (ticks > 0) keyboard.taps = 0;
            return read_frame(vm, session, ticks, buttons);
        };
        require(step(0)[4] == 64.0F, "pinned Demo2D spawn x");
        const auto base_batch = read_sprite_batch(vm, session, width, height);
        require(base_batch.size() >= 8 && base_batch[0] == 0.5F && base_batch[1] == 0.5F
                && base_batch[2] == 1.0F && base_batch[3] == 1.0F && base_batch[4] == 28.0F
                && base_batch[5] == 16777215.0F && base_batch[6] == 1.0F && base_batch[7] == 0.0F,
                "wrong actual background tuple");
        bool translucent = false;
        for (size_t i = 6; i < base_batch.size(); i += 8)
            translucent |= base_batch[i] > 0.0F && base_batch[i] < 1.0F;
        require(translucent, "missing real fractional alpha sprite");
        const auto initial = render(base_batch);

        input(WM_KEYDOWN, VK_RIGHT);
        step(8);
        step(8);
        const auto right = step(8);
        input(WM_KEYUP, VK_RIGHT);
        require(std::abs(right[4] - 82.4F) < 0.01F, "pinned Demo2D did not walk right");
        const auto right_batch = read_sprite_batch(vm, session, width, height);
        const auto moved = render(right_batch);
        input(WM_KEYDOWN, VK_LEFT);
        const auto left = step(8);
        input(WM_KEYUP, VK_LEFT);
        require(left[4] < right[4], "pinned Demo2D did not walk left");
        const auto left_batch = read_sprite_batch(vm, session, width, height);
        bool mirrored_hero = false;
        for (size_t i = 0; i < left_batch.size(); i += 8)
            mirrored_hero |= (left_batch[i + 4] == 3.0F || left_batch[i + 4] == 4.0F) && left_batch[i + 2] < 0.0F;
        require(mirrored_hero, "left-facing actual hero did not produce a signed sprite");
        const auto turned = render(left_batch);
        input(WM_KEYDOWN, 'R');
        require(step(1)[4] == 64.0F, "actual Demo2D reset x");
        input(WM_KEYUP, 'R');
        const auto reset_batch = read_sprite_batch(vm, session, width, height);
        const auto reset = render(reset_batch);
        const auto move_delta = different_pixels(initial, moved);
        const auto turn_delta = different_pixels(moved, turned);
        require(move_delta > 128 && turn_delta > 128 && base_batch == reset_batch && initial == reset,
                "sprite atlas/frame pixels must change with input and reset exactly");
#ifdef BE_PARTICLES
        canvas_probe(vm, base_batch, width, height, render_overlay);
#endif
        presenter.dropTexture(texture);
        status(wang_embed_value_release(vm, session), WANG_OK, "release sprite session");
#ifdef WANG_BE_D3D12
        constexpr char renderer[] = "D3D12";
#else
        constexpr char renderer[] = "WGL";
#endif
        std::cout << "BlackEngine pinned Demo2D " << renderer << " sprites: instances=" << base_batch.size() / 8
                  << '/' << right_batch.size() / 8 << '/' << left_batch.size() / 8
                  << ", right x=" << right[4] << ", left x=" << left[4]
                  << ", signed width and fractional alpha, move pixels=" << move_delta
                  << ", turn pixels=" << turn_delta << ", reset matched batch and BGRA bytes"
                  << ", swap successes=" << swap_successes << '\n';
        return 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
