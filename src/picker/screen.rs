//! The whole tab as the picker shows it: every visible pane's text at its place in the layout.

use serde_json::Value;
use unicode_width::UnicodeWidthChar;

use crate::detect::Candidate;

/// A rectangle of terminal cells, 0-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

fn rect(v: &Value) -> Option<Rect> {
    let n = |k: &str| v[k].as_u64().map(|n| n as usize);
    Some(Rect {
        x: n("x")?,
        y: n("y")?,
        width: n("width")?,
        height: n("height")?,
    })
}

/// The tab's area and its visible panes from `herdr pane layout`. A zoomed tab shows only its
/// focused pane, over the whole area.
pub fn layout(v: &Value) -> Option<(Rect, Vec<(String, Rect)>)> {
    let l = &v["result"]["layout"];
    let area = rect(&l["area"])?;
    if l["zoomed"].as_bool() == Some(true) {
        return Some((area, vec![(l["focused_pane_id"].as_str()?.to_string(), area)]));
    }
    let panes = l["panes"]
        .as_array()?
        .iter()
        .map(|p| Some((p["pane_id"].as_str()?.to_string(), rect(&p["rect"])?)))
        .collect::<Option<Vec<_>>>()?;
    Some((area, panes))
}

/// One screen of `area`'s height with each pane's rows drawn at its rect, cut at the rect's right
/// edge. A wide character that does not fit is left out rather than split.
pub fn compose(area: Rect, panes: &[(Rect, Vec<String>)]) -> Vec<String> {
    #[derive(Clone, Copy)]
    enum Cell {
        Blank,
        Char(char),
        /// The second cell of a wide character.
        Covered,
    }
    let mut grid = vec![vec![Cell::Blank; area.width]; area.height];
    for (r, rows) in panes {
        for (i, row) in rows.iter().enumerate().take(r.height) {
            let Some(line) = (r.y + i).checked_sub(area.y).and_then(|y| grid.get_mut(y)) else {
                continue;
            };
            let start = r.x.saturating_sub(area.x);
            let end = (start + r.width).min(area.width);
            let mut col = start;
            for ch in row.chars() {
                let w = ch.width().unwrap_or(0);
                if w == 0 {
                    continue;
                }
                if col + w > end {
                    break;
                }
                line[col] = Cell::Char(ch);
                if w == 2 {
                    line[col + 1] = Cell::Covered;
                }
                col += w;
            }
        }
    }
    grid.iter()
        .map(|line| {
            let text: String = line
                .iter()
                .filter_map(|c| match c {
                    Cell::Blank => Some(' '),
                    Cell::Char(ch) => Some(*ch),
                    Cell::Covered => None,
                })
                .collect();
            text.trim_end().to_string()
        })
        .collect()
}

/// Moves a candidate found in a pane's own rows to where that pane sits in the tab.
pub fn place(c: &mut Candidate, pane: &str, at: Rect, area: Rect) {
    for s in &mut c.spans {
        s.row += at.y.saturating_sub(area.y);
        s.col += at.x.saturating_sub(area.x);
    }
    c.pane = Some(pane.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::{Candidate, Span, Target};
    use serde_json::json;

    fn rect(x: usize, y: usize, width: usize, height: usize) -> Rect {
        Rect { x, y, width, height }
    }
    fn rows(r: &[&str]) -> Vec<String> {
        r.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn compose_places_panes_side_by_side() {
        let area = rect(0, 0, 20, 2);
        let out = compose(
            area,
            &[
                (rect(0, 0, 10, 2), rows(&["abc", "한글"])),
                (rect(11, 0, 9, 2), rows(&["/tmp/x"])),
            ],
        );
        assert_eq!(out, rows(&["abc        /tmp/x", "한글"]));
    }
    #[test]
    fn compose_clips_each_pane_to_its_rect() {
        let area = rect(0, 0, 12, 1);
        let out = compose(
            area,
            &[
                (rect(0, 0, 4, 1), rows(&["abcdefgh"])),
                (rect(5, 0, 7, 1), rows(&["xyz"])),
            ],
        );
        assert_eq!(out, rows(&["abcd xyz"]));
        // A wide character that does not fit is left out, not split.
        let out = compose(rect(0, 0, 3, 1), &[(rect(0, 0, 3, 1), rows(&["a한글"]))]);
        assert_eq!(out, rows(&["a한"]));
    }
    #[test]
    fn compose_offsets_by_the_area_origin() {
        let out = compose(rect(2, 1, 6, 2), &[(rect(2, 2, 6, 1), rows(&["hi"]))]);
        assert_eq!(out, rows(&["", "hi"]));
    }
    #[test]
    fn layout_lists_visible_panes() {
        let v = json!({"result":{"layout":{"area":{"x":0,"y":0,"width":80,"height":20},"focused_pane_id":"p2","zoomed":false,
            "panes":[{"pane_id":"p1","rect":{"x":0,"y":0,"width":40,"height":20}},{"pane_id":"p2","rect":{"x":41,"y":0,"width":39,"height":20}}]}}});
        let (area, panes) = layout(&v).unwrap();
        assert_eq!(area, rect(0, 0, 80, 20));
        assert_eq!(
            panes,
            [
                ("p1".to_string(), rect(0, 0, 40, 20)),
                ("p2".to_string(), rect(41, 0, 39, 20))
            ]
        );
    }
    #[test]
    fn layout_of_a_zoomed_tab_is_the_focused_pane() {
        let v = json!({"result":{"layout":{"area":{"x":0,"y":0,"width":80,"height":20},"focused_pane_id":"p2","zoomed":true,
            "panes":[{"pane_id":"p1","rect":{"x":0,"y":0,"width":40,"height":20}},{"pane_id":"p2","rect":{"x":41,"y":0,"width":39,"height":20}}]}}});
        assert_eq!(layout(&v).unwrap().1, [("p2".to_string(), rect(0, 0, 80, 20))]);
    }
    #[test]
    fn place_moves_spans_into_the_tab() {
        let mut c = Candidate {
            target: Target::Url("https://x.io".into()),
            spans: vec![Span {
                row: 1,
                col: 2,
                width: 12,
            }],
            exists: true,
            line: None,
            pane: None,
        };
        place(&mut c, "p2", rect(41, 3, 39, 10), rect(0, 1, 80, 20));
        assert_eq!(
            c.spans,
            [Span {
                row: 3,
                col: 43,
                width: 12
            }]
        );
        assert_eq!(c.pane.as_deref(), Some("p2"));
    }
}
