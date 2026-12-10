use ratatui::crossterm::terminal;

use crate::{
    graph::{CellWidthType, Graph},
    GraphWidthType, Result,
};

pub fn decide_cell_width_type(
    graph: &Graph,
    cell_width_type: Option<GraphWidthType>,
) -> Result<CellWidthType> {
    let (w, h) = terminal::size()?;
    decide_cell_width_type_from(graph.max_pos_x, w as usize, h as usize, cell_width_type)
}

// The graph column is truncated to the lanes that fit, so only one lane plus the pad and marker
// cells is required. Auto still picks Double only when the whole graph fits in it.
fn decide_cell_width_type_from(
    max_pos_x: usize,
    term_width: usize,
    term_height: usize,
    cell_width_type: Option<GraphWidthType>,
) -> Result<CellWidthType> {
    let required_width = |cells_per_lane: usize, lanes: usize| cells_per_lane * lanes + 2;
    let decided = match cell_width_type {
        Some(GraphWidthType::Double) => CellWidthType::Double,
        Some(GraphWidthType::Single) => CellWidthType::Single,
        Some(GraphWidthType::Auto) | None => {
            if required_width(2, max_pos_x + 1) <= term_width {
                CellWidthType::Double
            } else {
                CellWidthType::Single
            }
        }
    };
    let cells_per_lane = match decided {
        CellWidthType::Double => 2,
        CellWidthType::Single => 1,
    };
    let required_width = required_width(cells_per_lane, 1);
    if required_width > term_width {
        let msg = format!("Terminal too small ({term_width}x{term_height} characters). The graph needs at least {required_width} columns to display properly.");
        return Err(msg.into());
    }
    Ok(decided)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decide(
        max_pos_x: usize,
        term_width: usize,
        t: Option<GraphWidthType>,
    ) -> Option<CellWidthType> {
        decide_cell_width_type_from(max_pos_x, term_width, 24, t).ok()
    }

    #[test]
    fn test_decide_cell_width_type() {
        // 45 lanes: Double needs 92 columns for the whole graph.
        assert_eq!(decide(44, 92, None), Some(CellWidthType::Double));
        assert_eq!(decide(44, 91, None), Some(CellWidthType::Single));
        assert_eq!(decide(44, 3, None), Some(CellWidthType::Single));
        assert_eq!(decide(44, 2, None), None);
        // Explicit widths only need one lane, the rest is truncated.
        assert_eq!(
            decide(44, 4, Some(GraphWidthType::Double)),
            Some(CellWidthType::Double)
        );
        assert_eq!(decide(44, 3, Some(GraphWidthType::Double)), None);
        assert_eq!(
            decide(44, 3, Some(GraphWidthType::Single)),
            Some(CellWidthType::Single)
        );
    }
}
