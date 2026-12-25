#include "store.hpp"
#include <functional>
#include <gtk/gtk.h>
#include <sys/stat.h>
#include <vector>

namespace {
using namespace lens;
using std::to_string;

constexpr auto style = R"CSS(
#lens { background: #15191d; color: #eef3f5; font: 14px Sans, "Noto Color Emoji", "Apple Color Emoji"; }
#lens label { color: #edf3f4; }
#lens .title { font-size: 24px; font-weight: bold; }
#lens .muted, #lens .muted label { color: #a9b9bf; }
#lens .heading { font-weight: bold; font-size: 15px; }
#lens .panel { background: #1e2429; border-radius: 10px; padding: 14px; }
#lens button, #lens entry { min-height: 34px; padding: 0 13px; margin: 0; border-radius: 7px;
    background: #21292e; border: 1px solid #66757b; color: #edf3f4; box-shadow: none; text-shadow: none; }
#lens button:hover { background: #364147; }
#lens button:checked { background: #143d3a; border-color: #49bfb1; }
#lens button:checked label { color: #80ebd9; }
#lens button:focus, #lens entry:focus, #lens drawingarea:focus { outline: 2px solid #88e4d4; outline-offset: 2px; }
#lens .primary { background: #6fddca; border-color: #6fddca; }
#lens .primary:hover { background: #95f3df; }
#lens .primary label { font-weight: bold; color: #0e2623; }
#lens button:disabled { opacity: 0.52; }
#lens .danger, #lens .danger label { color: #ffac9f; }
#lens .warning { color: #f0cc86; }
#lens list, #lens row { background: transparent; color: #edf3f4; }
#lens row { min-height: 32px; padding: 0; border-radius: 6px; }
#lens row:hover { background: #2b353a; }
#lens row:selected { background: #214942; }
#lens .columns { padding-bottom: 10px; border-bottom: 1px solid #445158; }
#lens scrollbar, #lens trough { background: transparent; }
#lens scrollbar slider { min-width: 7px; background: #76888f; border-radius: 5px; }
)CSS";

void css(GtkWidget *widget, const char *name) {
    gtk_style_context_add_class(gtk_widget_get_style_context(widget), name);
}
void accessible(GtkWidget *widget, const char *name) {
    atk_object_set_name(gtk_widget_get_accessible(widget), name);
}
void text(GtkWidget *widget, const std::string &value) {
    gtk_label_set_text(GTK_LABEL(widget), value.c_str());
}
GtkWidget *label(const char *value, const char *role = nullptr) {
    auto *widget = gtk_label_new(value);
    gtk_label_set_xalign(GTK_LABEL(widget), 0);
    if (role) css(widget, role);
    return widget;
}
GtkWidget *add(GtkWidget *box, GtkWidget *widget, bool expand = false) {
    gtk_box_pack_start(GTK_BOX(box), widget, expand, TRUE, 0);
    return widget;
}
GtkWidget *row(GtkWidget *parent, int gap = 10) {
    return add(parent, gtk_box_new(GTK_ORIENTATION_HORIZONTAL, gap));
}
GtkWidget *flexible(GtkWidget *parent, const char *value, const char *role = nullptr) {
    auto *widget = add(parent, label(value, role), true);
    gtk_label_set_ellipsize(GTK_LABEL(widget), PANGO_ELLIPSIZE_END);
    return widget;
}

// Slime has already validated UTF-8, escapes and surrogate pairs. Decode the
// two display spans only. Clipboard and export always use untouched bytes.
std::string display_string(const std::string &src) {
    std::string result;
    for (std::size_t i = 0; i < src.size(); ++i) {
        if (src[i] != '\\') {
            result += src[i];
            continue;
        }
        char escape = src.at(++i);
        if (escape == 'u') {
            auto hex = [&] {
                gunichar n = 0;
                for (int k = 0; k < 4; ++k)
                    n = n * 16 + g_ascii_xdigit_value(src.at(++i));
                return n;
            };
            auto cp = hex();
            if (cp >= 0xd800 && cp <= 0xdbff) {
                i += 2;
                cp = 0x10000 + (cp - 0xd800) * 1024 + (hex() - 0xdc00);
            }
            char buf[8];
            if (cp < 32) cp = ' ';
            result.append(buf, g_unichar_to_utf8(cp, buf));
        } else if (escape == '"' || escape == '/' || escape == '\\')
            result += escape;
        else
            result += ' ';
    }
    return result;
}

