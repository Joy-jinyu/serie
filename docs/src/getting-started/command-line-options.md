# Command Line Options

## -C, --repo \<PATH\>

Open a repository from the specified directory. Defaults to the current directory.

## -n, --max-count \<NUMBER\>

Maximum number of commits to render.

If not specified, all commits will be rendered.
It behaves similarly to the `--max-count` option of `git log`.

## -p, --protocol \<TYPE\>

A protocol type for rendering images of commit graphs.

_Possible values:_ `auto`, `iterm`, `kitty`, `kitty-unicode`

By default `auto` will guess the best supported protocol for the current terminal (if listed in [Supported terminal emulators](./compatibility.md#supported-terminal-emulators)).

## -o, --order \<TYPE\>

Commit ordering algorithm.

_Possible values:_ `chrono`, `topo`

`chrono` will order commits by commit date if possible.

<img src="https://raw.githubusercontent.com/lusingander/serie/master/img/order-chrono.png" width=300>

`topo` will order commits on the same branch consecutively if possible.

<img src="https://raw.githubusercontent.com/lusingander/serie/master/img/order-topo.png" width=300>

## -g, --graph-width \<TYPE\>

The character width that a graph image unit cell occupies.

_Possible values:_ `auto`, `double`, `single`

If not specified or `auto` is specified, `double` will be used automatically if there is enough width to display it, `single` otherwise.

<img src="https://raw.githubusercontent.com/lusingander/serie/master/img/graph-width-double.png" width=300>

<img src="https://raw.githubusercontent.com/lusingander/serie/master/img/graph-width-single.png" width=300>

## -s, --graph-style \<TYPE\>

The commit graph image edge style.

_Possible values:_ `rounded`, `angular`, `curved`

`rounded` will use rounded edges for the graph lines.

<img src="https://raw.githubusercontent.com/lusingander/serie/master/img/style-rounded.png" width=400>

`angular` will use angular edges for the graph lines.

<img src="https://raw.githubusercontent.com/lusingander/serie/master/img/style-angular.png" width=400>

`curved` will use curved edges for the graph lines.

<img src="https://raw.githubusercontent.com/lusingander/serie/master/img/style-curved.png" width=400>
    
## --graph-antialias, --no-graph-antialias

`--graph-antialias` enables antialiasing for graph lines and commit circles. It is disabled by default.

`--no-graph-antialias` disables antialiasing even when enabled in the config file.

These flags cannot be used together.

## -i, --initial-selection \<TYPE\>

The initial selection of commit when starting the application.

_Possible values:_ `latest`, `head`

`latest` will select the latest commit.

`head` will select the commit at HEAD.

## -b, --primary-branch \<BRANCH\>

The primary branch to keep on the leftmost column.

When specified, Serie preserves the first-parent commit spine of the specified branch along the leftmost column, displaying other branches in subsequent columns even if they contain newer commits.

## --graph-max-lanes \<N\>

The maximum number of graph lanes shown. When the visible rows need more, the graph is truncated around the selected commit, and lane 0 stays on the leftmost column.

`0` means no limit. This value overrides `ui.list.graph_max_lanes` in the config file.

## --refs \<PATTERNS\>

Only show the commits reachable from the refs matching the comma-separated glob patterns, for example `--refs 'origin/master,origin/release-*,v1.*'`.

Patterns are matched against the short names shown in the refs list: `master` for a branch, `origin/master` for a remote branch, `v1.0` for a tag. `*` matches any characters, `/` included, and `?` matches one character. A pattern can match branches and tags at the same time.

When filtering, Serie runs `git log` with the matched refs only, plus the [primary branch](#-b---primary-branch-branch) when it exists. Stashes and `HEAD` are not loaded, unless the branch `HEAD` points to is matched. Commit rows only label the matched refs and the primary branch. When no ref matches at startup, Serie exits with an error; when the refs are gone by a later refresh, it shows all refs with a warning.

Inside the app, the [ref filter panel](../keybindings/index.md#ref-filter) (<kbd>b</kbd>) changes the filter, and <kbd>B</kbd> shows all refs again. Reopened, the panel offers the `--refs` patterns as a preset row with the cursor on it, so <kbd>Enter</kbd> keeps them patterns. Refreshing keeps the filter, and the status line shows `filter: <description> (N branches)` while it is applied.

A filter applied in the app, or <kbd>B</kbd>, is remembered for the repository (keyed by the absolute path of its git common directory) in `$XDG_STATE_HOME/serie/ref-filters.toml`, or `~/.local/state/serie/ref-filters.toml` when `XDG_STATE_HOME` is not set, together with the three most recent filters. The next run in the same repository starts with it. When a remembered filter matches no ref, all refs are shown with a warning in the status line, and the filter stays remembered; a state file that cannot be read is ignored with a warning, and moved aside to `ref-filters.toml.broken` the next time a filter is saved.

The filter a run starts with is, in order of precedence: `--refs`, the remembered filter, then `core.option.refs` in the config file. An empty value, `--refs ''`, shows all refs for this run without changing what is remembered.
