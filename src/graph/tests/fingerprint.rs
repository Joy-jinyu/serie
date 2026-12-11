//! Fingerprints the graph of large repositories: one hash of the layout (commit positions and
//! edges of every row) and one of the row images, to compare graph calculation changes.
//! Ignored by default. Usage:
//! `SERIE_GRAPH_FINGERPRINT_REPOS=/path/a:/path/b cargo test --release graph_fingerprint -- --ignored --nocapture`

use std::{
    hash::{Hash, Hasher},
    path::Path,
};

use rustc_hash::FxHasher;

use crate::{color, config, git, graph};

const REPOS_ENV: &str = "SERIE_GRAPH_FINGERPRINT_REPOS";

#[test]
#[ignore]
fn graph_fingerprint() {
    let repos = std::env::var(REPOS_ENV).expect("set SERIE_GRAPH_FINGERPRINT_REPOS");
    for repo in repos.split(':') {
        for sort in [git::SortCommit::Chronological, git::SortCommit::Topological] {
            // A max count leaves parents out of the graph, which draws the edges running off it
            for max_count in [None, Some(5000)] {
                let repository =
                    git::Repository::load(Path::new(repo), sort, max_count, true, None).unwrap();
                for primary_branch in [None, Some("master")] {
                    print_fingerprint(repo, sort, max_count, &repository, primary_branch);
                }
            }
        }
    }
}

fn print_fingerprint(
    repo: &str,
    sort: git::SortCommit,
    max_count: Option<usize>,
    repository: &git::Repository,
    primary_branch: Option<&str>,
) {
    let start = std::time::Instant::now();
    let graph = graph::calc_graph(repository, primary_branch);
    let calc_ms = start.elapsed().as_secs_f64() * 1000.0;
    let (edge_count, layout) = layout_hash(&graph);
    let images = row_images_hash(&graph);
    println!(
        "FINGERPRINT repo={repo} sort={sort:?} max_count={max_count:?} primary={primary_branch:?} commits={} edges={edge_count} max_pos_x={} warning={:?} layout={layout:016x} images={images:016x} calc_graph_ms={calc_ms:.1}",
        graph.commits.len(),
        graph.max_pos_x,
        graph.warning,
    );
}

fn layout_hash(graph: &graph::Graph) -> (usize, u64) {
    let mut h = FxHasher::default();
    let mut edge_count = 0;
    h.write_u64(graph.max_pos_x as u64);
    graph.warning.hash(&mut h);
    h.write_u64(graph.commits.len() as u64);
    h.write_u64(graph.edges.len() as u64);
    for (row, edges) in graph.edges.iter().enumerate() {
        let commit = graph.commits[row];
        let (x, y) = graph.commit_pos_map[&commit.commit_hash];
        commit.commit_hash.as_str().hash(&mut h);
        h.write_u64(x as u64);
        h.write_u64(y as u64);
        h.write_u64(edges.len() as u64);
        edge_count += edges.len();
        for e in edges {
            h.write_u8(e.edge_type as u8);
            h.write_u64(e.pos_x as u64);
            h.write_u64(e.associated_line_pos_x as u64);
        }
    }
    (edge_count, h.finish())
}

/// Hashes every row drawn whole (compact width) and drawn inside a lane window (fixed width).
fn row_images_hash(graph: &graph::Graph) -> u64 {
    let color_set = color::GraphColorSet::new(&config::GraphColorConfig::default());
    let params = graph::ImageParams::new(&color_set, graph::CellWidthType::Double, false);
    let mut pixels = graph::DrawingPixels::new(&params);
    let window = graph::RowWindow { lo: 2, lanes: 10 };
    let mut h = FxHasher::default();
    for commit in &graph.commits {
        let whole = graph::build_single_graph_row_image(
            graph,
            &params,
            &mut pixels,
            graph::GraphStyle::Rounded,
            graph::GraphImageWidthMode::Compact,
            &commit.commit_hash,
        );
        h.write(&whole.bytes);
        let windowed = graph::build_window_graph_row_image(
            graph,
            &params,
            &mut pixels,
            graph::GraphStyle::Rounded,
            graph::GraphImageWidthMode::Fixed,
            &commit.commit_hash,
            window,
        );
        h.write(&windowed.bytes);
    }
    h.finish()
}

