#pragma once

#include <algorithm>
#include <array>
#include <cstdint>
#include <cstring>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <vector>

#ifndef APIENTRY
#define APIENTRY
#endif

// A small, versioned RGBA atlas created from the already validated .wsz
// sprites by the GPUI player. Device-sized artwork never crosses the pipe.
class SkinFrame {
public:
    static constexpr int left = 12, right = 8, top = 20, bottom = 14;

    bool load_procs() {
        bool ok = true;
#define LOAD(name) name = reinterpret_cast<decltype(name)>(SDL_GL_GetProcAddress("gl" #name)); ok &= name != nullptr
        LOAD(GenFramebuffers);
        LOAD(DeleteFramebuffers);
        LOAD(BindFramebuffer);
        LOAD(FramebufferTexture2D);
        LOAD(CheckFramebufferStatus);
        LOAD(BlitFramebuffer);
#undef LOAD
        available = ok;
        return ok;
    }

    bool reload(const std::filesystem::path& path) {
        if (path.empty() || !available) return false;
        std::error_code ec;
        const auto timestamp = std::filesystem::last_write_time(path, ec);
        if (ec || (loaded && stamp == timestamp)) return false;
        std::ifstream input(path, std::ios::binary);
        std::array<char, 4> magic{};
        std::vector<std::uint8_t> atlas(atlas_w * atlas_h * 4);
        if (!input.read(magic.data(), magic.size()) || std::memcmp(magic.data(), "WFS1", 4)
            || !input.read(reinterpret_cast<char*>(atlas.data()), atlas.size())
            || input.peek() != EOF) return false;
        pixels.swap(atlas);
        loaded = true;
        dirty = true;
        stamp = timestamp;
        return true;
    }

    bool enabled() const { return loaded; }

    // OpenGL uses a bottom-left origin. The chrome dimensions stay in logical
    // Winamp pixels, including on Retina and on fractional scale displays.
    struct Insets { int x, y, w, h; };
    static Insets insets(int width, int height, int logical_w, int logical_h) {
        const int x = left * width / logical_w;
        const int y = bottom * height / logical_h;
        const int r = width - (logical_w - right) * width / logical_w;
        const int t = top * height / logical_h;
        return {x, y, width - x - r, height - y - t};
    }

    void draw(int width, int height, int logical_w, int logical_h, bool active, Insets in) {
        if (!enabled() || in.w <= 0 || in.h <= 0 || logical_w < 275 || logical_h < 70) return;
        const bool chrome_changed = dirty || logical_w != chrome_w || logical_h != chrome_h
            || active != chrome_active;
        if (chrome_changed) compose(logical_w, logical_h, active);
        // projectM 4.1 draws to the default framebuffer at (0,0). Copy only
        // the visual region to a GPU texture, then blit it into the skin inset;
        // copying within the same framebuffer would overlap and is undefined.
        glDisable(GL_SCISSOR_TEST);
        glDisable(GL_FRAMEBUFFER_SRGB);
        glBindTexture(GL_TEXTURE_2D, 0);
        BindFramebuffer(GL_FRAMEBUFFER, 0);
        if (chrome_changed && !upload(chrome_tex, chrome_fbo, logical_w, logical_h, chrome.data()))
            return;
        if ((content_w != in.w || content_h != in.h || !content_fbo)
            && !upload(content_tex, content_fbo, in.w, in.h, nullptr)) return;
        content_w = in.w;
        content_h = in.h;
        BindFramebuffer(GL_FRAMEBUFFER, 0);
        glReadBuffer(GL_BACK);
        glBindTexture(GL_TEXTURE_2D, content_tex);
        glCopyTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, 0, 0, in.w, in.h);

