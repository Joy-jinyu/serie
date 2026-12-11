//! The column image (all visible rows as one image) must show exactly the row images stacked top
//! to bottom, narrower rows transparent on the right, whatever was drawn before it.

use std::path::Path;

use base64::Engine;

use crate::{
    color, config, git, graph,
    protocol::{ImageProtocol, PreparedImage},
    test_support::git::GitRepository,
};

/// Decodes the image of a column drawn with `ImageProtocol::Iterm2 { tmux: false }`: its
/// `width=..;height=..` cell size, its PNG header and its pixels.
pub(super) fn decode_column_image(
    image: &PreparedImage,
) -> (String, png::ColorType, png::BitDepth, image::RgbaImage) {
    let symbol = image.cells()[0].symbol_at(0, 0, None);
    let cells = symbol[symbol.find("width=").unwrap()..symbol.find(";preserve").unwrap()].into();
    let data = &symbol[symbol.find("inline=1:").unwrap() + 9..symbol.find('\u{7}').unwrap()];
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    let header = png::Decoder::new(std::io::Cursor::new(&bytes))
        .read_info()
        .unwrap()
        .info()
        .clone();
    let pixels = image::load_from_memory(&bytes).unwrap().to_rgba8();
    (cells, header.color_type, header.bit_depth, pixels)
}

struct Drawing {
    style: graph::GraphStyle,
    cell_width_type: graph::CellWidthType,
    antialias: bool,
    width_mode: graph::GraphImageWidthMode,
    colors: config::GraphColorConfig,
}

impl Drawing {
    fn new() -> Self {
        Drawing {
            style: graph::GraphStyle::Rounded,
            cell_width_type: graph::CellWidthType::Double,
            antialias: false,
            width_mode: graph::GraphImageWidthMode::Compact,
            colors: config::GraphColorConfig::default(),
        }
    }
}

const TRUNK: graph::RowWindow = graph::RowWindow { lo: 0, lanes: 1 };

/// `(offset, rows, window)`: the image of `rows` rows from `offset`, where the window is `None` for whole rows, else `(lo, lanes, pin_trunk)`.
type Step = (usize, usize, Option<(usize, usize, bool)>);

/// Draws every step with one manager and checks each column against the row images. Returns the
/// PNG header of every column image.
fn assert_columns_match_rows(
    graph: &graph::Graph,
    drawing: &Drawing,
    steps: &[Step],
) -> Vec<(png::ColorType, png::BitDepth)> {
    let color_set = color::GraphColorSet::new(&drawing.colors);
    let mut manager = graph::GraphImageManager::new(
        graph,
        &color_set,
        drawing.cell_width_type,
        drawing.style,
        drawing.antialias,
        drawing.width_mode,
        ImageProtocol::Iterm2 { tmux: false },
    );
    let params = graph::ImageParams::new(&color_set, drawing.cell_width_type, drawing.antialias);
    let mut drawing_pixels = graph::DrawingPixels::new(&params);
    let cells_per_lane = manager.cells_per_lane();
    let hashes: Vec<_> = graph
        .commits
        .iter()
        .map(|c| c.commit_hash.clone())
        .collect();
    let mut headers = Vec::new();
    for &(offset, len, window) in steps {
        let rows = &hashes[offset..offset + len];
        // Without a window the manager draws whole rows, except in Fixed width mode.
        let (row_window, truncated, pin) = match window {
            Some((lo, lanes, pin)) => (graph::RowWindow { lo, lanes }, true, pin),
            None => (TRUNK, false, false),
        };
        manager.set_window(row_window, truncated, pin);
        let row_window = (truncated || drawing.width_mode == graph::GraphImageWidthMode::Fixed)
            .then_some(row_window);
        manager.ensure_column(rows);

        let mut expected = vec![(manager.column_image().unwrap(), row_window)];
        if let Some((_, _, true)) = window {
            let trunk = manager.trunk_column_image().unwrap();
            expected.push((trunk, Some(TRUNK)));
        }
        for (image, row_window) in expected {
            let row_images: Vec<_> = rows
                .iter()
                .map(|commit_hash| {
                    let row = match row_window {
                        Some(window) => graph::build_window_graph_row_image(
                            graph,
                            &params,
                            &mut drawing_pixels,
                            drawing.style,
                            drawing.width_mode,
                            commit_hash,
                            window,
                        ),
                        None => graph::build_single_graph_row_image(
                            graph,
                            &params,
                            &mut drawing_pixels,
                            drawing.style,
                            drawing.width_mode,
                            commit_hash,
                        ),
                    };
                    (row.cell_count, image::load_from_memory(&row.bytes).unwrap())
                })
                .collect();
            let cell_count = row_images.iter().map(|(count, _)| *count).max().unwrap();
            let lane_width = row_images[0].1.width() / row_images[0].0 as u32;
            let row_height = row_images[0].1.height();
            let mut stacked =
                image::RgbaImage::new(lane_width * cell_count as u32, row_height * len as u32);
            for (i, (_, row)) in row_images.iter().enumerate() {
                image::imageops::replace(
                    &mut stacked,
                    &row.to_rgba8(),
                    0,
                    i as i64 * row_height as i64,
                );
            }

            let (cells, color_type, bit_depth, pixels) = decode_column_image(image);
            assert_eq!(
                cells,
                format!("width={};height={len}", cell_count * cells_per_lane),
                "offset {offset}, window {window:?}"
            );
            assert!(
                pixels == stacked,
                "offset {offset}, window {window:?}: column pixels differ from the row images"
            );
            headers.push((color_type, bit_depth));
        }
    }
    headers
}