constexpr U32 page_size = 10;
class Desktop {
    GtkWidget *window_ = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    GtkWidget *name_, *export_, *copy_, *filter_, *status_, *summary_, *issue_, *chart_, *range_,
        *table_;
    GtkWidget *severity_[4];
    GtkAdjustment *scroll_ = gtk_adjustment_new(0, 0, 1, 1, page_size, page_size);
    std::unique_ptr<Store> store_;
    std::vector<ViewRow> views_;
    std::optional<U32> spike_;
    std::string source_;
    U64 first_ = 0, cursor_ = 0, issue_number_ = 0;
    guint idle_ = 0;
    bool refreshing_ = false;

    bool ready() const { return store_ && !idle_; }
    void error(const char *message) {
        auto *dialog = gtk_message_dialog_new(GTK_WINDOW(window_), GTK_DIALOG_MODAL, GTK_MESSAGE_ERROR,
                                              GTK_BUTTONS_CLOSE, "%s", message);
        gtk_dialog_run(GTK_DIALOG(dialog));
        gtk_widget_destroy(dialog);
    }
    template <class F> void guard(F run) {
        try {
            run();
        } catch (const std::exception &e) {
            refreshing_ = false;
            error(e.what());
        }
    }
    template <class F> void on(GtkWidget *w, const char *signal, F fn) {
        using Handler = std::function<void()>;
        auto *action = new Handler([this, fn] { guard(fn); });
        g_signal_connect_data(
            w, signal,
            G_CALLBACK(+[](GtkWidget *, gpointer data) { (*static_cast<Handler *>(data))(); }), action,
            +[](gpointer d, GClosure *) { delete static_cast<Handler *>(d); }, G_CONNECT_DEFAULT);
    }
    template <class F> GtkWidget *button(GtkWidget *box, const char *caption, F fn) {
        auto *widget = add(box, gtk_button_new_with_label(caption));
        on(widget, "clicked", fn);
        return widget;
    }