/// Fingerprints the column images (one image of the visible rows) while scrolling: decoded pixels
/// and the cell size of each, so the encoding may change but the picture may not. Usage:
/// `SERIE_GRAPH_FINGERPRINT_REPOS=/path/a cargo test --release graph_column_fingerprint -- --ignored --nocapture`
#[test]
#[ignore]
fn graph_column_fingerprint() {
    let repos = std::env::var(REPOS_ENV).expect("set SERIE_GRAPH_FINGERPRINT_REPOS");
    for repo in repos.split(':') {
        let repository = git::Repository::load(
            Path::new(repo),
            git::SortCommit::Chronological,
            None,
            true,
            None,
        )
        .unwrap();
        let graph = graph::calc_graph(&repository, None);
        for case in COLUMN_CASES {
            let start = std::time::Instant::now();
            let (images, hash) = column_images_hash(&graph, case);
            println!(
                "COLUMN_FINGERPRINT repo={repo} case={} images={images} hash={hash:016x} ms={:.0}",
                case.name,
                start.elapsed().as_secs_f64() * 1000.0
            );
        }
    }
}

struct ColumnCase {
    name: &'static str,
    style: graph::GraphStyle,
    cell_width_type: graph::CellWidthType,
    antialias: bool,
    width_mode: graph::GraphImageWidthMode,
    /// `None` draws whole rows. Otherwise `(lo, lanes, pin_trunk)`; `lo` moves by 2 every 40 steps.
    window: Option<(usize, usize, bool)>,
    height: usize,
}

const COLUMN_CASES: &[ColumnCase] = &[
    ColumnCase {
        name: "whole-78",
        style: graph::GraphStyle::Rounded,
        cell_width_type: graph::CellWidthType::Double,
        antialias: false,
        width_mode: graph::GraphImageWidthMode::Compact,
        window: None,
        height: 78,
    },
    ColumnCase {
        name: "window-52",
        style: graph::GraphStyle::Rounded,
        cell_width_type: graph::CellWidthType::Double,
        antialias: false,
        width_mode: graph::GraphImageWidthMode::Compact,
        window: Some((0, 5, false)),
        height: 52,
    },
    ColumnCase {
        name: "window-pinned-52",
        style: graph::GraphStyle::Rounded,
        cell_width_type: graph::CellWidthType::Double,
        antialias: false,
        width_mode: graph::GraphImageWidthMode::Compact,
        window: Some((3, 9, true)),
        height: 52,
    },
    ColumnCase {
        name: "fixed-curved-single-40",
        style: graph::GraphStyle::Curved,
        cell_width_type: graph::CellWidthType::Single,
        antialias: false,
        width_mode: graph::GraphImageWidthMode::Fixed,
        window: Some((2, 10, false)),
        height: 40,
    },
    ColumnCase {
        name: "antialias-angular-40",
        style: graph::GraphStyle::Angular,
        cell_width_type: graph::CellWidthType::Double,
        antialias: true,
        width_mode: graph::GraphImageWidthMode::Compact,
        window: None,
        height: 40,
    },
];

/// Scrolls one row at a time over the first 300 offsets, then by 211 rows to the end.
fn column_images_hash(graph: &graph::Graph, case: &ColumnCase) -> (usize, u64) {
    let color_set = color::GraphColorSet::new(&config::GraphColorConfig::default());
    let mut manager = graph::GraphImageManager::new(
        graph,
        &color_set,
        case.cell_width_type,
        case.style,
        case.antialias,
        case.width_mode,
        crate::protocol::ImageProtocol::Iterm2 { tmux: false },
    );
    let hashes: Vec<_> = graph
        .commits
        .iter()
        .map(|c| c.commit_hash.clone())
        .collect();
    let last = hashes.len().saturating_sub(case.height);
    let offsets = (0..300.min(last)).chain((300..=last).step_by(211));
    let mut h = FxHasher::default();
    let mut images = 0;
    for (step, offset) in offsets.enumerate() {
        match case.window {
            Some((lo, lanes, pin)) => manager.set_window(
                graph::RowWindow {
                    lo: lo + step / 40 % 2 * 2,
                    lanes,
                },
                true,
                pin,
            ),
            None => manager.set_window(graph::RowWindow { lo: 0, lanes: 1 }, false, false),
        }
        manager.ensure_column(&hashes[offset..offset + case.height]);
        let trunk = manager.trunk_column_image();
        for image in manager.column_image().into_iter().chain(trunk) {
            let (cells, _, _, pixels) = super::column::decode_column_image(image);
            cells.hash(&mut h);
            h.write_u32(pixels.width());
            h.write_u32(pixels.height());
            h.write(pixels.as_raw());
            images += 1;
        }
    }
    (images, h.finish())
}
