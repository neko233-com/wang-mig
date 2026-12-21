// Local host policy: a complete generation owns exactly one engine and one
// session. The public Embed API never moves a handle between engine instances.
struct Generation {
    std::unique_ptr<WangEngine, decltype(&wang_embed_shutdown)> vm{nullptr, &wang_embed_shutdown};
    uint64_t game = 0;

    Generation() {
        WangConfig config{};
        config.single_thread = 1;
        config.allow_ffi = 1;
        config.allow_native_pointer = 1;
        WangEngine* raw = nullptr;
        check(wang_embed_init_checked(WANG_EMBED_ABI_VERSION, sizeof(WangConfig),
                                      sizeof(WangValue), sizeof(WangError),
                                      &config, &raw),
              WANG_OK, "create generation");
        vm.reset(raw);
        require(vm != nullptr, "create generation");
    }
    ~Generation() {
        if (game != 0) wang_embed_value_release(vm.get(), game);
    }
    int64_t revision() const {
        const auto value = call(vm.get(), "project_probe_revision");
        require(value.kind == WANG_KIND_INT, "checked candidate revision marker");
        return value.i;
    }
};

std::unique_ptr<Generation> open_generation(const Bytes& archive) {
    auto generation = std::make_unique<Generation>();
    check(wang_embed_load_bytecode(generation->vm.get(), archive.data(), archive.size()),
          WANG_OK, "load independent control v1");
    return generation;
}

uint64_t build_session(WangEngine* vm, uint64_t record) {
    require(call(vm, "project_restore_snapshot", {handle_arg(record)}).kind == WANG_KIND_OBJ,
            "checked restore must construct a new Session");
    const auto result = wang_embed_result_handle(vm);
    require(result != 0 && result != record, "invalid restored Session handle");
    return result;
}

enum class Handoff { ArchiveRejected, SchemaRejected, StateRejected, Committed };

Handoff handoff(std::unique_ptr<Generation>& live, const Bytes& candidate) {
    const auto saved = save_record(live->vm.get(), live->game);
    const auto previous_frame = frame(live->vm.get(), live->game, 0, 0);

    auto next = std::make_unique<Generation>();
    auto* vm = next->vm.get();
    const auto loaded = wang_embed_load_bytecode(vm, candidate.data(), candidate.size());
    if (loaded == WANG_ERR_COMPILE) return Handoff::ArchiveRejected;
    check(loaded, WANG_OK, "stage candidate on isolated VM");
    require(next->revision() == 2, "expected actual staged v2 code");

    uint64_t dto = 0;
    const auto decoded = wang_embed_record_import(vm, schema, sizeof(schema)-1,
                                                 saved.data(), saved.size(), &dto);
    if (decoded == WANG_ERR_INVALID) {
        require(dto == 0, "failed candidate decode returned an owned handle");
        return Handoff::SchemaRejected;
    }
    check(decoded, WANG_OK, "decode checked incumbent record in candidate");
    next->game = build_session(vm, dto);
    release(vm, dto);

    // A candidate can have the right schema and still restore incorrectly.
    // Check both simulation checkpoint bytes and the actual read-only frame.
    if (save_record(vm, next->game) != saved || frame(vm, next->game, 0, 0) != previous_frame)
        return Handoff::StateRejected;

    // Serial owner-thread publication: one pointer holds the engine/session
    // pair. The retired generation is destroyed as this operation returns.
    live.swap(next);
    return Handoff::Committed;
}

void run_handoff(const Bytes& v1, const Bytes& v2, const Bytes& incompatible, const Bytes& drift) {
    auto live = open_generation(v1);
    live->game = session(live->vm.get());
    for (int i = 0; i < 3; ++i) frame(live->vm.get(), live->game, 8, 2);
    const auto collected = frame(live->vm.get(), live->game, 1, 64);
    require(floating(collected[1]) == 1.0 && floating(collected[11]) == 100.0 &&
            std::abs(floating(collected[4]) - 1.92) < 1e-10, "actual gameplay before replacement");
    require(call(live->vm.get(), "project_speed", {handle_arg(live->game), int_arg(3)}).i == 3,
            "use non-default incumbent speed");
    const auto before = save_record(live->vm.get(), live->game);
    const auto* incumbent = live.get();
    const auto original_handle = live->game;
    const auto unchanged = [&] {
        require(live.get() == incumbent && live->game == original_handle && live->revision() == 1,
                "a rejected candidate changed the published generation or session");
        require(save_record(live->vm.get(), live->game) == before &&
                frame(live->vm.get(), live->game, 0, 0) == collected,
                "a rejected candidate changed prior live gameplay");
    };
    auto malformed = v2;
    require(malformed.size() > 2, "need a real candidate archive to truncate");
    malformed.resize(2);
    require(handoff(live, malformed) == Handoff::ArchiveRejected, "reject malformed archive");
    unchanged();
    require(handoff(live, incompatible) == Handoff::SchemaRejected, "reject a checked different schema");
    unchanged();
    require(handoff(live, drift) == Handoff::StateRejected, "reject actual candidate restore drifting position");
    unchanged();

    const auto last = frame(live->vm.get(), live->game, 1, 0);
    require(last != collected && last[4] == collected[4] && last[1] == collected[1],
            "v1 must still be able to serve the next actual frame after all rejections");
    const auto checkpoint = save_record(live->vm.get(), live->game);
    // An independent v1 control gives the expected continuation under each
    // direction using the real stock game, not a host math approximation.
    auto reference = open_generation(v1);
    const auto dto = import_dto(reference->vm.get(), checkpoint, WANG_OK);
    reference->game = build_session(reference->vm.get(), dto);
    const auto other = build_session(reference->vm.get(), dto);
    release(reference->vm.get(), dto);
    const auto expected_old = frame(reference->vm.get(), reference->game, 2, 32);
    const auto expected_new = frame(reference->vm.get(), other, 2, 16);
    release(reference->vm.get(), other);
    require(expected_old != expected_new && floating(expected_old[0]) > floating(last[0]) &&
            floating(expected_new[0]) < floating(last[0]), "v1 independent control must distinguish both directions");

    require(handoff(live, v2) == Handoff::Committed && live->revision() == 2, "commit actual v2");
    require(save_record(live->vm.get(), live->game) == checkpoint &&
            frame(live->vm.get(), live->game, 0, 0) == last, "committed v2 starts at exact v1 state");
    const auto updated = frame(live->vm.get(), live->game, 2, 32);
    require(updated == expected_new && updated != expected_old && updated[4] == collected[4] &&
            updated[1] == collected[1] && updated[11] == collected[11], "new code with retained position, score and target");
    std::cout << "Demo3D host handoff: v1 -> v2, x=" << floating(updated[4]) << ", score="
              << floating(updated[1]) << ", v1 right orbit=" << floating(expected_old[0])
              << ", v2 same input=" << floating(updated[0])
              << ", 68 exact next-frame lanes; archive/schema/state rejections retained v1\n";
}