        BindFramebuffer(GL_READ_FRAMEBUFFER, content_fbo);
        glReadBuffer(GL_COLOR_ATTACHMENT0);
        BlitFramebuffer(0, 0, in.w, in.h, in.x, in.y, in.x + in.w, in.y + in.h,
                        GL_COLOR_BUFFER_BIT, GL_NEAREST);
        BindFramebuffer(GL_READ_FRAMEBUFFER, chrome_fbo);
        glReadBuffer(GL_COLOR_ATTACHMENT0);
        const auto blit = [&](int sx, int sy, int w, int h, int dx, int dy, int dw, int dh) {
            // Uploaded rows are top-to-bottom; flip just the chrome.
            BlitFramebuffer(sx, sy + h, sx + w, sy, dx, dy, dx + dw, dy + dh,
                            GL_COLOR_BUFFER_BIT, GL_NEAREST);
        };
        const int top_device = height - in.y - in.h;
        blit(0, 0, logical_w, top, 0, in.y + in.h, width, top_device);
        blit(0, logical_h - bottom, logical_w, bottom, 0, 0, width, in.y);
        blit(0, top, left, logical_h - top - bottom, 0, in.y, in.x, in.h);
        blit(logical_w - right, top, right, logical_h - top - bottom, in.x + in.w, in.y,
             width - in.x - in.w, in.h);
        BindFramebuffer(GL_FRAMEBUFFER, 0);
        glReadBuffer(GL_BACK);
        glBindTexture(GL_TEXTURE_2D, 0);
    }

    bool matches_framebuffer(int width, int height) const {
        if (chrome_w < 275 || chrome_h < 70) return false;
        // Sample reproducible logical points away from scaled pixel edges.
        const std::array<SDL_Point, 4> samples{{
            {5, 7}, {chrome_w / 2, 6}, {chrome_w - 5, chrome_h / 2}, {chrome_w - 5, chrome_h - 5}
        }};
        for (const auto& at : samples) {
            const int dx = (at.x * 2 + 1) * width / (chrome_w * 2);
            const int dy = height - 1 - (at.y * 2 + 1) * height / (chrome_h * 2);
            std::array<std::uint8_t, 4> rendered{};
            glReadPixels(dx, dy, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, rendered.data());
            const auto offset = (std::size_t(at.y) * chrome_w + at.x) * 4;
            for (std::size_t channel = 0; channel < 3; ++channel)
                if (std::abs(int(rendered[channel]) - int(chrome[offset + channel])) > 1) return false;
        }
        return glGetError() == GL_NO_ERROR;
    }

    void destroy() {
        if (!available) return;
        const GLuint textures[] = {chrome_tex, content_tex};
        const GLuint framebuffers[] = {chrome_fbo, content_fbo};
        glDeleteTextures(2, textures);
        DeleteFramebuffers(2, framebuffers);
    }

    static bool close_hit(int width, const SDL_Point& pos) {
        return pos.x >= width - 13 && pos.x < width - 1 && pos.y >= 2 && pos.y < 14;
    }

    static SDL_HitTestResult SDLCALL hit_test(SDL_Window* window, const SDL_Point* at, void*) {
        if (SDL_GetWindowFlags(window) & SDL_WINDOW_FULLSCREEN) return SDL_HITTEST_NORMAL;
        int w = 0, h = 0;
        SDL_GetWindowSize(window, &w, &h);
        if (close_hit(w, *at)) return SDL_HITTEST_NORMAL;
        constexpr int edge = 5, corner = 15;
        if (at->y >= h - corner) {
            if (at->x < corner) return SDL_HITTEST_RESIZE_BOTTOMLEFT;
            if (at->x >= w - corner) return SDL_HITTEST_RESIZE_BOTTOMRIGHT;
        }
        if (at->y >= h - edge) return SDL_HITTEST_RESIZE_BOTTOM;
        if (at->x < edge) return SDL_HITTEST_RESIZE_LEFT;
        if (at->x >= w - edge) return SDL_HITTEST_RESIZE_RIGHT;
        if (at->y < top) return SDL_HITTEST_DRAGGABLE;
        return SDL_HITTEST_NORMAL;
    }

private:
    static constexpr int atlas_w = 275, atlas_h = 83;
    void (APIENTRY *GenFramebuffers)(GLsizei, GLuint*) = nullptr;
    void (APIENTRY *DeleteFramebuffers)(GLsizei, const GLuint*) = nullptr;
    void (APIENTRY *BindFramebuffer)(GLenum, GLuint) = nullptr;
    void (APIENTRY *FramebufferTexture2D)(GLenum, GLenum, GLenum, GLuint, GLint) = nullptr;
    GLenum (APIENTRY *CheckFramebufferStatus)(GLenum) = nullptr;
    void (APIENTRY *BlitFramebuffer)(GLint, GLint, GLint, GLint, GLint, GLint, GLint, GLint, GLbitfield, GLenum) = nullptr;

    bool available = false, loaded = false, dirty = false, chrome_active = false;
    std::filesystem::file_time_type stamp{};
    std::vector<std::uint8_t> pixels, chrome;
    int chrome_w = 0, chrome_h = 0, content_w = 0, content_h = 0;
    GLuint chrome_tex = 0, chrome_fbo = 0, content_tex = 0, content_fbo = 0;

    bool upload(GLuint& texture, GLuint& fbo, int w, int h, const std::uint8_t* data) {
        if (!texture) glGenTextures(1, &texture);
        glBindTexture(GL_TEXTURE_2D, texture);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, w, h, 0, GL_RGBA, GL_UNSIGNED_BYTE, data);
        if (!fbo) GenFramebuffers(1, &fbo);
        BindFramebuffer(GL_FRAMEBUFFER, fbo);
        FramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
        const bool ok = CheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
        BindFramebuffer(GL_FRAMEBUFFER, 0);
        return ok;
    }

    void copy(int sx, int sy, int w, int h, int x, int y) {
        for (int row = 0; row < h; ++row) {
            const auto source_offset = (std::size_t(sy + row) * atlas_w + sx) * 4;
            const auto target_offset = (std::size_t(y + row) * chrome_w + x) * 4;
            std::memcpy(chrome.data() + target_offset, pixels.data() + source_offset, std::size_t(w) * 4);
        }
    }

    void tile(int sx, int sy, int sw, int sh, int x, int y, int w, int h) {
        for (int ty = 0; ty < h; ty += sh)
            for (int tx = 0; tx < w; tx += sw)
                copy(sx, sy, std::min(sw, w - tx), std::min(sh, h - ty), x + tx, y + ty);
    }

    void compose(int w, int h, bool active) {
        chrome_w = w;
        chrome_h = h;
        chrome_active = active;
        dirty = false;
        chrome.resize(std::size_t(w) * h * 4);
        const int row = active ? 0 : top;
        const int title = (w - 100) / 2;
        tile(25, row, 25, top, 25, 0, w - 50, top);
        copy(0, row, 25, top, 0, 0);
        copy(50, row, 25, top, title - 25, 0);
        copy(125, row, 100, top, title, 0);
        copy(75, row, 25, top, title + 100, 0);
        copy(100, row, 25, top, w - 25, 0);
        tile(0, 54, left, 29, 0, top, left, h - top - bottom);
        tile(12, 54, right, 29, w - right, top, right, h - top - bottom);
        tile(250, 40, 25, bottom, 125, h - bottom, w - 250, bottom);
        copy(0, 40, 125, bottom, 0, h - bottom);
        copy(125, 40, 125, bottom, w - 125, h - bottom);
    }
};
