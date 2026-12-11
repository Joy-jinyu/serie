# About this fork

This repository is an independently maintained fork of [lusingander/serie](https://github.com/lusingander/serie).

## Where it started

| | |
|---|---|
| Upstream | [lusingander/serie](https://github.com/lusingander/serie) by Kyosuke Fujimoto |
| Starting point | Release `v0.11.1`, commit `1ea5fbd`, published 2026-11-29 |
| License | MIT. The original copyright notice in [LICENSE](./LICENSE) is kept. |

Everything up to `1ea5fbd` is upstream work. Everything after it was made in this fork.

## Background

This fork started from using Serie every day in iTerm2 inside tmux, on a large repository with more than a thousand remote branches and a few thousand tags. Several problems came up in that setup:

- **Images inside tmux.** With the iTerm2 image protocol, graph rows went missing or showed up in the wrong place, and were erased after switching tmux windows. This was reported upstream on 2026-12-10 as [lusingander/serie#220](https://github.com/lusingander/serie/issues/220).
- **Constant redraws.** Moving the selection, scrolling, or opening and closing the commit detail resent images for the whole screen. Through tmux, this made the screen flicker and react slowly.
- **Too many lanes.** With hundreds of active branches, the graph was wider than the screen and most lanes were not useful.
- **Hard to narrow down branches.** There was no quick way to show only the branches you care about.
- **Slow loading.** Startup, memory use, and refresh grew quickly with repository size.

## Why it runs independently

- The upstream issue has had no response so far. As of 2026-12-11 it is open with no comments.
- The changes are large: about 10,000 lines across 48 files. They touch how the graph is computed, encoded, and drawn, which would be hard to review upstream as one piece.
- Some features, such as the ref filter panel, add UI that may not fit upstream's stated non-goal of avoiding a complex UI.

So this fork follows its own roadmap and does not wait for upstream. If upstream becomes interested, individual fixes can still be offered back. The commits are kept unsquashed so each change can be picked out on its own.

## What is different from upstream

- **iTerm2 image protocol inside tmux.** Images are wrapped in tmux passthrough, so `-p iterm` works in tmux.
- **Lane window.** `ui.list.graph_max_lanes` and `--graph-max-lanes` limit how many lanes are drawn. `◀ ▶` mark commits outside the window.
- **Ref filter panel.** Press `b` to open it.
  - Typing filters the list, and `Enter` applies the filter at once.
  - Presets: all branches, current branch, current branch plus the main branch, and recent filters.
  - The filter is remembered for each repository. `Shift-B` shows all branches again.
- **Drawing performance.** These apply to the iTerm2 protocol:
  - Moving the selection within the screen sends no images.
  - The graph column is drawn as one palette PNG.
  - Scrolling moves the already drawn column with terminal scroll regions and sends only the new rows.
  - Closing the commit detail redraws only the rows it covered.
- **Loading performance.**
  - The commit body is read only when the commit detail opens.
  - Git is called less often, and several calls run in parallel.
  - Graph data is stored more compactly.
  - A refresh keeps the loaded data when nothing changed.

Measurements and the full change list are in [pull request #1](https://github.com/Joy-jinyu/serie/pull/1).

## Installing this fork

The crates.io and Homebrew core packages named `serie` install upstream Serie, not this fork.

With Homebrew, from this fork's tap:

```
$ brew install joy-jinyu/tap/serie
```

If upstream Serie is already installed with Homebrew, remove it first with `brew uninstall serie`, because both install a binary named `serie`.

Prebuilt binaries for macOS and Linux are also attached to each [release](https://github.com/Joy-jinyu/serie/releases).

With Cargo:

```
$ cargo install --locked --git https://github.com/Joy-jinyu/serie
```

Releases of this fork start at `0.12.0`. They follow this fork's own changes, not upstream version numbers.

## Keeping up with upstream

Upstream changes are not merged automatically. When upstream releases something useful, it is merged into `master` by hand.