    GtkWidget *columns(const ViewRow *view) {
        auto *cells = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 16);
        gtk_widget_set_margin_start(cells, 12);
        gtk_widget_set_margin_end(cells, 12);
        auto cell = [&](std::string value, int width, const char *role = nullptr) {
            auto *widget = add(cells, label(value.c_str(), view ? role : "muted"), !width);
            gtk_label_set_ellipsize(GTK_LABEL(widget), PANGO_ELLIPSIZE_END);
            gtk_label_set_max_width_chars(GTK_LABEL(widget), 1);
            gtk_widget_set_size_request(widget, width, -1);
            if (view) {
                gtk_widget_set_has_tooltip(widget, TRUE);
                g_signal_connect(widget, "query-tooltip",
                                 G_CALLBACK(+[](GtkWidget *w, int, int, gboolean, GtkTooltip *tip,
                                                gpointer) -> gboolean {
                                     auto *field = GTK_LABEL(w);
                                     if (!pango_layout_is_ellipsized(gtk_label_get_layout(field)))
                                         return FALSE;
                                     gtk_tooltip_set_text(tip, gtk_label_get_text(field));
                                     return TRUE;
                                 }),
                                 nullptr);
            }
        };
        cell(view ? to_string(view->line) : "Line", 70, "muted");
        cell(view ? to_string(view->timestamp) : "Time (ms)", 138, "muted");
        cell(view ? levels[view->level] : "Level", 72,
             view && view->level == 3   ? "danger"
             : view && view->level == 2 ? "warning"
                                        : nullptr);
        cell(view ? display_string(view->component) : "Component", 140);
        cell(view ? display_string(view->message) : "Message", 0);
        return cells;
    }

    void render() {
        refreshing_ = true;
        auto *list = GTK_LIST_BOX(table_);
        while (auto *r = gtk_list_box_get_row_at_index(list, 0))
            gtk_widget_destroy(GTK_WIDGET(r));
        views_.clear();
        auto total = ready() ? store_->matched : 0;
        if (total) {
            store_->visible(first_, page_size, [&](ViewRow view) {
                views_.push_back(std::move(view));
                gtk_list_box_insert(list, columns(&views_.back()), -1);
            });
            gtk_widget_show_all(table_);
            gtk_list_box_select_row(list, gtk_list_box_get_row_at_index(list, cursor_ - first_));
        }
        gtk_adjustment_configure(scroll_, first_, 0, std::max<U64>(total, page_size), 1, page_size,
                                 page_size);
        gtk_widget_set_sensitive(copy_, total > 0);
        gtk_widget_set_sensitive(export_, ready());
        gtk_widget_set_sensitive(issue_, ready() && store_->invalid);
        gtk_widget_set_visible(issue_, ready() && store_->invalid);
        if (!ready()) {
            text(summary_, idle_ ? "Reading records…" : "Open or drop a JSON Lines file to start");
            atk_object_set_description(gtk_widget_get_accessible(chart_), "");
        } else {
            text(summary_, to_string(total) + " matching  /  " + to_string(store_->valid) + " valid");
            text(status_, total ? "Rows " + to_string(first_ + 1) + "–" +
                                      to_string(first_ + views_.size()) + " of " + to_string(total)
                                : "No matching records");
        }
        gtk_widget_queue_draw(chart_);
        refreshing_ = false;
    }

    void query() {
        if (!ready()) return;
        Filter f{};
        f.mask = 0;
        for (int i = 0; i < 4; ++i)
            if (gtk_toggle_button_get_active(GTK_TOGGLE_BUTTON(severity_[i]))) f.mask |= 1u << i;
        f.component = component_id(gtk_entry_get_text(GTK_ENTRY(filter_)));
        store_->query(f, spike_);
        first_ = cursor_ = 0;
        const auto &chart = store_->chart;
        std::string caption = store_->valid ? to_string(chart.width) + " ms bins" : "No valid timestamps";
        if (spike_) {
            auto start = lens_bin_window_start(chart.origin, chart.width, *spike_);
            auto end = lens_bin_window_end(chart.origin, chart.width, *spike_);
            caption = to_string(start) + " – " + to_string(end) + " ms";
        }
        text(range_, caption);
        std::string counts = "Records per bin, earliest first. ";
        for (U32 i = 0; i < chart.count; ++i) {
            if (i) counts += ", ";
            counts += to_string(chart.bins[i]);
        }
        atk_object_set_description(gtk_widget_get_accessible(chart_), counts.c_str());
        render();
    }

    void navigate(U64 index) {
        if (!ready() || !store_->matched) return;
        cursor_ = std::min(index, store_->matched - 1);
        if (cursor_ < first_) first_ = cursor_;
        if (cursor_ >= first_ + page_size) first_ = cursor_ - page_size + 1;
        render();
    }

    void issue() {
        if (!ready() || !store_->invalid) return;
        auto d = store_->diagnostic(issue_number_);
        gtk_button_set_label(GTK_BUTTON(issue_),
                             (to_string(store_->invalid) + " invalid · line " + to_string(d.line_num) +
                              " · byte " + to_string(d.error_byte_offset) + " · " +
                              fields[d.error_field] + " / " + statuses[d.status])
                                 .c_str());
        issue_number_ = (issue_number_ + 1) % store_->invalid;
    }

    bool ingest() {
        try {
            if (store_->step()) {
                text(status_, to_string(store_->valid + store_->invalid) + " lines read");
                return true;
            }
            idle_ = 0;
            query();
            issue();
        } catch (const std::exception &e) {
            idle_ = 0;
            store_.reset();
            render();
            error(e.what());
        }
        return false;
    }

    void open(const char *path) {
        struct stat info{};
        if (stat(path, &info) || !S_ISREG(info.st_mode))
            throw std::runtime_error("Choose a regular JSON Lines file.");
        auto next = std::make_unique<Store>(path);
        if (idle_) g_source_remove(idle_);
        store_ = std::move(next);
        source_ = path;
        first_ = cursor_ = issue_number_ = 0;
        spike_.reset();
        auto *base = g_filename_display_basename(path);
        text(name_, base);
        gtk_widget_set_tooltip_text(name_, path);
        g_free(base);
        idle_ = g_idle_add(
            +[](gpointer d) -> gboolean { return static_cast<Desktop *>(d)->ingest(); }, this);
        render();
    }

    void save(const char *path) {
        struct stat existing{}, input{};
        if (!stat(path, &existing) && (!S_ISREG(existing.st_mode) || (!stat(source_.c_str(), &input) &&
                                                                      input.st_dev == existing.st_dev &&
                                                                      input.st_ino == existing.st_ino)))
            throw std::runtime_error("Choose a separate export file.");
        auto tmp = std::string(path) + ".tmp.XXXXXX";
        int fd = mkstemp(tmp.data());
        if (fd < 0) io_failure();
        try {
            auto *stream = fdopen(fd, "wb");
            if (!stream) {
                close(fd);
                io_failure();
            }
            auto file = checked_file(stream);
            store_->export_to(file.get());
            if (fsync(fd) || std::fclose(file.release()) || rename(tmp.c_str(), path)) io_failure();
        } catch (...) {
            unlink(tmp.c_str());
            throw;
        }
        text(status_, "Exported " + to_string(store_->matched) + " records");
    }

    void choose(bool write) {
        if (write && !ready()) return;
        auto *dialog = gtk_file_chooser_dialog_new(
            write ? "Export records" : "Open JSON Lines", GTK_WINDOW(window_),
            write ? GTK_FILE_CHOOSER_ACTION_SAVE : GTK_FILE_CHOOSER_ACTION_OPEN, "Cancel",
            GTK_RESPONSE_CANCEL, write ? "Export" : "Open", GTK_RESPONSE_ACCEPT, nullptr);
        auto *picker = GTK_FILE_CHOOSER(dialog);
        gtk_file_chooser_set_local_only(picker, TRUE);
        if (write) {
            gtk_file_chooser_set_current_name(picker, "selection.jsonl");
            gtk_file_chooser_set_do_overwrite_confirmation(picker, TRUE);
        }
        std::string path;
        if (gtk_dialog_run(GTK_DIALOG(dialog)) == GTK_RESPONSE_ACCEPT) {
            auto *value = gtk_file_chooser_get_filename(picker);
            if (value) path = value;
            g_free(value);
        }
        gtk_widget_destroy(dialog);
        if (!path.empty()) write ? save(path.c_str()) : open(path.c_str());
    }

    void copy() {
        if (!views_.empty()) {
            auto &value = views_.at(cursor_ - first_).raw;
            auto *clipboard = gtk_clipboard_get(GDK_SELECTION_CLIPBOARD);
            gtk_clipboard_set_text(clipboard, value.data(), value.size());
            gtk_clipboard_store(clipboard);
            text(status_, "Copied line " + to_string(views_.at(cursor_ - first_).line));
        }
    }
    void draw(cairo_t *cr) {
        if (!ready() || !store_->chart.count) return;
        const auto &chart = store_->chart;
        double step = double(gtk_widget_get_allocated_width(chart_)) / chart.count;
        double height = gtk_widget_get_allocated_height(chart_) - 48;
        auto maximum = std::max<U64>(1, *std::max_element(chart.bins.begin(), chart.bins.end()));
        for (U32 i = 0; i < chart.count; ++i) {
            double h = chart.bins[i] ? std::max(3.0, height * chart.bins[i] / maximum) : 2.0;
            double gap = std::min(step * 0.22, 8.0);
            if (spike_ == i)
                cairo_set_source_rgb(cr, 0.62, 0.99, 0.9);
            else if (!chart.bins[i] || spike_)
                cairo_set_source_rgb(cr, 0.25, 0.42, 0.42);
            else
                cairo_set_source_rgb(cr, 0.31, 0.79, 0.72);
            cairo_rectangle(cr, i * step + gap / 2, height - h + 22, step - gap, h);
            cairo_fill(cr);
            auto *layout = gtk_widget_create_pango_layout(chart_, to_string(chart.bins[i]).c_str());
            int w, l;
            pango_layout_get_pixel_size(layout, &w, &l);
            if (w + 2 < step && chart.bins[i]) {
                cairo_set_source_rgb(cr, 0.84, 0.92, 0.92);
                cairo_move_to(cr, (i + 0.5) * step - w / 2.0, height - h);
                pango_cairo_show_layout(cr, layout);
            }
            if (!(i % ((chart.count + 5) / 6))) {
                char tick[40];
                g_snprintf(tick, sizeof tick, "+%.4g s", double(i * chart.width) / 1000);
                pango_layout_set_text(layout, tick, -1);
                pango_layout_get_pixel_size(layout, &w, &l);
                cairo_set_source_rgb(cr, 0.67, 0.74, 0.77);
                cairo_move_to(cr, std::min(i * step + gap / 2, chart.count * step - w), height + 30);
                pango_cairo_show_layout(cr, layout);
            }
            g_object_unref(layout);
        }
    }

    bool key(GdkEventKey *event) {
        bool entry = gtk_widget_has_focus(filter_);
        auto k = event->keyval;
        if (event->state & GDK_CONTROL_MASK) {
            if (k == GDK_KEY_o)
                choose(false);
            else if (k == GDK_KEY_e)
                choose(true);
            else if (k == GDK_KEY_c && !entry)
                copy();
            else if (k == GDK_KEY_f)
                gtk_widget_grab_focus(filter_);
            else
                return false;
            return true;
        }
        if (k == GDK_KEY_Escape) {
            if (entry) {
                gtk_entry_set_text(GTK_ENTRY(filter_), "");
                gtk_widget_grab_focus(chart_);
            } else {
                spike_.reset();
                query();
            }
            return true;
        }
        if (entry || !ready()) return false;
        if ((k == GDK_KEY_Left || k == GDK_KEY_Right) && store_->valid) {
            auto n = store_->chart.count;
            if (k == GDK_KEY_Right)
                spike_ = spike_ ? (*spike_ + 1) % n : 0;
            else
                spike_ = spike_ ? (*spike_ + n - 1) % n : n - 1;
            query();
        } else if (k == GDK_KEY_Down)
            navigate(cursor_ + 1);
        else if (k == GDK_KEY_Up)
            navigate(cursor_ ? cursor_ - 1 : 0);
        else if (k == GDK_KEY_Page_Down)
            navigate(cursor_ + page_size);
        else if (k == GDK_KEY_Page_Up)
            navigate(cursor_ > page_size ? cursor_ - page_size : 0);
        else if (k == GDK_KEY_Home)
            navigate(0);
        else if (k == GDK_KEY_End)
            navigate(store_->matched);
        else
            return false;
        return true;
    }

    void connect_events() {
        g_signal_connect(window_, "destroy", G_CALLBACK(gtk_main_quit), nullptr);
        g_signal_connect(window_, "key-press-event",
                         G_CALLBACK(+[](GtkWidget *, GdkEventKey *e, Desktop *s) -> gboolean {
                             bool handled = true;
                             s->guard([&] { handled = s->key(e); });
                             return handled;
                         }),
                         this);
        gtk_drag_dest_set(window_, GTK_DEST_DEFAULT_ALL, nullptr, 0, GDK_ACTION_COPY);
        gtk_drag_dest_add_uri_targets(window_);
        g_signal_connect(window_, "drag-data-received",
                         G_CALLBACK(+[](GtkWidget *, GdkDragContext *, int, int, GtkSelectionData *data,
                                        guint, guint, Desktop *s) {
                             auto uris = gtk_selection_data_get_uris(data);
                             if (uris && uris[0]) {
                                 auto path = g_filename_from_uri(uris[0], nullptr, nullptr);
                                 if (path) s->guard([&] { s->open(path); });
                                 g_free(path);
                             }
                             g_strfreev(uris);
                         }),
                         this);

        gtk_widget_set_can_focus(chart_, TRUE);
        gtk_widget_add_events(chart_, GDK_BUTTON_PRESS_MASK);
        gtk_widget_set_has_tooltip(chart_, TRUE);
        g_signal_connect(chart_, "draw",
                         G_CALLBACK(+[](GtkWidget *, cairo_t *cr, Desktop *s) -> gboolean {
                             s->draw(cr);
                             return TRUE;
                         }),
                         this);
        g_signal_connect(chart_, "button-press-event",
                         G_CALLBACK(+[](GtkWidget *w, GdkEventButton *e, Desktop *s) -> gboolean {
                             if (!s->ready() || !s->store_->valid) return FALSE;
                             auto i =
                                 U32(e->x * s->store_->chart.count / gtk_widget_get_allocated_width(w));
                             if (i >= s->store_->chart.count) return FALSE;
                             gtk_widget_grab_focus(w);
                             if (s->spike_ == i)
                                 s->spike_.reset();
                             else
                                 s->spike_ = i;
                             s->guard([&] { s->query(); });
                             return TRUE;
                         }),
                         this);
        g_signal_connect(chart_, "query-tooltip",
                         G_CALLBACK(+[](GtkWidget *w, int x, int, gboolean keyboard, GtkTooltip *tip,
                                        Desktop *s) -> gboolean {
                             if (!s->ready() || !s->store_->valid) return FALSE;
                             auto &chart = s->store_->chart;
                             U32 i = keyboard ? s->spike_.value_or(0)
                                              : U32(x * chart.count / gtk_widget_get_allocated_width(w));
                             if (i >= chart.count) return FALSE;
                             auto text =
                                 to_string(chart.bins[i]) + " records · " +
                                 to_string(lens_bin_window_start(chart.origin, chart.width, i)) + " – " +
                                 to_string(lens_bin_window_end(chart.origin, chart.width, i)) + " ms";
                             gtk_tooltip_set_text(tip, text.c_str());
                             return TRUE;
                         }),
                         this);

        g_signal_connect(table_, "row-selected",
                         G_CALLBACK(+[](GtkListBox *, GtkListBoxRow *r, Desktop *s) {
                             if (!s->refreshing_ && r)
                                 s->cursor_ = s->first_ + gtk_list_box_row_get_index(r);
                         }),
                         this);
        g_signal_connect(scroll_, "value-changed", G_CALLBACK(+[](GtkAdjustment *a, Desktop *s) {
                             if (s->refreshing_) return;
                             s->first_ = static_cast<U64>(gtk_adjustment_get_value(a));
                             s->cursor_ = s->first_;
                             s->guard([&] { s->render(); });
                         }),
                         this);
        gtk_widget_add_events(table_, GDK_SCROLL_MASK | GDK_SMOOTH_SCROLL_MASK);
        g_signal_connect(table_, "scroll-event",
                         G_CALLBACK(+[](GtkWidget *, GdkEventScroll *e, Desktop *s) -> gboolean {
                             double delta = e->direction == GDK_SCROLL_SMOOTH ? e->delta_y
                                            : e->direction == GDK_SCROLL_UP   ? -1.0
                                                                              : 1.0;
                             gtk_adjustment_set_value(s->scroll_, s->first_ + delta * 3);
                             return TRUE;
                         }),
                         this);
    }

  public:
    void run(const char *path) {
        auto *theme = gtk_css_provider_new();
        gtk_css_provider_load_from_data(theme, style, -1, nullptr);
        gtk_style_context_add_provider_for_screen(gdk_screen_get_default(), GTK_STYLE_PROVIDER(theme),
                                                  GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);
        g_object_unref(theme);
        gtk_window_set_title(GTK_WINDOW(window_), "Lens");
        gtk_widget_set_name(window_, "lens");
        gtk_window_set_default_size(GTK_WINDOW(window_), 1080, 820);
        gtk_container_set_border_width(GTK_CONTAINER(window_), 24);
        auto *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 16);
        gtk_container_add(GTK_CONTAINER(window_), box);
        auto *head = row(box, 12);
        add(head, label("Lens", "title"));
        name_ = flexible(head, "Local log inspector", "muted");
        button(head, "Open file", [this] { choose(false); });
        copy_ = button(head, "Copy row", [this] { copy(); });
        export_ = button(head, "Export JSONL", [this] { choose(true); });
        css(export_, "primary");

        auto *filters = row(box, 8);
        for (int i = 0; i < 4; ++i) {
            severity_[i] = add(filters, gtk_toggle_button_new_with_label(levels[i]));
            gtk_toggle_button_set_active(GTK_TOGGLE_BUTTON(severity_[i]), TRUE);
            on(severity_[i], "toggled", [this] { query(); });
        }
        filter_ = add(filters, gtk_entry_new(), true);
        gtk_entry_set_placeholder_text(GTK_ENTRY(filter_), "Filter by component");
        accessible(filter_, "Exact component name");
        on(filter_, "changed", [this] { query(); });
        button(filters, "Reset", [this] {
            spike_.reset();
            for (auto *w : severity_)
                gtk_toggle_button_set_active(GTK_TOGGLE_BUTTON(w), TRUE);
            gtk_entry_set_text(GTK_ENTRY(filter_), "");
            query();
        });

        auto *panel = add(box, gtk_box_new(GTK_ORIENTATION_VERTICAL, 10));
        css(panel, "panel");
        auto *legend = row(panel);
        flexible(legend, "Event volume", "heading");
        range_ = add(legend, label("", "muted"));
        chart_ = add(panel, gtk_drawing_area_new());
        gtk_widget_set_size_request(chart_, 780, 134);
        accessible(chart_, "Event volume. Use left or right to select a time bin, Escape to clear.");
        auto *info = row(box);
        summary_ = flexible(info, "", "heading");
        issue_ = button(info, "Invalid rows", [this] { issue(); });
        css(issue_, "danger");
        gtk_widget_set_tooltip_text(issue_, "Show next invalid line");
        css(add(box, columns(nullptr)), "columns");
        auto *content = add(box, gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8), true);
        table_ = add(content, gtk_list_box_new(), true);
        accessible(table_, "Matching log records");
        gtk_list_box_set_selection_mode(GTK_LIST_BOX(table_), GTK_SELECTION_SINGLE);
        add(content, gtk_scrollbar_new(GTK_ORIENTATION_VERTICAL, scroll_));
        auto *foot = row(box);
        status_ = flexible(foot, "", "muted");
        add(foot, label("← →  Time bin     ↑ ↓  Row     Ctrl+C  Copy     Ctrl+E  Export", "muted"));

        connect_events();
        gtk_widget_show_all(window_);
        render();
        if (path) guard([&] { open(path); });
        gtk_main();
        if (idle_) g_source_remove(idle_);
    }
};
} // namespace

int main(int argc, char **argv) {
    gdk_set_allowed_backends("x11");
    gtk_init(&argc, &argv);
    try {
        verify_abi();
        Desktop desktop;
        desktop.run(argc > 1 ? argv[1] : nullptr);
    } catch (const std::exception &e) {
        std::fprintf(stderr, "Lens: %s\n", e.what());
        return 4;
    }
}
