#include <SDL.h>
#include <projectM-4/projectM.h>
#ifdef __APPLE__
#define GL_SILENCE_DEPRECATION
#include <OpenGL/gl3.h>
#else
#include <SDL_opengl.h>
#endif
#include "skin_frame.h"
#include "window_follow.h"
#include "preset_library.h"
#include <array>
#include <atomic>
#include <cstdio>
#include <cstring>
#include <memory>
#include <algorithm>
#include <cmath>
#include <filesystem>
#include <vector>
#include <mutex>
#include <thread>
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

constexpr std::size_t frame_size = 2048;
struct Audio {
    std::mutex lock;
    std::array<float, frame_size> latest{};
    bool pending = false;
    std::atomic_bool eof{false};
};

int main(int argc, char** argv) {
    bool self_test = false;
    std::filesystem::path skin_path, player_path, imported_path, select_path, batch_path;
    const char* preset_path = nullptr;
    bool follow_test = false;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--self-test") == 0) self_test = true;
        else if (std::strcmp(argv[i], "--self-test-follow") == 0) follow_test = true;
        else {
            std::filesystem::path* path = nullptr;
            if (std::strcmp(argv[i], "--skin-frame") == 0) path = &skin_path;
            else if (std::strcmp(argv[i], "--follow-player") == 0) path = &player_path;
            else if (std::strcmp(argv[i], "--user-presets") == 0) path = &imported_path;
            else if (std::strcmp(argv[i], "--select-preset") == 0) path = &select_path;
            else if (std::strcmp(argv[i], "--self-test-presets") == 0) path = &batch_path;
            if (path) {
                if (++i == argc) { std::fprintf(stderr, "missing path\n"); return 1; }
                *path = std::filesystem::u8path(argv[i]);
            } else if (!preset_path) preset_path = argv[i];
        }
    }
    if (follow_test) {
        const auto forward = WindowFollow::shifted({740, 184}, {300, 150}, {426, 203});
        const auto reverse = WindowFollow::shifted(forward, {426, 203}, {-110, -20});
        if (forward.x != 866 || forward.y != 237 || reverse.x != 330 || reverse.y != 14)
            return 5;
        std::puts("milkdrop_follow=ok offset_preserved=440,34");
        return 0;
    }
    if (!batch_path.empty()) self_test = true;
    if (SDL_Init(SDL_INIT_VIDEO) < 0) {
        std::fprintf(stderr, "%s\n", SDL_GetError()); return 1;
    }
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_CORE);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MAJOR_VERSION, 3);
#ifdef __APPLE__
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MINOR_VERSION, 2);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_FLAGS, SDL_GL_CONTEXT_FORWARD_COMPATIBLE_FLAG);
#else
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MINOR_VERSION, 3);
#endif
    WindowFollow follow(player_path);
    const int w = batch_path.empty() ? 550 : 320;
    const int h = batch_path.empty() ? 406 : 240;
    const auto initial = follow.initial(w, h);
    auto* window = SDL_CreateWindow("Winampfy MilkDrop (projectM)", initial.x,
        initial.y, w, h, SDL_WINDOW_OPENGL | SDL_WINDOW_RESIZABLE |
        SDL_WINDOW_ALLOW_HIGHDPI | (self_test ? SDL_WINDOW_HIDDEN : 0));
    if (!window) { std::fprintf(stderr, "%s\n", SDL_GetError()); SDL_Quit(); return 1; }
    auto context = SDL_GL_CreateContext(window);
    if (!context) {
        std::fprintf(stderr, "%s\n", SDL_GetError()); SDL_DestroyWindow(window); SDL_Quit(); return 1;
    }
    SDL_GL_SetSwapInterval(1);
    SkinFrame skin;
    if (!skin_path.empty() && skin.load_procs() && skin.reload(skin_path)) {
        SDL_SetWindowBordered(window, SDL_FALSE);
        SDL_SetWindowMinimumSize(window, 275, 116);
        SDL_SetWindowMaximumSize(window, 2048, 1500);
        SDL_SetWindowHitTest(window, SkinFrame::hit_test, nullptr);
        std::fprintf(stderr, "milkdrop_skin=ok\n");
    }
    auto visualizer = projectm_create();
    if (!visualizer) {
        std::fprintf(stderr, "projectM could not start\n");
        SDL_GL_DeleteContext(context); SDL_DestroyWindow(window); SDL_Quit(); return 2;
    }
    std::error_code ec;
    auto exe = std::filesystem::absolute(argv[0], ec);
    auto folder = exe.parent_path().parent_path() / "Resources" / "MilkDrop";
    const auto assets = batch_path.empty() ? folder : batch_path.parent_path();
    PresetLibrary presets(assets, imported_path, select_path);
    presets.set_textures(visualizer);
    if (preset_path) presets.load(visualizer, window, std::filesystem::u8path(preset_path), false);
    else if (batch_path.empty()) presets.default_preset(visualizer, window);
    if (!batch_path.empty()) {
        const auto files = PresetLibrary::list(batch_path);
        struct PresetError { bool failure = false; } failure;
        projectm_set_preset_switch_failed_event_callback(visualizer,
            [](const char* filename, const char* message, void* user) {
                static_cast<PresetError*>(user)->failure = true;
                std::fprintf(stderr, "preset_failed: %s: %s\n", filename, message);
            }, &failure);
        projectm_set_window_size(visualizer, 320, 240);
        std::array<float, frame_size> pcm{};
        for (size_t i = 0; i < pcm.size(); ++i) pcm[i] = .2f * std::sin(float(i) * .12f);
        size_t passed = 0;
        for (const auto& file : files) {
            failure.failure = false;
            presets.load(visualizer, window, file, false);
            if (failure.failure) continue;
            projectm_pcm_add_float(visualizer, pcm.data(), pcm.size(), PROJECTM_MONO);
            projectm_opengl_render_frame(visualizer);
            SDL_GL_SwapWindow(window);
            SDL_PumpEvents();
            if (!failure.failure) ++passed;
        }
        projectm_destroy(visualizer);
        skin.destroy();
        SDL_GL_DeleteContext(context);
        SDL_DestroyWindow(window);
        SDL_Quit();
        std::printf("preset_batch=%zu/%zu failures=%zu\n", passed, files.size(), files.size() - passed);
        return files.empty() || passed != files.size() ? 6 : 0;
    }
    if (self_test) {
        std::array<float, frame_size> frame{};
        for (std::size_t i = 0; i < frame.size(); ++i)
            frame[i] = 0.2f * std::sin(static_cast<float>(i) * 0.12f);
        projectm_pcm_add_float(visualizer, frame.data(), frame.size(), PROJECTM_MONO);
    }
    auto audio = std::make_shared<Audio>();
    if (!self_test) {
#ifdef _WIN32
        _setmode(_fileno(stdin), _O_BINARY);
#endif
        std::thread([audio] {
            std::array<float, frame_size> frame{};
            while (std::fread(frame.data(), sizeof(float), frame.size(), stdin) == frame.size()) {
                std::lock_guard<std::mutex> guard(audio->lock);
                audio->latest = frame; audio->pending = true;
            }
            audio->eof = true;
        }).detach();
    }
    bool running = true;
    bool fullscreen = false;
    int frames = 0;
    bool pixel_check = true;
    int last_width = 0, last_height = 0;
    Uint32 last_skin_check = SDL_GetTicks();
    bool close_pressed = false;
    while (running && !audio->eof) {
        SDL_Event event;
        while (SDL_PollEvent(&event)) {
            if (event.type == SDL_QUIT || (event.type == SDL_KEYDOWN && event.key.keysym.sym == SDLK_ESCAPE))
                running = false;
            if (event.type == SDL_KEYDOWN && event.key.keysym.sym == SDLK_f) {
                if (SDL_SetWindowFullscreen(window, fullscreen ? 0 : SDL_WINDOW_FULLSCREEN_DESKTOP) == 0)
                    fullscreen = !fullscreen;
            }
            if (event.type == SDL_KEYDOWN
                && (event.key.keysym.sym == SDLK_RIGHT || event.key.keysym.sym == SDLK_LEFT))
                presets.step(visualizer, window, event.key.keysym.sym == SDLK_RIGHT);
            if (skin.enabled() && !fullscreen && event.type == SDL_MOUSEBUTTONDOWN
                && event.button.button == SDL_BUTTON_LEFT) {
                int w = 0, h = 0;
                SDL_GetWindowSize(window, &w, &h);
                close_pressed = SkinFrame::close_hit(w, {event.button.x, event.button.y});
            }
            if (close_pressed && event.type == SDL_MOUSEBUTTONUP && event.button.button == SDL_BUTTON_LEFT) {
                int w = 0, h = 0;
                SDL_GetWindowSize(window, &w, &h);
                if (SkinFrame::close_hit(w, {event.button.x, event.button.y})) running = false;
                close_pressed = false;
            }
            if (event.type == SDL_DROPFILE) {
                presets.import(visualizer, window, std::filesystem::u8path(event.drop.file));
                SDL_free(event.drop.file);
            }
        }
        if (!running) break;
        follow.update(window);
        presets.refresh_selection(visualizer, window);
        int width = 0, height = 0;
        SDL_GL_GetDrawableSize(window, &width, &height);
        if (width <= 0 || height <= 0 || (SDL_GetWindowFlags(window) & SDL_WINDOW_MINIMIZED)) {
            SDL_Delay(100); continue;
        }
        if (skin.enabled() && SDL_GetTicks() - last_skin_check >= 400) {
            skin.reload(skin_path);
            last_skin_check = SDL_GetTicks();
        }
        int logical_w = 0, logical_h = 0;
        SDL_GetWindowSize(window, &logical_w, &logical_h);
        const auto flags = SDL_GetWindowFlags(window);
        const bool framed = skin.enabled() && !(flags & SDL_WINDOW_FULLSCREEN)
            && logical_w >= 275 && logical_h >= 70;
        const auto inner = framed ? SkinFrame::insets(width, height, logical_w, logical_h)
            : SkinFrame::Insets{0, 0, width, height};
        if (inner.w != last_width || inner.h != last_height) {
            projectm_set_window_size(visualizer, inner.w, inner.h);
            glViewport(0, 0, inner.w, inner.h);
            last_width = inner.w; last_height = inner.h;
        }
        {
            std::lock_guard<std::mutex> guard(audio->lock);
            if (audio->pending) {
                projectm_pcm_add_float(visualizer, audio->latest.data(), audio->latest.size(), PROJECTM_MONO);
                audio->pending = false;
            }
        }
        projectm_opengl_render_frame(visualizer);
        if (framed) {
            skin.draw(width, height, logical_w, logical_h, (flags & SDL_WINDOW_INPUT_FOCUS) != 0, inner);
            if (self_test) pixel_check &= skin.matches_framebuffer(width, height);
        }
        SDL_GL_SwapWindow(window);
        if (self_test && ++frames == 3) break;
        SDL_Delay(16);
    }
    projectm_destroy(visualizer);
    skin.destroy();
    SDL_GL_DeleteContext(context); SDL_DestroyWindow(window); SDL_Quit();
    if (self_test) {
        if (!skin_path.empty() && !skin.enabled()) return 3;
        if (!pixel_check) { std::fprintf(stderr, "MilkDrop skin pixel check failed\n"); return 4; }
        std::printf("projectm_render=ok frames=3 chrome=%s pixel_check=ok\n", skin.enabled() ? "skin" : "native");
    }
    return 0;
}
