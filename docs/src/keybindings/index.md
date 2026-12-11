# Keybindings

You can see the keybindings by pressing the `?` key.

The default key bindings can be overridden.

## List of all default keybindings

#### Common

| Key                            | Description | Corresponding keybind |
| ------------------------------ | ----------- | --------------------- |
| <kbd>Ctrl-c</kbd> <kbd>q</kbd> | Quit app    | `force_quit` `quit`   |
| <kbd>?</kbd> <kbd>F1</kbd>     | Open help   | `help_toggle`         |

#### Commit List

| Key                                  | Description                                        | Corresponding keybind                        |
| ------------------------------------ | -------------------------------------------------- | -------------------------------------------- |
| <kbd>Down/Up</kbd> <kbd>j/k</kbd>    | Move down/up                                       | `navigate_down` `navigate_up`                |
| <kbd>J/K</kbd>                       | Move down/up                                       | `select_down` `select_up`                    |
| <kbd>Alt-Down</kbd> <kbd>Alt-j</kbd> | Move to parent commit                              | `go_to_parent`                               |
| <kbd>g/G</kbd>                       | Go to top/bottom                                   | `go_to_top` `go_to_bottom`                   |
| <kbd>Ctrl-f/b</kbd>                  | Scroll page down/up                                | `page_down` `page_up`                        |
| <kbd>Ctrl-d/u</kbd>                  | Scroll half page down/up                           | `half_page_down` `half_page_up`              |
| <kbd>Ctrl-e/y</kbd>                  | Scroll down/up                                     | `scroll_down` `scroll_up`                    |
| <kbd>H/M/L</kbd>                     | Select top/middle/bottom of the screen             | `select_top` `select_middle` `select_bottom` |
| <kbd>Enter</kbd>                     | Show commit details<br>Apply search (if searching) | `confirm`                                    |
| <kbd>Tab</kbd>                       | Open refs list                                     | `ref_list`                                   |
| <kbd>b</kbd>                         | Open ref filter                                    | `ref_filter`                                 |
| <kbd>B</kbd>                         | Show all refs (clear ref filter)                   | `ref_filter_clear`                           |
| <kbd>/</kbd>                         | Start search                                       | `search`                                     |
| <kbd>Esc</kbd>                       | Cancel search                                      | `cancel`                                     |
| <kbd>n/N</kbd>                       | Go to next/previous search match                   | `go_to_next` `go_to_previous`                |
| <kbd>Ctrl-t</kbd>                    | Toggle search target                               | `search_target_toggle`                       |
| <kbd>Ctrl-g</kbd>                    | Toggle ignore case                                 | `ignore_case_toggle`                         |
| <kbd>Ctrl-x</kbd>                    | Toggle fuzzy match                                 | `fuzzy_toggle`                               |
| <kbd>m</kbd>                         | Toggle commit mark                                 | `mark_toggle`                                |
| <kbd>R</kbd>                         | Refresh                                            | `refresh`                                    |
| <kbd>c/C</kbd>                       | Copy commit short/full hash                        | `short_copy` `full_copy`                     |
| <kbd>d</kbd>                         | Toggle custom user command view                    | `user_command_1`                             |

#### Commit Detail

| Key                                  | Description                     | Corresponding keybind           |
| ------------------------------------ | ------------------------------- | ------------------------------- |
| <kbd>Esc</kbd> <kbd>Backspace</kbd>  | Close commit details            | `close` `cancel`                |
| <kbd>Down/Up</kbd> <kbd>j/k</kbd>    | Scroll down/up                  | `navigate_down` `navigate_up`   |
| <kbd>Ctrl-f/b</kbd>                  | Scroll page down/up             | `page_down` `page_up`           |
| <kbd>Ctrl-d/u</kbd>                  | Scroll half page down/up        | `half_page_down` `half_page_up` |
| <kbd>g/G</kbd>                       | Go to top/bottom                | `go_to_top` `go_to_bottom`      |
| <kbd>J/K</kbd>                       | Select older/newer commit       | `select_down` `select_up`       |
| <kbd>Alt-Down</kbd> <kbd>Alt-j</kbd> | Select parent commit            | `go_to_parent`                  |
| <kbd>m</kbd>                         | Toggle commit mark              | `mark_toggle`                   |
| <kbd>R</kbd>                         | Refresh                         | `refresh`                       |
| <kbd>c/C</kbd>                       | Copy commit short/full hash     | `short_copy` `full_copy`        |
| <kbd>d</kbd>                         | Toggle custom user command view | `user_command_1`                |

#### Refs List

| Key                                                | Description                  | Corresponding keybind            |
| -------------------------------------------------- | ---------------------------- | -------------------------------- |
| <kbd>Esc</kbd> <kbd>Backspace</kbd> <kbd>Tab</kbd> | Close refs list              | `close` `cancel` `ref_list`      |
| <kbd>Down/Up</kbd> <kbd>j/k</kbd>                  | Move down/up                 | `navigate_down` `navigate_up`    |
| <kbd>J/K</kbd>                                     | Move down/up                 | `select_down` `select_up`        |
| <kbd>g/G</kbd>                                     | Go to top/bottom             | `go_to_top` `go_to_bottom`       |
| <kbd>Right/Left</kbd> <kbd>l/h</kbd>               | Open/Close node              | `navigate_right` `navigate_left` |
| <kbd>R</kbd>                                       | Refresh                      | `refresh`                        |
| <kbd>c</kbd>                                       | Copy ref name                | `short_copy`                     |
| <kbd>/</kbd>                                       | Start search                 | `search`                         |
| <kbd>Enter</kbd>                                   | Apply search                 | `confirm`                        |
| <kbd>Esc</kbd>                                     | Cancel search                | `cancel`                         |

