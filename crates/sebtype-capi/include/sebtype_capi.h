/* SebType C ABI over pure-Rust sebtype-core, sebtype-pinyin, sebtype-wubi, sebtype-japanese,
 * and sebtype-lm (#870). Apache-2.0, SebType. */
#ifndef SEBTYPE_CAPI_H
#define SEBTYPE_CAPI_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* --- Constants --- */

#define SEBTYPE_MOD_SHIFT  (1u << 0)
#define SEBTYPE_MOD_LOCK   (1u << 1)
#define SEBTYPE_MOD_CTRL   (1u << 2)
#define SEBTYPE_MOD_ALT    (1u << 3)
#define SEBTYPE_MOD_SUPER  (1u << 6)
#define SEBTYPE_MOD_NO_TAP (1u << 8)

#define SEBTYPE_FUZZY_Z_ZH     (1u << 0)
#define SEBTYPE_FUZZY_C_CH     (1u << 1)
#define SEBTYPE_FUZZY_S_SH     (1u << 2)
#define SEBTYPE_FUZZY_L_N      (1u << 3)
#define SEBTYPE_FUZZY_F_H      (1u << 4)
#define SEBTYPE_FUZZY_R_L      (1u << 5)
#define SEBTYPE_FUZZY_K_G      (1u << 6)
#define SEBTYPE_FUZZY_AN_ANG   (1u << 7)
#define SEBTYPE_FUZZY_EN_ENG   (1u << 8)
#define SEBTYPE_FUZZY_IN_ING   (1u << 9)
#define SEBTYPE_FUZZY_IAN_IANG (1u << 10)
#define SEBTYPE_FUZZY_UAN_UANG (1u << 11)
#define SEBTYPE_FUZZY_ALL      ((1u << 12) - 1u)

#define SEBTYPE_EXPANDED_ROWS        5
#define SEBTYPE_EXPANDED_MAX_COLS    9
#define SEBTYPE_EXPANDED_FETCH_COUNT 80

#define SEBTYPE_LIST_WAIT_MS 300

/* --- Opaque handles --- */

typedef struct SebtypeCore SebtypeCore;
typedef struct SebtypeEngine SebtypeEngine;
typedef struct SebtypeExpandedGrid SebtypeExpandedGrid;

/* --- Enums --- */

typedef enum SebtypeLang {
  SEBTYPE_LANG_ENGLISH = 0,
  SEBTYPE_LANG_CHINESE = 1,
  SEBTYPE_LANG_JAPANESE = 2,
} SebtypeLang;

typedef enum SebtypeField {
  SEBTYPE_FIELD_TEXT = 0,
  SEBTYPE_FIELD_PLAIN = 1,
  SEBTYPE_FIELD_NUMBER = 2,
  SEBTYPE_FIELD_PHONE = 3,
  SEBTYPE_FIELD_PASSWORD = 4,
} SebtypeField;

typedef enum SebtypeKeys {
  SEBTYPE_KEYS_KANA = 0,
  SEBTYPE_KEYS_LETTERS = 1,
  SEBTYPE_KEYS_SYMBOLS = 2,
  SEBTYPE_KEYS_NINE_KEY = 3,
} SebtypeKeys;

typedef enum SebtypeReadiness {
  SEBTYPE_READINESS_READY = 0,
  SEBTYPE_READINESS_PREPARING = 1,
  SEBTYPE_READINESS_UNAVAILABLE = 2,
} SebtypeReadiness;

typedef enum SebtypeChineseScheme {
  SEBTYPE_SCHEME_PINYIN = 0,
  SEBTYPE_SCHEME_WUBI86 = 1,
} SebtypeChineseScheme;

typedef enum SebtypeChore {
  SEBTYPE_CHORE_DEPLOY = 0,
  SEBTYPE_CHORE_RELOAD_JAPANESE = 1,
  SEBTYPE_CHORE_SAVE = 2,
} SebtypeChore;

