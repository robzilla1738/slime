#include <gtk/gtk.h>
#include <math.h>
#include <sqlite3.h>
#include "dispatch_score.h"

static const char sample[] =
    "{\"points\":[{\"id\":3,\"x\":10,\"y\":10,\"capacity\":0,\"version\":0},"
    "{\"id\":7,\"x\":9,\"y\":10,\"capacity\":1,\"version\":0},"
    "{\"id\":11,\"x\":11,\"y\":10,\"capacity\":1,\"version\":0}]}";

typedef struct {
    Point point;
    char *name;
    gboolean eligible;
} Station;

typedef struct {
    GtkWidget *window, *fields[3], *map, *status, *search, *list, *filename, *save;
    GtkListStore *rows;
    GtkTreeModelFilter *filtered;
    GArray *stations;
    char *source, *filter;
    Query query;
    Rank winner;
    guint selected;
    double xmin, xmax, ymin, ymax;
} Viewer;

static void clear_station(void *ptr) {
    Station *s = ptr;
    g_free(s->name);
}

static gboolean read_uint(sqlite3_stmt *row, int column, uint32_t limit, uint32_t *out) {
    if (sqlite3_column_type(row, column) != SQLITE_INTEGER) return FALSE;
    sqlite3_int64 v = sqlite3_column_int64(row, column);
    if (v < 0 || v > limit) return FALSE;
    *out = (uint32_t)v;
    return TRUE;
}

// Parse the whole replacement before replacing the currently visible snapshot.
// SQLite's JSON parser is only ever given bound values in an in-memory database.
static GArray *parse_points(const char *json) {
    if (!g_utf8_validate(json, -1, NULL)) return NULL;
    sqlite3 *db = NULL;
    sqlite3_stmt *row = NULL;
    GArray *stations = g_array_new(FALSE, FALSE, sizeof(Station));
    g_array_set_clear_func(stations, clear_station);
    GHashTable *ids = g_hash_table_new(g_direct_hash, g_direct_equal);
    gboolean ok = FALSE;
    const char *check = "SELECT json_valid(?1) AND json_type(?1,'$.points')='array'";
    const char *extract =
        "SELECT value->>'id',value->>'x',value->>'y',value->>'capacity',"
        "value->>'closed',value->>'name',"
        "type='object' AND json_type(value,'$.id')='integer'"
        " AND json_type(value,'$.x')='integer' AND json_type(value,'$.y')='integer'"
        " AND json_type(value,'$.capacity')='integer'"
        " AND ifnull(json_type(value,'$.closed'),'null') IN ('true','false','null')"
        " AND ifnull(json_type(value,'$.name'),'null') IN ('text','null')"
        " AND (ifnull(json_type(value,'$.version'),'null')='null'"
        " OR (json_type(value,'$.version')='integer' AND value->>'version'>=0))"
        " FROM json_each(?1,'$.points')";
    if (sqlite3_open(":memory:", &db) != SQLITE_OK ||
        sqlite3_prepare_v2(db, check, -1, &row, NULL) != SQLITE_OK ||
        sqlite3_bind_text(row, 1, json, -1, SQLITE_STATIC) != SQLITE_OK ||
        sqlite3_step(row) != SQLITE_ROW || !sqlite3_column_int(row, 0)) goto done;
    sqlite3_finalize(row);
    row = NULL;
    if (sqlite3_prepare_v2(db, extract, -1, &row, NULL) != SQLITE_OK ||
        sqlite3_bind_text(row, 1, json, -1, SQLITE_STATIC) != SQLITE_OK) goto done;
    int rc;
    while ((rc = sqlite3_step(row)) == SQLITE_ROW) {
        Station s = {0};
        if (!sqlite3_column_int(row, 6) ||
            !read_uint(row, 0, UINT32_MAX, &s.point.id) ||
            !read_uint(row, 1, 32767, &s.point.x) ||
            !read_uint(row, 2, 32767, &s.point.y) ||
            !read_uint(row, 3, UINT32_MAX, &s.point.capacity) ||
            !g_hash_table_add(ids, GUINT_TO_POINTER(s.point.id))) goto done;
        s.point.closed = sqlite3_column_int(row, 4);
        const char *name = (const char *)sqlite3_column_text(row, 5);
        if (name && (int)strlen(name) != sqlite3_column_bytes(row, 5)) goto done;
        s.name = name ? g_strdup(name) : g_strdup_printf("Point #%u", s.point.id);
        g_array_append_val(stations, s);
    }
    ok = rc == SQLITE_DONE;
done:
    sqlite3_finalize(row);
    sqlite3_close(db);
    g_hash_table_unref(ids);
    if (!ok) g_clear_pointer(&stations, g_array_unref);
    return stations;
}