/// Master with `branches` branches of two commits each, merged one after another, so the top
/// rows use `branches + 1` lanes.
fn branches_repository(path: &Path, branches: usize) -> git::Repository {
    let git = GitRepository::new(path);
    git.init();
    git.commit("001", "2024-01-01");
    for b in 0..branches {
        git.checkout("master");
        git.checkout_b(&format!("b{b}"));
        git.commit(&format!("{b}-1"), &format!("2024-02-{:02}", b + 1));
    }
    for b in 0..branches {
        git.checkout(&format!("b{b}"));
        git.commit(&format!("{b}-2"), &format!("2024-03-{:02}", b + 1));
    }
    git.checkout("master");
    for b in 0..branches {
        git.merge(&[&format!("b{b}")], &format!("2024-04-{:02}", b + 1));
    }
    git::Repository::load(path, git::SortCommit::Chronological, None, true, None).unwrap()
}

/// Every offset down and back up, one row at a time.
fn scroll(
    last: usize,
    height: usize,
    window: impl Fn(usize) -> Option<(usize, usize, bool)>,
) -> Vec<Step> {
    (0..=last)
        .chain((0..last).rev())
        .enumerate()
        .map(|(step, offset)| (offset, height, window(step)))
        .collect()
}

#[test]
fn column_image_matches_row_images_while_scrolling() {
    let dir = tempfile::tempdir().unwrap();
    let repository = branches_repository(dir.path(), 8);
    let graph = graph::calc_graph(&repository, None);
    let height = 6;
    let last = graph.commits.len() - height;

    let mut steps = scroll(last, height, |_| None);
    // The window moves every third step, and lane 0 is pinned while it is away from the left.
    steps.extend(scroll(last, height, |step| {
        let lo = step / 3 % 3;
        Some((lo, 4, lo > 0))
    }));
    // Back to whole rows after the windows.
    steps.extend(scroll(last, height, |_| None));

    let headers = assert_columns_match_rows(&graph, &Drawing::new(), &steps);
    assert!(headers
        .iter()
        .all(|&header| header == (png::ColorType::Indexed, png::BitDepth::Four)));
}

#[test]
fn column_image_matches_row_images_with_single_cells_and_fixed_width() {
    let dir = tempfile::tempdir().unwrap();
    let repository = branches_repository(dir.path(), 8);
    let graph = graph::calc_graph(&repository, None);
    let height = 5;
    let last = graph.commits.len() - height;
    let drawing = Drawing {
        style: graph::GraphStyle::Curved,
        cell_width_type: graph::CellWidthType::Single,
        width_mode: graph::GraphImageWidthMode::Fixed,
        ..Drawing::new()
    };

    let steps = scroll(last, height, |step| Some((step / 4 % 2, 7, false)));
    assert_columns_match_rows(&graph, &drawing, &steps);
}

