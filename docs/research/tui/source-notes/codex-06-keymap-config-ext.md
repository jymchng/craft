# 06 — Codex CLI keymap, TUI config, CLI, extension surfaces, feature flags

Source: `/root/.cache/craft-tui-research/codex-src`, tag `rust-v0.172.0`, commit `3d86e43`. Read-only source study; the `codex` binary was not run.

Status: PARTIAL. The study was stopped by a hand-off before completion. Parts A and B are close to complete. Part D is partial. Part C has no verified content. Part E is inlined only for the rows that were looked up. See `## NOT COVERED` at the end.

Evidence conventions:

- Evidence is `codex-rs/<path>:<start>-<end>` (repo-root-relative), taken from `sed -n` / `grep -n` / `cat -n` output.
- In the Part A keymap tables the default-binding line numbers inside `built_in_defaults()` come from one contiguous read of `codex-rs/tui/src/keymap.rs:1884-2250`, anchored by `grep -n` hits at lines 1922, 1925, 1931, 1951, 1952 and 2205. Rows between anchors were counted, not individually grepped.
- `cfg:N` in a Part A evidence cell is shorthand for `codex-rs/config/src/tui_keymap.rs:N` (the config field whose doc comment gives the effect). Those numbers come from a numbered listing of lines 140-575.
- Key names use the config spelling (`ctrl-t`, `shift-enter`, `page-down`), which is also the remap syntax.

---

## Part A — Keybindings

### A.0 Mechanism

| Topic | Finding | Evidence |
|---|---|---|
| Runtime model | Config `TuiKeymap` is resolved into `RuntimeKeymap` with groups `app`, `chords`, `chat`, `composer`, `editor`, `vim_normal`, `vim_operator`, `vim_search`, `vim_text_object`, `pager`, `list`, `agents`, `approval`. | `codex-rs/tui/src/keymap.rs:87-102` |
| Precedence | context binding, then `tui.keymap.global` (only for actions with global fallback), then built-in default. | `codex-rs/tui/src/keymap.rs:1-19`, `codex-rs/tui/src/keymap.rs:3012-3040` |
| Global fallback actions | Only `composer.submit`, `composer.queue`, `composer.toggle_shortcuts` fall back to `global.submit` / `global.queue` / `global.toggle_shortcuts`. | `codex-rs/tui/src/keymap/bindings.rs:1-520`, `codex-rs/tui/src/keymap_setup/actions.rs:462-476` |
| Unbinding | An explicit empty list is authoritative: no fallback to global or default. | `codex-rs/tui/src/keymap.rs:3004-3026`, `codex-rs/config/src/tui_keymap.rs:63-78` |
| Value shape | A string or a list of strings. A string may be one key or a two-stroke chord separated by one space. Max 2 strokes. | `codex-rs/config/src/tui_keymap.rs:29-33`, `codex-rs/config/src/tui_keymap.rs:626-654` |
| Key spec grammar | Modifiers `ctrl` (`control`), `alt` (`option`), `shift`, `super` (`cmd`, `command`), joined by `-`, modifiers first, normalized to `ctrl-alt-shift-super-<key>`. Keys: one printable ASCII char (not `-`), `enter`, `tab`, `backspace`, `esc`, `delete`, arrows, `home`, `end`, `page-up`, `page-down`, `space`, `minus`, `f1`-`f24`. Aliases: `escape`, `return`, `spacebar`, `pgup`/`pageup`, `pgdn`/`pagedown`, `del`. | `codex-rs/config/src/tui_keymap.rs:657-742`, `codex-rs/config/src/tui_keymap.rs:748-800`, `codex-rs/tui/src/keymap.rs:3159-3212` |
| Leader | `tui.keymap.global.leader`, default `ctrl-x`. Must be a single prefix key, not a plain printable char, not `ctrl-z` on Unix, not a reserved fixed key. The default yields (leader becomes empty) if `ctrl-x` is used by any configured binding or chord prefix. | `codex-rs/tui/src/keymap/leader.rs:1-73` |
| Leader spec | `"leader <key>"` binds an action to leader + one key. Expanded per leader alternative; capped at 1024 combinations. | `codex-rs/config/src/tui_keymap.rs:638-646`, `codex-rs/tui/src/keymap/chords.rs:31-36`, `codex-rs/tui/src/keymap/chords.rs:330-760` |
| Chord timing | Ordinary chords expire after 1 s. A hint HUD appears after 350 ms. Leader prefixes stay pending until completion or cancel. `esc` cancels; pressing the leader again cancels a leader menu. A context change cancels. | `codex-rs/tui/src/keymap/chords.rs:1-8`, `codex-rs/tui/src/keymap/chords.rs:31-32`, `codex-rs/tui/src/keymap/chords.rs:330-760` |
| Chord dispatch | A completed chord is turned into an internal function-key token above `f24` and appended to the action's binding list, so normal handlers dispatch it. | `codex-rs/tui/src/keymap/chords.rs:1-8`, `codex-rs/tui/src/keymap/chords.rs:34-35`, `codex-rs/tui/src/keymap.rs:565-575` |
| Built-in chords | `g g` for `vim_normal.jump_top` and `vim_operator.motion_jump_top` (unless `g` is configured elsewhere in an overlapping context); the leader defaults in A.2. | `codex-rs/tui/src/keymap/chords.rs:330-760`, `codex-rs/tui/src/keymap/chords/leader_defaults.rs:16-111` |
| Classic vs workspace session | In a non-workspace session the pane/sidebar actions (`focus_main_composer`, `focus_sidebar_content`, `focus_sidebar_tabs`, `hide_pane`, `close_sidebar_tab`, `sidebar_up`, `sidebar_down`, `focus_pane_left`, `focus_pane_right`) are stripped from config before resolution, and side-pane leader defaults are not installed. | `codex-rs/tui/src/keymap.rs:697-729`, `codex-rs/tui/src/keymap/chords/leader_defaults.rs:69-76` |
| Conflict detection: duplicates | `validate_unique` rejects the same normalized key on two actions in one effective context. Error text starts "Ambiguous `tui.keymap.<ctx>` bindings". | `codex-rs/tui/src/keymap.rs:2872-2890` |
| Conflict detection: shadowing | `validate_no_shadow_with_allowed_overlaps` rejects a key in an earlier-evaluated scope (app/chat) that would shadow a later scope (composer/editor/list/approval), with an explicit allow-list. | `codex-rs/tui/src/keymap.rs:2892-2926`, `codex-rs/tui/src/keymap.rs:2251-2866` |
| Conflict detection: reserved | `validate_no_reserved` rejects bindings that collide with fixed keys (A.14 table: `MAIN_RESERVED_BINDINGS`, `TRANSCRIPT_BACKTRACK_RESERVED_BINDINGS`, `LIST_RESERVED_BINDINGS`). | `codex-rs/tui/src/keymap.rs:2928-3002`, `codex-rs/tui/src/keymap/chords.rs:39-44` |
| Conflict detection: text input | Printable keys (and AltGr chars on Windows) are rejected for `global.change_host`, `global.choose_cloud_environment`, `chat.open_presets`, `chat.toggle_voice`, `composer.undo`, `composer.redo`, `chat.previous_permission_mode`, `chat.next_permission_mode`, `chat.prompt_stack_back`, `chat.skip_question`. | `codex-rs/tui/src/keymap.rs:2252-2279` |
| Conflict detection: suspend | On Unix, `ctrl-z` is rejected for pane actions, `open_agents`, `open_presets`, `toggle_voice`, `undo`, `redo` ("ctrl-z is reserved for suspend"). | `codex-rs/tui/src/keymap.rs:2284-2321` |
| New defaults yield | Defaults added in later releases are dropped silently when the user already configured that key or uses it as a chord prefix: `ctrl-/` and `ctrl-7` (side toggle), `f9` (voice mute), `f4` (focus activity), `f2` (warnings), `f8` (voice), question keys, `shift-up`/`shift-down` (reasoning). | `codex-rs/tui/src/keymap.rs:732-773`, `codex-rs/tui/src/keymap.rs:933-936`, `codex-rs/tui/src/keymap.rs:1480-1493`, `codex-rs/tui/src/keymap.rs:1511-1521` |
| Search defaults yield | `global.find_transcript`, `pager.find` and `vim_search.*` defaults are pruned when they collide with explicitly configured keys; explicit search conflicts are errors. | `codex-rs/tui/src/keymap/vim_search.rs:1-121` |
| Key matching compat | `shift-a` also matches plain `A`; `ctrl-j` also matches raw LF and other C0 control chars. | `codex-rs/tui/src/key_hint.rs:43-56` |
| Key label rendering | macOS: `⌃ ⇧ ⌥ ⌘`. Linux: `^` for ctrl, then `shift`, `alt`, `super`. Other (Windows): `ctrl`, `shift`, `alt`, `super`. | `codex-rs/tui/src/key_hint.rs:25-40` |
| AltGr | On Windows `ctrl+alt` is treated as AltGr (text input), elsewhere never. | `codex-rs/tui/src/key_hint.rs:304-314` |
| Legacy terminals | On Unix without enhanced key reporting, `alt+char` in Vim insert mode is treated as Esc + char unless it matches an active binding, a chord stroke, the fixed image paste, or empty-draft agent navigation. | `codex-rs/tui/src/app/input.rs:41-67` |
| Windows Shift+Enter | Windows Terminal CSI-u Shift+Enter sequence is decoded from console key events. | `codex-rs/tui/src/tui/windows_key_sequence.rs:1-7` |
| Held activation key guard | After a view transition the activating key is ignored while held (reported repeats, or a 1 s window on press-only terminals). | `codex-rs/tui/src/activation_key_guard.rs:1-73` |
| Copy input guard | Dropping the transcript copy guard sends `TranscriptCopyClosed` so queued submissions resume. | `codex-rs/tui/src/copy_input_guard.rs:1-13` |

Config example (from repo tests):

```toml
[tui.keymap.global]
open_transcript = "ctrl-s"                      # single key
# open_transcript = "ctrl-x ctrl-t"             # two-stroke chord
# open_transcript = ["ctrl-t", "ctrl-x ctrl-t"] # alternatives
# open_transcript = []                          # explicit unbind
# some_action = "leader c"                      # leader + one key
```

Evidence: `codex-rs/config/src/tui_keymap.rs:809-812` (`[global]` / `open_transcript = "ctrl-s"`), `codex-rs/config/src/tui_keymap_chord_tests.rs:17-20`, `codex-rs/config/src/tui_keymap_chord_tests.rs:40-43`, `codex-rs/config/src/tui_keymap.rs:63-78`. The tests deserialize `TuiKeymap` directly, so the table header there is `[global]`; under `config.toml` it sits at `tui.keymap` (`codex-rs/config/src/types.rs:1084-1089`). No keymap markdown documentation exists in the repo (grep for `tui.keymap` in `*.md` returned nothing).

`/keymap` remap UI:

| Topic | Finding | Evidence |
|---|---|---|
| Flow | Pick action, pick edit intent, capture one key, a two-stroke chord, or the key after the leader. Validation reuses runtime resolution. | `codex-rs/tui/src/keymap_setup.rs:1-18` |
| Action menu items | "Replace binding", "Add alternate binding", "Replace one binding...", "Replace all bindings", "Use leader...", "Configure leader...", "Set key chord", "Replace with key chord", "Add alternate key chord", "Remove custom binding", "Back to shortcuts". | `codex-rs/tui/src/keymap_setup.rs:175-322` |
| Conflict screen | "Shortcut Conflict" with "Pick another key" or leave unchanged. | `codex-rs/tui/src/keymap_setup.rs:424-441` |
| Result messages | "Remapped `ctx.action` to `key`.", "Added ...", "Replaced ...". | `codex-rs/tui/src/keymap_setup.rs:543-546` |
| Storable modifiers | Only ctrl, alt, shift, super can be stored. | `codex-rs/tui/src/keymap_setup.rs:698` |
| Picker tabs | All, common ("Frequently customized shortcuts."), "Customized (n)", "Unbound (n)", plus groups: global/chat, composer, editor, Vim, "Navigation" (pager + list), agents, approval. Search placeholder "Type to search shortcuts". | `codex-rs/tui/src/keymap_setup/picker.rs:92-133`, `codex-rs/tui/src/keymap_setup/picker.rs:218-311` |
| Keypress inspector | "Inspect keypresses": shows detected key, config key, raw event, assigned actions and source (Custom / Custom global / Default). Esc is inspected; Ctrl+C closes. | `codex-rs/tui/src/keymap_setup/picker.rs:325-335`, `codex-rs/tui/src/keymap_setup/debug.rs:25-113`, `codex-rs/tui/src/keymap_setup/actions.rs:390-405` |
| Catalog gating | Actions tagged `FastMode`, `MultiBackend`, `Workspace` are hidden in `/keymap` unless that capability is on. | `codex-rs/tui/src/keymap_setup/actions.rs:1-117`, `codex-rs/tui/src/keymap_setup/actions.rs:118-151` |
| Not in `/keymap` catalog | `global.choose_cloud_environment`, `global.select_transcript`, `agents.toggle_pin` have config fields but no catalog entry (config-file only). `global.open_warnings` is runtime-only (no config field). | `codex-rs/tui/src/keymap_setup/actions.rs:118-321`, `codex-rs/tui/src/keymap/bindings.rs:1-520`, `codex-rs/config/src/tui_keymap.rs:135-204` |

"Remappable?" legend for the tables below: `cfg` = settable in `config.toml` under `tui.keymap.<context>.<action>`; `ui` = also listed in `/keymap`.

### A.1 Global / app context (`tui.keymap.global`)

Defaults: `codex-rs/tui/src/keymap.rs:1903-1935`.

