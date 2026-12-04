use crate::{
    error::Result,
    images::{self, EncodedImage, ImagePlacement},
};
use libghostty_vt::{
    Terminal,
    render::{CellIterator, RenderState, RowIterator},
    style::RgbColor,
};
use serde::Serialize;

#[derive(Debug, Serialize, Clone)]
pub struct ScreenDump {
    pub cols: u16,
    pub rows: u16,
    pub cursor: Cursor,
    pub lines: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cells: Option<Vec<StyledCell>>,
    /// Row indices that contain kitty-graphics unicode placeholder cells
    /// (where virtual placements are drawn).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub image_rows: Vec<u16>,
    /// Kitty-graphics placements on the active screen.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImagePlacement>,
    /// PNG payloads for visible placements (only when requested). Returned
    /// to the client as separate image content blocks, not in the JSON.
    #[serde(skip)]
    pub image_data: Vec<EncodedImage>,
}

#[derive(Debug, Serialize, Clone, Copy)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    pub visible: bool,
}

#[derive(Debug, Serialize, Clone)]
pub struct StyledCell {
    pub row: u16,
    pub col: u16,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
}

fn hex(c: RgbColor) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

/// Snapshot the terminal's current viewport into a ScreenDump.
///
/// Reuses the caller-owned RenderState + iterators so we don't reallocate
/// every call.
pub fn snapshot<'a>(
    terminal: &Terminal<'a, 'a>,
    render_state: &mut RenderState<'a>,
    row_it: &mut RowIterator<'a>,
    cell_it: &mut CellIterator<'a>,
    include_styles: bool,
    include_images: bool,
) -> Result<ScreenDump> {
    let snap = render_state.update(terminal)?;
    let cols = snap.cols()?;
    let rows = snap.rows()?;
    let cursor_visible = snap.cursor_visible()?;
    let cursor_vp = snap.cursor_viewport()?;
    let cursor = Cursor {
        row: cursor_vp.as_ref().map(|c| c.y).unwrap_or(0),
        col: cursor_vp.as_ref().map(|c| c.x).unwrap_or(0),
        visible: cursor_visible && cursor_vp.is_some(),
    };

    let mut lines: Vec<String> = Vec::with_capacity(rows as usize);
    let mut cells: Vec<StyledCell> = Vec::new();
    let mut image_rows: Vec<u16> = Vec::new();
    let mut row_iter = row_it.update(&snap)?;
    let mut row_idx: u16 = 0;
    while let Some(row) = row_iter.next() {
        if row.raw_row()?.has_kitty_virtual_placeholder().unwrap_or(false) {
            image_rows.push(row_idx);
        }
        let mut line = String::new();
        let mut cell_iter = cell_it.update(row)?;
        let mut col_idx: u16 = 0;
        while let Some(cell) = cell_iter.next() {
            let glen = cell.graphemes_len()?;
            if glen == 0 {
                line.push(' ');
            } else {
                let text: String = cell.graphemes()?.into_iter().collect();
                line.push_str(&text);
                if include_styles {
                    let fg = cell.fg_color()?.map(hex);
                    let bg = cell.bg_color()?.map(hex);
                    if fg.is_some() || bg.is_some() {
                        cells.push(StyledCell {
                            row: row_idx,
                            col: col_idx,
                            text,
                            fg,
                            bg,
                        });
                    }
                }
            }
            col_idx = col_idx.saturating_add(1);
        }
        // Trim trailing spaces for readability.
        while line.ends_with(' ') {
            line.pop();
        }
        lines.push(line);
        row_idx = row_idx.saturating_add(1);
    }

    let (images, image_data) = images::collect(terminal, include_images)?;

    Ok(ScreenDump {
        cols,
        rows,
        cursor,
        lines,
        cells: if include_styles { Some(cells) } else { None },
        image_rows,
        images,
        image_data,
    })
}

/// Find the first occurrence of `pattern` in a screen. Returns (row, col) of match start.
pub fn find(lines: &[String], pattern: &str, regex: bool) -> Option<(u16, u16, String)> {
    if regex {
        let re = regex::Regex::new(pattern).ok()?;
        for (row, line) in lines.iter().enumerate() {
            if let Some(m) = re.find(line) {
                return Some((row as u16, m.start() as u16, m.as_str().to_string()));
            }
        }
        None
    } else {
        for (row, line) in lines.iter().enumerate() {
            if let Some(col) = line.find(pattern) {
                return Some((row as u16, col as u16, pattern.to_string()));
            }
        }
        None
    }
}