typedef enum SebtypeMenuItemKind {
  SEBTYPE_MENU_LANGUAGE = 0,
  SEBTYPE_MENU_SWITCH = 1,
  SEBTYPE_MENU_SEPARATOR = 2,
} SebtypeMenuItemKind;

typedef enum SebtypeExpandedPlacement {
  SEBTYPE_EXPANDED_KEEP = 0,
  SEBTYPE_EXPANDED_FIRST = 1,
  SEBTYPE_EXPANDED_LAST = 2,
  SEBTYPE_EXPANDED_TOP_ROW_NEAREST_X = 3,
  SEBTYPE_EXPANDED_BOTTOM_ROW_NEAREST_X = 4,
} SebtypeExpandedPlacement;

typedef enum SebtypeExpandedKeyKind {
  SEBTYPE_EXPANDED_KEY_PASS_THROUGH = 0,
  SEBTYPE_EXPANDED_KEY_SWALLOW = 1,
  SEBTYPE_EXPANDED_KEY_REDRAW = 2,
  SEBTYPE_EXPANDED_KEY_FETCH_PAGE = 3,
  SEBTYPE_EXPANDED_KEY_SELECT_GLOBAL = 4,
  SEBTYPE_EXPANDED_KEY_COLLAPSE = 5,
} SebtypeExpandedKeyKind;

/* --- Value types & owned buffers --- */

/* Owned UTF-8 string returned by Rust.
 * When data == NULL, len == 0 (empty string). When data != NULL, data[len] == '\0'.
 * Always release with sebtype_string_free(). */
typedef struct SebtypeString {
  char *data;
  size_t len;
} SebtypeString;

typedef struct SebtypeStringList {
  SebtypeString *items;
  size_t len;
} SebtypeStringList;

typedef struct SebtypeKey {
  uint32_t sym;
  uint32_t mods;
  bool release;
  int32_t x;
  int32_t y;
  bool repeat;
} SebtypeKey;

typedef struct SebtypeEdit {
  int32_t delete_before;
  int32_t delete_after;
  int32_t cursor;
  bool recompose;
  int32_t compose_before;
  int32_t compose_after;
} SebtypeEdit;

typedef struct SebtypeSegment {
  SebtypeString text;
  bool underline;
  bool highlight;
} SebtypeSegment;

typedef struct SebtypePreedit {
  SebtypeSegment *segments;
  size_t len;
  int32_t cursor;
} SebtypePreedit;

typedef struct SebtypeCandidate {
  SebtypeString text;
  SebtypeString comment;
  bool learned;
  bool sentence;
  bool partial;
} SebtypeCandidate;

typedef struct SebtypeCandidateList {
  SebtypeCandidate *items;
  size_t len;
} SebtypeCandidateList;

typedef struct SebtypePage {
  SebtypeCandidate *items;
  size_t items_len;
  SebtypeString *labels;
  size_t labels_len;
  int32_t cursor;
  bool has_prev;
  bool has_next;
} SebtypePage;

typedef struct SebtypeMenuItem {
  SebtypeMenuItemKind kind;
  SebtypeString label;
  SebtypeString icon;
  bool checked;
  SebtypeLang lang;
} SebtypeMenuItem;

typedef struct SebtypeMenu {
  SebtypeMenuItem *items;
  size_t len;
} SebtypeMenu;

/* Tri-state booleans: -1 = unset (None), 0 = false, 1 = true. */
typedef struct SebtypeSettings {
  SebtypeLang languages[3];
  size_t languages_len;
  int8_t traditional;
  int8_t full_width_punctuation;
  int8_t emoji;
  uint16_t fuzzy_pinyin;
  SebtypeChineseScheme chinese_scheme;
  int8_t half_width_space;
  bool pinyin_row;
  int32_t page_size;
  bool learning;
  bool commit_on_switch;
  bool autocorrect;
  bool double_space_period;
} SebtypeSettings;

typedef struct SebtypeExpandedRow {
  int32_t start;
  int32_t end;
} SebtypeExpandedRow;

typedef struct SebtypeExpandedGridCell {
  int32_t row;
  int32_t col;
  int32_t span;
  float left;
  float right;
} SebtypeExpandedGridCell;