Searching lists only the refs whose names contain the query, ignoring case, under the categories that have a match. While typing, every key but <kbd>Enter</kbd> and <kbd>Esc</kbd> edits the query. <kbd>Enter</kbd> keeps the list filtered, and <kbd>Esc</kbd> shows the whole list again; when no search is active, <kbd>Esc</kbd> closes the refs list. The refs list only browses refs; to show only some of them, use the [ref filter](#ref-filter).

#### Ref Filter

| Key                                     | Description                              | Corresponding keybind    |
| --------------------------------------- | ---------------------------------------- | ------------------------ |
| <kbd>Esc</kbd>                          | Close without changing the filter        | `cancel`                 |
| <kbd>Down/Up</kbd> <kbd>Ctrl-n/p</kbd>  | Move down/up                             | `ref_filter_down` `ref_filter_up` |
| <kbd>Space</kbd>                        | Check/uncheck the branch                 | `ref_filter_check`       |
| <kbd>Ctrl-t</kbd>                       | Show/hide tags in the list               | `ref_filter_tags_toggle` |
| <kbd>Enter</kbd>                        | Apply what the bottom line says          | `confirm`                |

<kbd>b</kbd> opens the ref filter panel over the commit list. Every key other than the ones above (and `force_quit`) is typed into its input box, so <kbd>j</kbd>, <kbd>q</kbd> or <kbd>Backspace</kbd> edit the text. Typing lists the branches whose names contain the text, ignoring case: local branches first, with the current one first and marked with `*`, then remote branches. Tags are listed too after <kbd>Ctrl-t</kbd>. Above the list are presets: all branches, the current branch (the HEAD commit when HEAD is detached), the current branch plus the main branch (the branch `origin/HEAD` points to, or else the first of `origin/main`, `origin/master`, `main` and `master` that exists; the row is left out when none does), and up to three recently applied filters.

<kbd>Enter</kbd> follows one rule, and the bottom line of the panel always says what it will do:

1. When the cursor is on a preset, apply the preset.
2. Otherwise, when branches are checked, show only the checked branches.
3. Otherwise, when text is typed, show every branch whose name contains it. This is kept as a pattern, so branches created later that contain the text are shown too.
4. Otherwise, show only the branch under the cursor.

The filter applies at once and the panel closes. The status line then shows `filter: <description> (N branches)`, and the selected commit stays selected, or the nearest commit is selected when it is no longer listed. <kbd>B</kbd> in the commit list shows all refs again. Opening the panel again starts from the applied filter: its checks, its text, or its preset.

The filter is remembered for each repository and applied the next time Serie opens it; see [`--refs`](../getting-started/command-line-options.md#--refs-patterns) for where it is kept and what takes precedence. Refreshing keeps the filter.

The keys of `ref_filter_check`, `ref_filter_tags_toggle`, `ref_filter_up` and `ref_filter_down` only work in the panel, where they take precedence over the other bindings of the same keys (<kbd>Space</kbd> still pages down in the commit list).

#### User Command

| Key                                  | Description                 | Corresponding keybind           |
| ------------------------------------ | --------------------------- | ------------------------------- |
| <kbd>Esc</kbd> <kbd>Backspace</kbd>  | Close user command          | `close` `cancel`                |
| <kbd>Down/Up</kbd> <kbd>j/k</kbd>    | Scroll down/up              | `navigate_down` `navigate_up`   |
| <kbd>J/K</kbd>                       | Scroll down/up              | `select_down` `select_up`       |
| <kbd>Ctrl-f/b</kbd>                  | Scroll page down/up         | `page_down` `page_up`           |
| <kbd>Ctrl-d/u</kbd>                  | Scroll half page down/up    | `half_page_down` `half_page_up` |
| <kbd>g/G</kbd>                       | Go to top/bottom            | `go_to_top` `go_to_bottom`      |
| <kbd>J/K</kbd>                       | Select older/newer commit   | `select_down` `select_up`       |
| <kbd>Alt-Down</kbd> <kbd>Alt-j</kbd> | Select parent commit        | `go_to_parent`                  |
| <kbd>m</kbd>                         | Toggle commit mark          | `mark_toggle`                   |
| <kbd>R</kbd>                         | Refresh                     | `refresh`                       |

#### Help

| Key                                                            | Description              | Corresponding keybind           |
| -------------------------------------------------------------- | ------------------------ | ------------------------------- |
| <kbd>Esc</kbd> <kbd>Backspace</kbd> <kbd>?</kbd> <kbd>F1</kbd> | Close help               | `close` `cancel` `help_toggle`  |
| <kbd>Down/Up</kbd> <kbd>j/k</kbd>                              | Scroll down/up           | `navigate_down` `navigate_up`   |
| <kbd>J/K</kbd>                                                 | Scroll down/up           | `select_down` `select_up`       |
| <kbd>Ctrl-f/b</kbd>                                            | Scroll page down/up      | `page_down` `page_up`           |
| <kbd>Ctrl-d/u</kbd>                                            | Scroll half page down/up | `half_page_down` `half_page_up` |
| <kbd>g/G</kbd>                                                 | Go to top/bottom         | `go_to_top` `go_to_bottom`      |

----

- [Custom Keybindings](./custom-keybindings.md)
