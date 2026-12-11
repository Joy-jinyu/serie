use std::{
    borrow::Cow,
    env,
    io::{self, Write},
    num::NonZeroU16,
    process::{Command, Stdio},
};

use base64::Engine;
use ratatui::{
    buffer::CellDiffOption,
    style::{Color, Style},
};

// By default assume the Iterm2 is the best protocol to use for all terminals *unless* an env
// variable is set that suggests the terminal is probably Kitty.
pub fn auto_detect() -> ImageProtocol {
    if detect_kitty_graphics_protocol() {
        if detect_tmux() {
            ImageProtocol::KittyUnicode { tmux: true }
        } else {
            ImageProtocol::Kitty
        }
    } else {
        ImageProtocol::Iterm2 {
            tmux: detect_tmux(),
        }
    }
}

fn detect_kitty_graphics_protocol() -> bool {
    // kitty
    // https://sw.kovidgoyal.net/kitty/glossary/#envvar-KITTY_WINDOW_ID
    env::var("KITTY_WINDOW_ID").is_ok()
    // ghostty
    // https://ghostty.org/docs/help/terminfo
    || env::var("TERM").ok().is_some_and(|t| t == "xterm-ghostty")
    || env::var("GHOSTTY_RESOURCES_DIR").is_ok()
}

pub fn detect_tmux() -> bool {
    env::var("TMUX").is_ok_and(|tmux| !tmux.is_empty())
        || env::var("TERM").is_ok_and(|term| term.starts_with("tmux"))
        || env::var("TERM_PROGRAM").is_ok_and(|term_program| term_program == "tmux")
}

#[derive(Debug, Clone, Copy)]
pub enum ImageProtocol {
    Iterm2 { tmux: bool },
    Kitty,
    KittyUnicode { tmux: bool },
}

#[derive(Debug, Clone)]
pub struct PreparedImageCell {
    symbol: String,
    style: Style,
    diff_option: CellDiffOption,
    tmux_passthrough: bool,
    /// Written after the symbol, outside any tmux passthrough.
    after: &'static str,
}

impl PreparedImageCell {
    /// `x` and `y` are the 0-based cell position in the terminal (the tmux pane).
    /// `tmux_pane_origin` comes from `ImageProtocol::tmux_pane_origin`.
    pub fn symbol_at(&self, x: u16, y: u16, tmux_pane_origin: Option<(u16, u16)>) -> Cow<'_, str> {
        if self.tmux_passthrough {
            let wrapped = iterm2_tmux_passthrough(&self.symbol, x, y, tmux_pane_origin);
            Cow::Owned(wrapped + self.after)
        } else if self.after.is_empty() {
            Cow::Borrowed(&self.symbol)
        } else {
            Cow::Owned(format!("{}{}", self.symbol, self.after))
        }
    }

    pub fn style(&self) -> Style {
        self.style
    }

    pub fn diff_option(&self) -> CellDiffOption {
        self.diff_option
    }
}

#[derive(Debug, Clone)]
pub struct PreparedImage {
    cells: Vec<PreparedImageCell>,
    upload_data: Option<String>,
    rows: usize,
}

impl PreparedImage {
    /// The cells of the top row. The first one carries the image; the rest are skipped.
    pub fn cells(&self) -> &[PreparedImageCell] {
        &self.cells
    }

    /// Terminal rows the image covers. Cells below the top row are skipped too.
    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn take_upload_data(&mut self) -> Option<String> {
        self.upload_data.take()
    }
}

impl ImageProtocol {
    pub fn prepare_image(&self, bytes: &[u8], cell_width: usize, image_id: u32) -> PreparedImage {
        let tmux_passthrough = matches!(self, ImageProtocol::Iterm2 { tmux: true });
        let symbol = match self {
            ImageProtocol::Iterm2 { tmux: false } => iterm2_encode(bytes, cell_width, 1),
            // The passthrough wrapper is added at render time, when the cell position is known.
            ImageProtocol::Iterm2 { tmux: true } => {
                iterm2_encode(bytes, cell_width, 1).replace('\x1b', "\x1b\x1b")
            }
            ImageProtocol::Kitty => kitty_encode(bytes, cell_width, 1),
            ImageProtocol::KittyUnicode { tmux } => {
                return kitty_unicode_prepare(bytes, cell_width, image_id, *tmux);
            }
        };
        image_cells(symbol, "", cell_width, 1, tmux_passthrough)
    }