static Station *station(Viewer *v, guint index) {
    return &g_array_index(v->stations, Station, index);
}

static void evaluate(Viewer *v) {
    v->winner = (Rank){UINT32_MAX, 0};
    v->xmin = v->xmax = v->query.x;
    v->ymin = v->ymax = v->query.y;
    v->selected = G_MAXUINT;
    for (guint i = 0; i < v->stations->len; i++) {
        Station *s = station(v, i);
        Rank rank = score(s->point, v->query);
        s->eligible = rank.distance != UINT32_MAX;
        v->winner = best(v->winner, rank);
        if (s->eligible && v->winner.id == s->point.id) v->selected = i;
        v->xmin = MIN(v->xmin, s->point.x);
        v->xmax = MAX(v->xmax, s->point.x);
        v->ymin = MIN(v->ymin, s->point.y);
        v->ymax = MAX(v->ymax, s->point.y);
    }
}

static gboolean draw(GtkWidget *widget, cairo_t *cr, Viewer *v) {
    double w = gtk_widget_get_allocated_width(widget);
    double h = gtk_widget_get_allocated_height(widget);
    double scale = MIN((w - 104) / MAX(1, v->xmax - v->xmin),
                       (h - 96) / MAX(1, v->ymax - v->ymin));
    if (scale <= 0) return FALSE;
    double left = w / 2 - (v->xmin + v->xmax) / 2 * scale;
    double bottom = h / 2 + (v->ymin + v->ymax) / 2 * scale;
    double x = left + scale * v->query.x, y = bottom - scale * v->query.y;
    GdkRGBA foreground;
    gtk_style_context_get_color(gtk_widget_get_style_context(widget), GTK_STATE_FLAG_NORMAL, &foreground);
    gboolean dark = foreground.red + foreground.green + foreground.blue > 1.5;
    const GdkRGBA accent = dark ? (GdkRGBA){.43, .86, .69, 1} : (GdkRGBA){0, .39, .29, 1};
    if (dark) cairo_set_source_rgb(cr, .10, .15, .13);
    else cairo_set_source_rgb(cr, .91, .94, .92);
    cairo_paint(cr);
    cairo_set_source_rgba(cr, accent.red, accent.green, accent.blue, .10);
    cairo_set_line_width(cr, 1);
    for (int i = 0; i < w; i += 40) { cairo_move_to(cr, i, 0); cairo_line_to(cr, i, h); }
    for (int i = 0; i < h; i += 40) { cairo_move_to(cr, 0, i); cairo_line_to(cr, w, i); }
    cairo_stroke(cr);
    double radius = sqrt(v->query.radiusSquared) * scale;
    cairo_arc(cr, x, y, MIN(radius, hypot(w, h)), 0, 2 * G_PI);
    cairo_fill_preserve(cr);
    gdk_cairo_set_source_rgba(cr, &accent);
    cairo_stroke(cr);
    cairo_arc(cr, x, y, 11, 0, 2 * G_PI);
    cairo_set_line_width(cr, 2);
    cairo_stroke(cr);
    for (guint i = 0; i < v->stations->len; i++) {
        Station *s = station(v, i);
        x = left + scale * s->point.x;
        y = bottom - scale * s->point.y;
        if (s->eligible) gdk_cairo_set_source_rgba(cr, &accent);
        else if (dark) cairo_set_source_rgb(cr, .70, .76, .73);
        else cairo_set_source_rgb(cr, .39, .44, .43);
        cairo_arc(cr, x, y, v->stations->len > 120 ? 1 : 6, 0, 2 * G_PI);
        cairo_fill(cr);
        if (v->stations->len <= 12) {
            char id[16];
            g_snprintf(id, sizeof id, "#%u", s->point.id);
            cairo_text_extents_t label;
            cairo_set_font_size(cr, 13);
            cairo_text_extents(cr, id, &label);
            cairo_move_to(cr, x - label.width / 2, y + 31);
            gdk_cairo_set_source_rgba(cr, &foreground);
            cairo_show_text(cr, id);
            cairo_new_path(cr);
        }
    }
    if (v->selected < v->stations->len) {
        Point p = station(v, v->selected)->point;
        gdk_cairo_set_source_rgba(cr, &accent);
        cairo_arc(cr, left + scale*p.x, bottom - scale*p.y, 15, 0, 2 * G_PI);
        cairo_stroke(cr);
    }
    return FALSE;
}

