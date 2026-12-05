# TUI keymap reference

rs-agent's TUI uses three input modes, shown in the input box border/title:

- **NORMAL** — navigate/scroll; not editing the prompt
- **INSERT** — typing a message or a `/command`
- **WAITING** — the agent is running a turn; input is paused

All single-key bindings below are the defaults and can be remapped — see
[Configurable keybindings](#configurable-keybindings).

## Normal mode

| Key | Action |
|-----|--------|
| `i` | Switch to insert mode |
| `q` | Quit |
| `t` | Toggle the most recent assistant message's thinking trace open/closed |
| `e` | Toggle the most recent tool result block open/closed |
| `T` | Toggle the live call-tree side panel (see below) |
| `G` | Jump to the bottom of chat (resume auto-follow) |
| `↑` | Scroll up one line |
| `↓` | Scroll down one line |
| `Page Up` | Scroll up 10 lines |
| `Page Down` | Scroll down 10 lines |

## Insert mode

| Key | Action |
|-----|--------|
| `Enter` | Submit the current input. If it starts with `/`, it's run as a slash command instead of sent to the model. |
| `@` | Open the fuzzy file picker (see below) |
| `#` | Open the fuzzy directory picker (attaches a non-recursive listing) |
| `Tab` | Complete or open a picker for `/skill <name>` / `/prompt <name>` / `/p <name>` (see below) |
| `Esc` | Return to normal mode |
| `Backspace` | Delete the previous character |
| any character | Insert into the prompt |

### File picker (`@`)

Press `@` in **insert or normal** mode. A file list overlay appears above the input
(status bar shows how many files were scanned). Type to fuzzy-filter, `↑`/`↓` to move,
`Enter`/`Tab` to insert the path, `Esc` to cancel.

If you see “(no files found…)”, the walk found nothing under the current working directory
(check you launched rs-agent from the project root).

### Directory picker (`#`)

Same UX as `@`, but picks a directory and inserts `#path` (expanded to a short listing
when you submit the message).

### Skill / prompt tab-complete (`Tab`)

Typing `/skill <partial>`, `/prompt <partial>`, or `/p <partial>` and pressing `Tab`:

- If exactly one skill/template name matches the partial text, it's completed in place.
- If several match, a picker opens (same navigation keys as the file picker above) listing the
  candidates so you can pick one with `↑`/`↓` + `Enter`/`Tab`.

### Model picker (`/model`)

Running `/model` with no arguments opens an interactive **cross-provider** picker:

- Seeded from the **built-in catalog** for every provider that has credentials
  configured — only models from configured providers are shown
- Export keys like `ANTHROPIC_API_KEY` / `OPENAI_API_KEY` / `OPENROUTER_API_KEY` to unlock those catalog slices
- Background live `fetch_models` merges any extra IDs the API returns
- **Fuzzy filter** as you type (subsequence + multi-word tokens) — e.g. `sonnet`, `gpt-4o`
- Selecting an entry switches **provider and model** mid-session when needed (no restart)

`/model <name-or-alias>` and `/model <provider>/<model>` work non-interactively.
Successful switches are saved to `~/.rs-agent/config.toml` and restored on the next start
(unless you pass `--provider` / `--model`).

### Provider picker (`/provider` / `/login`)

Running `/provider` (or `/login`) with no arguments opens an interactive provider menu:

- Each row shows `[ready]` or `[needs key]`, plus a console/signup URL when available
- Select a **ready** provider to switch immediately (default model for that provider)
- Select a **needs key** provider to open its signup/console URL in the browser, then paste
  the API key in the TUI (masked). Keys are saved to `~/.rs-agent/secrets.toml` (chmod 600)
  and exported into the matching env var for the session
- `/provider list` prints auth status without opening the picker
- `/provider <name>` switches or starts the connect flow for that name

Secrets do not overwrite env vars that are already set.

## Waiting mode (agent is running a turn)

| Key | Action |
|-----|--------|
| `Enter` | **Steer** — queue your typed message as a follow-up once the current turn finishes, without waiting for it to fully complete first |
| `Esc` | Abort the current turn (kills running bash processes) |

## Live bash console (bottom)

Bash/repl/task output goes to a **fixed bottom console** (does not resize the chat column):

- The running command is echoed first (`$ cargo test` / `❯ <python preview>`), and streams live
- Tabs in the title: `[●bash#1]  ✓bash#2` — **Tab** / ↑↓ to switch (any mode while a turn runs)
- **PgUp/PgDn scrolls the console whenever it is visible — any input mode**
- Mouse wheel over the console area scrolls it too
- Lines are clipped to console width; ANSI is stripped
- Chat shows a live tool block (`⚙ bash — {"command":…`) that grows while the model streams the call, then collapses to `↗ console · Exit code: N` when it finishes
- `/output` toggles the console

**Esc aborts the running turn from any mode** — Waiting, Normal, or Insert — and kills running bash processes.

## Global (any mode)

| Key | Action |
|-----|--------|
| `Ctrl-C` | Quit immediately |
| `Ctrl-P` | Cycle to the next ready `provider/model` |
| Mouse click on a `💭 ...` line | Toggle that message's thinking trace open/closed |
| Mouse click on a `⚙ ...` / `⚠ ...` line | Toggle that tool result block open/closed |
| Mouse scroll | Scroll chat history |

Mouse capture is on by default (so the app can handle those clicks/scrolls), which
means plain drag-to-select is taken by the TUI. **Shift+drag** still selects text in
most terminals (Terminal.app, iTerm2, Alacritty, Kitty, …). To turn mouse capture off
entirely and restore normal selection/scroll, set `disable_mouse = true` in
`~/.rs-agent/config.toml` (keyboard toggles `t` / `e` and PgUp/PgDn still work).

## Collapsible tool result blocks

Each tool call's result renders as its own collapsible block under the message that triggered
it, instead of being dumped inline as chat text:

- Collapsed: `⚙ tool_name — first 100 chars of output… (click/e to expand)` (⚠ instead of ⚙ for
  errors, in red)
- Expanded: the full result text, with a header you can click (or press `e`) to collapse again

New tool results always start collapsed; toggle with `e` (last block on the last assistant
message) or by clicking the block's header line.

## Tool-in-progress spinner

While a tool call is running, the status bar shows an animated spinner frame plus
the tool name and elapsed seconds, e.g. `⠋ bash (2.3s)`, so long-running tools (shell commands,
`repl`, web fetches) don't look stalled. It clears automatically when the tool result, an error,
`Done`, or `Aborted` arrives.

## Attention chrome

- Header chip: `○ idle` / `◐ working` / `● blocked` / `✓ done`
- Toasts on blocked/done (config: `toast`, `toast_sound`)
- `?` filterable help · `Ctrl+K` command palette · `/settings` modal
- Permission always-allow key defaults to `A` (not `t`)

## Live `/tree` side panel

`/tree` (or the `T` key in normal mode) toggles a right-hand side panel showing the Deep Context
call tree with a turn bar, expand markers, and status glyphs. Auto-opens on `repl`;
status bar shows `[D]` while Deep Context is active.

## Sessions panel (multi-chat per project)

Session switcher for the project you're in. **True parallel**: each
session gets its own agent OS thread that keeps running when you switch away
(◐ in the panel). Switch back to watch the live turn; messages on the focused
session go to that session's runtime immediately.

```text
/sessions       toggle Sessions side panel
s               same (normal mode)
/sessions list  text dump
n               new session (while panel open)
a               toggle this-project / all-projects
Enter           switch to selected session (saves current first)
```

Sessions are tagged with `project_root` (cwd) on save. Panel defaults to **THIS PROJECT**.

## REPL output panel

While the `repl` tool (RLM Python REPL) is executing, a short panel above the input box streams
its live stdout/stderr (stderr lines prefixed with `!`), capped to the most recent ~8KB, so you
can watch progress instead of waiting for the final tool result block.

## Soft themes

`/theme [dark|light|forest]` switches the TUI color palette at runtime (used consistently across
chat, panels, pickers, and the permission prompt); with no argument it prints the current theme.
Set a persistent default via `theme = "dark"` (or `"light"` / `"forest"`) in
`~/.rs-agent/config.toml`.

## Configurable keybindings

The single-key bindings shown throughout this doc (`insert`, `quit`, `toggle_thinking`,
`jump_bottom`, `expand_tool`, `toggle_tree`, `toggle_sessions`, `perm_once`,
`perm_always`, `perm_path`, `perm_deny`) can be remapped in `~/.rs-agent/config.toml`:

```toml
[keybindings]
insert = "i"
quit = "q"
toggle_thinking = "t"
jump_bottom = "G"
expand_tool = "e"
toggle_tree = "T"
toggle_sessions = "s"
perm_once = "a"
perm_always = "t"
perm_path = "p"
perm_deny = "d"
```

Only entries you set are overridden; anything omitted keeps its default. Run `/keys` in the TUI
to see the bindings actually in effect for the current session.

## Permission prompts

When a tool needs approval (anything not auto-allowed under `-a`/`--approve` or `--auto-mode`, and
not already covered by an already-trusted project **or a path-scoped allow**), a prompt overlay appears showing the tool
name, a pretty-printed (or raw, if not JSON) preview of its input truncated to a sensible size,
and — for commands flagged as risky (e.g. destructive shell commands) — a red `DANGEROUS` warning
with the reason:

| Key | Action |
|-----|--------|
| `a` / `Enter` | Allow this one call only |
| `p` | Path allow — remember this tool under the file's parent directory (`~/.rs-agent/permissions.json`) |
| `t` | Trust this project — allow this and future calls here without prompting again |
| `d` / `Esc` | Deny |

(These letters follow the `perm_once` / `perm_path` / `perm_always` / `perm_deny` bindings above, so they move
if you remap those actions.)

Project trust lives in `~/.rs-agent/trust.json`; path-scoped allows in `~/.rs-agent/permissions.json`.
`/trust list` shows both. See the README's CLI options table for `-a`/`--approve` (skip all prompts)
and `--auto-mode` (AUTO: file tools + reads; still prompts for bash/repl) — status bar shows
`YOLO` vs `AUTO` respectively.

## Slash commands

Typed in insert mode, run on `Enter`.

| Command | Description |
|---------|-------------|
| `/help` | List commands and key hints |
| `/keys` | Show the active keymap (reflects any remapping) |
| `/clear` | Clear the visible chat transcript (session data is kept) |
| `/context [on\|off]` | Show loaded `AGENTS.md`/`CLAUDE.md`/commands, or toggle whether they're included in the system prompt (rebuilds it live) |
| `/commands` | List project commands under `.rs-agent/commands/` |
| `/tree` | Toggle the live call-tree side panel and show a breadcrumb/summary |
| `/skills` | List discovered skills (see `docs/skills.md`) |
| `/skill <name>` | Inject a skill's instructions into the conversation (tab-completes) |
| `/prompt <name> [args]` / `/p <name> [args]` | Render a prompt template into the input (tab-completes) |
| `/reload` | Re-discover skills/templates and rebuild the system prompt from scratch |
| `/mode plan\|ask\|agent` | Switch agent interaction mode (tool filtering) |
| `/model [name]` | With no args, opens an interactive model picker (aliases + live provider fetch); with a name/alias, switches immediately |
| `/provider [name]` / `/login` | Interactive provider menu: switch ready providers, or open signup URL + paste API key into `~/.rs-agent/secrets.toml` |
| `/goal [condition\|clear\|pause\|resume]` | Set / pause / clear an auto-continue goal |
| `/recall <id>` | Read one archived trajectory step by id |
| `/theme [dark\|light\|forest]` | Switch (or show) the TUI color theme |
| `/settings` | Settings modal (theme / mouse / toasts) |
| `/timeline` | Session timeline side panel (fork at a point) |
| `/compact` | Compact/summarize the conversation to reclaim context |
| `/new` | Start a fresh session (new session id; saves the current one first) |
| `/fork [label]` | Fork current session (same messages; new id + parent) |
| `/sessions` | Toggle Sessions side panel (project chats · Enter switch · `n` new) |
| `/sessions list` | Text dump of saved sessions |
| `/export [md\|json\|html]` | Export the current session transcript (markdown default; json/html for sharing) |
| `/lsp [start\|stop\|status]` | rust-analyzer diagnostics integration |
| `/revert` | Undo the latest tracked `write`, `edit`, and `apply_patch` changes in this running session. Refuses to overwrite files changed outside the turn. Does not undo shell or REPL side effects. |
| `/trust list\|reset` | Manage the per-project trust store |
| `/rename <title>` | Rename the current session |
| `/history [query\|n]` | Browse/search/recall input history |

If a command isn't recognized, the TUI responds with `Unknown command: ... (try /help)`.
