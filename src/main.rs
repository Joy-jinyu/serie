mod app;
mod check;
mod color;
mod config;
mod event;
mod external;
mod git;
mod graph;
mod keybind;
mod protocol;
mod search;
mod view;
mod widget;

#[cfg(test)]
#[path = "tests/mailmap.rs"]
mod mailmap_tests;

#[cfg(test)]
#[path = "tests/ref_filter.rs"]
mod ref_filter_tests;

#[cfg(test)]
#[path = "tests/git_load.rs"]
mod git_load_tests;

#[cfg(test)]
mod test_support;

use std::{cell::Cell, path::PathBuf, rc::Rc};

use clap::{Parser, ValueEnum};
use serde::Deserialize;

use crate::{
    app::{App, Ret},
    graph::GraphImageManager,
};

/// Serie - A rich git commit graph in your terminal, like magic 📚
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Directory to open
    #[arg(short = 'C', long, value_name = "PATH", default_value = ".")]
    repo: PathBuf,

    /// Maximum number of commits to render
    #[arg(short = 'n', long, value_name = "NUMBER")]
    max_count: Option<usize>,

    /// Image protocol to render graph [default: auto]
    #[arg(short, long, value_name = "TYPE")]
    protocol: Option<ImageProtocolType>,

    /// Commit ordering algorithm [default: chrono]
    #[arg(short, long, value_name = "TYPE")]
    order: Option<CommitOrderType>,

    /// Commit graph image cell width [default: auto]
    #[arg(short, long, value_name = "TYPE")]
    graph_width: Option<GraphWidthType>,

    /// Commit graph image edge style [default: rounded]
    #[arg(short = 's', long, value_name = "TYPE")]
    graph_style: Option<GraphStyle>,

    /// Enable antialiasing for commit graph images
    #[arg(long, conflicts_with = "no_graph_antialias")]
    graph_antialias: bool,

    /// Disable antialiasing for commit graph images
    #[arg(long, conflicts_with = "graph_antialias")]
    no_graph_antialias: bool,

    /// Initial selection of commit [default: latest]
    #[arg(short, long, value_name = "TYPE")]
    initial_selection: Option<InitialSelection>,

    /// Primary branch to keep on the leftmost column
    #[arg(short = 'b', long, value_name = "BRANCH")]
    primary_branch: Option<String>,

    /// Maximum number of graph lanes shown, 0 for no limit [default: 0]
    #[arg(long, value_name = "N")]
    graph_max_lanes: Option<u16>,

    /// Only show the refs matching these comma-separated glob patterns, plus the primary branch
    #[arg(long, value_name = "PATTERNS", value_delimiter = ',')]
    refs: Option<Vec<String>>,
}