typedef struct SebtypeExpandedGridLayout {
  int32_t cols;
  float *col_left;
  float *col_right;
  size_t cols_len;
  SebtypeExpandedRow *rows;
  size_t rows_len;
  SebtypeExpandedGridCell *cells;
  size_t cells_len;
} SebtypeExpandedGridLayout;

typedef struct SebtypeExpandedGridMetricsView {
  int32_t visible_count;
  int32_t grid_cols;
  const SebtypeExpandedRow *rows;
  size_t rows_len;
  const float *cell_center_x;
  size_t cell_center_x_len;
} SebtypeExpandedGridMetricsView;

typedef struct SebtypeExpandedKeyResult {
  SebtypeExpandedKeyKind kind;
  int32_t global_index;
} SebtypeExpandedKeyResult;

/* --- Callbacks --- */

typedef SebtypeEngine *(*SebtypeEngineFactoryFn)(SebtypeLang lang, void *userdata);
typedef void (*SebtypeDropFn)(void *userdata);
typedef void (*SebtypeReadyFn)(void *userdata);
typedef void (*SebtypeChoreFn)(void *userdata);

/* --- Engine configuration structs --- */

typedef struct SebtypePinyinConfig {
  const char *dict_file;
  int64_t dict_offset;
  int64_t dict_length;
  const char *user_dir;
  bool touch;
} SebtypePinyinConfig;

typedef struct SebtypeChineseModelConfig {
  const char *model;
  int32_t threads;
  uint32_t rank_delay_ms;
  bool synchronous;
  int32_t beam;
  const char *readings;
  bool next_words;
  bool field_text;
  bool polling;
  int32_t score_count;
  int32_t max_gen_syllables;
  int64_t model_offset;
  int64_t model_length;
} SebtypeChineseModelConfig;

typedef struct SebtypeWubiConfig {
  const char *dict_file;
  int64_t dict_offset;
  int64_t dict_length;
  const char *user_dir;
  const char *lm_model_path;
  int32_t lm_threads;
  bool lm_polling;
  int64_t lm_model_offset;
  int64_t lm_model_length;
} SebtypeWubiConfig;

typedef struct SebtypeJapaneseConfig {
  const char *dict_file;
  int64_t dict_offset;
  int64_t dict_length;
  const char *user_dir;
  const char *legacy_mozc_dir;
  bool touch;
} SebtypeJapaneseConfig;

typedef struct SebtypeJapaneseModelConfig {
  const char *model;
  int32_t threads;
  uint32_t rank_delay_ms;
  bool synchronous;
  bool require_model;
  bool next_words;
  bool field_text;
  bool polling;
  int32_t beam;
  int32_t score_count;
  int64_t model_offset;
  int64_t model_length;
} SebtypeJapaneseModelConfig;

/* --- Memory release helpers --- */

void sebtype_string_free(SebtypeString s);
void sebtype_string_list_free(SebtypeStringList list);
void sebtype_preedit_free(SebtypePreedit preedit);
void sebtype_candidate_list_free(SebtypeCandidateList list);
void sebtype_page_free(SebtypePage page);
void sebtype_menu_free(SebtypeMenu menu);
void sebtype_expanded_grid_layout_free(SebtypeExpandedGridLayout layout);

/* --- Language, settings, keycap, and UTF-8 utilities --- */

const char *sebtype_lang_id(SebtypeLang lang);
const char *sebtype_lang_name(SebtypeLang lang);
const char *sebtype_chinese_scheme_id(SebtypeChineseScheme scheme);
SebtypeLang sebtype_system_language(void);

SebtypeSettings sebtype_settings_default(void);
SebtypeSettings sebtype_settings_parse(const char *ini, size_t len);
SebtypeString sebtype_settings_serialize(const SebtypeSettings *settings);

uint32_t sebtype_keycap_base(const char *icon, size_t len);
SebtypeString sebtype_utf8_tail(const char *text, size_t len, size_t max_bytes);

/* --- Engine constructors & standalone operations --- */

