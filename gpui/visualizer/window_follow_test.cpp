#include <SDL.h>
#include <algorithm>
#include <array>
#include <cstdio>
#include <filesystem>
#include <fstream>

#include "window_follow.h"

// Exercises the same helper protocol against a real SDL window, no Spotify or GPUI session.
int main(int argc, char** argv) {
    if (argc != 2 || SDL_Init(SDL_INIT_VIDEO) != 0) return 1;
    const std::filesystem::path path(argv[1]);
    auto write = [&path](int x, int y, bool minimized) {
        std::array<unsigned char, 13> bytes{'W', 'M', 'P', '1'};
        for (int i = 0; i < 4; ++i) {
            bytes[4 + i] = (static_cast<unsigned>(x) >> (8 * i)) & 255;
            bytes[8 + i] = (static_cast<unsigned>(y) >> (8 * i)) & 255;
        }
        bytes[12] = minimized;
        std::ofstream out(path, std::ios::binary | std::ios::trunc);
        out.write(reinterpret_cast<const char*>(bytes.data()), bytes.size());
    };
    write(250, 150, false);
    WindowFollow follow(path);
    follow.initial(220, 115);
    SDL_Window* window = SDL_CreateWindow("Winampfy follow test",
        410, 190, 220, 115, SDL_WINDOW_SHOWN);
    if (!window) { SDL_Quit(); return 2; }
    auto wait_for = [&](auto condition) {
        for (int step = 0; step < 100; ++step) {
            SDL_PumpEvents();
            follow.update(window);
            if (condition()) return true;
            SDL_Delay(20);
        }
        return false;
    };
    int x{}, y{};
    SDL_GetWindowPosition(window, &x, &y);
    write(289, 207, false);
    const bool moved = wait_for([&] {
        int current_x{}, current_y{};
        SDL_GetWindowPosition(window, &current_x, &current_y);
        return current_x == x + 39 && current_y == y + 57;
    });
    write(289, 207, true);
    const bool minimized = wait_for([&] { return (SDL_GetWindowFlags(window) & SDL_WINDOW_MINIMIZED) != 0; });
    write(289, 207, false);
    const bool restored = wait_for([&] { return (SDL_GetWindowFlags(window) & SDL_WINDOW_MINIMIZED) == 0; });
    SDL_DestroyWindow(window);
    SDL_Quit();
    std::printf("milkdrop_follow_window moved=%d minimized=%d restored=%d\n", moved, minimized, restored);
    return moved && minimized && restored ? 0 : 3;
}