impl Args {
    fn resolve_graph_antialias(&self, configured: Option<bool>) -> bool {
        if self.graph_antialias {
            true
        } else if self.no_graph_antialias {
            false
        } else {
            configured.unwrap_or(false)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ImageProtocolType {
    Auto,
    Iterm,
    Kitty,
    KittyUnicode,
}

impl From<Option<ImageProtocolType>> for protocol::ImageProtocol {
    fn from(protocol: Option<ImageProtocolType>) -> Self {
        match protocol {
            Some(ImageProtocolType::Auto) => protocol::auto_detect(),
            Some(ImageProtocolType::Iterm) => protocol::ImageProtocol::Iterm2 {
                tmux: protocol::detect_tmux(),
            },
            Some(ImageProtocolType::Kitty) => protocol::ImageProtocol::Kitty,
            Some(ImageProtocolType::KittyUnicode) => protocol::ImageProtocol::KittyUnicode {
                tmux: protocol::detect_tmux(),
            },
            None => protocol::auto_detect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Deserialize)]
#[serde(rename_all = "lowercase")]
enum CommitOrderType {
    Chrono,
    Topo,
}

impl From<Option<CommitOrderType>> for git::SortCommit {
    fn from(order: Option<CommitOrderType>) -> Self {
        match order {
            Some(CommitOrderType::Chrono) => git::SortCommit::Chronological,
            Some(CommitOrderType::Topo) => git::SortCommit::Topological,
            None => git::SortCommit::Chronological,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Deserialize)]
#[serde(rename_all = "lowercase")]
enum GraphWidthType {
    Auto,
    Double,
    Single,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Deserialize)]
#[serde(rename_all = "lowercase")]
enum GraphStyle {
    Rounded,
    Angular,
    Curved,
}

impl From<Option<GraphStyle>> for graph::GraphStyle {
    fn from(style: Option<GraphStyle>) -> Self {
        match style {
            Some(GraphStyle::Rounded) => graph::GraphStyle::Rounded,
            Some(GraphStyle::Angular) => graph::GraphStyle::Angular,
            Some(GraphStyle::Curved) => graph::GraphStyle::Curved,
            None => graph::GraphStyle::Rounded,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Deserialize)]
#[serde(rename_all = "lowercase")]
enum InitialSelection {
    Latest,
    Head,
}

impl From<Option<InitialSelection>> for app::InitialSelection {
    fn from(selection: Option<InitialSelection>) -> Self {
        match selection {
            Some(InitialSelection::Latest) => app::InitialSelection::Latest,
            Some(InitialSelection::Head) => app::InitialSelection::Head,
            None => app::InitialSelection::Latest,
        }
    }
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Ref patterns from the command line, or else the config file. None or only empty patterns mean no filter.
fn initial_ref_selection(
    args_refs: Option<Vec<String>>,
    config_refs: Option<Vec<String>>,
) -> Option<git::RefSelection> {
    let patterns: Vec<String> = args_refs
        .or(config_refs)?
        .into_iter()
        .map(|pattern| pattern.trim().to_string())
        .filter(|pattern| !pattern.is_empty())
        .collect();
    (!patterns.is_empty()).then_some(git::RefSelection::Patterns(patterns))
}

fn main() -> Result<()> {
    let args = Args::parse();
    let (core_config, ui_config, graph_config, color_theme, keybind_patch) = config::load()?;
    let ui_config = match args.graph_max_lanes {
        Some(graph_max_lanes) => config::UiConfig {
            list: config::UiListConfig {
                graph_max_lanes,
                ..ui_config.list
            },
            ..ui_config
        },
        None => ui_config,
    };
    let keybind = keybind::KeyBind::new(keybind_patch);

    let max_count = args.max_count;
    let image_protocol = args.protocol.or(core_config.option.protocol).into();
    let order = args.order.or(core_config.option.order).into();
    let graph_width = args.graph_width.or(core_config.option.graph_width);
    let graph_style = args.graph_style.or(core_config.option.graph_style).into();
    let graph_antialias = args.resolve_graph_antialias(core_config.option.graph_antialias);
    let graph_image_width_mode = graph_config.row_image_width;
    let initial_selection = args
        .initial_selection
        .or(core_config.option.initial_selection)
        .into();
    let mailmap = core_config.git.mailmap;
    let primary_branch = args.primary_branch.filter(|s| !s.is_empty());
    let mut ref_filter =
        initial_ref_selection(args.refs, core_config.option.refs.clone()).map(|selection| {
            git::RefFilter {
                selection,
                primary_branch: primary_branch.clone(),
            }
        });

    let graph_color_set = color::GraphColorSet::new(&graph_config.color);

    let ctx = Rc::new(app::AppContext {
        repository_path: args.repo,
        keybind,
        core_config,
        ui_config,
        color_theme,
        image_protocol,
        tmux_pane_origin: Cell::new(None),
    });

    let ec = event::EventController::init();
    let mut refresh_view_context = None;
    let mut ref_checks = None;
    let mut terminal = None;

    let ret: Result<()> = (|| loop {
        let repository = match git::Repository::load(
            &ctx.repository_path,
            order,
            max_count,
            mailmap,
            ref_filter.as_ref(),
        ) {
            Ok(repository) => repository,
            // Refs selected inside the app may be gone by the time they are loaded.
            Err(err)
                if terminal.is_some()
                    && err.is::<git::NoMatchingRefs>()
                    && ref_filter.take().is_some() =>
            {
                ec.send(event::AppEvent::NotifyWarn(format!(
                    "{err}, showing all refs"
                )));
                continue;
            }
            Err(err) => return Err(err),
        };

        let graph = graph::calc_graph(&repository, primary_branch.as_deref());

        let cell_width_type = check::decide_cell_width_type(&graph, graph_width)?;

        if terminal.is_none() {
            terminal = Some(ratatui::init());
            app::init_focus_reporting(image_protocol);
        }

        // A refresh that finds the repository unchanged runs a new app on the same graph.
        let ref_filter_change = loop {
            let graph_image_manager = GraphImageManager::new(
                &graph,
                &graph_color_set,
                cell_width_type,
                graph_style,
                graph_antialias,
                graph_image_width_mode,
                image_protocol,
            );

            let mut app = App::new(
                &repository,
                graph_image_manager,
                &graph_color_set,
                initial_selection,
                ref_checks.take(),
                ctx.clone(),
                &ec,
            );

            match app.run(terminal.as_mut().unwrap(), refresh_view_context.take())? {
                Ret::Quit => return Ok(()),
                Ret::Refresh(request) => {
                    refresh_view_context = Some(request.context);
                    ref_checks = request.ref_checks;
                    if request.ref_filter != app::RefFilterChange::Keep
                        || !repository.is_unchanged()
                    {
                        break request.ref_filter;
                    }
                }
            }
        };

        match ref_filter_change {
            app::RefFilterChange::Keep => {}
            app::RefFilterChange::Apply(names) => {
                ref_filter = Some(git::RefFilter {
                    selection: git::RefSelection::Names(names),
                    primary_branch: primary_branch.clone(),
                });
            }
            app::RefFilterChange::Clear => {
                ref_filter = None;
            }
        }
    })();

    if terminal.is_some() {
        app::set_focus_reporting(&image_protocol, false);
        ratatui::restore();
    }
    ret
}
