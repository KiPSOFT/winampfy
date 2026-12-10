#pragma once
#include <array>
#include <cstdint>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <optional>

class WindowFollow {
public:
    struct Point { int x, y; };
    explicit WindowFollow(std::filesystem::path path) : path_(std::move(path)) {}

    static Point shifted(Point window, Point before, Point after) {
        return {window.x + after.x - before.x, window.y + after.y - before.y};
    }

    Point initial(int w, int h) {
        refresh();
        if (!pending_) return {SDL_WINDOWPOS_CENTERED, SDL_WINDOWPOS_CENTERED};
        applied_ = pending_;
        Point next{pending_->x + 275, pending_->y};
        const SDL_Point locate{pending_->x + 15, pending_->y + 10};
        SDL_Rect usable{};
        const int index = SDL_GetPointDisplayIndex(&locate);
        if (index >= 0 && SDL_GetDisplayUsableBounds(index, &usable) == 0) {
            const int right = usable.x + std::max(0, usable.w - w);
            if (next.x > right && pending_->x - w >= usable.x) next.x = pending_->x - w;
            next.x = std::clamp(next.x, int(usable.x), right);
            next.y = std::clamp(next.y, int(usable.y), usable.y + std::max(0, usable.h - h));
        }
        return next;
    }

    void update(SDL_Window* window) {
        if (path_.empty()) return;
        const auto time = SDL_GetTicks();
        if (time - last_check_ >= 25) {
            refresh();
            last_check_ = time;
        }
        if (!pending_ || !applied_) {
            if (pending_) applied_ = pending_;
            return;
        }
        auto flags = SDL_GetWindowFlags(window);
        if (flags & SDL_WINDOW_FULLSCREEN) return;
        if (player_minimized_) {
            if (!minimized_by_player_ && !(flags & (SDL_WINDOW_MINIMIZED | SDL_WINDOW_HIDDEN))) {
                SDL_MinimizeWindow(window);
                minimized_by_player_ = true;
            }
            return;
        }
        if (minimized_by_player_) {
            SDL_RestoreWindow(window);
            minimized_by_player_ = false;
            flags = SDL_GetWindowFlags(window);
        }
        if (pending_->x == applied_->x && pending_->y == applied_->y) return;
        // Defer rather than moving a manually minimized or maximized visualizer.
        if (flags & (SDL_WINDOW_MINIMIZED | SDL_WINDOW_MAXIMIZED | SDL_WINDOW_HIDDEN)) return;
        Point current{};
        SDL_GetWindowPosition(window, &current.x, &current.y);
        const auto next = shifted(current, *applied_, *pending_);
        applied_ = pending_;
        SDL_SetWindowPosition(window, next.x, next.y);
    }

private:
    std::filesystem::path path_;
    std::filesystem::file_time_type stamp_{};
    std::optional<Point> pending_, applied_;
    Uint32 last_check_{};
    bool player_minimized_ = false, minimized_by_player_ = false;

    void refresh() {
        if (path_.empty()) return;
        std::error_code ec;
        const auto current = std::filesystem::last_write_time(path_, ec);
        if (ec || (pending_ && current == stamp_)) return;
        std::array<std::uint8_t, 12> frame{};
        std::ifstream file(path_, std::ios::binary);
        if (!file.read(reinterpret_cast<char*>(frame.data()), frame.size())
            || std::memcmp(frame.data(), "WMP1", 4) != 0) return;
        const auto int_at = [&](int i) {
            std::uint32_t le = 0;
            for (int shift = 0; shift < 32; shift += 8) le |= std::uint32_t(frame[i++]) << shift;
            std::int32_t signed_value{};
            std::memcpy(&signed_value, &le, sizeof(le));
            return signed_value;
        };
        const Point p{int_at(4), int_at(8)};
        if (p.x < -131072 || p.x > 131072 || p.y < -131072 || p.y > 131072) return;
        pending_ = p;
        player_minimized_ = file.get() == 1;
        stamp_ = current;
    }
};
