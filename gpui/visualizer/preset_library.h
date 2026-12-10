#pragma once
#include <algorithm>
#include <cctype>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <string>
#include <vector>

class PresetLibrary {
public:
    using Path = std::filesystem::path;
    explicit PresetLibrary(Path bundled, Path imported, Path selected)
        : bundled_(std::move(bundled)), imported_(std::move(imported)), selected_(std::move(selected)) {
        refresh();
    }

    static bool usable(const Path& path) {
        if (!is_milk(path)) return false;
        std::error_code ec;
        const auto status = std::filesystem::status(path, ec);
        if (ec || !std::filesystem::is_regular_file(status)) return false;
        const auto size = std::filesystem::file_size(path, ec);
        return !ec && size > 0 && size <= 1024 * 1024;
    }

    static std::vector<Path> list(const Path& folder) {
        std::vector<Path> entries;
        if (folder.empty()) return entries;
        namespace fs = std::filesystem;
        std::error_code ec;
        fs::recursive_directory_iterator current(folder, fs::directory_options::skip_permission_denied, ec), end;
        for (; !ec && current != end && entries.size() < 20000; current.increment(ec)) {
            if (current.depth() > 8) { current.disable_recursion_pending(); continue; }
            if (usable(current->path())) entries.push_back(current->path());
        }
        std::sort(entries.begin(), entries.end(), [](const Path& a, const Path& b) {
            const auto x = a.filename(), y = b.filename();
            return x == y ? a.native() < b.native() : x.native() < y.native();
        });
        return entries;
    }

    void refresh() {
        auto bundled = list(bundled_);
        auto imported = list(imported_);
        entries_ = std::move(bundled);
        entries_.insert(entries_.end(), std::make_move_iterator(imported.begin()), std::make_move_iterator(imported.end()));
        if (const auto it = std::find(entries_.begin(), entries_.end(), loaded_); it != entries_.end())
            index_ = static_cast<size_t>(std::distance(entries_.begin(), it));
        else index_ = 0;
    }

    void set_textures(projectm_handle visualizer) const {
        auto textures = bundled_ / "Textures";
        auto user = imported_.parent_path() / "Textures";
        std::vector<std::string> names;
        std::error_code ec;
        if (!bundled_.empty() && std::filesystem::is_directory(textures, ec)) names.push_back(textures.u8string());
        if (!imported_.empty() && std::filesystem::is_directory(user, ec)) names.push_back(user.u8string());
        std::vector<const char*> pointers;
        for (const auto& name : names) pointers.push_back(name.c_str());
        if (!pointers.empty()) projectm_set_texture_search_paths(visualizer, pointers.data(), pointers.size());
    }

    bool load(projectm_handle visualizer, SDL_Window* window, const Path& path, bool blend) {
        if (!usable(path)) return false;
        const auto value = path.u8string();
        const auto compatible = repair_legacy_token_split(path);
        if (!compatible.empty())
            projectm_load_preset_data(visualizer, compatible.c_str(), blend);
        else
            projectm_load_preset_file(visualizer, value.c_str(), blend);
        loaded_ = path;
        if (const auto it = std::find(entries_.begin(), entries_.end(), loaded_); it != entries_.end())
            index_ = static_cast<size_t>(std::distance(entries_.begin(), it));
        const auto caption = "Winampfy MilkDrop [" + std::to_string(index_ + 1) + "/" +
            std::to_string(entries_.size()) + "] " + path.stem().u8string();
        SDL_SetWindowTitle(window, caption.c_str());
        return true;
    }

    void default_preset(projectm_handle visualizer, SDL_Window* window) {
        if (!entries_.empty()) load(visualizer, window, entries_.front(), false);
    }

    void step(projectm_handle visualizer, SDL_Window* window, bool forward) {
        if (entries_.empty()) return;
        const auto next = (index_ + (forward ? 1 : entries_.size() - 1)) % entries_.size();
        const auto path = entries_[next];
        load(visualizer, window, path, true);
    }

    void refresh_selection(projectm_handle visualizer, SDL_Window* window) {
        if (selected_.empty()) return;
        std::error_code ec;
        const auto stamp = std::filesystem::last_write_time(selected_, ec);
        if (ec || stamp == last_selection_) return;
        last_selection_ = stamp;
        const auto size = std::filesystem::file_size(selected_, ec);
        if (ec || size == 0 || size > 16 * 1024) return;
        std::string selection(size, '\0');
        std::ifstream input(selected_, std::ios::binary);
        if (!input.read(selection.data(), selection.size())) return;
        auto path = std::filesystem::u8path(selection);
        refresh();
        load(visualizer, window, path, true);
    }

    void import(projectm_handle visualizer, SDL_Window* window, const Path& path) {
        if (!usable(path)) return;
        if (imported_.empty()) { load(visualizer, window, path, true); return; }
        namespace fs = std::filesystem;
        std::error_code ec;
        fs::create_directories(imported_, ec);
        if (ec) { load(visualizer, window, path, true); return; }
        const auto stem = path.stem().u8string();
        // No existing user's preset is overwritten. The catalog lives in app data.
        if (fs::equivalent(path.parent_path(), imported_, ec)) { refresh(); load(visualizer, window, path, true); return; }
        for (int i = 0; i < 100; ++i) {
            const auto suffix = i == 0 ? "" : " (" + std::to_string(i) + ")";
            auto candidate = imported_ / fs::u8path(stem + suffix + ".milk");
            ec.clear();
            if (fs::copy_file(path, candidate, fs::copy_options::none, ec)) {
                refresh();
                load(visualizer, window, candidate, true);
                return;
            }
            if (ec != std::errc::file_exists) break;
        }
        load(visualizer, window, path, true);
    }

private:
    Path bundled_, imported_, selected_, loaded_;
    std::vector<Path> entries_;
    size_t index_ = 0;
    std::filesystem::file_time_type last_selection_{};

    static std::string repair_legacy_token_split(const Path& path) {
        // In two historic originals "is_beat" was split by a hard wrap.
        // Winamp tolerates it, projectM's stricter evaluator doesn't.
        // Keep the archival asset intact; join that one token only on load.
        const auto name = path.filename().u8string();
        int line = 0;
        if (name == "martin - fruit machine.milk") line = 25;
        if (name == "martin [shadow harlequins shape code] - fata morgana.milk") line = 23;
        if (!line) return {};
        std::ifstream input(path, std::ios::binary);
        std::string contents((std::istreambuf_iterator<char>(input)), std::istreambuf_iterator<char>());
        for (const std::string newline : {"\r\n", "\n"}) {
            const auto prefix = "per_frame_" + std::to_string(line) + "=k1 =  is_";
            const auto next = "per_frame_" + std::to_string(line + 1) + "=";
            const auto split = prefix + newline + next + "beat*equal(index%2,0);";
            const auto where = contents.find(split);
            if (where == std::string::npos) continue;
            const auto joined = prefix + "beat*equal(index%2,0);" + newline + next;
            contents.replace(where, split.size(), joined);
            return contents;
        }
        return {};
    }

    static bool is_milk(const Path& path) {
        auto ext = path.extension().u8string();
        std::transform(ext.begin(), ext.end(), ext.begin(), [](unsigned char c) { return std::tolower(c); });
        return ext == ".milk";
    }
};