enum { INDEX, LABEL, SEARCH };

static gboolean visible(GtkTreeModel *model, GtkTreeIter *iter, gpointer data) {
    Viewer *v = data;
    if (!v->filter || !*v->filter) return TRUE;
    char *text;
    gtk_tree_model_get(model, iter, SEARCH, &text, -1);
    gboolean matches = strstr(text, v->filter) != NULL;
    g_free(text);
    return matches;
}

static void filter(GtkEntry *entry, Viewer *v) {
    g_free(v->filter);
    v->filter = g_utf8_casefold(gtk_entry_get_text(entry), -1);
    gtk_tree_model_filter_refilter(v->filtered);
}

static void select_row(GtkTreeSelection *selection, Viewer *v) {
    GtkTreeModel *model;
    GtkTreeIter iter;
    if (gtk_tree_selection_get_selected(selection, &model, &iter)) {
        gtk_tree_model_get(model, &iter, INDEX, &v->selected, -1);
        gtk_widget_queue_draw(v->map);
    }
}

static void refresh(Viewer *v) {
    gtk_tree_view_set_model(GTK_TREE_VIEW(v->list), NULL);
    gtk_list_store_clear(v->rows);
    evaluate(v);
    guint count = 0;
    for (guint i = 0; i < v->stations->len; i++) {
        Station *s = station(v, i);
        if (s->eligible) count++;
        Point p = s->point;
        char state[48];
        if (s->eligible) g_snprintf(state, sizeof state, "%u available", p.capacity);
        else g_strlcpy(state, p.closed ? "Closed" : p.capacity ? "Outside radius" : "Full", sizeof state);
        g_autofree char *label = g_strdup_printf("%s\nE %u   N %u   ·   %s", s->name, p.x, p.y, state);
        g_autofree char *key = g_strdup_printf("%s %u", s->name, p.id);
        g_autofree char *folded = g_utf8_casefold(key, -1);
        gtk_list_store_insert_with_values(v->rows, NULL, -1, INDEX, i, LABEL, label, SEARCH, folded, -1);
    }
    gtk_tree_view_set_model(GTK_TREE_VIEW(v->list), GTK_TREE_MODEL(v->filtered));
    g_autofree char *summary = v->selected < v->stations->len
        ? g_strdup_printf("Nearest · %s     %u of %u eligible", station(v, v->selected)->name, count, v->stations->len)
        : g_strdup("No eligible point");
    gtk_label_set_text(GTK_LABEL(v->status), summary);
    gtk_widget_queue_draw(v->map);
}