#[test]
fn column_image_matches_row_images_with_more_than_16_colors() {
    let dir = tempfile::tempdir().unwrap();
    let repository = branches_repository(dir.path(), 18);
    let graph = graph::calc_graph(&repository, None);
    let height = 8;
    let last = graph.commits.len() - height;
    let drawing = Drawing {
        colors: many_colors(),
        ..Drawing::new()
    };

    // Lane 0 is pinned, so its column keeps rows packed with 4 bits when the palette grows.
    let steps = scroll(last, height, |_| Some((1, 18, true)));
    let headers = assert_columns_match_rows(&graph, &drawing, &steps);
    // The palette switches to 8 bits once the rows with all lanes have been drawn.
    assert_eq!(
        headers.first(),
        Some(&(png::ColorType::Indexed, png::BitDepth::Four))
    );
    assert_eq!(
        headers.last(),
        Some(&(png::ColorType::Indexed, png::BitDepth::Eight))
    );
}

#[test]
fn column_image_matches_row_images_with_antialias() {
    let dir = tempfile::tempdir().unwrap();
    let repository = branches_repository(dir.path(), 18);
    let graph = graph::calc_graph(&repository, None);
    let height = 8;
    let last = graph.commits.len() - height;
    let drawing = Drawing {
        style: graph::GraphStyle::Angular,
        antialias: true,
        colors: many_colors(),
        ..Drawing::new()
    };

    let mut steps = scroll(last, height, |_| None);
    steps.extend(scroll(last, height, |step| {
        Some((step / 3 % 2, 12, step / 3 % 2 == 1))
    }));
    let headers = assert_columns_match_rows(&graph, &drawing, &steps);
    // Blended edges have more colors than a palette holds.
    assert_eq!(
        headers.last(),
        Some(&(png::ColorType::Rgba, png::BitDepth::Eight))
    );
}

fn many_colors() -> config::GraphColorConfig {
    config::GraphColorConfig {
        branches: (0..19).map(|i| format!("#{:02X}4080", i * 10)).collect(),
        ..config::GraphColorConfig::default()
    }
}

#[test]
fn column_image_matches_row_images_with_odd_widths_and_translucent_colors() {
    let dir = tempfile::tempdir().unwrap();
    let repository = branches_repository(dir.path(), 8);
    let graph = graph::calc_graph(&repository, None);
    let height = 6;
    let last = graph.commits.len() - height;
    // Single cells are 25 pixels wide, so rows of odd lane counts end in half a byte at 4 bits.
    // One branch color is transparent with nonzero RGB, and the background is translucent.
    let drawing = Drawing {
        cell_width_type: graph::CellWidthType::Single,
        colors: config::GraphColorConfig {
            branches: vec!["#E06C76".into(), "#FFFFFF00".into(), "#61AFEF80".into()],
            background: "#20304080".into(),
            ..config::GraphColorConfig::default()
        },
        ..Drawing::new()
    };

    let headers = assert_columns_match_rows(&graph, &drawing, &scroll(last, height, |_| None));
    assert!(headers
        .iter()
        .all(|&header| header == (png::ColorType::Indexed, png::BitDepth::Four)));
}

/// Like a terminal that scrolls the list: while scrolling, only the row brought in gets an image,
/// and the whole screen gets one when the scroll stops.
#[test]
fn column_image_matches_row_images_for_rows_brought_in_by_scrolling() {
    let dir = tempfile::tempdir().unwrap();
    let repository = branches_repository(dir.path(), 8);
    let graph = graph::calc_graph(&repository, None);
    let height = 6;
    let last = graph.commits.len() - height;

    let mut steps = Vec::new();
    for window in [None, Some((1, 4, true))] {
        steps.push((0, height, window));
        for offset in 1..=last {
            // Down: the row at the bottom.
            steps.push((offset + height - 1, 1, window));
            if offset % 4 == 0 {
                steps.push((offset, height, window));
            }
        }
        for offset in (0..last).rev() {
            // Up: the row at the top.
            steps.push((offset, 1, window));
            if offset % 3 == 0 {
                steps.push((offset, height, window));
            }
        }
    }
    assert_columns_match_rows(&graph, &Drawing::new(), &steps);
}