    /// Whether one image may cover several rows. Then a graph column is drawn as one image,
    /// which the terminal handles much faster than an image per row.
    pub fn draws_tall_images(&self) -> bool {
        matches!(self, ImageProtocol::Iterm2 { .. })
    }

    /// An image `cell_width` cells wide and `rows` rows tall, for `draws_tall_images`.
    pub fn prepare_tall_image(
        &self,
        bytes: &[u8],
        cell_width: usize,
        rows: usize,
    ) -> PreparedImage {
        let encoded = iterm2_encode(bytes, cell_width, rows);
        // The terminal moves the cursor past the image, but the buffer diff expects it one cell
        // right of the image's first cell. Inside tmux the passthrough leaves the pane cursor on
        // that cell, so moving one cell right is enough; without tmux it is saved and restored.
        match self {
            ImageProtocol::Iterm2 { tmux: true } => image_cells(
                encoded.replace('\x1b', "\x1b\x1b"),
                "\x1b[C",
                cell_width,
                rows,
                true,
            ),
            _ => image_cells(
                format!("\x1b7{encoded}"),
                "\x1b8\x1b[C",
                cell_width,
                rows,
                false,
            ),
        }
    }

    pub fn clear_line(&self, y: u16) {
        match self {
            ImageProtocol::Iterm2 { .. } => {}
            ImageProtocol::Kitty => kitty_clear_line(y),
            ImageProtocol::KittyUnicode { .. } => {}
        }
    }

    pub fn clear(&self) {
        match self {
            ImageProtocol::Iterm2 { .. } => {}
            ImageProtocol::Kitty => kitty_clear(),
            ImageProtocol::KittyUnicode { .. } => {}
        }
    }

    pub fn delete_images(&self, image_ids: &[u32]) -> Result<(), std::io::Error> {
        match self {
            ImageProtocol::Iterm2 { .. } | ImageProtocol::Kitty => Ok(()),
            ImageProtocol::KittyUnicode { tmux } => kitty_unicode_delete_images(image_ids, *tmux),
        }
    }

    /// tmux redraws a pane from its own text grid, which erases iTerm2 images passed through to
    /// the outer terminal. Focus-in is reported when the pane is shown again, so the app can redraw.
    pub fn redraw_on_focus_gained(&self) -> bool {
        matches!(self, ImageProtocol::Iterm2 { tmux: true })
    }