static void error_message(Viewer *v, const char *message) {
    GtkWidget *dialog = gtk_message_dialog_new(GTK_WINDOW(v->window), GTK_DIALOG_MODAL,
        GTK_MESSAGE_ERROR, GTK_BUTTONS_CLOSE, "%s", message);
    gtk_dialog_run(GTK_DIALOG(dialog));
    gtk_widget_destroy(dialog);
}

static void search(Viewer *v) {
    guint64 values[3];
    for (int i = 0; i < 3; i++) {
        const char *s = gtk_entry_get_text(GTK_ENTRY(v->fields[i]));
        if (!g_ascii_string_to_unsigned(s, 10, 0, i == 2 ? 65535 : 32767, &values[i], NULL)) {
            error_message(v, i == 2 ? "Enter a radius from 0 to 65535." :
                "Enter whole coordinates from 0 to 32767.");
            gtk_widget_grab_focus(v->fields[i]);
            return;
        }
    }
    v->query = (Query){values[0], values[1], values[2] * values[2]};
    refresh(v);
}

static gboolean load_snapshot(Viewer *v, const char *path, GError **error) {
    g_autofree char *bytes = NULL;
    gsize length;
    if (!g_file_get_contents(path, &bytes, &length, error)) return FALSE;
    GArray *points = length == strlen(bytes) ? parse_points(bytes) : NULL;
    if (!points) {
        g_set_error_literal(error, G_FILE_ERROR, G_FILE_ERROR_INVAL,
            "Invalid snapshot. Check the points array, unique IDs, coordinates and capacities.");
        return FALSE;
    }
    g_array_unref(v->stations);
    v->stations = points;
    g_free(v->source);
    v->source = g_steal_pointer(&bytes);
    g_autofree char *label = g_filename_display_basename(path);
    gtk_label_set_text(GTK_LABEL(v->filename), label);
    gtk_entry_set_text(GTK_ENTRY(v->search), "");
    refresh(v);
    return TRUE;
}

static gboolean save_snapshot(Viewer *v, const char *path, GError **error) {
    return g_file_set_contents_full(path, v->source, -1, G_FILE_SET_CONTENTS_CONSISTENT, 0600, error);
}

static void choose(GtkButton *button, Viewer *v) {
    gboolean save = GTK_WIDGET(button) == v->save;
    GtkFileChooserNative *dialog = gtk_file_chooser_native_new(save ? "Export snapshot" : "Open snapshot",
        GTK_WINDOW(v->window), save ? GTK_FILE_CHOOSER_ACTION_SAVE : GTK_FILE_CHOOSER_ACTION_OPEN,
        save ? "Export" : "Open", "Cancel");
    GtkFileChooser *picker = GTK_FILE_CHOOSER(dialog);
    GtkFileFilter *json = gtk_file_filter_new();
    gtk_file_filter_set_name(json, "Dispatch JSON");
    gtk_file_filter_add_pattern(json, "*.json");
    gtk_file_chooser_add_filter(picker, json);
    if (save) {
        gtk_file_chooser_set_current_name(picker, "points.json");
        gtk_file_chooser_set_do_overwrite_confirmation(picker, TRUE);
    }
    if (gtk_native_dialog_run(GTK_NATIVE_DIALOG(dialog)) == GTK_RESPONSE_ACCEPT) {
        g_autofree char *path = gtk_file_chooser_get_filename(picker);
        g_autoptr(GError) error = NULL;
        if (!path) error_message(v, "Choose a local file.");
        else if (!(save ? save_snapshot(v, path, &error) : load_snapshot(v, path, &error)))
            error_message(v, error->message);
    }
    g_object_unref(dialog);
}

static void name_widget(GtkWidget *widget, const char *name) {
    atk_object_set_name(gtk_widget_get_accessible(widget), name);
}

static void add(GtkWidget *box, GtkWidget *widget, gboolean expand) {
    gtk_box_pack_start(GTK_BOX(box), widget, expand, TRUE, 0);
}