SebtypeEngine *sebtype_engine_new_pinyin(const SebtypePinyinConfig *cfg);
/* Takes ownership of `base` (even if `cfg` is NULL, `base` is consumed or returned safely). */
SebtypeEngine *sebtype_engine_with_chinese_model(SebtypeEngine *base,
                                                 const SebtypeChineseModelConfig *cfg,
                                                 SebtypeReadyFn ready_cb,
                                                 void *ready_userdata,
                                                 SebtypeDropFn ready_drop);
/* Takes ownership of `pinyin_fallback` (may be NULL). */
SebtypeEngine *sebtype_engine_new_wubi(const SebtypeWubiConfig *cfg, SebtypeEngine *pinyin_fallback);
SebtypeEngine *sebtype_engine_new_japanese(const SebtypeJapaneseConfig *cfg);
/* Takes ownership of `base`. */
SebtypeEngine *sebtype_engine_with_japanese_model(SebtypeEngine *base,
                                                  const SebtypeJapaneseModelConfig *cfg,
                                                  SebtypeReadyFn ready_cb,
                                                  void *ready_userdata,
                                                  SebtypeDropFn ready_drop);
SebtypeEngine *sebtype_engine_new_stub(void);

void sebtype_engine_forget(SebtypeEngine *engine);
SebtypeString sebtype_engine_forget_error(const SebtypeEngine *engine);
void sebtype_engine_free(SebtypeEngine *engine);

/* --- Core lifecycle & methods --- */

SebtypeCore *sebtype_core_new(SebtypeEngineFactoryFn factory,
                              void *factory_userdata,
                              SebtypeDropFn factory_drop,
                              const SebtypeSettings *settings);
void sebtype_core_free(SebtypeCore *core);

bool sebtype_core_key(SebtypeCore *core, SebtypeKey key);

SebtypeLang sebtype_core_language(const SebtypeCore *core);
void sebtype_core_select_language(SebtypeCore *core, SebtypeLang lang);
void sebtype_core_toggle_language(SebtypeCore *core);

void sebtype_core_focus_app(SebtypeCore *core, const char *app, size_t app_len, bool preserve_shift);
void sebtype_core_rebind_app(SebtypeCore *core, const char *app, size_t app_len);
void sebtype_core_forget_app(SebtypeCore *core, const char *app, size_t app_len);

void sebtype_core_set_scope(SebtypeCore *core, const char *scope, size_t scope_len, bool named);
SebtypeString sebtype_core_active_scope(const SebtypeCore *core);
void sebtype_core_clear_recent_context(SebtypeCore *core);
void sebtype_core_forget(SebtypeCore *core);
void sebtype_core_forget_lang(SebtypeCore *core, SebtypeLang lang);

void sebtype_core_end_latin(SebtypeCore *core, SebtypeLang lang);
void sebtype_core_cancel_shift(SebtypeCore *core);
void sebtype_core_set_caps_lock(SebtypeCore *core, bool on);
bool sebtype_core_caps_lock(const SebtypeCore *core);

SebtypeSettings sebtype_core_settings(const SebtypeCore *core);
void sebtype_core_set_settings(SebtypeCore *core, const SebtypeSettings *settings);

SebtypeString sebtype_core_take_commit(SebtypeCore *core);
SebtypePreedit sebtype_core_preedit(SebtypeCore *core);
SebtypePage sebtype_core_page(SebtypeCore *core);
SebtypeString sebtype_core_aux(SebtypeCore *core);
void sebtype_core_select(SebtypeCore *core, int32_t index_on_page);
void sebtype_core_change_page(SebtypeCore *core, bool next);

void sebtype_core_focus_out(SebtypeCore *core);
void sebtype_core_clear(SebtypeCore *core);
SebtypeString sebtype_core_unfinished(SebtypeCore *core);
void sebtype_core_flush(SebtypeCore *core);
void sebtype_core_flush_input(SebtypeCore *core);