    /// Where the pane is and whether scrolling it moves the images.
    /// Query again whenever the pane may have moved (start, resize, focus gained).
    pub fn pane_info(&self) -> PaneInfo {
        let enabled = env::var("SERIE_SCROLL_REGION").map_or(true, |v| v != "0");
        match self {
            ImageProtocol::Iterm2 { tmux: true } => {
                let pane = query_tmux_pane();
                PaneInfo {
                    tmux_pane_origin: pane.map(|p| p.origin),
                    scroll_moves_images: enabled && pane.is_some_and(|p| p.scroll_moves_images),
                }
            }
            ImageProtocol::Iterm2 { tmux: false } => PaneInfo {
                tmux_pane_origin: None,
                scroll_moves_images: enabled && is_iterm2(),
            },
            _ => PaneInfo::default(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PaneInfo {
    /// The top-left cell of the tmux pane in the outer terminal, 0-based.
    pub tmux_pane_origin: Option<(u16, u16)>,
    /// iTerm2 keeps images in the cells, so scrolling a region moves them with the text
    /// (`VT100Grid scrollRect:downBy:`). tmux passes the scroll on instead of redrawing the
    /// region only for a full-width pane or a terminal with left and right margins, and only when
    /// the window fits the client (`tty_cmd_scrollup` in tmux's tty.c). A redrawn region would
    /// lose the images. `SERIE_SCROLL_REGION=0` turns it off.
    pub scroll_moves_images: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TmuxPane {
    origin: (u16, u16),
    scroll_moves_images: bool,
}

fn is_iterm2() -> bool {
    env::var("TERM_PROGRAM").is_ok_and(|v| v == "iTerm.app")
        || env::var("LC_TERMINAL").is_ok_and(|v| v == "iTerm2")
}

// tmux writes passthrough data to the outer terminal immediately, wherever its cursor happens
// to be, and before any pending text of the same output. So each image moves the outer cursor
// to its own cell first.
fn iterm2_tmux_passthrough(
    escaped_seq: &str,
    x: u16,
    y: u16,
    tmux_pane_origin: Option<(u16, u16)>,
) -> String {
    match tmux_pane_origin {
        Some((left, top)) => format!(
            "\x1bPtmux;\x1b\x1b[{};{}H{escaped_seq}\x1b\\",
            top + y + 1,
            left + x + 1
        ),
        None => format!("\x1bPtmux;{escaped_seq}\x1b\\"),
    }
}

fn query_tmux_pane() -> Option<TmuxPane> {
    let pane = env::var("TMUX_PANE").ok()?;
    let output = Command::new("tmux")
        .args([
            "display-message",
            "-p",
            "-t",
            &pane,
            "#{pane_left},#{pane_top},#{window_offset_x},#{window_offset_y},#{status},#{status-position},#{pane_width},#{client_width},#{window_bigger},#{client_termtype},#{client_termfeatures}",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_tmux_pane(std::str::from_utf8(&output.stdout).ok()?)
}

// Same offsets as tmux uses for its own output: pane position, minus the window offset when the
// window is larger than the client, plus the status lines when the status bar is at the top.
fn parse_tmux_pane(s: &str) -> Option<TmuxPane> {
    // The features come last: they are separated by commas too.
    let fields: Vec<&str> = s.trim_end().splitn(11, ',').collect();
    let [left, top, offset_x, offset_y, status, status_position, ref rest @ ..] = fields[..] else {
        return None;
    };
    let number = |v: &str| -> Option<u16> {
        if v.is_empty() {
            Some(0)
        } else {
            v.parse().ok()
        }
    };
    let status_lines = match status {
        "off" => 0,
        "on" => 1,
        n => n.parse().ok()?,
    };
    let status_top = if status_position == "top" {
        status_lines
    } else {
        0
    };
    let origin_left = number(left)?.saturating_sub(number(offset_x)?);
    let origin_top = (number(top)? + status_top).saturating_sub(number(offset_y)?);
    let scroll_moves_images = match *rest {
        [pane_width, client_width, bigger, termtype, features] => {
            let full_width = number(left)? == 0 && number(pane_width)? >= number(client_width)?;
            let margins = features.split(',').any(|f| f == "margins");
            termtype.starts_with("iTerm2") && bigger != "1" && (full_width || margins)
        }
        _ => false,
    };
    Some(TmuxPane {
        origin: (origin_left, origin_top),
        scroll_moves_images,
    })
}

const KITTY_PLACEHOLDER: char = '\u{10EEEE}';
static ROW_COLUMN_DIACRITICS: &[char] = &[
    '\u{0305}',
    '\u{030D}',
    '\u{030E}',
    '\u{0310}',
    '\u{0312}',
    '\u{033D}',
    '\u{033E}',
    '\u{033F}',
    '\u{0346}',
    '\u{034A}',
    '\u{034B}',
    '\u{034C}',
    '\u{0350}',
    '\u{0351}',
    '\u{0352}',
    '\u{0357}',
    '\u{035B}',
    '\u{0363}',
    '\u{0364}',
    '\u{0365}',
    '\u{0366}',
    '\u{0367}',
    '\u{0368}',
    '\u{0369}',
    '\u{036A}',
    '\u{036B}',
    '\u{036C}',
    '\u{036D}',
    '\u{036E}',
    '\u{036F}',
    '\u{0483}',
    '\u{0484}',
    '\u{0485}',
    '\u{0486}',
    '\u{0487}',
    '\u{0592}',
    '\u{0593}',
    '\u{0594}',
    '\u{0595}',
    '\u{0597}',
    '\u{0598}',
    '\u{0599}',
    '\u{059C}',
    '\u{059D}',
    '\u{059E}',
    '\u{059F}',
    '\u{05A0}',
    '\u{05A1}',
    '\u{05A8}',
    '\u{05A9}',
    '\u{05AB}',
    '\u{05AC}',
    '\u{05AF}',
    '\u{05C4}',
    '\u{0610}',
    '\u{0611}',
    '\u{0612}',
    '\u{0613}',
    '\u{0614}',
    '\u{0615}',
    '\u{0616}',
    '\u{0617}',
    '\u{0657}',
    '\u{0658}',
    '\u{0659}',
    '\u{065A}',
    '\u{065B}',
    '\u{065D}',
    '\u{065E}',
    '\u{06D6}',
    '\u{06D7}',
    '\u{06D8}',
    '\u{06D9}',
    '\u{06DA}',
    '\u{06DB}',
    '\u{06DC}',
    '\u{06DF}',
    '\u{06E0}',
    '\u{06E1}',
    '\u{06E2}',
    '\u{06E4}',
    '\u{06E7}',
    '\u{06E8}',
    '\u{06EB}',
    '\u{06EC}',
    '\u{0730}',
    '\u{0732}',
    '\u{0733}',
    '\u{0735}',
    '\u{0736}',
    '\u{073A}',
    '\u{073D}',
    '\u{073F}',
    '\u{0740}',
    '\u{0741}',
    '\u{0743}',
    '\u{0745}',
    '\u{0747}',
    '\u{0749}',
    '\u{074A}',
    '\u{07EB}',
    '\u{07EC}',
    '\u{07ED}',
    '\u{07EE}',
    '\u{07EF}',
    '\u{07F0}',
    '\u{07F1}',
    '\u{07F3}',
    '\u{0816}',
    '\u{0817}',
    '\u{0818}',
    '\u{0819}',
    '\u{081B}',
    '\u{081C}',
    '\u{081D}',
    '\u{081E}',
    '\u{081F}',
    '\u{0820}',
    '\u{0821}',
    '\u{0822}',
    '\u{0823}',
    '\u{0825}',
    '\u{0826}',
    '\u{0827}',
    '\u{0829}',
    '\u{082A}',
    '\u{082B}',
    '\u{082C}',
    '\u{082D}',
    '\u{0951}',
    '\u{0953}',
    '\u{0954}',
    '\u{0F82}',
    '\u{0F83}',
    '\u{0F86}',
    '\u{0F87}',
    '\u{135D}',
    '\u{135E}',
    '\u{135F}',
    '\u{17DD}',
    '\u{193A}',
    '\u{1A17}',
    '\u{1A75}',
    '\u{1A76}',
    '\u{1A77}',
    '\u{1A78}',
    '\u{1A79}',
    '\u{1A7A}',
    '\u{1A7B}',
    '\u{1A7C}',
    '\u{1B6B}',
    '\u{1B6D}',
    '\u{1B6E}',
    '\u{1B6F}',
    '\u{1B70}',
    '\u{1B71}',
    '\u{1B72}',
    '\u{1B73}',
    '\u{1CD0}',
    '\u{1CD1}',
    '\u{1CD2}',
    '\u{1CDA}',
    '\u{1CDB}',
    '\u{1CE0}',
    '\u{1DC0}',
    '\u{1DC1}',
    '\u{1DC3}',
    '\u{1DC4}',
    '\u{1DC5}',
    '\u{1DC6}',
    '\u{1DC7}',
    '\u{1DC8}',
    '\u{1DC9}',
    '\u{1DCB}',
    '\u{1DCC}',
    '\u{1DD1}',
    '\u{1DD2}',
    '\u{1DD3}',
    '\u{1DD4}',
    '\u{1DD5}',
    '\u{1DD6}',
    '\u{1DD7}',
    '\u{1DD8}',
    '\u{1DD9}',
    '\u{1DDA}',
    '\u{1DDB}',
    '\u{1DDC}',
    '\u{1DDD}',
    '\u{1DDE}',
    '\u{1DDF}',
    '\u{1DE0}',
    '\u{1DE1}',
    '\u{1DE2}',
    '\u{1DE3}',
    '\u{1DE4}',
    '\u{1DE5}',
    '\u{1DE6}',
    '\u{1DFE}',
    '\u{20D0}',
    '\u{20D1}',
    '\u{20D4}',
    '\u{20D5}',
    '\u{20D6}',
    '\u{20D7}',
    '\u{20DB}',
    '\u{20DC}',
    '\u{20E1}',
    '\u{20E7}',
    '\u{20E9}',
    '\u{20F0}',
    '\u{2CEF}',
    '\u{2CF0}',
    '\u{2CF1}',
    '\u{2DE0}',
    '\u{2DE1}',
    '\u{2DE2}',
    '\u{2DE3}',
    '\u{2DE4}',
    '\u{2DE5}',
    '\u{2DE6}',
    '\u{2DE7}',
    '\u{2DE8}',
    '\u{2DE9}',
    '\u{2DEA}',
    '\u{2DEB}',
    '\u{2DEC}',
    '\u{2DED}',
    '\u{2DEE}',
    '\u{2DEF}',
    '\u{2DF0}',
    '\u{2DF1}',
    '\u{2DF2}',
    '\u{2DF3}',
    '\u{2DF4}',
    '\u{2DF5}',
    '\u{2DF6}',
    '\u{2DF7}',
    '\u{2DF8}',
    '\u{2DF9}',
    '\u{2DFA}',
    '\u{2DFB}',
    '\u{2DFC}',
    '\u{2DFD}',
    '\u{2DFE}',
    '\u{2DFF}',
    '\u{A66F}',
    '\u{A67C}',
    '\u{A67D}',
    '\u{A6F0}',
    '\u{A6F1}',
    '\u{A8E0}',
    '\u{A8E1}',
    '\u{A8E2}',
    '\u{A8E3}',
    '\u{A8E4}',
    '\u{A8E5}',
    '\u{A8E6}',
    '\u{A8E7}',
    '\u{A8E8}',
    '\u{A8E9}',
    '\u{A8EA}',
    '\u{A8EB}',
    '\u{A8EC}',
    '\u{A8ED}',
    '\u{A8EE}',
    '\u{A8EF}',
    '\u{A8F0}',
    '\u{A8F1}',
    '\u{AAB0}',
    '\u{AAB2}',
    '\u{AAB3}',
    '\u{AAB7}',
    '\u{AAB8}',
    '\u{AABE}',
    '\u{AABF}',
    '\u{AAC1}',
    '\u{FE20}',
    '\u{FE21}',
    '\u{FE22}',
    '\u{FE23}',
    '\u{FE24}',
    '\u{FE25}',
    '\u{FE26}',
    '\u{10A0F}',
    '\u{10A38}',
    '\u{1D185}',
    '\u{1D186}',
    '\u{1D187}',
    '\u{1D188}',
    '\u{1D189}',
    '\u{1D1AA}',
    '\u{1D1AB}',
    '\u{1D1AC}',
    '\u{1D1AD}',
    '\u{1D242}',
    '\u{1D243}',
    '\u{1D244}',
];

fn to_base64_str(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn image_cells(
    symbol: String,
    after: &'static str,
    cell_width: usize,
    rows: usize,
    tmux_passthrough: bool,
) -> PreparedImage {
    let mut cells = Vec::with_capacity(cell_width);
    cells.push(PreparedImageCell {
        symbol,
        style: Style::default(),
        // The escape sequence occupies one buffer cell. Covered cells are skipped below,
        // so its string width must not make diffing jump past the image or into another row.
        diff_option: CellDiffOption::ForcedWidth(NonZeroU16::MIN),
        tmux_passthrough,
        after,
    });
    for _ in 1..cell_width {
        cells.push(PreparedImageCell {
            symbol: String::new(),
            style: Style::default(),
            diff_option: CellDiffOption::Skip,
            tmux_passthrough: false,
            after: "",
        });
    }
    PreparedImage {
        cells,
        upload_data: None,
        rows,
    }
}

// https://iterm2.com/documentation-images.html
fn iterm2_encode(bytes: &[u8], cell_width: usize, cell_height: usize) -> String {
    format!(
        "\x1b]1337;File=size={};width={};height={};preserveAspectRatio=0;inline=1:{}\u{0007}",
        bytes.len(),
        cell_width,
        cell_height,
        to_base64_str(bytes)
    )
}

// https://sw.kovidgoyal.net/kitty/graphics-protocol/
fn kitty_encode(bytes: &[u8], cell_width: usize, cell_height: usize) -> String {
    let base64_str = to_base64_str(bytes);
    let chunk_size = 4096;

    let mut s = String::new();

    let chunks = base64_str.as_bytes().chunks(chunk_size);
    let total_chunks = chunks.len();

    s.push_str("\x1b_Ga=d,d=C;\x1b\\");
    for (i, chunk) in chunks.enumerate() {
        s.push_str("\x1b_G");
        if i == 0 {
            s.push_str(&format!("a=T,f=100,c={cell_width},r={cell_height},"));
        }
        if i < total_chunks - 1 {
            s.push_str("m=1;");
        } else {
            s.push_str("m=0;");
        }
        s.push_str(std::str::from_utf8(chunk).unwrap());
        s.push_str("\x1b\\");
    }

    s
}

fn kitty_unicode_prepare(
    bytes: &[u8],
    cell_width: usize,
    image_id: u32,
    tmux: bool,
) -> PreparedImage {
    let mut cells = Vec::with_capacity(cell_width);
    let upload_symbol = kitty_unicode_encode(bytes, cell_width, 1, image_id, tmux);
    let foreground = Color::Rgb(
        ((image_id >> 16) & 0xff) as u8,
        ((image_id >> 8) & 0xff) as u8,
        (image_id & 0xff) as u8,
    );
    let image_id_msb = ((image_id >> 24) & 0xff) as usize;

    for column in 0..cell_width {
        let symbol = [
            KITTY_PLACEHOLDER,
            row_column_diacritic(0),
            row_column_diacritic(column),
            row_column_diacritic(image_id_msb),
        ]
        .into_iter()
        .collect();

        cells.push(PreparedImageCell {
            symbol,
            style: Style::default().fg(foreground),
            diff_option: CellDiffOption::ForcedWidth(NonZeroU16::MIN),
            tmux_passthrough: false,
            after: "",
        });
    }

    PreparedImage {
        cells,
        upload_data: Some(upload_symbol),
        rows: 1,
    }
}

fn kitty_unicode_encode(
    bytes: &[u8],
    cell_width: usize,
    cell_height: usize,
    image_id: u32,
    tmux: bool,
) -> String {
    let base64_str = to_base64_str(bytes);
    let chunk_size = 4096;

    let mut s = String::new();

    let chunks = base64_str.as_bytes().chunks(chunk_size);
    let total_chunks = chunks.len();

    let (start, esc, end) = passthrough_escapes(tmux);

    for (i, chunk) in chunks.enumerate() {
        s.push_str(start);
        s.push_str(esc);
        s.push_str("_G");
        if i == 0 {
            s.push_str(&format!(
                "a=T,f=100,U=1,q=2,i={image_id},c={cell_width},r={cell_height},"
            ));
        }
        if i < total_chunks - 1 {
            s.push_str("m=1;");
        } else {
            s.push_str("m=0;");
        }
        s.push_str(std::str::from_utf8(chunk).unwrap());
        s.push_str(esc);
        s.push('\\');
        s.push_str(end);
    }

    s
}

fn row_column_diacritic(index: usize) -> char {
    ROW_COLUMN_DIACRITICS[index]
}

fn kitty_clear_line(y: u16) {
    let y = y + 1; // 1-based
    print!("\x1b_Ga=d,d=Y,y={y};\x1b\\");
}

fn kitty_clear() {
    print!("\x1b_Ga=d,d=A;\x1b\\");
}

fn kitty_unicode_delete_images(image_ids: &[u32], tmux: bool) -> Result<(), io::Error> {
    if image_ids.is_empty() {
        return Ok(());
    }

    let mut stdout = io::stdout().lock();
    for image_id in image_ids {
        write!(
            stdout,
            "{}",
            kitty_unicode_delete_image_encode(*image_id, tmux)
        )?;
    }
    stdout.flush()
}

fn kitty_unicode_delete_image_encode(image_id: u32, tmux: bool) -> String {
    let (start, esc, end) = passthrough_escapes(tmux);
    format!("{start}{esc}_Ga=d,d=I,i={image_id}{esc}\\{end}")
}

fn passthrough_escapes(tmux: bool) -> (&'static str, &'static str, &'static str) {
    if tmux {
        ("\x1bPtmux;", "\x1b\x1b", "\x1b\\")
    } else {
        ("", "\x1b", "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_tmux_pane_origin() {
        let origin = |s: &str| parse_tmux_pane(s).map(|p| p.origin);
        assert_eq!(origin("0,0,,,on,bottom\n"), Some((0, 0)));
        assert_eq!(origin("81,12,,,on,bottom\n"), Some((81, 12)));
        assert_eq!(origin("81,12,,,on,top\n"), Some((81, 13)));
        assert_eq!(origin("81,12,,,2,top\n"), Some((81, 14)));
        assert_eq!(origin("81,12,,,off,top\n"), Some((81, 12)));
        assert_eq!(origin("81,12,10,5,on,top\n"), Some((71, 8)));
        assert_eq!(origin(""), None);
        assert_eq!(origin("a,0,,,on,bottom"), None);
    }

    #[test]
    fn test_tmux_passes_scrolling_on_only_when_it_keeps_the_images() {
        let scrolls = |s: &str| parse_tmux_pane(s).unwrap().scroll_moves_images;
        let pane = |left: u16, width: u16, bigger: &str, termtype: &str, features: &str| {
            format!("{left},0,,,on,bottom,{width},214,{bigger},{termtype},{features}\n")
        };
        let iterm = "iTerm2 3.5.14";
        let margins = "256,bpaste,focus,margins,mouse,sync";
        let no_margins = "256,bpaste,focus,mouse,sync";
        // A full-width pane scrolls without margins; a split pane needs them.
        assert!(scrolls(&pane(0, 214, "0", iterm, no_margins)));
        assert!(!scrolls(&pane(107, 107, "0", iterm, no_margins)));
        assert!(scrolls(&pane(107, 107, "0", iterm, margins)));
        // A window larger than the client is redrawn, and only iTerm2 keeps images in cells.
        assert!(!scrolls(&pane(0, 214, "1", iterm, margins)));
        assert!(!scrolls(&pane(0, 214, "0", "WezTerm 20240203", margins)));
        // An older tmux without these fields.
        assert!(!scrolls("0,0,,,on,bottom\n"));
    }

    #[test]
    fn test_iterm2_tmux_symbol_positions_outer_cursor() {
        let bytes = [1, 2, 3];
        let plain = ImageProtocol::Iterm2 { tmux: false }.prepare_image(&bytes, 2, 1);
        let wrapped = ImageProtocol::Iterm2 { tmux: true }.prepare_image(&bytes, 2, 1);
        let plain_seq = plain.cells()[0].symbol_at(3, 4, Some((10, 2))).into_owned();
        let escaped_seq = plain_seq.replace('\x1b', "\x1b\x1b");

        assert_eq!(
            wrapped.cells()[0].symbol_at(3, 4, Some((10, 2))),
            format!("\x1bPtmux;\x1b\x1b[7;14H{escaped_seq}\x1b\\")
        );
        assert_eq!(
            wrapped.cells()[0].symbol_at(3, 4, None),
            format!("\x1bPtmux;{escaped_seq}\x1b\\")
        );
        assert_eq!(wrapped.cells()[1].symbol_at(4, 4, Some((10, 2))), "");
    }

    #[test]
    fn test_tall_image_leaves_the_cursor_one_cell_right_of_its_first_cell() {
        let bytes = [1, 2, 3];
        let seq = iterm2_encode(&bytes, 3, 5);

        // Without tmux the terminal would leave the cursor below the image: restore it.
        let plain = ImageProtocol::Iterm2 { tmux: false }.prepare_tall_image(&bytes, 3, 5);
        assert_eq!(
            plain.cells()[0].symbol_at(3, 4, None),
            format!("\x1b7{seq}\x1b8\x1b[C")
        );
        // Inside tmux the passthrough does not move the pane cursor; step past the first cell.
        let wrapped = ImageProtocol::Iterm2 { tmux: true }.prepare_tall_image(&bytes, 3, 5);
        let escaped_seq = seq.replace('\x1b', "\x1b\x1b");
        assert_eq!(
            wrapped.cells()[0].symbol_at(3, 4, Some((10, 2))),
            format!("\x1bPtmux;\x1b\x1b[7;14H{escaped_seq}\x1b\\\x1b[C")
        );
        assert_eq!(plain.rows(), 5);
        assert_eq!(plain.cells().len(), 3);
        assert!(seq.contains(";width=3;height=5;"));
    }
}