static void create_window(Viewer *v) {
    v->source = g_strdup(sample);
    v->stations = parse_points(sample);
    g_assert_nonnull(v->stations);
    v->query = (Query){10, 10, 1};
    v->window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(v->window), "Dispatch");
    gtk_window_set_default_size(GTK_WINDOW(v->window), 960, 620);
    GtkAccelGroup *keys = gtk_accel_group_new();
    gtk_window_add_accel_group(GTK_WINDOW(v->window), keys);
    GtkWidget *root = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 24);
    gtk_container_set_border_width(GTK_CONTAINER(root), 24);
    gtk_container_add(GTK_CONTAINER(v->window), root);
    GtkWidget *left = gtk_box_new(GTK_ORIENTATION_VERTICAL, 16);
    GtkWidget *right = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12);
    add(root, left, TRUE);
    add(root, right, FALSE);

    GtkWidget *tools = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    add(left, tools, FALSE);
    v->filename = gtk_label_new("Sample");
    gtk_label_set_xalign(GTK_LABEL(v->filename), 0);
    gtk_label_set_ellipsize(GTK_LABEL(v->filename), PANGO_ELLIPSIZE_MIDDLE);
    add(tools, v->filename, TRUE);
    GtkWidget *open = gtk_button_new_with_mnemonic("_Open");
    GtkWidget *save = gtk_button_new_with_mnemonic("_Export");
    v->save = save;
    add(tools, open, FALSE);
    add(tools, save, FALSE);
    g_signal_connect(open, "clicked", G_CALLBACK(choose), v);
    g_signal_connect(save, "clicked", G_CALLBACK(choose), v);
    gtk_widget_add_accelerator(open, "clicked", keys, GDK_KEY_o, GDK_CONTROL_MASK, GTK_ACCEL_VISIBLE);
    gtk_widget_add_accelerator(save, "clicked", keys, GDK_KEY_s, GDK_CONTROL_MASK | GDK_SHIFT_MASK, GTK_ACCEL_VISIBLE);

    GtkWidget *title = gtk_label_new(NULL);
    gtk_label_set_markup(GTK_LABEL(title), "<span size='xx-large' weight='bold'>Pickup points</span>");
    gtk_label_set_xalign(GTK_LABEL(title), 0);
    add(left, title, FALSE);
    GtkWidget *form = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
    add(left, form, FALSE);
    const char *labels[] = {"East", "North", "Radius"};
    for (int i = 0; i < 3; i++) {
        GtkWidget *col = gtk_box_new(GTK_ORIENTATION_VERTICAL, 6);
        GtkWidget *label = gtk_label_new(labels[i]);
        gtk_label_set_xalign(GTK_LABEL(label), 0);
        v->fields[i] = gtk_entry_new();
        GtkEntry *entry = GTK_ENTRY(v->fields[i]);
        gtk_entry_set_width_chars(entry, 7);
        gtk_entry_set_text(entry, i == 2 ? "1" : "10");
        gtk_entry_set_input_purpose(entry, GTK_INPUT_PURPOSE_DIGITS);
        name_widget(v->fields[i], labels[i]);
        g_signal_connect_swapped(entry, "activate", G_CALLBACK(search), v);
        add(col, label, FALSE);
        add(col, v->fields[i], FALSE);
        add(form, col, TRUE);
    }
    GtkWidget *go = gtk_button_new_with_mnemonic("_Find nearest");
    gtk_widget_set_valign(go, GTK_ALIGN_END);
    gtk_style_context_add_class(gtk_widget_get_style_context(go), GTK_STYLE_CLASS_SUGGESTED_ACTION);
    add(form, go, FALSE);
    g_signal_connect_swapped(go, "clicked", G_CALLBACK(search), v);
    gtk_widget_add_accelerator(go, "clicked", keys, GDK_KEY_Return, GDK_CONTROL_MASK, GTK_ACCEL_VISIBLE);

    v->map = gtk_drawing_area_new();
    name_widget(v->map, "Pickup map");
    gtk_widget_set_size_request(v->map, 360, 200);
    g_signal_connect(v->map, "draw", G_CALLBACK(draw), v);
    add(left, v->map, TRUE);
    v->status = gtk_label_new("");
    gtk_label_set_xalign(GTK_LABEL(v->status), 0);
    gtk_label_set_ellipsize(GTK_LABEL(v->status), PANGO_ELLIPSIZE_END);
    add(left, v->status, FALSE);

    v->search = gtk_search_entry_new();
    name_widget(v->search, "Filter by name or ID");
    gtk_entry_set_placeholder_text(GTK_ENTRY(v->search), "Filter by name or ID");
    add(right, v->search, FALSE);
    gtk_widget_add_accelerator(v->search, "grab-focus", keys, GDK_KEY_f, GDK_CONTROL_MASK, GTK_ACCEL_VISIBLE);
    g_object_unref(keys);
    v->rows = gtk_list_store_new(3, G_TYPE_UINT, G_TYPE_STRING, G_TYPE_STRING);
    v->filtered = GTK_TREE_MODEL_FILTER(gtk_tree_model_filter_new(GTK_TREE_MODEL(v->rows), NULL));
    gtk_tree_model_filter_set_visible_func(v->filtered, visible, v, NULL);
    g_signal_connect(v->search, "changed", G_CALLBACK(filter), v);
    v->list = gtk_tree_view_new();
    name_widget(v->list, "Pickup points");
    GtkTreeView *tree = GTK_TREE_VIEW(v->list);
    gtk_tree_view_set_headers_visible(tree, FALSE);
    GtkCellRenderer *cell = gtk_cell_renderer_text_new();
    g_object_set(cell, "ellipsize", PANGO_ELLIPSIZE_END, "ypad", 10u, "xpad", 8u, NULL);
    gtk_tree_view_insert_column_with_attributes(tree, -1, "Point", cell, "text", LABEL, NULL);
    g_signal_connect(gtk_tree_view_get_selection(tree), "changed", G_CALLBACK(select_row), v);
    GtkWidget *scroll = gtk_scrolled_window_new(NULL, NULL);
    gtk_widget_set_size_request(scroll, 248, 160);
    gtk_container_add(GTK_CONTAINER(scroll), v->list);
    add(right, scroll, TRUE);
    refresh(v);
    gtk_widget_show_all(v->window);
}