SebtypeCandidateList sebtype_core_candidates(SebtypeCore *core, int32_t max_count);
SebtypeCandidateList sebtype_core_candidate_window(SebtypeCore *core,
                                                   int32_t offset,
                                                   int32_t max_count,
                                                   bool *out_has_more);
int32_t sebtype_core_page_size(SebtypeCore *core);
int32_t sebtype_core_highlighted(SebtypeCore *core);
bool sebtype_core_settle(SebtypeCore *core);
void sebtype_core_select_candidate(SebtypeCore *core, int32_t index);
void sebtype_core_select_expanded_candidate(SebtypeCore *core, int32_t index);
void sebtype_core_highlight_candidate(SebtypeCore *core, int32_t index);

void sebtype_core_set_field(SebtypeCore *core, SebtypeField field, bool learning);
SebtypeField sebtype_core_field(const SebtypeCore *core);
bool sebtype_core_field_learning(const SebtypeCore *core);
SebtypeEdit sebtype_core_take_edit(SebtypeCore *core);
void sebtype_core_move_cursor(SebtypeCore *core, int32_t chars);
void sebtype_core_set_keys(SebtypeCore *core, SebtypeKeys keys, bool landscape);
SebtypeStringList sebtype_core_syllable_prefixes(SebtypeCore *core);
bool sebtype_core_select_syllable_prefix(SebtypeCore *core, int32_t index);
void sebtype_core_set_context(SebtypeCore *core,
                              const char *before,
                              size_t before_len,
                              const char *after,
                              size_t after_len,
                              bool selection);
bool sebtype_core_undo(SebtypeCore *core);

void sebtype_core_stop(SebtypeCore *core, SebtypeLang lang);
void sebtype_core_trim(SebtypeCore *core);

/* Deferred idle chores. The callback runs after Core::run_chores() releases its borrow,
 * so `cb` may safely re-enter any sebtype_core_* function on `core`. */
void sebtype_core_when_idle(SebtypeCore *core,
                            SebtypeChore chore,
                            SebtypeChoreFn cb,
                            void *userdata,
                            SebtypeDropFn drop_fn);
bool sebtype_core_run_chores(SebtypeCore *core);
bool sebtype_core_chores_wait(const SebtypeCore *core);

bool sebtype_core_latin(SebtypeCore *core);
bool sebtype_core_alternate(SebtypeCore *core);
void sebtype_core_set_alternate(SebtypeCore *core, bool on);

SebtypeString sebtype_core_icon(SebtypeCore *core);
SebtypeString sebtype_core_icon_for(SebtypeCore *core, SebtypeLang lang);
SebtypeReadiness sebtype_core_readiness(SebtypeCore *core);

SebtypeMenu sebtype_core_menu(SebtypeCore *core);
void sebtype_core_activate(SebtypeCore *core, SebtypeMenuItemKind kind, SebtypeLang lang);

SebtypeString sebtype_core_take_notice(SebtypeCore *core, bool compact);
void sebtype_core_announce(SebtypeCore *core);
void sebtype_core_set_ui_language(SebtypeCore *core, SebtypeLang lang);

/* Engine inspection & maintenance on Core (no raw Rust references across FFI). */
bool sebtype_core_has_running_engine(SebtypeCore *core, SebtypeLang lang);
bool sebtype_core_ensure_engine(SebtypeCore *core, SebtypeLang lang);
bool sebtype_core_engine_composing(SebtypeCore *core, SebtypeLang lang);
SebtypePreedit sebtype_core_engine_preedit(SebtypeCore *core, SebtypeLang lang);
SebtypePage sebtype_core_engine_page(SebtypeCore *core, SebtypeLang lang);
SebtypeString sebtype_core_engine_aux(SebtypeCore *core, SebtypeLang lang);
SebtypeString sebtype_core_engine_unfinished(SebtypeCore *core, SebtypeLang lang);
bool sebtype_core_engine_list_coming(SebtypeCore *core, SebtypeLang lang);
bool sebtype_core_engine_busy(SebtypeCore *core, SebtypeLang lang);
bool sebtype_core_engine_available(SebtypeCore *core, SebtypeLang lang);
bool sebtype_core_engine_latin(SebtypeCore *core, SebtypeLang lang);
bool sebtype_core_engine_alternate(SebtypeCore *core, SebtypeLang lang);
void sebtype_core_engine_save(SebtypeCore *core, SebtypeLang lang);
void sebtype_core_engine_deploy(SebtypeCore *core, SebtypeLang lang);
void sebtype_core_engine_forget(SebtypeCore *core, SebtypeLang lang);
SebtypeString sebtype_core_engine_forget_error(SebtypeCore *core, SebtypeLang lang);
void sebtype_core_save_all(SebtypeCore *core);
void sebtype_core_deploy_all(SebtypeCore *core);