| Action id | Default key(s) | Effect | Remappable? | Evidence |
|---|---|---|---|---|
| `leader` | `ctrl-x` | Prefix for persistent, context-aware shortcut menus | cfg, ui | `codex-rs/tui/src/keymap/leader.rs:15-16`; cfg:137 |
| `change_host` | none; `leader b` | Change where a new conversation runs | cfg, ui (MultiBackend) | `codex-rs/tui/src/keymap.rs:1904`; `codex-rs/tui/src/keymap/chords/leader_defaults.rs:34`; cfg:139 |
| `choose_cloud_environment` | none; `leader e` | Choose a saved environment for a new Cloud conversation | cfg only | `codex-rs/tui/src/keymap.rs:1905`; `codex-rs/tui/src/keymap/chords/leader_defaults.rs:60`; cfg:141 |
| `focus_main_composer` | none; `leader c` (workspace) | Focus the main conversation composer | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1906`; cfg:143 |
| `focus_sidebar_content` | none; `leader s` (workspace) | Focus the side conversation, or hide it when already focused | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1907`; cfg:145 |
| `focus_sidebar_tabs` | none; `leader t` (workspace) | Open the sidebar tab chooser | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1908`; cfg:147 |
| `hide_pane` | none; `leader -` (workspace) | Hide the focused sidebar pane | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1909`; cfg:149 |
| `close_sidebar_tab` | none; `leader w` (workspace) | Close the active sidebar tab | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1910`; cfg:151 |
| `sidebar_up` | none; `leader shift-tab`, `leader up`, `leader k` (workspace) | Switch to the previous sidebar tab | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1911`; cfg:153 |
| `sidebar_down` | none; `leader tab`, `leader down`, `leader j` (workspace) | Switch to the next sidebar tab | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1912`; cfg:155 |
| `focus_pane_left` | none; `leader left`, `leader h` (workspace) | Focus the parent conversation | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1913`; cfg:157 |
| `focus_pane_right` | none; `leader right`, `leader l` (workspace) | Focus the open side conversation | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1914`; cfg:159 |
| `minimize_pane_width` | none; `leader ,` (workspace) | Minimize the focused pane width | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1915`; cfg:161 |
| `maximize_pane_width` | none; `leader .` (workspace) | Maximize the focused pane width | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1916`; cfg:163 |
| `equalize_pane_widths` | none; `leader =` (workspace) | Equalize visible pane widths | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1917`; cfg:165 |
| `resize_panes` | none; `leader r` (workspace) | Enter keyboard resize mode for visible dividers | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1918`; cfg:167 |
| `move_divider_left` | none; `leader shift-h` (workspace) | Move the divider left when the side pane has focus | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1919`; cfg:169 |
| `move_divider_right` | none; `leader shift-l` (workspace) | Move the divider right when the side pane has focus | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1920`; cfg:171 |
| `toggle_pane_zoom` | none; `leader z` (workspace) | Zoom or restore the focused pane | cfg, ui (Workspace) | `codex-rs/tui/src/keymap.rs:1921`; cfg:173 |
| `open_agents` | none | Open the agent command center (shared agent-session overview) | cfg, ui | `codex-rs/tui/src/keymap.rs:1922`; cfg:175 |
| `open_transcript` | `ctrl-t` | Open the transcript overlay | cfg, ui | `codex-rs/tui/src/keymap.rs:1923`; cfg:177 |
| `find_transcript` | `f3` | Find text in the full transcript | cfg, ui | `codex-rs/tui/src/keymap.rs:1924`; cfg:179 |
| `select_transcript` | none; `leader [` | Enter keyboard selection mode for the transcript | cfg only | `codex-rs/tui/src/keymap.rs:1925`; `codex-rs/tui/src/keymap/chords/leader_defaults.rs:35`; cfg:181 |
| `focus_activity` | `f4` | Focus activity groups in the owned transcript to inspect details | cfg, ui | `codex-rs/tui/src/keymap.rs:1926`; cfg:183 |
| `open_warnings` | `f2` | Open retained warnings without replacing the composer | No (runtime-only, no config field) | `codex-rs/tui/src/keymap.rs:1927`; `codex-rs/tui/src/keymap/bindings.rs:1-520`; `codex-rs/tui/src/app/input.rs:804-808` |
| `open_external_editor` | `ctrl-g` | Open the external editor for the current draft | cfg, ui | `codex-rs/tui/src/keymap.rs:1928`; cfg:185 |
| `copy` | `ctrl-o` | Copy the last agent response to the clipboard | cfg, ui | `codex-rs/tui/src/keymap.rs:1929`; cfg:187 |
| `clear_terminal` | `ctrl-l` | Clear the terminal UI | cfg, ui | `codex-rs/tui/src/keymap.rs:1930`; cfg:189 |
| `submit` | (fallback slot only) | Global fallback for `composer.submit` | cfg | cfg:191 |
| `queue` | (fallback slot only) | Global fallback for `composer.queue` | cfg | cfg:193 |
| `toggle_shortcuts` | (fallback slot only) | Global fallback for `composer.toggle_shortcuts` | cfg | cfg:195 |
| `toggle_vim_mode` | none | Toggle Vim mode for the composer input | cfg, ui | `codex-rs/tui/src/keymap.rs:1931`; cfg:197 |
| `toggle_fast_mode` | none | Toggle Fast mode | cfg, ui (FastMode) | `codex-rs/tui/src/keymap.rs:1932`; cfg:199 |
| `toggle_raw_output` | `alt-r` | Toggle raw scrollback mode for copy-friendly selection | cfg, ui | `codex-rs/tui/src/keymap.rs:1933`; cfg:201 |
| `toggle_side_conversation` | `ctrl-/` (also accepts `ctrl-7` while the default `ctrl-/` is bound) | Switch between a side conversation and its parent without closing either | cfg, ui | `codex-rs/tui/src/keymap.rs:1934`; `codex-rs/tui/src/app/input.rs:809-812`; cfg:203 |

### A.2 Default leader chords (leader = `ctrl-x`)

All rows: `codex-rs/tui/src/keymap/chords/leader_defaults.rs:33-61`. A row is installed only when the action has no configured binding (explicit unbind also suppresses it) and the chord is free; side-pane rows only in a workspace session (`codex-rs/tui/src/keymap/chords/leader_defaults.rs:69-108`).

| Action id | Leader completion | Line |
|---|---|---|
| `global.change_host` | `b` | 34 |
| `global.select_transcript` | `[` | 35 |
| `chat.open_presets` | `p` | 36 |
| `global.focus_main_composer` | `c` | 37 |
| `global.focus_sidebar_content` | `s` | 38 |
| `global.hide_pane` | `-` | 39 |
| `global.focus_pane_left` | `left`, `h` | 40-41 |
| `global.focus_pane_right` | `right`, `l` | 42-43 |
| `global.toggle_pane_zoom` | `z` | 44 |
| `global.move_divider_left` | `shift-h` | 45 |
| `global.move_divider_right` | `shift-l` | 46 |
| `global.equalize_pane_widths` | `=` | 47 |
| `global.resize_panes` | `r` | 48 |
| `global.minimize_pane_width` | `,` | 49 |
| `global.maximize_pane_width` | `.` | 50 |
| `global.close_sidebar_tab` | `w` | 51 |
| `global.focus_sidebar_tabs` | `t` | 52 |
| `global.sidebar_up` | `shift-tab`, `up`, `k` | 53, 55, 56 |
| `global.sidebar_down` | `tab`, `down`, `j` | 54, 57, 58 |
| `pager.mark_markdown` | `v` | 59 |
| `global.choose_cloud_environment` | `e` | 60 |

### A.3 Chat context (`tui.keymap.chat`)

Defaults: `codex-rs/tui/src/keymap.rs:1937-1956`.

| Action id | Default key(s) | Effect | Remappable? | Evidence |
|---|---|---|---|---|
| `open_presets` | none; `leader p` | Open saved prompts and slash commands (presets menu) | cfg, ui | `codex-rs/tui/src/keymap.rs:1938`; cfg:211 |
| `toggle_voice` | `f8` | Start or stop a voice conversation | cfg, ui | `codex-rs/tui/src/keymap.rs:1939`; cfg:213 |
| `toggle_voice_mute` | `f9` | Toggle the microphone in an active voice conversation | cfg, ui | `codex-rs/tui/src/keymap.rs:1940`; cfg:215 |
| `interrupt_turn` | `esc` | Interrupt the active turn | cfg, ui | `codex-rs/tui/src/keymap.rs:1942`; cfg:217 |
| `decrease_reasoning_effort` | `alt-,`, `shift-down` | Decrease the active reasoning effort | cfg, ui | `codex-rs/tui/src/keymap.rs:1943-1946`; cfg:219 |
| `increase_reasoning_effort` | `alt-.`, `shift-up` | Increase the active reasoning effort | cfg, ui | `codex-rs/tui/src/keymap.rs:1947-1950`; cfg:221 |
| `previous_permission_mode` | none | Switch to the previous available permission mode | cfg, ui | `codex-rs/tui/src/keymap.rs:1951`; cfg:223 |
| `next_permission_mode` | none | Switch to the next available permission mode | cfg, ui | `codex-rs/tui/src/keymap.rs:1952`; cfg:225 |
| `edit_queued_message` | `shift-left`, `alt-up` | Move through pending async questions, then edit the most recently queued message | cfg, ui | `codex-rs/tui/src/keymap.rs:1953`; cfg:227 |
| `prompt_stack_back` | `shift-right`, `alt-down` | Move back through pending async questions toward the composer | cfg, ui | `codex-rs/tui/src/keymap.rs:1954`; cfg:229 |
| `skip_question` | `ctrl-]` | Skip the focused question | cfg, ui | `codex-rs/tui/src/keymap.rs:1955`; cfg:231 |

### A.4 Composer context (`tui.keymap.composer`)

Defaults: `codex-rs/tui/src/keymap.rs:1957-1968`; undo/redo platform logic `codex-rs/tui/src/keymap.rs:1885-1901`.

| Action id | Default key(s) | Effect | Remappable? | Evidence |
|---|---|---|---|---|
| `submit` | `enter` | Submit the current draft | cfg, ui | `codex-rs/tui/src/keymap.rs:1958`; cfg:239 |
| `queue` | `tab` | Queue the draft while a task is running | cfg, ui | `codex-rs/tui/src/keymap.rs:1959`; cfg:241 |
| `toggle_shortcuts` | `?`, `shift-?` | Toggle the composer shortcut overlay (only on an empty draft) | cfg, ui | `codex-rs/tui/src/keymap.rs:1960-1963`; `codex-rs/tui/src/bottom_pane/chat_composer.rs:4071-4087`; cfg:243 |
| `history_search_previous` | `ctrl-r` | Open reverse history search or move to the previous match | cfg, ui | `codex-rs/tui/src/keymap.rs:1964`; cfg:245 |
| `history_search_next` | `ctrl-s` | Move to the next match in reverse history search | cfg, ui | `codex-rs/tui/src/keymap.rs:1965`; cfg:247 |
| `undo` | Non-Windows: `alt-z`, `f7`; macOS adds `super-z`. Windows: `ctrl-z`, `f7` | Undo the last composer edit | cfg, ui | `codex-rs/tui/src/keymap.rs:1885-1894`; cfg:249 |
| `redo` | Each undo key plus shift: `alt-shift-z`, `shift-f7`; macOS adds `super-shift-z`; Windows `ctrl-shift-z`, `shift-f7` | Redo an undone composer edit | cfg, ui | `codex-rs/tui/src/keymap.rs:1895-1901`; cfg:251 |

### A.5 Editor / textarea context (`tui.keymap.editor`)

Defaults: `codex-rs/tui/src/keymap.rs:1969-2040`. Not part of global fallback (`codex-rs/tui/src/keymap.rs:215-219`).

| Action id | Default key(s) | Effect | Remappable? | Evidence |
|---|---|---|---|---|
| `insert_newline` | `ctrl-j`, `ctrl-m`, `enter`, `shift-enter`, `alt-enter` | Insert a newline | cfg, ui | `codex-rs/tui/src/keymap.rs:1970-1976`; cfg:259 |
| `move_left` | `left`, `ctrl-b` | Cursor left one grapheme | cfg, ui | `codex-rs/tui/src/keymap.rs:1977`; cfg:261 |
| `move_right` | `right`, `ctrl-f` | Cursor right one grapheme | cfg, ui | `codex-rs/tui/src/keymap.rs:1978`; cfg:263 |
| `move_up` | `up`, `ctrl-p` | Cursor up one visual line | cfg, ui | `codex-rs/tui/src/keymap.rs:1979`; cfg:265 |
| `move_down` | `down`, `ctrl-n` | Cursor down one visual line | cfg, ui | `codex-rs/tui/src/keymap.rs:1980`; cfg:267 |
| `move_word_left` | `alt-b`, `alt-left`, `ctrl-left` | To beginning of previous word | cfg, ui | `codex-rs/tui/src/keymap.rs:1981-1985`; cfg:269 |
| `move_word_right` | `alt-f`, `alt-right`, `ctrl-right` | To end of next word | cfg, ui | `codex-rs/tui/src/keymap.rs:1986-1990`; cfg:271 |
| `move_line_start` | `home`, `ctrl-a`, `super-left` | To beginning of line | cfg, ui | `codex-rs/tui/src/keymap.rs:1991-1995`; cfg:273 |
| `move_line_end` | `end`, `ctrl-e`, `super-right` | To end of line | cfg, ui | `codex-rs/tui/src/keymap.rs:1996-2000`; cfg:275 |
| `delete_backward` | `backspace`, `shift-backspace`, `ctrl-h` | Delete one grapheme left | cfg, ui | `codex-rs/tui/src/keymap.rs:2001-2005`; cfg:277 |
| `delete_forward` | `delete`, `shift-delete`, `ctrl-d` | Delete one grapheme right | cfg, ui | `codex-rs/tui/src/keymap.rs:2006-2010`; cfg:279 |
| `delete_backward_word` | `alt-backspace`, `ctrl-backspace`, `ctrl-shift-backspace`, `ctrl-w`, `ctrl-alt-h` | Delete the previous word | cfg, ui | `codex-rs/tui/src/keymap.rs:2011-2023`; cfg:281 |
| `delete_forward_word` | `alt-delete`, `ctrl-delete`, `ctrl-shift-delete`, `alt-d` | Delete the next word | cfg, ui | `codex-rs/tui/src/keymap.rs:2024-2032`; cfg:283 |
| `kill_line_start` | `ctrl-u`, `super-backspace` | Kill text from cursor to line start | cfg, ui | `codex-rs/tui/src/keymap.rs:2033-2036`; cfg:285 |
| `kill_whole_line` | none | Kill the current line | cfg, ui | `codex-rs/tui/src/keymap.rs:2037`; cfg:287 |
| `kill_line_end` | `ctrl-k` | Kill text from cursor to line end | cfg, ui | `codex-rs/tui/src/keymap.rs:2038`; cfg:289 |
| `yank` | `ctrl-y` | Yank (paste) the kill buffer | cfg, ui | `codex-rs/tui/src/keymap.rs:2039`; cfg:291 |

### A.6 Vim modes

Modes are `Normal`, `Insert`, `Replace` (`codex-rs/tui/src/bottom_pane/textarea/vim.rs:8-15`), plus operator-pending, text-object and search sub-contexts. No visual mode enum variant exists. Insert and Replace route input through the editor keymap (A.5); `esc` leaves them (hard-coded, `codex-rs/tui/src/bottom_pane/textarea.rs:437`, `codex-rs/tui/src/bottom_pane/textarea.rs:815`). Vim mode is toggled by `/vim`, `global.toggle_vim_mode`, or `tui.vim_mode_default`.

#### Vim normal (`tui.keymap.vim_normal`)

Defaults: `codex-rs/tui/src/keymap.rs:2041-2102`. All rows: Remappable = cfg, ui. Uppercase commands are bound both as `shift-<letter>` and plain uppercase (`codex-rs/tui/src/keymap.rs:241-248`).

| Action id | Default key(s) | Effect | Evidence |
|---|---|---|---|
| `enter_insert` | `i`, `insert` | Insert mode at cursor | `codex-rs/tui/src/keymap.rs:2042`; cfg:303 |
| `append_after_cursor` | `a` | Insert mode after cursor | `codex-rs/tui/src/keymap.rs:2043`; cfg:305 |
| `append_line_end` | `shift-a` / `A` | Insert mode at end of line | `codex-rs/tui/src/keymap.rs:2044-2047`; cfg:307 |
| `insert_line_start` | `shift-i` / `I` | Insert mode at first non-blank | `codex-rs/tui/src/keymap.rs:2048-2051`; cfg:309 |
| `open_line_below` | `o` | Open line below, insert mode | `codex-rs/tui/src/keymap.rs:2052`; cfg:311 |
| `open_line_above` | `shift-o` / `O` | Open line above, insert mode | `codex-rs/tui/src/keymap.rs:2053-2056`; cfg:313 |
| `enter_replace_mode` | `shift-r` / `R` | Replace mode (overwrite) | `codex-rs/tui/src/keymap.rs:2057-2060`; cfg:315 |
| `move_left` | `h`, `left` | Cursor left | `codex-rs/tui/src/keymap.rs:2061`; cfg:317 |
| `move_right` | `l`, `right` | Cursor right | `codex-rs/tui/src/keymap.rs:2062`; cfg:319 |
| `move_up` | `k`, `up` | Cursor up, or older history at boundary | `codex-rs/tui/src/keymap.rs:2063`; cfg:321 |
| `move_down` | `j`, `down` | Cursor down, or newer history at boundary | `codex-rs/tui/src/keymap.rs:2064`; cfg:323 |
| `move_word_forward` | `w` | Start of next word | `codex-rs/tui/src/keymap.rs:2065`; cfg:325 |
| `move_word_backward` | `b` | Start of previous word | `codex-rs/tui/src/keymap.rs:2066`; cfg:327 |
| `move_word_end` | `e` | End of current/next word | `codex-rs/tui/src/keymap.rs:2067`; cfg:329 |
| `move_line_start` | `0` | Start of line | `codex-rs/tui/src/keymap.rs:2068`; cfg:331 |
| `move_line_end` | `$`, `shift-$` | End of line | `codex-rs/tui/src/keymap.rs:2069-2072`; cfg:333 |
| `find_forward` | `f` | Find next char on line | `codex-rs/tui/src/keymap.rs:2073`; cfg:335 |
| `find_backward` | `shift-f` | Find previous char on line | `codex-rs/tui/src/keymap.rs:2074`; cfg:337 |
| `till_forward` | `t` | Stop before next char | `codex-rs/tui/src/keymap.rs:2075`; cfg:339 |
| `till_backward` | `shift-t` | Stop after previous char | `codex-rs/tui/src/keymap.rs:2076`; cfg:341 |
| `jump_top` | none as single key; chord `g g` | Jump to first buffer line | `codex-rs/tui/src/keymap.rs:2077`; `codex-rs/tui/src/keymap/chords.rs:330-760`; cfg:343 |
| `jump_bottom` | `shift-g` / `G` | Jump to last buffer line | `codex-rs/tui/src/keymap.rs:2078-2081`; cfg:345 |
| `delete_char` | `x` | Delete char under cursor | `codex-rs/tui/src/keymap.rs:2082`; cfg:347 |
| `replace_char` | `r` | Replace char under cursor | `codex-rs/tui/src/keymap.rs:2083`; cfg:349 |
| `repeat_last_change` | `.` | Repeat last complete edit | `codex-rs/tui/src/keymap.rs:2084`; cfg:351 |
| `substitute_char` | `s` | Delete char and enter insert | `codex-rs/tui/src/keymap.rs:2085`; cfg:353 |
| `delete_to_line_end` | `shift-d` / `D` | Delete to end of line | `codex-rs/tui/src/keymap.rs:2086-2089`; cfg:355 |
| `change_to_line_end` | `shift-c` / `C` | Change to end of line | `codex-rs/tui/src/keymap.rs:2090-2093`; cfg:357 |
| `yank_line` | `shift-y` / `Y` | Yank entire line | `codex-rs/tui/src/keymap.rs:2094`; cfg:359 |
| `paste_after` | `p` | Paste after cursor | `codex-rs/tui/src/keymap.rs:2095`; cfg:361 |
| `start_delete_operator` | `d` | Begin delete operator | `codex-rs/tui/src/keymap.rs:2096`; cfg:363 |
| `start_yank_operator` | `y` | Begin yank operator | `codex-rs/tui/src/keymap.rs:2097`; cfg:365 |
| `start_change_operator` | `c` | Begin change operator | `codex-rs/tui/src/keymap.rs:2098`; cfg:367 |
| `undo` | `u` | Undo last complete edit | `codex-rs/tui/src/keymap.rs:2099`; cfg:369 |
| `redo` | `ctrl-r` | Redo last undone edit | `codex-rs/tui/src/keymap.rs:2100`; cfg:371 |
| `cancel_operator` | `esc` | Cancel pending operator | `codex-rs/tui/src/keymap.rs:2101`; cfg:373 |

Hard-coded in Vim normal: `!` on an empty composer enters shell (bash) mode and insert mode when shell commands are enabled (`codex-rs/tui/src/bottom_pane/chat_composer.rs:3679-3697`).

#### Vim search (`tui.keymap.vim_search`)

| Action id | Default key(s) | Effect | Remappable? | Evidence |
|---|---|---|---|---|
| `forward` | `/` | Search forward in the active buffer | cfg, ui | `codex-rs/tui/src/keymap/vim_search.rs:15-26`; cfg:432 |
| `backward` | `?`, `shift-?` | Search backward | cfg, ui | `codex-rs/tui/src/keymap/vim_search.rs:15-26`; cfg:434 |
| `next` | `n` | Repeat accepted search | cfg, ui | `codex-rs/tui/src/keymap/vim_search.rs:15-26`; cfg:436 |
| `previous` | `N`, `shift-n` | Repeat in opposite direction | cfg, ui | `codex-rs/tui/src/keymap/vim_search.rs:15-26`; cfg:438 |

#### Vim operator-pending (`tui.keymap.vim_operator`)

Defaults: `codex-rs/tui/src/keymap.rs:2104-2131`. All rows: Remappable = cfg, ui.

| Action id | Default key(s) | Effect | Evidence |
|---|---|---|---|
| `delete_line` | `d` | `dd`: delete whole line | `codex-rs/tui/src/keymap.rs:2105`; cfg:386 |
| `yank_line` | `y` | `yy`: yank whole line | `codex-rs/tui/src/keymap.rs:2106`; cfg:388 |
| `motion_left` | `h` | Motion left | `codex-rs/tui/src/keymap.rs:2107`; cfg:390 |
| `motion_right` | `l` | Motion right | `codex-rs/tui/src/keymap.rs:2108`; cfg:392 |
| `motion_up` | `k` | Motion up one line | `codex-rs/tui/src/keymap.rs:2109`; cfg:394 |
| `motion_down` | `j` | Motion down one line | `codex-rs/tui/src/keymap.rs:2110`; cfg:396 |
| `motion_word_forward` | `w` | To start of next word | `codex-rs/tui/src/keymap.rs:2111`; cfg:398 |
| `motion_word_backward` | `b` | To start of previous word | `codex-rs/tui/src/keymap.rs:2112`; cfg:400 |
| `motion_word_end` | `e` | To end of word | `codex-rs/tui/src/keymap.rs:2113`; cfg:402 |
| `motion_line_start` | `0` | To start of line | `codex-rs/tui/src/keymap.rs:2114`; cfg:404 |
| `motion_line_end` | `$`, `shift-$` | To end of line | `codex-rs/tui/src/keymap.rs:2115-2118`; cfg:406 |
| `motion_find_forward` | `f` | Find next char on line | `codex-rs/tui/src/keymap.rs:2119`; cfg:408 |
| `motion_find_backward` | `shift-f` | Find previous char on line | `codex-rs/tui/src/keymap.rs:2120`; cfg:410 |
| `motion_till_forward` | `t` | Stop before next char | `codex-rs/tui/src/keymap.rs:2121`; cfg:412 |
| `motion_till_backward` | `shift-t` | Stop after previous char | `codex-rs/tui/src/keymap.rs:2122`; cfg:414 |
| `motion_jump_top` | none as single key; chord `g g` | To first buffer line | `codex-rs/tui/src/keymap.rs:2123`; cfg:416 |
| `motion_jump_bottom` | `shift-g` / `G` | To last buffer line | `codex-rs/tui/src/keymap.rs:2124-2127`; cfg:418 |
| `select_inner_text_object` | `i` | Inner text object prefix | `codex-rs/tui/src/keymap.rs:2128`; cfg:420 |
| `select_around_text_object` | `a` | Around text object prefix | `codex-rs/tui/src/keymap.rs:2129`; cfg:422 |
| `cancel` | `esc` | Cancel pending operator | `codex-rs/tui/src/keymap.rs:2130`; cfg:424 |

#### Vim text objects (`tui.keymap.vim_text_object`)

Defaults: `codex-rs/tui/src/keymap.rs:2132-2158`. All rows: Remappable = cfg, ui.

| Action id | Default key(s) | Effect | Evidence |
|---|---|---|---|
| `word` | `w` | Word | `codex-rs/tui/src/keymap.rs:2133`; cfg:446 |
| `big_word` | `shift-w` / `W` | Whitespace-delimited WORD | `codex-rs/tui/src/keymap.rs:2134`; cfg:448 |
| `parentheses` | `(`, `)` (plain and shift variants), `b` | Parentheses | `codex-rs/tui/src/keymap.rs:2135-2141`; cfg:450 |
| `brackets` | `[`, `]` | Brackets | `codex-rs/tui/src/keymap.rs:2142`; cfg:452 |
| `braces` | `{`, `}` (plain and shift variants), `shift-b` / `B` | Braces | `codex-rs/tui/src/keymap.rs:2143-2150`; cfg:454 |
| `double_quote` | `"` (plain and shift variant) | Double quotes | `codex-rs/tui/src/keymap.rs:2151-2154`; cfg:456 |
| `single_quote` | `'` | Single quotes | `codex-rs/tui/src/keymap.rs:2155`; cfg:458 |
| `backtick` | backtick key | Backticks | `codex-rs/tui/src/keymap.rs:2156`; cfg:460 |
| `cancel` | `esc` | Cancel pending text object | `codex-rs/tui/src/keymap.rs:2157`; cfg:462 |

### A.7 Pager / transcript overlay (`tui.keymap.pager`)

Defaults: `codex-rs/tui/src/keymap.rs:2159-2181`. All rows: Remappable = cfg, ui.

| Action id | Default key(s) | Effect | Evidence |
|---|---|---|---|
| `scroll_up` | `up`, `k` | Scroll up one row | `codex-rs/tui/src/keymap.rs:2160`; cfg:470 |
| `scroll_down` | `down`, `j` | Scroll down one row | `codex-rs/tui/src/keymap.rs:2161`; cfg:472 |
| `page_up` | `page-up`, `shift-space`, `ctrl-b` | Scroll up one page | `codex-rs/tui/src/keymap.rs:2162-2166`; cfg:474 |
| `page_down` | `page-down`, `space`, `ctrl-f` | Scroll down one page | `codex-rs/tui/src/keymap.rs:2167-2171`; cfg:476 |
| `half_page_up` | `ctrl-u` | Scroll up half a page | `codex-rs/tui/src/keymap.rs:2172`; cfg:478 |
| `half_page_down` | `ctrl-d` | Scroll down half a page | `codex-rs/tui/src/keymap.rs:2173`; cfg:480 |
| `jump_top` | `home` | Jump to beginning | `codex-rs/tui/src/keymap.rs:2174`; cfg:482 |
| `jump_bottom` | `end` | Jump to end | `codex-rs/tui/src/keymap.rs:2175`; cfg:484 |
| `close` | `q`, `ctrl-c` | Close the pager overlay | `codex-rs/tui/src/keymap.rs:2176`; cfg:486 |
| `close_transcript` | `ctrl-t` | Close the transcript overlay via its toggle key | `codex-rs/tui/src/keymap.rs:2177`; cfg:488 |
| `find` | `f3`, `/` | Find text in a transcript pager | `codex-rs/tui/src/keymap.rs:2178`; cfg:490 |
| `mark_markdown` | none; `leader v` | Mark Markdown structure (table cells) under the caret in transcript selection mode | `codex-rs/tui/src/keymap.rs:2179`; `codex-rs/tui/src/keymap/chords/leader_defaults.rs:59`; cfg:492 |

### A.8 Popups / lists (`tui.keymap.list`)

Defaults: `codex-rs/tui/src/keymap.rs:2182-2204`. All rows: Remappable = cfg, ui. Searchable lists do not treat plain-character bindings as navigation (`codex-rs/tui/src/keymap.rs:395-402`, `codex-rs/tui/src/key_hint.rs:220-238`).

| Action id | Default key(s) | Effect | Evidence |
|---|---|---|---|
| `move_up` | `up`, `ctrl-p`, `ctrl-k`, `k` | Selection up | `codex-rs/tui/src/keymap.rs:2183-2188`; cfg:500 |
| `move_down` | `down`, `ctrl-n`, `ctrl-j`, `j` | Selection down | `codex-rs/tui/src/keymap.rs:2189-2194`; cfg:502 |
| `move_left` | `left`, `ctrl-h` | Horizontal left (tabs, toolbar values) | `codex-rs/tui/src/keymap.rs:2195`; cfg:504 |
| `move_right` | `right`, `ctrl-l` | Horizontal right | `codex-rs/tui/src/keymap.rs:2196`; cfg:506 |
| `page_up` | `page-up`, `ctrl-b` | Selection up one page | `codex-rs/tui/src/keymap.rs:2197`; cfg:508 |
| `page_down` | `page-down`, `ctrl-f` | Selection down one page | `codex-rs/tui/src/keymap.rs:2198`; cfg:510 |
| `jump_top` | `home` | First item | `codex-rs/tui/src/keymap.rs:2199`; cfg:512 |
| `jump_bottom` | `end` | Last item | `codex-rs/tui/src/keymap.rs:2200`; cfg:514 |
| `accept` | `enter` | Accept selection | `codex-rs/tui/src/keymap.rs:2201`; cfg:516 |
| `cancel` | `esc` | Cancel and close | `codex-rs/tui/src/keymap.rs:2202`; cfg:518 |

### A.9 Agents dashboard (`tui.keymap.agents`)

Defaults: `codex-rs/tui/src/keymap.rs:2205-2221`.

| Action id | Default key(s) | Effect | Remappable? | Evidence |
|---|---|---|---|---|
| `next_group` | `shift-down`, `shift-j` | First task in next group | cfg, ui | `codex-rs/tui/src/keymap.rs:2206`; cfg:526 |
| `previous_group` | `shift-up`, `shift-k` | First task in previous group | cfg, ui | `codex-rs/tui/src/keymap.rs:2207`; cfg:528 |
| `resume` | `o` | Open the session resume picker | cfg, ui | `codex-rs/tui/src/keymap.rs:2208`; cfg:530 |
| `search` | `f3`, `/` | Search agent tasks | cfg, ui | `codex-rs/tui/src/keymap.rs:2209`; cfg:532 |
| `new_task` | `n` | New session in the selected checkout | cfg, ui | `codex-rs/tui/src/keymap.rs:2210`; cfg:534 |
| `new_worktree` | `w` | New session in a worktree from the default branch | cfg, ui | `codex-rs/tui/src/keymap.rs:2211`; cfg:536 |
| `fork` | `f` | Fork the selected conversation | cfg, ui | `codex-rs/tui/src/keymap.rs:2212`; cfg:538 |
| `rename` | `r` | Rename the selected task | cfg, ui | `codex-rs/tui/src/keymap.rs:2213`; cfg:540 |
| `stop` | `x` | Stop the selected running task | cfg, ui | `codex-rs/tui/src/keymap.rs:2214`; cfg:542 |
| `archive` | `a` | Archive the task and child agents (after confirmation) | cfg, ui | `codex-rs/tui/src/keymap.rs:2215`; cfg:544 |
| `delete` | `backspace` | Permanently delete the task and child agents (after confirmation) | cfg, ui | `codex-rs/tui/src/keymap.rs:2216`; cfg:546 |
| `hide` | `h` | Hide the task until resumed or restart | cfg, ui | `codex-rs/tui/src/keymap.rs:2217`; cfg:548 |
| `toggle_pin` | `p` | Pin or unpin the task in the shared sidebar section | cfg only | `codex-rs/tui/src/keymap.rs:2218`; cfg:550 |
| `toggle_grouping` | `g` | Cycle task grouping | cfg, ui | `codex-rs/tui/src/keymap.rs:2219`; cfg:552 |

Hard-coded in the agent center: `?` and `tab` (`codex-rs/tui/src/app/agent_center/input.rs:70-92`); effects Unverified (only the key matches were read). `ctrl-c` in the agents overview quits without confirmation (`codex-rs/tui/src/chatwidget/interaction.rs:700-707`).

### A.10 Approval overlay (`tui.keymap.approval`)

Defaults: `codex-rs/tui/src/keymap.rs:2222-2238`. All rows: Remappable = cfg, ui.

| Action id | Default key(s) | Effect | Evidence |
|---|---|---|---|
| `open_fullscreen` | `ctrl-a`, `ctrl-shift-a` | Open full-screen approval details | `codex-rs/tui/src/keymap.rs:2223-2229`; cfg:560 |
| `open_thread` | `o` | Open the thread that requested approval | `codex-rs/tui/src/keymap.rs:2230`; cfg:562 |
| `approve` | `y` | Approve the primary option | `codex-rs/tui/src/keymap.rs:2231`; cfg:564 |
| `approve_for_session` | `a` | Approve for session when offered | `codex-rs/tui/src/keymap.rs:2232`; cfg:566 |
| `approve_for_prefix` | `p` | Approve with exec-policy prefix when offered | `codex-rs/tui/src/keymap.rs:2233`; cfg:568 |
| `deny` | `d` | Deny without follow-up guidance | `codex-rs/tui/src/keymap.rs:2234`; cfg:570 |
| `decline` | `esc`, `n` | Decline and provide corrective guidance | `codex-rs/tui/src/keymap.rs:2235`; cfg:572 |
| `cancel` | `c` | Cancel an elicitation request | `codex-rs/tui/src/keymap.rs:2236`; cfg:574 |

### A.11 Voice

Voice actions live in the chat context: `chat.toggle_voice` (`f8`) and `chat.toggle_voice_mute` (`f9`, runtime context `Voice`, inactive in pagers and other overlays). Outside native chat only function-key voice bindings stay active, and existing surface bindings win (`codex-rs/tui/src/keymap/bindings.rs:1-520`, `codex-rs/tui/src/keymap/chords.rs:140-188`).

### A.12 `?` shortcut overlay contents

Title "Keyboard shortcuts"; footer "/keymap customize"; close hint `<toggle key> / esc close`. Two views: grouped list and a US QWERTY tenkeyless keyboard diagram that highlights unmodified bound keys; the view switch key is the first free one of `tab`, `f1`..`f12`. Evidence: `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:37-65`, `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:229-350`, `codex-rs/tui/src/bottom_pane/shortcut_overlay/keyboard.rs:1-1`, `codex-rs/tui/src/bottom_pane/shortcut_overlay/keyboard.rs:169-293`.

| Group | Entry label | Key shown | Evidence |
|---|---|---|---|
| Compose | Commands | `/` | `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:130-143` |
| Compose | Mention files | `@` | same |
| Compose | Shell command | `!` | same |
| Compose | New line | runtime `editor.insert_newline` hint | same |
| Compose | Paste image | `ctrl-v` (`ctrl-alt-v` on WSL) | `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:125-135` |
| Compose | External editor | runtime `global.open_external_editor` hint | `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:130-143` |
| Compose | Search history | runtime `composer.history_search_previous` hint | same |
| Compose | Edit last message | `esc` (shown as `esc esc` unless the backtrack hint is active) | `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:138-142`, `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:286-287` |
| Session | Queue message / Send message | runtime `composer.queue` hint | `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:145-177` |
| Session | Change mode | `shift-tab` (only when collaboration modes are enabled) | same |
| Session | Less reasoning / More reasoning | runtime reasoning hints | same |
| Session | Voice | runtime `chat.toggle_voice` hint | same |
| Session | Agents (empty prompt) | `left` (when agents navigation is available) | same; `codex-rs/tui/src/bottom_pane/chat_composer/footer_state.rs:125-128` |
| Session | Subagents (empty prompt) | `alt-left` / `alt-right` | `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:164-167` |
| Session | Inspect activity | runtime `global.focus_activity` hint | `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:168` |
| Session | Interrupt (task running) / Quit | `ctrl-c` | `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:169-176` |
| Transcript (open first) | Open transcript | runtime `global.open_transcript` hint | `codex-rs/tui/src/bottom_pane/shortcut_overlay.rs:179-200` |
| Transcript (open first) | Find text | runtime `global.find_transcript` hint | same |
| Transcript (open first) | Scroll | `page-up` / `page-down` | same |
| Transcript (open first) | Start selection | `ctrl-space` | same |
| Transcript (open first) | Top / latest | `ctrl-home` / `ctrl-end` | same |
| Transcript (open first) | Top / latest | `alt-shift-,` / `alt-shift-.` | same |

### A.13 Hard-coded keys NOT in the keymap

All rows: Remappable = No.

| Action id (reserved name, if any) | Key(s) | Effect | Evidence |
|---|---|---|---|
| `fixed.interrupt_or_quit` | `ctrl-c` | If a modal/popup handles it, it is dismissed. Otherwise: interrupt when cancellable work is active, else quit immediately. The double-press-to-quit experiment is compiled off (`DOUBLE_PRESS_QUIT_SHORTCUT_ENABLED = false`). | `codex-rs/tui/src/keymap.rs:2961-2983`, `codex-rs/tui/src/chatwidget/interaction.rs:674-738`, `codex-rs/tui/src/bottom_pane/mod.rs:242-258` |
| `fixed.quit` | `ctrl-d` | Quit when the composer is empty and no modal/popup is active; otherwise falls through (editor `delete_forward`). | `codex-rs/tui/src/chatwidget/interaction.rs:740-782` |
| `fixed.paste_image` | `ctrl-v`, `ctrl-alt-v` (any ctrl or alt + `v`); on Windows also `shift-insert` | Paste an image from the clipboard; on Windows plain `ctrl-v` / `shift-insert` falls back to text paste. | `codex-rs/tui/src/chatwidget/clipboard.rs:23-57` |
| `fixed.cycle_collaboration_mode` | `shift-tab` | Cycle collaboration mode (only when modes are enabled, no task running, no modal). | `codex-rs/tui/src/chatwidget/interaction.rs:352-366` |
| `fixed.backtrack` | `esc` (repeat) | With an empty composer in normal mode, primes then advances "edit previous message" backtracking; `enter` confirms. Rejected in side conversations. | `codex-rs/tui/src/app/input.rs:734-771`, `codex-rs/tui/src/app/input.rs:885-893` |
| `fixed.previous_agent` / `fixed.next_agent` | `alt-left` / `alt-right`; on macOS also `alt-b` / `alt-f` when the composer is empty | Switch between this session's subagents. | `codex-rs/tui/src/multi_agents.rs:109-156` |
| (none) | `left` on empty prompt | Open agents navigation when available. | `codex-rs/tui/src/bottom_pane/chat_composer/agents_navigation.rs:29-31`, `codex-rs/tui/src/bottom_pane/chat_composer/footer_state.rs:125-128` |
| `fixed.slash_command` | `/` | Start a slash command (opens command popup). | `codex-rs/tui/src/keymap.rs:2976` |
| `fixed.shell_command` | `!` | Start a shell command (bash mode); `esc` on an empty bash-mode draft leaves it. | `codex-rs/tui/src/keymap.rs:2977`, `codex-rs/tui/src/bottom_pane/chat_composer.rs:3664-3672` |
| `fixed.file_paths` | `@` | Mention files (file popup). | `codex-rs/tui/src/keymap.rs:2978` |
| `fixed.connector_mentions` | `$` | Mention skills / apps. | `codex-rs/tui/src/keymap.rs:2979-2982` |
| (none) | `up` / `ctrl-p`, `down` / `ctrl-n`, `esc`, `tab`, `enter` | Navigate, dismiss, complete, accept in the file popup, skill popup and mentions-v2 popup (mentions-v2 also uses `left` / `right`). | `codex-rs/tui/src/bottom_pane/chat_composer.rs:2268-2530` |
| (none) | `delete` / `backspace` on a selected remote image | Remove the selected remote image attachment. | `codex-rs/tui/src/bottom_pane/chat_composer.rs:3634-3650` |
| (none) | History search: `up` / `down`, `esc` or `ctrl-c` cancel, `enter` accept, `backspace` / `ctrl-h`, `ctrl-u` clear | Reverse history search editing (previous/next match keys themselves are keymap actions). | `codex-rs/tui/src/bottom_pane/chat_composer/history_search.rs:168-260` |
| (none) | `esc` in Vim insert / replace | Return to Vim normal mode. | `codex-rs/tui/src/bottom_pane/textarea.rs:437`, `codex-rs/tui/src/bottom_pane/textarea.rs:815` |
| (none) | Selection lists: `space`, `backspace`, typed chars, per-item shortcut char | Toggle / edit search query / jump to item by its display shortcut in non-searchable lists. | `codex-rs/tui/src/bottom_pane/list_selection_view.rs:1357-1449` |
| `fixed.transcript_edit_previous` / `fixed.transcript_edit_next` / `fixed.transcript_confirm_edit` | `esc`, `left` / `right`, `enter` (also `h` / `l`, `up` / `down` / `j` / `k`) | Transcript overlay backtrack: browse prompts, pick previous/next, confirm edit. | `codex-rs/tui/src/keymap.rs:2985-3002`, `codex-rs/tui/src/app_backtrack/legacy_input.rs:195-245`, `codex-rs/tui/src/pager_overlay/transcript.rs:608-612` |
| (none) | `ctrl-space` | Start transcript selection. | `codex-rs/tui/src/transcript_view/input.rs:252`, `codex-rs/tui/src/transcript_view/input.rs:326` |
| (none) | `ctrl-home` / `ctrl-end`, `alt-shift-,` / `alt-shift-.`, `alt-<` / `alt->` | Jump transcript to beginning / latest. | `codex-rs/tui/src/transcript_view/input.rs:73-100` |
| (none) | Copy keys: `ctrl-c`, `super-c`, `ctrl-shift-c`, `ctrl-insert` | Copy the transcript selection. | `codex-rs/tui/src/text_selection.rs:68-78` |
| (none) | Transcript select mode: `h` `j` `k` `l` / arrows, `w` `b` `e`, `0` / `home`, `$` / `end`, `page-up` / `ctrl-b`, `page-down` / `ctrl-f`, `ctrl-u`, `ctrl-d`, `g` / `ctrl-home`, `shift-g` / `ctrl-end`, `v` / `space` mark, `shift-v`, `o`, `n`, `y` / `enter` copy, `/` search, `q`, `esc` | Keyboard caret and mark over the transcript. Exact semantics of `shift-v`, `o`, `n` Unverified (only the key matches were read). | `codex-rs/tui/src/transcript_view/select_mode.rs:196-310`, `codex-rs/tui/src/app/input/select_mode.rs:14-69` |
| (none) | Transcript copy mode: `k` / `j` / `g` / `shift-g` (mapped to up / down / home / end), `esc`, `enter` or a copy key, `page-up` / `page-down` | Pick a response to copy. | `codex-rs/tui/src/transcript_view/copy_mode.rs:69-85` |
| (none) | Transcript search: `esc` / `ctrl-c` cancel, `enter` accept, `ctrl-n` / `ctrl-p` next / previous, `page-up` / `page-down` pass through | Search field editing in the transcript. | `codex-rs/tui/src/transcript_view/search.rs:195-231` |
| `resume_picker.toggle_transcript` | `ctrl-t` | Resume picker: open selected session transcript preview. | `codex-rs/tui/src/keymap/chords.rs:39-44`, `codex-rs/tui/src/resume_picker.rs:1684-1704` |
| `resume_picker.toggle_expansion` | `ctrl-e` | Resume picker: toggle selected row expansion. | `codex-rs/tui/src/resume_picker.rs:1691-1711` |
| `resume_picker.toggle_density` | `ctrl-o` | Resume picker: toggle comfortable / dense layout. | `codex-rs/tui/src/resume_picker.rs:1712-1725` |
| (none) | Resume picker: `ctrl-c` exit, `tab` / `shift-tab` toolbar focus, `backspace`, typed chars, `ctrl-a` archive | Other resume picker keys (navigation itself uses the `list` keymap). | `codex-rs/tui/src/resume_picker.rs:1633-1636`, `codex-rs/tui/src/resume_picker.rs:1671-1681`, `codex-rs/tui/src/resume_picker.rs:1806-1850` |
| (none) | Question (request_user_input) overlay: `ctrl-p` / `page-up`, `ctrl-n` / `page-down`, `ctrl-h` / `left`, `ctrl-l` / `right`, `up` / `k`, `down` / `j`, `space`, `backspace` / `delete`, `tab`, `enter`, `1` / `2`, `esc`, `ctrl-c` | Question navigation, option selection, notes. Exact per-key semantics Unverified beyond the key matches. | `codex-rs/tui/src/bottom_pane/request_user_input/mod.rs:1136-1158`, `codex-rs/tui/src/bottom_pane/request_user_input/mod.rs:1189-1367` |
| (none) | MCP elicitation form: `ctrl-p` / `page-up`, `ctrl-n` / `page-down`, `left` / `ctrl-h`, `right` / `ctrl-l`, `up` / `k`, `down` / `j`, `backspace` / `delete` clear, `space` select, `enter` accept, `esc` | Field navigation and option selection. | `codex-rs/tui/src/bottom_pane/mcp_server_elicitation.rs:1524-1625` |
| (none) | Presets (quick dial) menu: `0`-`9`, `n`, `s`, `e`, `d`, `esc` | Run a slot / menu actions. Meanings of `n` `s` `e` `d` Unverified. | `codex-rs/tui/src/chatwidget/quick_dials.rs:536-566` |
| (none) | Pane resize mode: `left` / `h`, `right` / `l` (1 step), `shift-left` / `shift-right` (10 steps), `enter` / `esc` finish | Keyboard divider resize after `global.resize_panes`. | `codex-rs/tui/src/app/side_pane.rs:255-259` |
| (none) | Read-only thread view: `esc` opens agents overview; `q` or `ctrl-c` quits; `f` forks (external-writer view); `r` recovers, `u` unarchives | Keys when the displayed thread is read-only. | `codex-rs/tui/src/app/input.rs:500-545` |
| (none) | Provider-error state: `c` continue, `n` new session, `esc` resume picker | Keys when the session shows a provider error. | `codex-rs/tui/src/app/input.rs:474-499` |
| (none) | `ctrl-r`, `ctrl-u` while a bottom-pane view is active (not the warnings view) | Not forwarded to the active view (fall through to the chat layer). | `codex-rs/tui/src/chatwidget/interaction.rs:179-205` |

Keys the brief asked about that ARE in the keymap (remappable): `ctrl-t` = `global.open_transcript` / `pager.close_transcript`; `ctrl-g` = `global.open_external_editor`; `alt-enter`, `ctrl-j`, `shift-enter` = `editor.insert_newline`; `esc` while running = `chat.interrupt_turn`.

---

## Part B — TUI-related config keys

### B.1 `[tui]` table

Struct `Tui`: `codex-rs/config/src/types.rs:921-1105` (unknown fields denied in the schema, `codex-rs/config/src/types.rs:919-920`).

| Config key | Type / allowed values | Default | Effect | Evidence |
|---|---|---|---|---|
| `tui.default_hosts` | map project -> map user -> host string | empty | Preferred hosts for new conversations; user config only | `codex-rs/config/src/types.rs:922-925` |
| `tui.notifications` | bool, or list of strings | `true` | Enable desktop notifications from the TUI (list form = custom selection) | `codex-rs/config/src/types.rs:753-762`, `codex-rs/config/src/types.rs:842-847` |
| `tui.notification_method` | `auto`, `osc9`, `osc777`, `bel` | `auto` | Terminal notification method | `codex-rs/config/src/types.rs:766-772`, `codex-rs/config/src/types.rs:849-852` |
| `tui.notification_condition` | `unfocused`, `always` | `unfocused` | Notify only while the terminal is unfocused, or always | `codex-rs/config/src/types.rs:787-793`, `codex-rs/config/src/types.rs:854-857` |
| `tui.animations` | bool | `true` | Master switch for animations (welcome, shimmer, spinners) | `codex-rs/config/src/types.rs:930-933` |
| `tui.screen_reader_detection_done` | bool (optional) | unset | Records the one-time screen-reader detection; either value skips detection | `codex-rs/config/src/types.rs:935-936` |
| `tui.effects.starfield` | bool | `true` | Animate the composer starfield | `codex-rs/config/src/tui_effects.rs:11-36` |
| `tui.effects.shimmer` | bool | `true` | Shimmer status and loading text | `codex-rs/config/src/tui_effects.rs:11-36` |
| `tui.effects.welcome` | bool | `true` | Animate the welcome artwork | `codex-rs/config/src/tui_effects.rs:11-36` |
| `tui.effects.effort` | bool | `true` | Animate reasoning-effort changes in composer and footer | `codex-rs/config/src/tui_effects.rs:11-36` |
| `tui.effects.progress` | bool | `true` | Animate activity bullets and loading spinners | `codex-rs/config/src/tui_effects.rs:11-36` |
| `tui.effects.title` | bool | `true` | Blink the terminal-title indicator when user action is required | `codex-rs/config/src/tui_effects.rs:11-36` |
| `tui.rendering.mermaid` | bool | `true` | Render Mermaid code blocks as diagrams | `codex-rs/config/src/tui_rendering.rs:11-30` |
| `tui.rendering.math` | bool | `true` | Render math with Unicode notation | `codex-rs/config/src/tui_rendering.rs:11-30` |
| `tui.rendering.tables` | bool | `true` | Render pipe tables, including inside Markdown fences | `codex-rs/config/src/tui_rendering.rs:11-30` |
| `tui.rendering.lists` | bool | `true` | Render bullets and task-list markers as Unicode symbols | `codex-rs/config/src/tui_rendering.rs:11-30` |
| `tui.show_tooltips` | bool | `true` | Show startup tooltips on the welcome screen | `codex-rs/config/src/types.rs:946-949` |
| `tui.show_server_version_notice` | bool | `true` | Show notices about connected app-server version differences | `codex-rs/config/src/types.rs:951-954` |
| `tui.auto_recap` | bool | `true` | Generate automatic recaps when the terminal is unfocused (`/recap` stays available) | `codex-rs/config/src/types.rs:956-959` |
| `tui.disable_paste_burst` | bool (optional) | `false` | Disable burst-paste detection for typed input; overrides the legacy top-level key | `codex-rs/config/src/types.rs:961-965` |
| `tui.vim_mode_default` | bool | `false` | Start the composer in Vim Normal mode | `codex-rs/config/src/types.rs:967-970` |
| `tui.question_esc_back` | bool | `true` | Esc returns from async questions to the composer, preserving the answer draft | `codex-rs/config/src/types.rs:972-974` |
| `tui.raw_output_mode` | bool | `false` | Start in raw scrollback mode | `codex-rs/config/src/types.rs:976-979` |
| `tui.fullscreen_transcript` | bool | `true` | TUI owns the fullscreen transcript (scrolling, selection, search); alternate-screen restrictions take precedence | `codex-rs/config/src/types.rs:981-984` |
| `tui.collapse_turn_details` | bool | `false` | Summarize tool calls and collapse completed turns in the fullscreen transcript | `codex-rs/config/src/types.rs:986-988` |
| `tui.sidebar_width_percent` | integer 1-99 (optional) | one third | Preferred docked sidebar width | `codex-rs/config/src/types.rs:990-993` |
| `tui.mouse_scroll_speed` | finite float > 0 (optional) | `1.0` | Mouse wheel multiplier for transcript scrolling | `codex-rs/config/src/types.rs:995-999`, `codex-rs/config/src/tui_mouse_scroll.rs:15-26` |
| `tui.copy_on_select` | `auto`, `always`, `never` | `auto` | Copy mouse selections on release; `auto` is on except in terminals known to forward native copy | `codex-rs/config/src/types.rs:830-838`, `codex-rs/config/src/types.rs:1001-1006` |
| `tui.copy_on_select_clear_selection` | bool | `false` | Deselect read-only text after copy-on-select delivers | `codex-rs/config/src/types.rs:1008-1012` |
| `tui.right_click_paste` | `auto`, `on`, `off` | `auto` | Right-click text paste fallback in fullscreen (auto = Windows/WSL/Linux) | `codex-rs/config/src/types.rs:817-825`, `codex-rs/config/src/types.rs:1014-1018` |
| `tui.alternate_screen` | `auto`, `always`, `never` | `auto` | Alternate screen buffer use; `never` = inline mode, preserves scrollback | `codex-rs/config/src/types.rs:1020-1026`, `codex-rs/protocol/src/config_types.rs:659-667` |
| `tui.status_line` | list of item ids (optional) | `model-with-reasoning`, `current-dir`, `thread-name` | Ordered status line items (ids in B.3) | `codex-rs/config/src/types.rs:1028-1033` |
| `tui.status_line_provider` | `"default"` or `{ server, tool }` (optional) | unset | Built-in status line, or an MCP server tool as provider | `codex-rs/config/src/types.rs:899-916`, `codex-rs/config/src/types.rs:1035-1036` |
| `tui.status_line_use_colors` | bool | `true` | Color status line items from the active syntax theme | `codex-rs/config/src/types.rs:1038-1041` |
| `tui.terminal_title` | list of item ids (optional) | `activity`, `thread-name`, `project-name` | Ordered terminal window/tab title items (ids in B.3) | `codex-rs/config/src/types.rs:1043-1050` |
| `tui.theme` | string, kebab-case (optional) | auto light/dark detection | Syntax highlighting theme; custom themes in `$CODEX_HOME/themes` | `codex-rs/config/src/types.rs:1052-1057` |
| `tui.pet` | string (optional) | unset | Pet id preselected in the pet picker; custom pets at `CODEX_HOME/pets/<id>/pet.json` | `codex-rs/config/src/types.rs:1059-1063` |
| `tui.pet_anchor` | `composer`, `screen-bottom` | `composer` | Vertical anchor of the terminal pet | `codex-rs/config/src/types.rs:806-812`, `codex-rs/config/src/types.rs:1065-1069` |
| `tui.session_picker_view` | `comfortable`, `dense` (optional) | `dense` | Layout of resume/fork picker results | `codex-rs/config/src/types.rs:96-100`, `codex-rs/config/src/types.rs:1071-1073` |
| `tui.agents_overview_grouping` | `project`, `status`, `model` | `project` | Last selected grouping in the Agent Command Center | `codex-rs/config/src/types.rs:76-81`, `codex-rs/config/src/types.rs:1075-1077` |
| `tui.resume_cwd` | `current`, `session` (optional) | unset = prompt when directories differ | Working directory used when resuming or forking | `codex-rs/config/src/types.rs:120-125`, `codex-rs/config/src/types.rs:1079-1082` |
| `tui.keymap` | table (Part A) | built-in defaults | Keybinding overrides | `codex-rs/config/src/types.rs:1084-1089` |
| `tui.presets` | map digit `0`-`9` -> `{ input, label? }` | empty | Saved inputs (prompts or slash commands). `input` nonempty, at most 8,000 UTF-8 bytes, may not start with `!` | `codex-rs/config/src/types.rs:873-896`, `codex-rs/config/src/types.rs:1091-1093` |
| `tui.model_availability_nux` | map model slug -> count | empty | Persisted count of startup availability NUX shown per model | `codex-rs/config/src/types.rs:861-866`, `codex-rs/config/src/types.rs:1095-1097` |
| `tui.terminal_resize_reflow_max_rows` | integer >= 0 (optional) | terminal-specific; fallback 1,000 | Row cap for resize-reflow replay; `0` keeps all rows | `codex-rs/config/src/types.rs:868`, `codex-rs/config/src/types.rs:1099-1104` |

### B.2 Top-level and other keys that affect the TUI

`ConfigToml`: `codex-rs/config/src/config_toml.rs:177-588`.

| Config key | Type / allowed values | Default | Effect | Evidence |
|---|---|---|---|---|
| `notify` | list of strings (argv) | unset | External command spawned for end-user notifications | `codex-rs/config/src/config_toml.rs:255-258` |
| `history.persistence` | `save-all`, `none` | `save-all` | Whether history entries are written to `history.jsonl` | `codex-rs/config/src/types.rs:224-245`, `codex-rs/config/src/config_toml.rs:380-382` |
| `history.max_bytes` | integer (optional) | unset | Max history file size; oldest entries dropped | `codex-rs/config/src/types.rs:224-236` |
| `file_opener` | `vscode`, `vscode-insiders`, `windsurf`, `cursor`, `none` | unset | URI scheme used to hyperlink file citations in model output | `codex-rs/config/src/types.rs:205-222`, `codex-rs/config/src/config_toml.rs:398-400` |
| `hide_agent_reasoning` | bool | `false` | Hide `AgentReasoning` events from the UI/output | `codex-rs/config/src/config_toml.rs:90-92`, `codex-rs/config/src/config_toml.rs:405-408` |
| `show_raw_agent_reasoning` | bool | `false` | Show raw reasoning content events | `codex-rs/config/src/config_toml.rs:410-412` |
| `model_reasoning_effort` | `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, `ultra`, `persistent`, or custom string | unset | Reasoning effort (also profile-settable) | `codex-rs/config/src/config_toml.rs:414`, `codex-rs/protocol/src/openai_models.rs:75-88` |
| `plan_mode_reasoning_effort` | same enum | unset | Reasoning effort override in Plan mode | `codex-rs/config/src/config_toml.rs:415` |
| `model_reasoning_summary` | `auto`, `concise`, `detailed`, `none` | Unverified (default variant not read) | Reasoning summary style | `codex-rs/config/src/config_toml.rs:416`, `codex-rs/protocol/src/config_types.rs:65-72` |
| `model_verbosity` | `low`, `medium`, `high` | unset | Responses API `text.verbosity` for GPT-5 models | `codex-rs/config/src/config_toml.rs:417-418`, `codex-rs/protocol/src/config_types.rs:92-97` |
| `personality` | enum | unset | Deprecated: `friendly` and `pragmatic` no longer select a style | `codex-rs/config/src/config_toml.rs:424-425` |
| `service_tier` | string (`default`, `priority`, `flex`; legacy `fast`) | unset | Service tier request id for new turns | `codex-rs/config/src/config_toml.rs:427-429` |
| `disable_paste_burst` | bool | unset | Legacy fallback for `tui.disable_paste_burst` | `codex-rs/config/src/config_toml.rs:553-554` |
| `check_for_update_on_startup` | bool | `true` | Check for updates on startup and show update prompts | `codex-rs/config/src/config_toml.rs:548-551` |
| `suppress_unstable_features_warning` | bool | unset | Suppress the warning about under-development features | `codex-rs/config/src/config_toml.rs:535-536` |
| `features` | table of feature key -> bool | per feature (Part E) | Central feature flags; unknown keys forbidden in schema | `codex-rs/config/src/config_toml.rs:529-533` |
| `log_dir` | absolute path | `$CODEX_HOME/log` | Log directory; setting it enables the TUI text log there | `codex-rs/config/src/config_toml.rs:391-396` |
| `project_doc_max_bytes` | integer | constant `DEFAULT_PROJECT_DOC_MAX_BYTES` (value not read) | Max total bytes of project instruction content | `codex-rs/config/src/config_toml.rs:82-84`, `codex-rs/config/src/config_toml.rs:345-347` |
| `project_doc_fallback_filenames` | list of strings | empty | Fallback filenames when `AGENTS.md` is missing | `codex-rs/config/src/config_toml.rs:86-88`, `codex-rs/config/src/config_toml.rs:349-351` |
| `audio.microphone`, `audio.speaker`, `audio.microphone_channel` | strings / channel selection | unset | Machine-local realtime audio device preferences for voice | `codex-rs/config/src/config_toml.rs:452-454`, `codex-rs/config/src/config_toml.rs:663-668` |
| `oss_provider` | string (`lmstudio`, `ollama`) | unset | Preferred local OSS provider | `codex-rs/config/src/config_toml.rs:586-587` |
| `notice.hide_gov_cloud_guidance` | bool | unset | AWS GovCloud guidance acknowledged | `codex-rs/config/src/types.rs:1131-1155` |
| `notice.hide_full_access_warning` | bool | unset | Full-access warning acknowledged | `codex-rs/config/src/types.rs:1131-1155` |
| `notice.hide_world_writable_warning` | bool | unset | Windows world-writable directories warning acknowledged | `codex-rs/config/src/types.rs:1131-1155` |
| `notice.fast_default_opt_out` | bool | unset | User opted out of Codex-managed fast defaults | `codex-rs/config/src/types.rs:1131-1155` |
| `notice.hide_rate_limit_model_nudge` | bool | unset | User opted out of the rate-limit model switch reminder | `codex-rs/config/src/types.rs:1131-1155` |
| `notice.hide_gpt5_1_migration_prompt` | bool | unset | Model migration prompt seen | `codex-rs/config/src/types.rs:1131-1155` |
| `notice."hide_gpt-5.1-codex-max_migration_prompt"` | bool | unset | gpt-5.1-codex-max migration prompt seen | `codex-rs/config/src/types.rs:1131-1155` |
| `notice.model_migrations` | map old slug -> new slug | empty | Acknowledged model migrations | `codex-rs/config/src/types.rs:1131-1155` |
| `notice.external_config_migration_prompts` | `{ home, home_last_prompted_at, projects, project_last_prompted_at }` | empty | Suppression state for external config migration prompts | `codex-rs/config/src/types.rs:1116-1127`, `codex-rs/config/src/types.rs:1131-1155` |
| `profiles.<name>.tui.session_picker_view` | `comfortable`, `dense` | unset | Per-profile TUI override; the profile `tui` table is a reduced `ProfileTui` | `codex-rs/config/src/profile_toml.rs:65`, `codex-rs/config/src/profile_toml.rs:82` |

`codex-rs/config.md` is a stub that points to web docs (`codex-rs/config.md:1-6`). A JSON schema exists at `codex-rs/core/config.schema.json` (listed, not read).

### B.3 Status line and terminal title item ids

| Config key | Allowed item ids (aliases in parentheses) | Evidence |
|---|---|---|
| `tui.status_line` | `model` (`model-name`), `model-with-reasoning`, `reasoning`, `current-dir`, `project-name` (`project`, `project-root`), `hostname`, `git-branch`, `pull-request-number`, `branch-changes`, `run-state` (`status`), `permissions`, `approval-mode` (`approval`), `context-remaining`, `context-used` (`context-usage`), `five-hour-limit`, `weekly-limit`, `codex-version`, `context-window-size`, `used-tokens`, `total-input-tokens`, `total-output-tokens`, `thread-credits`, `estimated-thread-cost`, `thread-id` (`session-id`), `fast-mode`, `daybreak`, `raw-output`, `thread-name`, `thread-title`, `workspace-headline`, `task-progress`, `profile`, `provider` (`model-provider`). Ids without an explicit `to_string` are the kebab-case of the enum variant. | `codex-rs/tui/src/bottom_pane/status_line_setup.rs:55-145` |
| `tui.terminal_title` | `app-name`, `project-name` (`project`), `current-dir`, `activity` (`spinner`), `run-state` (`status`), `thread-name`, `thread-title` (`thread`), `git-branch`, `context-remaining`, `context-used` (`context-usage`), `five-hour-limit`, `weekly-limit`, `codex-version`, `used-tokens`, `total-input-tokens`, `total-output-tokens`, `thread-credits`, `estimated-thread-cost`, `thread-id` (`session-id`), `fast-mode`, `daybreak`, `model` (`model-name`), `model-with-reasoning`, `reasoning`, `task-progress` | `codex-rs/tui/src/bottom_pane/title_setup.rs:31-89` |

---

## Part C — CLI flags, subcommands and headless modes

No verified content. See `## NOT COVERED`.

---

## Part D — Extension surfaces in the TUI (partial)

### D.1 Slash commands (complete list of the enum)

Evidence for the whole table: enum `codex-rs/tui/src/slash_command.rs:12-91`; descriptions `codex-rs/tui/src/slash_command.rs:95-166`; inline-args set `codex-rs/tui/src/slash_command.rs:175-204`; side-conversation set `codex-rs/tui/src/slash_command.rs:207-226`; during-task set `codex-rs/tui/src/slash_command.rs:256-322`; visibility `codex-rs/tui/src/slash_command.rs:324-332`; flag gating `codex-rs/tui/src/bottom_pane/slash_commands.rs:1-200`. "Gating" names the `BuiltinCommandFlags` field; the mapping from each flag to a `Feature::` id was not traced (Unverified).

| Command (aliases) | Description (short quote) | During task? | Gating / visibility |
|---|---|---|---|
| `/model` | "choose what model and reasoning effort to use" | yes | service-tier commands are listed after it when enabled |
| `/presets` | "run or save reusable prompts and slash commands" | yes | |
| `/daybreak` | "turn Daybreak on or off" | yes | `daybreak_command_description` set |
| `/ide` | "include current selection, open files, and other context from your IDE" | yes | |
| `/permissions` | "choose what Codex is allowed to do" | yes | |
| `/keymap` | "remap TUI shortcuts" | no | |
| `/vim` | "toggle Vim mode for the composer" | no | |
| `/setup-default-sandbox` | "set up elevated agent sandbox" | no | `allow_elevate_sandbox` |
| `/experimental` | "toggle experimental features" | no | |
| `/approve` | "approve one retry of a recent auto-review denial" | yes | |
| `/memories` | "configure memory use and generation" | no | |
| `/skills` | "use skills to improve how Codex performs specific tasks" | yes | |
| `/import` | "import setup, this project, and recent chats from Claude Code" | no | |
| `/hooks` | "view and manage lifecycle hooks" | yes | |
| `/review` | "review my current changes and find issues" | no | |
| `/rename` | "rename the current thread" | yes | |
| `/new` | "start a new chat during a conversation" | no | |
| `/archive` | "archive this session" | yes | |
| `/delete` | "permanently delete this session" | no | |
| `/resume` | "resume a saved chat" | yes | |
| `/fork` | "fork the current chat" | no | |
| `/worktree` | "start or continue a conversation in a new worktree" | no | `worktrees_enabled` |
| `/app` | "continue this session in the Desktop app" | yes | macOS and Windows builds only |
| `/init` | "create an AGENTS.md file with instructions for Codex" | no | |
| `/compact` | "summarize conversation to prevent hitting the context limit" | no | |
| `/config` | "configure Codex preferences" | no | |
| `/recap` | "summarize the current conversation now" | no | |
| `/plan` | "switch to Plan mode" | no | `collaboration_modes_enabled` |
| `/voice` | "start or stop voice; use /voice settings to choose a voice" | yes | `voice_command_enabled` |
| `/goal` | "set or view the goal for a long-running task" | yes | `goal_command_enabled`; lookup also accepts `g` + one or more `o` + `al` |
| `/agents` | "open the agent command center" | yes | |
| `/side`, `/btw` | "start a side conversation" | yes | |
| `/copy` | "copy the last response or part of it" | yes | hidden on Android builds |
| `/export` | "export the conversation as markdown" | no | |
| `/raw` | "toggle raw scrollback mode for copy-friendly terminal selection" | yes | |
| `/tui` | "choose the TUI mode for the next launch" | no | |
| `/diff` | "show git diff (including untracked files)" | yes | |
| `/mention` | "mention a file" | yes | inserts `@` (`codex-rs/tui/src/chatwidget/slash_dispatch.rs:526-528`) |
| `/status` | "show current session configuration and token usage" | yes | |
| `/daemon` | "Manage the local background server" | yes | |
| `/rc` (`/remote`) | "manage remote control for the local background server" | yes | |
| `/warnings` | "view retained warnings and diagnostic details" | yes | |
| `/cd` | "change the current working directory" | no | |
| `/pwd` (`/cwd`) | "show the current working directory" | yes | |
| `/usage` | "view account usage or use a usage limit reset" | yes | `token_activity_command_enabled` (popup) |
| `/debug-config` | "show config layers and requirement sources for debugging" | yes | |
| `/title` | "configure which items appear in the terminal title" | yes | |
| `/statusline` | "configure which items appear in the status line" | yes | |
| `/theme` | "choose a syntax highlighting theme" | no | |
| `/pets` (`/pet`) | "choose or hide the terminal pet" | no | |
| `/mcp` | "list MCP tools; /mcp verbose or /mcp login <name> [--environment <id>]" | yes | |
| `/apps` | "manage apps" | yes | `connectors_enabled` |
| `/plugins` | "browse plugins" | yes | `plugins_command_enabled` |
| `/logout` | "log out of Codex" | no | |
| `/quit`, `/exit` | "exit Codex" | yes | |
| `/feedback` | "send logs to maintainers or save a ZIP" | yes | |
| `/rollout` | "print the rollout file path" | yes | debug builds only |
| `/ps` | "list background terminals" | yes | |
| `/stop` (`/clean`) | "stop all background terminals" | yes | |
| `/clear` | "clear the terminal and start a new chat" | no | |
| `/test-approval` | "test approval request" | yes | debug builds only |
| `/subagents` | "switch between this session's subagents" | yes | |
| `/debug-m-drop` | "DO NOT USE" | no | dispatch shows a "Memory maintenance" stub (`codex-rs/tui/src/chatwidget/slash_dispatch.rs:603-608`) |
| `/debug-m-update` | "DO NOT USE" | no | same |

Inside a side conversation only `/copy`, `/agents`, `/export`, `/raw`, `/diff`, `/mention`, `/status`, `/daemon`, `/rc`, `/warnings`, `/pwd`, `/usage`, `/ide`, `/rename` remain available (`codex-rs/tui/src/slash_command.rs:207-226`).

### D.2 MCP

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| MCP tools list | Prints an "MCP Tools" history cell: per server status (enabled / disabled with reason), auth status ("Unsupported", "Not logged in", "Bearer token", ...), and in verbose mode command, cwd, env or URL. Empty state: "No MCP servers configured." with a docs link. | `/mcp`, `/mcp verbose` | `codex-rs/tui/src/chatwidget/slash_dispatch.rs:609-611`, `codex-rs/tui/src/chatwidget/slash_dispatch.rs:876-878`, `codex-rs/tui/src/history_cell/mcp.rs:44-47`, `codex-rs/tui/src/history_cell/mcp.rs:445-555` |
| MCP OAuth login | Sends `StartMcpLogin { name, environment_id, thread_id }`; needs an active session ("MCP sign-in requires an active session."). Completion arrives as `McpServerOauthLoginCompleted`. | `/mcp login <name> [--environment <id>]` | `codex-rs/tui/src/chatwidget/slash_dispatch.rs:879-925`, `codex-rs/tui/src/app/event_dispatch.rs:2028`, `codex-rs/tui/src/app_event.rs:1358-1366` |
| Startup status | Status header "Booting MCP server: <name>" or "Starting MCP servers (done/total): ...". Failures: "MCP client for `<server>` failed to start", "MCP startup incomplete (failed: ...)", "MCP startup interrupted...". Diagnostics are retained in history and the warnings viewer. | Automatic on per-server startup notifications | `codex-rs/tui/src/chatwidget/mcp_startup.rs:1-20`, `codex-rs/tui/src/chatwidget/mcp_startup.rs:100-112`, `codex-rs/tui/src/chatwidget/mcp_startup.rs:151-162`, `codex-rs/tui/src/chatwidget/mcp_startup.rs:225-250` |
| Tool call rendering | History cell with verb "Calling" / "Called" / "Failed" plus tool name; result preview shares a three-row budget, full text in the expanded transcript; images shown as "Returned image"; errors as "Error: ...". | Automatic on MCP tool calls | `codex-rs/tui/src/history_cell/mcp.rs:1-5`, `codex-rs/tui/src/history_cell/mcp.rs:167-169`, `codex-rs/tui/src/history_cell/mcp.rs:251-281`, `codex-rs/tui/src/history_cell/mcp.rs:356-360` |
| Elicitation | Form/approval overlay for MCP server elicitation. Approval options: "Allow", "Allow for this session", "Always allow" (when the request metadata supports that persist mode), "Deny", "Cancel". Feature `tool_call_mcp_elicitation` is stable, default on. | Automatic on server request | `codex-rs/tui/src/bottom_pane/mcp_server_elicitation.rs:243-289`, `codex-rs/tui/src/bottom_pane/mcp_server_elicitation.rs:383-391`, `codex-rs/features/src/lib.rs:2371-2376` |
| Lazy stdio startup | Feature `mcp_lazy_stdio_startup`, stable, default on. Behaviour not traced (Unverified). | config `[features]` | `codex-rs/features/src/lib.rs:1831-1836` |
| MCP config keys | `mcp_servers`, `mcp_oauth_credentials_store` (`auto`, `file`, `keyring`), `mcp_oauth_callback_port`, `mcp_oauth_callback_url`, `mcp_optional_startup_grace_ms`. Field docs not read beyond names. | `config.toml` | `codex-rs/config/src/config_toml.rs:310-338`, `codex-rs/config/src/types.rs:154-168` |

### D.3 Plugins and marketplaces

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Plugin browser | "Plugins" popup with marketplace tabs: "OpenAI Curated", "Workspace", "Shared with me", "Shared with me (link)", "Local". Loading and error states per tab. Disabled state: "Plugins are disabled." / "Enable the plugins feature to use /plugins." Feature `plugins` is stable, default on. | `/plugins` | `codex-rs/tui/src/chatwidget/slash_dispatch.rs:615-617`, `codex-rs/tui/src/chatwidget/plugins.rs:67-68`, `codex-rs/tui/src/chatwidget/plugin_catalog.rs:132-136`, `codex-rs/tui/src/chatwidget/plugin_catalog.rs:172-193`, `codex-rs/tui/src/chatwidget/plugin_catalog.rs:348-353`, `codex-rs/features/src/lib.rs:1957-1962` |
| Install / uninstall | Progress views "Installing plugin...", "Uninstalling plugin..."; results "Installed <name> plugin.", "Uninstalled <name> plugin." | From the plugin detail view | `codex-rs/tui/src/chatwidget/plugin_catalog.rs:526-548`, `codex-rs/tui/src/chatwidget/plugins.rs:464-476`, `codex-rs/tui/src/chatwidget/plugins.rs:802-803` |
| Marketplace add / remove / upgrade | "Add marketplace" prompt ("Examples: owner/repo, git URL, ./marketplace"); remove with confirmation; upgrade of configured Git marketplaces. | From `/plugins` | `codex-rs/tui/src/chatwidget/plugins.rs:288-291`, `codex-rs/tui/src/chatwidget/plugins.rs:524-573`, `codex-rs/tui/src/chatwidget/plugins.rs:620-674`, `codex-rs/tui/src/chatwidget/plugin_catalog.rs:389-435` |
| Post-install app setup | Follow-up flow "App setup n/total" asking the user to install required apps on ChatGPT ("Install on ChatGPT", "I've installed it", "Skip remaining app setup"). | Automatic after plugin install | `codex-rs/tui/src/chatwidget/plugins.rs:863-950`, `codex-rs/tui/src/chatwidget/plugins.rs:993-1004` |
| Related features | `remote_plugin` (stable, on), `plugin_sharing` (stable, on), `plugin_hooks` (removed). | `[features]` | `codex-rs/features/src/lib.rs:2059-2064`, `codex-rs/features/src/lib.rs:2071-2076`, `codex-rs/features/src/lib.rs:1987-1992` |
| Config | `[plugins]` and `[marketplaces.<name>]` tables exist. Fields not read. | `config.toml` | `codex-rs/config/src/config_toml.rs:521-527`, `codex-rs/config/src/types.rs:1162-1319` |

### D.4 Apps / connectors

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Apps directory | Searchable list of installed and available apps ("Installed", "Installed · Disabled", "Can be installed"); header "Use $ to insert an installed app into your prompt." Disabled state: "Apps are disabled." Feature `apps` is stable, default on. | `/apps` | `codex-rs/tui/src/chatwidget/slash_dispatch.rs:612-614`, `codex-rs/tui/src/chatwidget/connectors.rs:169-170`, `codex-rs/tui/src/chatwidget/connectors.rs:219-273`, `codex-rs/tui/src/chatwidget/connectors.rs:349-392`, `codex-rs/features/src/lib.rs:1783-1788` |
| App link view | Per-app screen: "Install on ChatGPT" / "Manage on ChatGPT", "Enable app" / "Disable app", then a confirmation step ("I already Installed it", "I already signed in", "I finished"). Opens the browser; shows the sign-in or setup URL. | Selecting an app; also used for sign-in and action-required elicitations | `codex-rs/tui/src/bottom_pane/app_link_view.rs:166-199`, `codex-rs/tui/src/bottom_pane/app_link_view.rs:304-331`, `codex-rs/tui/src/bottom_pane/app_link_view.rs:520-637` |
| `$` app mentions | Thread-authorized installed-app mentions, refreshed independently from the discovery directory; refreshed when the `codex_apps` MCP server becomes ready. | Type `$` in the composer | `codex-rs/tui/src/chatwidget/connector_mentions.rs:1-12`, `codex-rs/tui/src/chatwidget/mcp_startup.rs:230-232`, `codex-rs/tui/src/keymap.rs:2979-2982` |

### D.5 Skills

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Skills menu | Two actions: "List skills" ("Tip: press $ to open this list directly") and "Enable/Disable Skills". | `/skills` | `codex-rs/tui/src/chatwidget/slash_dispatch.rs:529-531`, `codex-rs/tui/src/chatwidget/skills.rs:34-64` |
| Enable / disable view | "Enable/Disable Skills" with search ("Type to search skills"); "Turn skills on or off. Your changes are saved automatically." | `/skills` then "Enable/Disable Skills" | `codex-rs/tui/src/bottom_pane/skills_toggle_view.rs:37`, `codex-rs/tui/src/bottom_pane/skills_toggle_view.rs:67-71` |
| `$skill` mention popup | Mention popup for skills (items tagged "[Skill]" in tests); handled with fixed popup keys. | Type `$` in the composer | `codex-rs/tui/src/bottom_pane/chat_composer.rs:2354-2430`, `codex-rs/tui/src/bottom_pane/skill_popup.rs:531-538` |
| Skill scopes | `User`, `Repo`, `System`, `Admin`. | n/a | `codex-rs/protocol/src/protocol.rs:4347-4352` |
| Skill locations | Skills directory name is `skills`; the bundled installer sample installs to `$CODEX_HOME/skills/<skill-name>`. Full root list not traced (Unverified). | n/a | `codex-rs/skills/src/lib.rs:61`, `codex-rs/skills/src/assets/samples/skill-installer/SKILL.md:48` |
| Related features | `skill_mcp_dependency_install` (stable, on), `skill_env_var_dependency_prompt` (removed). | `[features]` | `codex-rs/features/src/lib.rs:2149-2154`, `codex-rs/features/src/lib.rs:2173-2178` |
| Docs | `docs/skills.md` is a 3-line stub linking to web docs. | n/a | `docs/skills.md:1-3` |

### D.6 Hooks

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Hooks browser | "Lifecycle hooks from config and enabled plugins." Table columns Installed / Active / Review / Description per event; detail rows Matcher, Source, Command or MCP Server / MCP Tool or Handler (Prompt / Agent), Timeout, Context; toggles save automatically. Feature `hooks` is stable, default on. | `/hooks` | `codex-rs/tui/src/chatwidget/slash_dispatch.rs:536-538`, `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:265-315`, `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:462-513`, `codex-rs/features/src/lib.rs:1577-1582` |
| Trust status | "Managed" (always on), "Trusted", "New hook - review required", "Modified since last trusted - review required". | Shown in the browser | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:551`, `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:665-668` |
| Startup hook review | Prompt "Hooks need review" ("Hooks can run outside the sandbox after you trust them.") with "Review hooks", "Trust all and continue", "Continue without trusting (hooks won't run)". | Automatic at startup when untrusted or modified hooks exist | `codex-rs/tui/src/startup_hooks_review.rs:1-1`, `codex-rs/tui/src/startup_hooks_review.rs:238-276` |
| Hook run rendering | Hook runs are quieter than tool calls: hidden until revealed, shown in the compact activity summary, no transcript artifact for quiet successes; model-facing hook context never appears in the TUI. | Automatic | `codex-rs/tui/src/history_cell/hook_cell.rs:1-10` |
| Config shape | `[hooks]`: event name -> list of matcher groups `{ matcher?, hooks = [...] }`, plus `state.<id> = { enabled?, trusted_hash?, trusted_content_hash? }`. A separate `HooksFile { description?, hooks }` shape exists. | `config.toml` and hook files | `codex-rs/config/src/hook_config.rs:14-38`, `codex-rs/protocol/src/hooks.rs:9-38`, `codex-rs/protocol/src/hooks.rs:141-146` |
| Handler types | `type = "command"` (`command`, `commandWindows`, `timeout`, `async`, `statusMessage`, `additionalContextLimit`), `type = "mcp_tool"` (`server`, `tool`, `input`, `timeout`, `statusMessage`), `type = "prompt"`, `type = "agent"` (both with no fields). | hook config | `codex-rs/protocol/src/hooks.rs:150-188`, `codex-rs/protocol/src/protocol.rs:1861-1866` |
| Sources | `System`, `User`, `Project`, `Mdm`, `SessionFlags`, `Plugin`, `CloudRequirements`, `CloudManagedConfig`, `LegacyManagedConfigFile`, `LegacyManagedConfigMdm`, `Unknown`. Line range is the read window, enum position inside it not pinned. | n/a | `codex-rs/protocol/src/protocol.rs:1858-1900` |

Hook events (enum `codex-rs/protocol/src/protocol.rs:1842-1857`; config keys `codex-rs/protocol/src/hooks.rs:9-38`):

| Event | When it fires (TUI description) | Evidence |
|---|---|---|
| `PreToolUse` | "Before a tool executes" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:693` |
| `PermissionRequest` | "When permission is requested" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:694` |
| `PostToolUse` | "After a tool executes" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:695` |
| `PreCompact` | "Before context compaction" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:696` |
| `PostCompact` | "After context compaction" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:697` |
| `PreModelRequest` | "Before a model request" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:698` |
| `PostModelRequest` | "After a model request, including failures" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:699` |
| `SessionStart` | "When a new session starts" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:700` |
| `SessionEnd` | "Right before a session ends" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:701` |
| `UserPromptSubmit` | "When the user submits a prompt" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:702` |
| `SubagentStart` | "When a subagent is created" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:703` |
| `SubagentStop` | "Right before a subagent ends its turn" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:704` |
| `Stop` | "Right before Codex ends its turn" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:705` |
| `Interrupt` | "Right before an interrupted turn is aborted" | `codex-rs/tui/src/bottom_pane/hooks_browser_view.rs:706` |

### D.7 Presets (quick dials)

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Presets menu | Saved inputs keyed by digit `0`-`9`; each is a prompt or slash command (not a `!` shell command), at most 8,000 bytes, optional label. Stored in `[tui.presets]`. | `/presets`, `chat.open_presets` (default `leader p`), then a digit | `codex-rs/tui/src/chatwidget/slash_dispatch.rs:379-381`, `codex-rs/config/src/types.rs:873-896`, `codex-rs/config/src/types.rs:1091-1093`, `codex-rs/tui/src/keymap/chords/leader_defaults.rs:36`, `codex-rs/tui/src/chatwidget/quick_dials.rs:536-566` |
| Custom prompts from a prompts directory | Unverified. Whether user prompts loaded from a prompts directory still exist was not checked. | n/a | n/a |

### D.8 Memories

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Memories settings popup | "configure memory use and generation". Feature key `memories` (`Feature::MemoryTool`) is stable, default OFF. UI contents not read. | `/memories` | `codex-rs/tui/src/chatwidget/slash_dispatch.rs:481-483`, `codex-rs/features/src/lib.rs:1505-1510` |
| Memory tuning constants | Defaults: max rollouts per startup 2, max rollout age 10 days, min rollout idle 6 hours, min rate-limit remaining 25 percent, max raw memories for consolidation 256, max unused days 30. | `[memories]` (fields not read) | `codex-rs/config/src/types.rs:58-63` |

### D.9 Experimental features menu (`/experimental`)

`/experimental` opens the experimental popup (`codex-rs/tui/src/chatwidget/slash_dispatch.rs:475-477`). The menu is defined as features whose stage is `Stage::Experimental { name, menu_description, announcement }` (`codex-rs/features/src/lib.rs:55-70`). The registry contains exactly 6 such features. Whether the popup filters further (platform, auth) was not read.

| Feature key | Menu name | Menu description (short) | Default | Evidence |
|---|---|---|---|---|
| `analytics_plan_history` | Analytics plan history | "Preview five-hour and weekly allowance history for consumer accounts in /analytics." | `false` | `codex-rs/features/src/lib.rs:1156-1165` |
| `tui_extensions_statusline` | Custom status line | "Restart the TUI, then use /statusline." | `false` | `codex-rs/features/src/lib.rs:1190-1199` |
| `login_shell_package_path` | Bundled tools in login shells | "Keep bundled tools such as ripgrep available when login shell startup resets PATH." | `false` | `codex-rs/features/src/lib.rs:1279-1288` |
| `network_proxy` | Network proxy | "Apply network proxy restrictions to sandboxed sessions that already have network access." | `false` | `codex-rs/features/src/lib.rs:1673-1682` |
| `respect_system_proxy` | System proxy | "Use macOS or Windows system proxy settings for Codex requests." | `false` | `codex-rs/features/src/lib.rs:1695-1704` |
| `prevent_idle_sleep` | Prevent sleep while running | "Keep your computer awake while Codex is running a thread." Experimental only on macOS, Linux, Windows; otherwise under development. | `false` | `codex-rs/features/src/lib.rs:2455-2472` |

### D.10 Other surfaces (only what was touched)

| Feature | What it does | How invoked | Evidence |
|---|---|---|---|
| Status-line provider via MCP | `tui.status_line_provider = { server, tool }` selects an MCP tool as the status line source; gated by experimental feature `tui_extensions_statusline` (default off). Reader is notified when the MCP server becomes ready. Reader internals not read. | `config.toml`, `/statusline` | `codex-rs/config/src/types.rs:899-916`, `codex-rs/features/src/lib.rs:1190-1199`, `codex-rs/tui/src/chatwidget/mcp_startup.rs:225-229` |
| `/init` | Submits a bundled prompt (`assets/prompt_for_init_command.md`) asking the model to create `AGENTS.md`. | `/init` | `codex-rs/tui/src/chatwidget/slash_dispatch.rs:331-334` |
| `/import` | Opens external agent config migration ("import setup, this project, and recent chats from Claude Code"). | `/import` | `codex-rs/tui/src/chatwidget/slash_dispatch.rs:532-535`, `codex-rs/tui/src/slash_command.rs:95-166` |
| `/ide` | Includes IDE context (selection, open files). Handler not read. | `/ide` | `codex-rs/tui/src/chatwidget/slash_dispatch.rs:576-578` |
| External notify command | `notify` argv is spawned for end-user notifications. | `config.toml` | `codex-rs/config/src/config_toml.rs:255-258` |

---

## Part E — Feature flags (partial inline)

Registry: `pub const FEATURES: &[FeatureSpec]` at `codex-rs/features/src/lib.rs:1155`; stages defined at `codex-rs/features/src/lib.rs:55-70`.

Counts from a script parse of the registry (226 specs): under development 98, stable 69, removed 49, experimental 6, deprecated 4. Defaults: stable 62 on / 6 off / 1 `cfg!(windows)`; under development 97 off / 1 on; removed 39 off / 10 on; deprecated 3 off / 1 on; experimental 6 off.

The complete 226-row table (key, id, stage, default, menu text, line range) was generated by `/tmp/codex-notes-scripts/features.py` into `/tmp/codex-notes-parts/part-e-table.md` but was NOT inlined here because the hand-off arrived first. Rows below are the ones individually looked up. The 6 experimental rows are in D.9.

| Key | `Feature::` id | Stage | Default | Evidence |
|---|---|---|---|---|
| `daemon_auto_start` | `DaemonAutoStart` | stable | `true` | `codex-rs/features/src/lib.rs:1172-1177` |
| `tui_workspace` | `TuiWorkspace` | stable | `true` | `codex-rs/features/src/lib.rs:1178-1183` |
| `tui_multi_backend` | `TuiMultiBackend` | under development | `false` | `codex-rs/features/src/lib.rs:1184-1189` |
| `tui_extensions_statusline` | `TuiExtensionsStatusLine` | experimental | `false` | `codex-rs/features/src/lib.rs:1190-1199` |
| `unified_exec` | `UnifiedExec` | stable | `true` | `codex-rs/features/src/lib.rs:1249-1254` |
| `shell_snapshot` | `ShellSnapshot` | stable | `true` | `codex-rs/features/src/lib.rs:1273-1278` |
| `sqlite` | `Sqlite` | removed | `true` | `codex-rs/features/src/lib.rs:1499-1504` |
| `memories` | `MemoryTool` | stable | `false` | `codex-rs/features/src/lib.rs:1505-1510` |
| `hooks` | `CodexHooks` | stable | `true` | `codex-rs/features/src/lib.rs:1577-1582` |
| `request_rule` | `RequestRule` | removed | `false` | `codex-rs/features/src/lib.rs:1601-1606` |
| `cli_daybreak` | `CliDaybreak` | stable | `true` | `codex-rs/features/src/lib.rs:1643-1648` |
| `worktrees` | `Worktrees` | removed | `true` | `codex-rs/features/src/lib.rs:1689-1694` |
| `multi_agent` | `Collab` | deprecated | `true` | `codex-rs/features/src/lib.rs:1711-1716` |
| `multi_agent_v2` | `MultiAgentV2` | stable | `false` | `codex-rs/features/src/lib.rs:1717-1722` |
| `enable_fanout` | `SpawnCsv` | removed | `false` | `codex-rs/features/src/lib.rs:1777-1782` |
| `apps` | `Apps` | stable | `true` | `codex-rs/features/src/lib.rs:1783-1788` |
| `mcp_lazy_stdio_startup` | `McpLazyStdioStartup` | stable | `true` | `codex-rs/features/src/lib.rs:1831-1836` |
| `tool_search` | `ToolSearch` | removed | `false` | `codex-rs/features/src/lib.rs:1873-1878` |
| `tool_suggest` | `ToolSuggest` | stable | `true` | `codex-rs/features/src/lib.rs:1945-1950` |
| `plugins` | `Plugins` | stable | `true` | `codex-rs/features/src/lib.rs:1957-1962` |
| `plugin_hooks` | `PluginHooks` | removed | `false` | `codex-rs/features/src/lib.rs:1987-1992` |
| `remote_plugin` | `RemotePlugin` | stable | `true` | `codex-rs/features/src/lib.rs:2059-2064` |
| `plugin_sharing` | `PluginSharing` | stable | `true` | `codex-rs/features/src/lib.rs:2071-2076` |
| `image_generation` | `ImageGeneration` | stable | `true` | `codex-rs/features/src/lib.rs:2083-2088` |
| `skill_mcp_dependency_install` | `SkillMcpDependencyInstall` | stable | `true` | `codex-rs/features/src/lib.rs:2149-2154` |
| `skill_env_var_dependency_prompt` | `SkillEnvVarDependencyPrompt` | removed | `false` | `codex-rs/features/src/lib.rs:2173-2178` |
| `mentions_v2` | `MentionsV2` | stable | `true` | `codex-rs/features/src/lib.rs:2179-2184` |
| `steer` | `Steer` | removed | `true` | `codex-rs/features/src/lib.rs:2185-2190` |
| `default_mode_request_user_input` | `DefaultModeRequestUserInput` | under development | `false` | `codex-rs/features/src/lib.rs:2191-2196` |
| `terminal_visualization_instructions` | `TerminalVisualizationInstructions` | under development | `false` | `codex-rs/features/src/lib.rs:2209-2214` |
| `guardian_approval` | `GuardianApproval` | stable | `true` | `codex-rs/features/src/lib.rs:2215-2220` |
| `goals` | `Goals` | stable | `true` | `codex-rs/features/src/lib.rs:2317-2322` |
| `collaboration_modes` | `CollaborationModes` | removed | `true` | `codex-rs/features/src/lib.rs:2365-2370` |
| `tool_call_mcp_elicitation` | `ToolCallMcpElicitation` | stable | `true` | `codex-rs/features/src/lib.rs:2371-2376` |
| `personality` | `Personality` | removed | `false` | `codex-rs/features/src/lib.rs:2401-2406` |
| `artifact` | `Artifact` | under development | `false` | `codex-rs/features/src/lib.rs:2407-2412` |
| `fast_mode` | `FastMode` | stable | `true` | `codex-rs/features/src/lib.rs:2413-2418` |
| `ultrafast_mode` | `UltrafastMode` | stable | `true` | `codex-rs/features/src/lib.rs:2419-2424` |
| `realtime_conversation` | `RealtimeConversation` | removed | `true` | `codex-rs/features/src/lib.rs:2431-2436` |
| `tui_app_server` | `TuiAppServer` | removed | `true` | `codex-rs/features/src/lib.rs:2449-2454` |
| `prevent_idle_sleep` | `PreventIdleSleep` | experimental on macOS/Linux/Windows, else under development | `false` | `codex-rs/features/src/lib.rs:2455-2472` |

`Feature::` ids referenced by non-test TUI code, by reference count (grep): `GuardianApproval` 53, `CollaborationModes` 53, `Plugins` 52, `Goals` 37, `FastMode` 29, `CliDaybreak` 22, `MemoryTool` 17, `Apps` 17, `ApiKeyCyberAccessPrograms` 14, `Collab` 13, `UltrafastMode` 9, `TuiWorkspace` 8, `TuiMultiBackend` 8, `PreventIdleSleep` 5, `GatewaySetupWizard` 5, `MentionsV2` 4, `GcpSetupWizard` 4, `BedrockSetupWizard` 4, `AnalyticsPlanHistory` 4, `TuiExtensionsStatusLine` 3, `ShellTool` 3, `RemotePlugin` 3; others once or twice. Not all of these were looked up in the registry.

---

## Notes / surprises

- This tag is far from the older single-process Codex TUI: the TUI talks to an app server / local background daemon (`/daemon`, `/rc`, `AppServerTarget::LocalDaemon`), has workspace panes and a sidebar, side conversations, an Agent Command Center, voice, terminal pets, a composer starfield, Daybreak and presets (`codex-rs/tui/src/app/input.rs:602-613`, `codex-rs/config/src/types.rs:921-1105`).
- The keymap has 180 named actions in 12 config contexts plus `global.leader`, three `global` fallback slots, a two-stroke chord engine and a tmux-style leader (`ctrl-x`) with 27 built-in completions.
- `ctrl-c` quits immediately when idle. The double-press quit experiment still exists in code but is compiled off (`codex-rs/tui/src/bottom_pane/mod.rs:252-258`).
- Many common keys stay fixed and cannot be remapped: `ctrl-c`, `ctrl-d`, `ctrl-v`, `shift-tab`, `alt-left` / `alt-right`, the Esc backtrack sequence, `/ ! @ $`, all transcript select-mode keys, resume picker `ctrl-t` / `ctrl-e` / `ctrl-o`, question and elicitation form keys.
- `f2` (open warnings) is a built-in binding with no config field, deliberately kept out of shared-config writes (`codex-rs/tui/src/keymap_setup/actions.rs:140-141`).
- Three actions are configurable in `config.toml` but absent from the `/keymap` catalog: `global.choose_cloud_environment`, `global.select_transcript`, `agents.toggle_pin`.
- New default bindings yield silently to existing user bindings instead of raising conflicts; only explicit bindings conflict.
- Undo is `alt-z` on Unix and `ctrl-z` on Windows because `ctrl-z` is reserved for suspend on Unix.
- `/keymap` includes a live keypress inspector that shows what the terminal actually sends.
- Hooks have 14 events including `PreModelRequest`, `PostModelRequest`, `Interrupt`, `SubagentStart`, `SubagentStop`, four handler types (command, mcp_tool, prompt, agent), and a hash-based trust review at startup.
- Only 6 of 226 feature flags are user-facing experimental (`/experimental`); 98 are under development and 49 are removed-but-kept keys.
- `/import` migrates setup, project and recent chats from Claude Code.
- In-repo docs (`codex-rs/config.md`, `docs/skills.md`, `docs/slash_commands.md`, `docs/exec.md`, `docs/config.md`) are short stubs pointing to web docs; no keymap documentation exists in the repo.
- `/goal` lookup accepts any `g` + `o`... + `al` spelling (`codex-rs/tui/src/bottom_pane/slash_commands.rs:1-200`).

---

## NOT COVERED

Stopped by hand-off. The following items from the brief were not done or not finished.

Part A:
- `codex-rs/tui/src/keymap.rs:774-1883` (the body of `resolve`) and `codex-rs/tui/src/keymap.rs:2331-2859` (most of `validate_conflicts`) were only grepped, not read. The exact pass structure and allowed-overlap lists are not documented here.
- `codex-rs/tui/src/keymap/chords.rs:760-1047` (rest of the chord matcher, dispatch token helpers) not read.
- `codex-rs/tui/src/keymap_setup/capture.rs` and most of `keymap_setup.rs` / `picker.rs` / `debug.rs` only string-grepped.
- Approval overlay hard-coded keys (`codex-rs/tui/src/bottom_pane/approval_overlay.rs`), onboarding screens, update prompt, cwd prompt, model migration, OSS selection, feedback note, custom prompt view, multi-select picker, plugin catalog and sidebar chooser key handling: not read.
- Sidebar / side-focus keys (`codex-rs/tui/src/app/side_focus.rs:708-743`) only seen as grep hits.
- Exact semantics of several fixed keys are marked Unverified in A.13.
- Mouse bindings were not studied.

Part B:
- Default of `model_reasoning_summary`, value of `DEFAULT_PROJECT_DOC_MAX_BYTES`, and the `Notice` field line numbers per row (cited as one range) were not pinned.
- `codex-rs/core/config.schema.json` and `codex-rs/config-schema` not read.
- `[audio]` / `[realtime]` voice keys, `[tools]`, `[agents]`, `[goals]`, `[memories]`, `[skills]`, `[apps]`, `[plugins]`, `[marketplaces]` field-level detail not read.
- How `ProfileTui` differs from `Tui` beyond `session_picker_view` not read.
- Status line item descriptions and the `/statusline` and `/title` setup UIs not read.

Part C (entire part):
- No file for Part C was read by me: `codex-rs/tui/src/cli.rs`, `codex-rs/cli/src/main.rs`, `codex-rs/exec/src/*`, `codex-rs/utils/cli`, `codex-rs/cli/src/config_override_args.rs`.
- Part C was delegated to a background research agent with instructions to write `/tmp/codex-notes-parts/part-c.md`. That agent had not reported back when this file was written. Its output, if present, is unreviewed and unverified.

Part D:
- Custom prompts: whether user prompts from a prompts directory still exist or were replaced by `[tui.presets]` was not determined.
- Memories UI (`bottom_pane/memories_settings_view.rs`), `MemoriesToml` fields.
- Experimental popup implementation (`experimental_features.rs`, `bottom_pane/experimental_features_view.rs`), including any filtering.
- Dynamic tools (`dynamic_tools.rs`, `dynamic_tools_mcp.rs`, `dynamic_tools_response.rs`, `history_cell/dynamic.rs`).
- Status-line provider internals (`statusline_provider.rs`, `chatwidget/statusline_reader.rs`).
- IDE context, external agent config migration, managed worktree tools, AGENTS.md surfacing in the status card.
- Mapping from slash-command gating flags to `Feature::` ids.
- `codex-rs/hooks` crate internals (matcher semantics, output protocol, when exactly each event fires in core), `hooks_rpc.rs`, `chatwidget/hooks.rs`, `hook_lifecycle.rs`, `bottom_pane/hook_status.rs`.
- Plugin config structs (`PluginConfig`, `MarketplaceConfig`) and plugin detail view contents.
- Skill discovery roots and `SkillsConfig`.
- MCP server config fields (`codex-rs/config/src/mcp_types.rs`), `history_cell/mcp_preview.rs`, `mcp_result.rs`.

Part E:
- The full 226-row table is not inlined (generated copy at `/tmp/codex-notes-parts/part-e-table.md`, produced by `/tmp/codex-notes-scripts/features.py`; not re-checked row by row).
- `codex-rs/features/src/legacy.rs` and `feature_configs.rs` not read.