static void verify(Viewer *v) {
    g_assert_cmpuint(v->winner.id, ==, 7);
    g_assert_true(gtk_accel_groups_activate(G_OBJECT(v->window), GDK_KEY_f, GDK_CONTROL_MASK));
    g_assert_true(gtk_window_get_focus(GTK_WINDOW(v->window)) == v->search);
    g_assert_false(station(v, 0)->eligible);
    g_assert_cmpstr(atk_object_get_name(gtk_widget_get_accessible(v->fields[0])), ==, "East");
    gtk_entry_set_text(GTK_ENTRY(v->fields[2]), "0");
    g_signal_emit_by_name(v->fields[2], "activate");
    g_assert_cmpuint(v->winner.distance, ==, UINT32_MAX);
    gtk_entry_set_text(GTK_ENTRY(v->fields[2]), "1");
    search(v);
    g_assert_null(parse_points("{\"points\":[{\"id\":1,\"x\":32768,\"y\":0,\"capacity\":2}]}"));
    g_assert_null(parse_points("{\"points\":[{\"id\":1,\"x\":0,\"y\":0,\"capacity\":true}]}"));
    g_assert_null(parse_points("{\"points\":[42]}"));
    g_assert_null(parse_points("{\"points\":[{\"id\":9,\"x\":0,\"y\":1,\"capacity\":1},"
                               "{\"id\":9,\"x\":2,\"y\":3,\"capacity\":1}]}"));
    GString *large = g_string_new("{\"points\":[");
    for (guint i = 0; i < 100003; i++) {
        g_string_append_printf(large, "%s{\"id\":%u,\"x\":%u,\"y\":%u,\"capacity\":1}",
                               i ? "," : "", i + 1, i % 32768, i / 32768);
    }
    g_string_append(large, "]}");
    Viewer bulk = {.stations = parse_points(large->str), .query = {324, 2, 0}};
    g_assert_nonnull(bulk.stations);
    g_assert_cmpuint(bulk.stations->len, ==, 100003);
    evaluate(&bulk);
    g_assert_cmpuint(bulk.winner.id, ==, 65861);
    g_array_unref(bulk.stations);
    g_string_free(large, TRUE);
    g_print("PASS duplicate rejection, 100,003-point JSON and exact native Slime winner\n");
    GError *error = NULL;
    const char *file = ".build/settings.json";
    const char *other = "{\"points\":[{\"id\":2,\"x\":10,\"y\":10,\"capacity\":2,\"closed\":true},"
        "{\"id\":11,\"x\":11,\"y\":10,\"capacity\":1,\"name\":\"東京駅\"}]}";
    g_assert_true(g_file_set_contents(file, other, -1, &error));
    g_assert_true(load_snapshot(v, file, &error));
    g_assert_cmpuint(v->winner.id, ==, 11);
    gtk_entry_set_text(GTK_ENTRY(v->search), "東京");
    g_assert_cmpint(gtk_tree_model_iter_n_children(GTK_TREE_MODEL(v->filtered), NULL), ==, 1);
    g_assert_true(save_snapshot(v, ".build/export.json", &error));
    g_assert_true(load_snapshot(v, ".build/export.json", &error));
    g_assert_cmpstr(v->source, ==, other);
    g_assert_true(g_file_set_contents(file, "{}", -1, &error));
    g_assert_false(load_snapshot(v, file, &error));
    g_clear_error(&error);
    g_assert_cmpstr(v->source, ==, other);
    g_assert_true(g_file_set_contents(file, sample, -1, &error));
    g_assert_true(load_snapshot(v, file, &error));
    GtkTreeSelection *selection = gtk_tree_view_get_selection(GTK_TREE_VIEW(v->list));
    for (int i = 2; i >= 1; i--) {
        g_autoptr(GtkTreePath) row = gtk_tree_path_new_from_indices(i, -1);
        gtk_tree_selection_select_path(selection, row);
        g_assert_cmpuint(v->selected, ==, i);
    }
    gtk_window_resize(GTK_WINDOW(v->window), 820, 540);
    gint64 end = g_get_monotonic_time() + 300000;
    while (g_get_monotonic_time() < end) {
        while (gtk_events_pending()) gtk_main_iteration();
        g_usleep(1000);
    }
    gint w, h;
    gtk_window_get_size(GTK_WINDOW(v->window), &w, &h);
    g_assert_cmpint(w, ==, 820);
    g_assert_cmpint(h, ==, 540);
    GdkPixbuf *shot = gdk_pixbuf_get_from_window(gtk_widget_get_window(v->window), 0, 0, w, h);
    g_assert_nonnull(shot);
    g_assert_true(gdk_pixbuf_save(shot, ".build/view.png", "png", &error, NULL));
    g_object_unref(shot);
    g_print("PASS shared score/best, GTK entry activation, Unicode filter, ATK name, file round trip and window resize\n");
}

int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    Viewer viewer = {0};
    create_window(&viewer);
    if (argc == 2 && !strcmp(argv[1], "--self-test")) {
        verify(&viewer);
        gtk_widget_destroy(viewer.window);
    } else {
        g_signal_connect(viewer.window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
        gtk_main();
    }
    g_object_unref(viewer.filtered);
    g_object_unref(viewer.rows);
    g_array_unref(viewer.stations);
    g_free(viewer.filter);
    g_free(viewer.source);
    return 0;
}