/* --- Expanded multi-row candidate grid --- */

SebtypeExpandedGridLayout sebtype_pack_expanded_grid(const float *item_widths,
                                                     size_t count,
                                                     float content_width,
                                                     float digit_slot,
                                                     float em_width,
                                                     float col_gap,
                                                     int32_t max_rows,
                                                     int32_t forced_cols);

SebtypeExpandedGrid *sebtype_expanded_grid_new(void);
void sebtype_expanded_grid_free(SebtypeExpandedGrid *grid);
bool sebtype_expanded_grid_active(const SebtypeExpandedGrid *grid);
bool sebtype_expanded_grid_has_swallowed(const SebtypeExpandedGrid *grid);
int32_t sebtype_expanded_grid_page_start(const SebtypeExpandedGrid *grid);
int32_t sebtype_expanded_grid_fetch_count(const SebtypeExpandedGrid *grid);
int32_t sebtype_expanded_grid_cursor(const SebtypeExpandedGrid *grid);
int32_t sebtype_expanded_grid_global_cursor(const SebtypeExpandedGrid *grid);
float sebtype_expanded_grid_locked_width(const SebtypeExpandedGrid *grid);
int32_t sebtype_expanded_grid_forced_cols(const SebtypeExpandedGrid *grid);
SebtypeExpandedPlacement sebtype_expanded_grid_placement(const SebtypeExpandedGrid *grid);
bool sebtype_expanded_grid_has_prev(const SebtypeExpandedGrid *grid);
bool sebtype_expanded_grid_has_next(const SebtypeExpandedGrid *grid, int32_t visible_count);
void sebtype_expanded_grid_enter(SebtypeExpandedGrid *grid,
                                 int32_t collapsed_page_start,
                                 int32_t collapsed_highlighted,
                                 float collapsed_width);
void sebtype_expanded_grid_collapse(SebtypeExpandedGrid *grid, bool keep_swallow);
void sebtype_expanded_grid_clear_swallowed(SebtypeExpandedGrid *grid);
void sebtype_expanded_grid_set_locked_width(SebtypeExpandedGrid *grid, float width);
void sebtype_expanded_grid_set_fetch_result(SebtypeExpandedGrid *grid,
                                            int32_t fetched_count,
                                            bool has_more_after_fetch);
int32_t sebtype_expanded_grid_apply_metrics(SebtypeExpandedGrid *grid,
                                            const SebtypeExpandedGridMetricsView *metrics);
bool sebtype_expanded_grid_needs_backward_align(const SebtypeExpandedGrid *grid,
                                                int32_t visible_count);
int32_t sebtype_expanded_grid_align_backward_trim(SebtypeExpandedGrid *grid,
                                                  int32_t visible_count);
bool sebtype_expanded_grid_page_next(SebtypeExpandedGrid *grid,
                                     int32_t visible_count,
                                     int32_t current_cols);
bool sebtype_expanded_grid_page_prev(SebtypeExpandedGrid *grid,
                                     int32_t visible_count,
                                     int32_t fallback_step);
SebtypeExpandedKeyResult sebtype_expanded_grid_handle_key(
    SebtypeExpandedGrid *grid,
    SebtypeKey key,
    const SebtypeExpandedGridMetricsView *metrics,
    int32_t fallback_step);

#ifdef __cplusplus
}  /* extern "C" */
#endif

#endif  /* SEBTYPE_CAPI_H */
